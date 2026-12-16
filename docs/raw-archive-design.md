# 原始对话与日志归档方案设计

2026-12-16 · 修订草案，尚未实施。

实施前请先阅读[设计审查与验收条件](raw-archive-review.md)，重点核对来源一致性、批次重试、授权与恢复。

**建议保持现有 `agent-usage` 作为纯计量平面（Metrics Plane），另建独立的原始会话归档平面（Archive Plane）。** 不把对话正文、工具参数或原始日志写入 `fleet.db` 或 `Snapshot`；归档采用独立存储、独立索引与独立调度，采用热冷分层与对话聚簇压缩思路，并严格遵守本仓库的只读 WAL、显式路径与隐私隔离约束。

## 1. 为什么不直接放进 `fleet.db`

| 维度 | 现有计量平面（`agent-usage`） | 新增归档平面（Archive Plane） |
| --- | --- | --- |
| 核心目标 | 互斥 token 桶、响应数、覆盖率与离线估算 | 保留完整原始记录与对话历史，支持回看与检索 |
| 生命周期 | 当前快照全量替换；删除源日志后总量会减少 | 只增不删的持久化归档（Append-only），源端清理后仍可追溯 |
| 数据体积 | 轻量化（单机输出上限 64 MiB，`fleet.db` 仅数 MB） | 随会话增长可达数百 MB 至数十 GB |
| 刷新频率 | 高频（UI 每 5 分钟一次，要求 30 秒内完成） | 低频（如每小时 / 每日后台同步，不阻塞 UI） |
| 敏感边界 | 不含正文、工具参数、原始 session ID、用户路径 | 含完整输入输出与工具调用，必须独立权限与加密隔离 |

现有快照只有聚合行。主机、来源、模型与时间桶可筛选候选记录，不能据此唯一定位请求。精确关联需要单独设计私有索引，并明确授权范围。

## 2. 总体架构

```text
各主机本地数据源（显式绝对路径，只读）
  ├─ JSONL / Zstd（Codex, Claude, WorkBuddy, OpenClaw Codex）
  │    └─ 增量游标（file_id + header_hash + byte_offset）→ 仅传新增完整行
  └─ SQLite（agy, Hermes, OpenClaw）
       └─ 只读在线备份（SQLite Backup API，看见已提交 WAL）→ 增量或快照抽取
                │
                ▼ （复用现有 local / SSH BatchMode 通道，独立调度）
中心归档存储（PRIVATE_ARCHIVE_DIR，权限 0700）
  ├─ open/<host_id>/<agent>/<day>/<segment_id>.jsonl        热区：按天追加并 fsync
  ├─ sealed/<host_id>/<agent>/<day>/<segment_id>.jsonl.xz   冷区：按 session 聚簇 + 16 MiB 分块 xz
  └─ archive.sqlite                            索引、段状态、提交边界和源游标共用事务
```

### 2.1 设计约束（沿用现有不变量）

- **显式配置与只读源**：归档配置显式指定各主机与源路径，不在采集期做默认 `HOME` 发现；对源目录和源库保持只读，不修改源端文件、不主动 checkpoint 实时 SQLite、不对实时库使用 `immutable`。
- **与 `agent-usage` 锁目录隔离**：归档的工作目录、缓存与索引必须与 `agent-usage` 的 `--config` / `--cache` / `--output` / `fleet.db` 所在目录完全分离，防止文件锁互相阻塞。
- **隐私与仓库边界**：所有真实主机名、路径、游标与归档数据留在 `PRIVATE_ARCHIVE_DIR`，绝不进入 Git；诊断日志只输出受控错误码、文件计数与字节数，不输出正文或路径。

## 3. 源端增量采集机制

### 3.1 JSONL / Zstd 源

与 `agent-usage` 每次扫描文件并缓存统计结果不同，原始日志归档需要**字节级增量拉取**：

1. **游标键**：使用 `(host_id, source_id, canonical_rel_path)` 结合底层文件标识（Unix `(dev, ino)`，Windows file index）及文件首次采样的固定前缀（最多 4 KiB，持久化采样长度）的 `header_sha256`。
2. **安全续传**：为每个文件代次分配持久化 ID，以代次和原始字节偏移标识一次出现。固定长度前缀和文件标识只用于快速识别变化。复核已提交前缀摘要后，读取扫描起始长度以内的完整行，半行留到下轮。提交前复核文件身份和已读范围，变化时重试。截断、替换或已读内容变化时另开代次，保留旧段。轮转改名时按文件身份和已读摘要接续原代次。
   - 对 `.jsonl.zst` 保留压缩文件代次和解压后偏移，文件摘要用于完整性核对。不能证明两个来源属于同一代次时分别保留。
3. **跨机传输**：每条拉取到的原始行附带外层信封元数据（`host_id`、`agent`、`source_id`、`origin_generation`、`source_line_offset`、`captured_at`），经 gzip 压缩流式传回中心。

### 3.2 SQLite 源（agy / Hermes / OpenClaw）

**严禁直接对正在运行的 SQLite 数据库执行 `cp` 或 `rsync`**（会丢失 `-wal` 中已提交的事务或读到不一致页）。

- **一致性快照**：源端通过只读连接调用 SQLite 在线备份 API（`sqlite3_backup`）生成临时一致性副本（位于源端私有临时目录，不触碰源库本身），再从该副本提取数据；提取完毕立即删除临时副本。
- **增量抽取策略**：只有已证明只追加且键严格递增、不可复用的表才按主键续传。agy 等可变表默认对一致性副本全表扫描，按数据库代次、表、稳定主键比较上次已提交的行摘要。每次观察到变化递增修订号，保留旧版本。A→B→A 留三版，重试同一批次复用原修订号。仅完整扫描成功后标记消失的行，再次出现时另记修订。
- 没有稳定键时按快照代次和副本内行序归档，重试复用同一副本。无法恢复两次扫描之间已被覆盖或删除的中间状态，报告只承诺已观察到的版本。

## 4. 中心存储布局：热区 JSONL + 冷区按会话聚簇分块压缩

### 4.1 热区提交与恢复

每个来源由单写者处理，各来源不共享可追加段。每个段使用不可复用的 `segment_id`，按事件日组织，时间未知归入 `unallocated`。记录身份由主机、来源、文件或库代次、位置、修订共同决定。位置按类型无歧义编码为字节偏移或表名与行键。内容摘要只校验字节，相同行在不同偏移均须保留。

1. 查已提交的记录身份。相同身份且摘要一致可跳过，摘要冲突停止提交并报错。新段先持久化空文件和目录项，再登记零长度边界。
2. 从 `committed_bytes` 追加完整记录，刷盘后在一个 SQLite 事务写入记录、段的新边界、行修订状态和源游标。事务提交后才确认批次。多段批次须先同步所有受影响文件。
3. 进程重启或提交结果不明时，持锁重读数据库，仅裁去热段超出已提交边界的尾部，再从已提交游标重试。文件缺失、短于已提交长度或摘要不符时停止并报告损坏。文件写入与 SQLite 提交之间的崩溃由该恢复步骤处理。

### 4.2 冷区封存与迟到数据

1. 同一事务冻结旧段并登记新热段，后续追加、补采和迟到记录即使属于同一天也进入新段。冻结后旧段只读。
2. 按会话、时间、原始序号聚簇，以约 16 MiB 未压缩数据分块，每块独立编码为 xz 流，超长记录独占一块。写入唯一临时文件，校验记录身份、数量和逐条 SHA-256。同步文件后同目录原子改名并同步目录。
3. 在一个事务中切换段状态及全部记录的块偏移、压缩长度和块内位置。读者按索引只解压目标块。旧读者释放后才能回收热文件。
4. 恢复以已提交的段状态为准。切换前保留冻结文件并验证或重建冷文件，切换后先核验冷文件，再清理遗留热副本。任何阶段都不覆盖已发布段。

## 5. 索引库设计（`archive.sqlite`）

`archive.sqlite` 仅保存索引、元数据与可选预览/全文索引，不保存完整原始 JSON（大体积原始 JSON 留在 `open/` 与 `sealed/` 文件中）：

```sql
CREATE TABLE segments (
  segment_id TEXT PRIMARY KEY,
  state TEXT NOT NULL CHECK(state IN ('open','frozen','sealed')),
  committed_bytes INTEGER NOT NULL CHECK(committed_bytes >= 0)
);

CREATE TABLE cursors (
  host_id TEXT NOT NULL,
  source_id TEXT NOT NULL,
  origin_id TEXT NOT NULL,
  checkpoint BLOB NOT NULL, -- 文件代次、提交偏移与摘要，或数据库扫描进度
  PRIMARY KEY(host_id, source_id, origin_id)
);

CREATE TABLE sessions (
  session_pk      INTEGER PRIMARY KEY,
  host_id         TEXT NOT NULL,
  agent           TEXT NOT NULL,
  source_id       TEXT NOT NULL,
  session_id      TEXT NOT NULL,
  cwd             TEXT,
  started_at      TEXT,
  last_event_at   TEXT,
  record_count    INTEGER NOT NULL DEFAULT 0,
  UNIQUE(host_id, source_id, session_id)
);

CREATE TABLE records (
  record_pk       INTEGER PRIMARY KEY,
  session_pk      INTEGER REFERENCES sessions(session_pk),
  host_id         TEXT NOT NULL,
  agent           TEXT NOT NULL,
  source_id       TEXT NOT NULL,
  message_id      TEXT,
  role            TEXT,
  model           TEXT,
  event_time      TEXT,
  day             TEXT,
  record_sha256   TEXT NOT NULL,
  preview_text    TEXT,              -- 可选：归一化后的前 200 字预览
  origin_generation TEXT NOT NULL,
  source_position BLOB NOT NULL,
  revision        INTEGER NOT NULL CHECK(revision >= 0),
  segment         TEXT NOT NULL REFERENCES segments(segment_id),
  chunk_offset    INTEGER,
  chunk_length    INTEGER,
  line_offset     INTEGER NOT NULL,
  line_length     INTEGER NOT NULL,
  UNIQUE(host_id, source_id, origin_generation, source_position, revision)
);

CREATE INDEX idx_records_time ON records(event_time, record_pk);
CREATE INDEX idx_records_session ON records(session_pk, event_time);
CREATE INDEX idx_records_msg ON records(host_id, agent, message_id);
```

- **可选全文检索**：如需搜索对话内容，可在 `archive.sqlite` 中增加独立 FTS5 虚表（`records_fts`），只索引提取后的纯文本对话与工具名（跳过二进制/超长 base64 附件），与压缩归档分离，兼顾检索速度与磁盘占用。
- **删除与保留**：如需按会话、时间或主机清理历史，在保留身份与修订水位的前提下登记删除标记，停止索引与搜索展示。重写为新段并按封存步骤切换后，再回收旧文件与关联索引。

## 6. Token 数量与存储空间模型

Token 数量与磁盘占用**不是简单的线性固定比例**（不能按 `1 token ≈ 4 字节` 直接乘），主要由**缓存命中率**和**日志记录模式**决定：

### 6.1 Prompt Cache 放大效应

缓存读取会重复计入已存在的上下文。增量日志可能只追加新消息，网关快照则可能重复存储整段历史。缓存比例本身不能推算工具输出、附件、SQLite 版本和索引的大小。

### 6.2 分块压缩的边界

每轮新增字节有界时，追加式日志随轮次近似线性增长。若每轮保存全部历史，未压缩总量可呈平方增长。会话聚簇有助于复用相邻前缀，但独立分块之间没有共享字典，超过字典窗口的重复内容仍会重新编码。不能假设压缩后恢复线性增长。

## 7. 容量估算与证据

原草案记录的单机样本约 350 MB、2.19 万条已计量响应。16 MiB 分块 xz 的样本压缩比分别为 Codex 5.6 倍、Claude 6.4 倍、WorkBuddy 9.4 倍。没有可复核的逐来源采样清单，这些数据仅作历史参考。agy、Hermes、OpenClaw 的全量归档、可变行版本和全文索引仍待测。采集器的 SQLite `bytes_read` 只含选中载荷，不能代替归档字节数。

以 2.1–2.5 GB 原始数据、假设压缩比 6 倍为例，冷块约占 350–417 MB。这只是单份历史数据的情景计算，不能推算年度上限。

## 8. 容量验证与预留

- 逐来源记录每日新增字节、更新版本字节、封存字节、记录数及最大单条大小，覆盖正常工作日、集中补采和峰值日。报告观测天数、日均、P95 和最大值。
- 分别实测仅索引、含预览、启用 FTS5 三种模式下的索引和 WAL 增量。按各来源实测日均冷区与索引增量乘保留天数，再加初始存量，单独计算每份副本。
- 峰值另计热区积压、并发封存新旧副本、重打包、临时一致性副本及恢复空间。缺测时列为未知，不能以零计入预算。

## 9. 安全与运维边界

1. **权限与静态加密**：`PRIVATE_ARCHIVE_DIR` 及其下所有子目录权限固定为 `0700`，数据库与日志块为 `0600`；建议所在磁盘启用系统级全盘加密（如 FileVault / LUKS）。
2. **独立调度与退避**：归档同步通过 `launchd` / `cron` 按小时或按天运行，与 `Agent Usage.app` 的 5 分钟刷新完全解耦；单机离线或超时只记录该主机的游标错误，不影响其他主机归档。
3. **容量与健康观测**：记录每个主机各数据源的游标落后时间、未封存 `open/` 字节数、封存压缩比及可用磁盘空间；磁盘剩余空间低于阈值时暂停新拉取并显式报错，不静默丢弃。

## 10. 分期实施建议

| 阶段 | 范围 | 验收标准 |
| --- | --- | --- |
| **P1：增量采集与热区落盘** | 实现 JSONL 字节游标与 SQLite 在线备份抽取；写入 `open/` 与 `archive.sqlite`；支持按 `session_id` / 时间列举与单条读取 | 人工构造追加、截断、轮转与并发 WAL 写入 fixture，验证同文异位、原地更新与重试；在追加、刷盘、事务提交各点注入崩溃，核对恢复后原始顺序和摘要 |
| **P2：多机归档与冷区封存** | 复用 SSH `BatchMode` 拉取多机增量流；实现按会话聚簇 + 16 MiB 分块 `xz` 封存与 SHA-256 校验 | 同日迟到补采与切换前后崩溃均可恢复，旧读者可读；随机读取冷区单条记录耗时可控；与 `agent-usage fleet-sync` 并行运行无锁冲突 |
| **P3：检索与备份镜像** | 可选 FTS5 全文检索、按会话/时间清理（repack）、以及向第二块盘/备机的 `sealed/` 校验镜像 | 全文检索可定位跨机历史对话并关联回 token 统计；主备 SHA-256 校验一致 |
