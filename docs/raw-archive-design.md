# 原始对话与日志归档方案设计

2026-12-14 · 草案（待评审，尚未实施）。

**建议保持现有 `agent-usage` 作为纯计量平面（Metrics Plane），另建独立的原始会话归档平面（Archive Plane）。** 不把对话正文、工具参数或原始日志写入 `fleet.db` 或 `Snapshot`；归档采用独立存储、独立索引与独立调度，借鉴 [tokenflow ADR-0028](../README.md) 的热冷分层与对话聚簇压缩思路，并严格遵守本仓库的只读 WAL、显式路径与隐私隔离约束。

## 1. 为什么不直接放进 `fleet.db`

| 维度 | 现有计量平面（`agent-usage`） | 新增归档平面（Archive Plane） |
| --- | --- | --- |
| 核心目标 | 互斥 token 桶、响应数、覆盖率与离线估算 | 保留完整原始记录与对话历史，支持回看与检索 |
| 生命周期 | 当前快照全量替换；删除源日志后总量会减少 | 只增不删的持久化归档（Append-only），源端清理后仍可追溯 |
| 数据体积 | 轻量化（单机输出上限 64 MiB，`fleet.db` 仅数 MB） | 随会话增长可达数百 MB 至数十 GB |
| 刷新频率 | 高频（UI 每 5 分钟一次，要求 30 秒内完成） | 低频（如每小时 / 每日后台同步，不阻塞 UI） |
| 敏感边界 | 不含正文、工具参数、原始 session ID、用户路径 | 含完整输入输出与工具调用，必须独立权限与加密隔离 |

因此，两条链路只在**标识关联**处交汇：通过 `(host_id, agent, source_id, message_id / timestamp)` 即可把计量视图中的某次高消耗调用反查到归档中的具体对话，而不需要在日常监控路径上加载原始正文。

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
  ├─ open/<host_id>/<agent>/<day>.jsonl        热区：按天追加并 fsync
  ├─ sealed/<host_id>/<agent>/<day>.jsonl.xz   冷区：按 session 聚簇 + 16 MiB 分块 xz
  ├─ archive.sqlite                            索引库：元数据、偏移量、SHA-256、预览与可选 FTS5
  └─ cursors.sqlite                            游标库：各主机/文件的增量拉取水位
```

### 2.1 设计约束（沿用现有不变量）

- **显式配置与只读源**：归档配置显式指定各主机与源路径，不在采集期做默认 `HOME` 发现；对源目录和源库保持只读，不修改源端文件、不主动 checkpoint 实时 SQLite、不对实时库使用 `immutable`。
- **与 `agent-usage` 锁目录隔离**：归档的工作目录、缓存与索引必须与 `agent-usage` 的 `--config` / `--cache` / `--output` / `fleet.db` 所在目录完全分离，防止文件锁互相阻塞。
- **隐私与仓库边界**：所有真实主机名、路径、游标与归档数据留在 `PRIVATE_ARCHIVE_DIR`，绝不进入 Git；诊断日志只输出受控错误码、文件计数与字节数，不输出正文或路径。

## 3. 源端增量采集机制

### 3.1 JSONL / Zstd 源

与 `agent-usage` 每次扫描文件并缓存统计结果不同，原始日志归档需要**字节级增量拉取**：

1. **游标键**：使用 `(host_id, source_id, canonical_rel_path)` 结合底层文件标识（Unix `(dev, ino)`，Windows file index）及文件前 4 KiB 的 `header_sha256`。
2. **安全续传**：
   - 若文件标识和 `header_sha256` 未变且 `size >= offset`，从 `offset` 处开始读取，仅截取到最后一个 `\n` 为止的完整行（避免半行残缺），更新 `offset`；
   - 若文件被截断或轮转（`header_sha256` 变化或 `size < offset`），将新内容视为新文件段重新从 `0` 拉取，**保留已归档的历史段不覆盖**；
   - 已压缩的 `.jsonl.zst` 归档文件按整文件哈希去重拉取一次。
3. **跨机传输**：每条拉取到的原始行附带外层信封元数据（`host_id`、`agent`、`source_id`、`source_file_hash`、`source_line_offset`、`captured_at`），经 gzip 压缩流式传回中心。

### 3.2 SQLite 源（agy / Hermes / OpenClaw）

**严禁直接对正在运行的 SQLite 数据库执行 `cp` 或 `rsync`**（会丢失 `-wal` 中已提交的事务或读到不一致页）。

- **一致性快照**：源端通过只读连接调用 SQLite 在线备份 API（`sqlite3_backup`）生成临时一致性副本（位于源端私有临时目录，不触碰源库本身），再从该副本提取数据；提取完毕立即删除临时副本。
- **增量抽取策略**：
  - 优先按单调递增主键（`rowid` / 自增 `id`）或 `(updated_at, id)` 游标只导出新增/变更记录，避免每次全量传输整库；
  - 若目标表结构不支持稳定增量键（如部分 protobuf blob 会话表），则仅在文件/WAL 摘要变化时传输一致性快照并按记录哈希去重入库。

## 4. 中心存储布局：热区 JSONL + 冷区按会话聚簇分块压缩

参考 `tokenflow` 的 `bodies-store.py` 实践，AI 对话的原始 JSONL 具有极强的**前缀重复性**（同一会话第 $N$ 轮往往重复包含前 $N-1$ 轮的完整上下文）。若直接逐条压缩，压缩率有限；若整天压成一个大 `.xz` 流，随机读取单条记录需要解压整天的数据。

因此采用**热冷分层 + 会话聚簇 + 独立分块压缩**：

### 4.1 热区（`open/`）

- 路径：`open/<host_id>/<agent>/<YYYY-MM-DD>.jsonl`（按记录事件日期分桶；缺失时间戳的归入 `unallocated.jsonl`）。
- 写入流程：按行追加并 `fsync`，随后在同一个事务中写入 `archive.sqlite` 索引（记录 `segment`、`sealed=0`、`line_offset`、`line_length`、`sha256`）。
- 幂等去重：以 `(host_id, source_id, record_sha256)` 作为内容指纹去重键，重复拉取返回已存在而不重复落盘。

### 4.2 冷区封存（`sealed/`）

当某一天（或某一批）数据超过静默期（例如最后写入后经过 24 小时，或手动触发 `seal`）时，后台任务将其封存：

1. **按会话聚簇排序**：读取 `open/` 中该段全部记录，提取 `(session_id, event_time, original_seq)` 并排序，把同一会话的多轮日志紧邻排列，最大化 LZMA 字典复用。
2. **独立分块压缩**：按未压缩约 **16 MiB**（`CHUNK_RAW_BYTES`）切块，每个块独立压缩为一个完整的 `xz` 流，顺序拼接为 `sealed/<host_id>/<agent>/<YYYY-MM-DD>.jsonl.xz`，并伴随写入偏移清单。
3. **原子校验与切换**：封存完成后，逐行校验解压后的 `sha256` 与 `archive.sqlite` 一致，再在事务中更新索引的 `sealed=1`、`chunk_offset`、`chunk_length`、`line_offset`、`line_length`，最后删除对应的 `open/` 文件。任何一步中断均可幂等重做。
4. **单条随机读取**：查询某条具体记录时，先查 `archive.sqlite` 得到 `(chunk_offset, chunk_length)`，仅对目标文件执行一次 Range 读取并解压对应那一个 16 MiB 块，按 `(line_offset, line_length)` 取出原行即可。

## 5. 索引库设计（`archive.sqlite`）

`archive.sqlite` 仅保存索引、元数据与可选预览/全文索引，不保存完整原始 JSON（大体积原始 JSON 留在 `open/` 与 `sealed/` 文件中）：

```sql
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
  segment         TEXT NOT NULL,     -- <host_id>/<agent>/<day>
  sealed          INTEGER NOT NULL DEFAULT 0,
  chunk_offset    INTEGER,
  chunk_length    INTEGER,
  line_offset     INTEGER NOT NULL,
  line_length     INTEGER NOT NULL,
  UNIQUE(host_id, source_id, record_sha256)
);

CREATE INDEX idx_records_time ON records(event_time, record_pk);
CREATE INDEX idx_records_session ON records(session_pk, event_time);
CREATE INDEX idx_records_msg ON records(host_id, agent, message_id);
```

- **可选全文检索**：如需搜索对话内容，可在 `archive.sqlite` 中增加独立 FTS5 虚表（`records_fts`），只索引提取后的纯文本对话与工具名（跳过二进制/超长 base64 附件），与压缩归档分离，兼顾检索速度与磁盘占用。
- **删除与保留**：如需按会话、时间或主机清理历史，先删除对应 `records` / `sessions` 索引，并在下一轮 `seal` 重写受影响分块（repack）以物理回收空间。

## 6. 安全与运维边界

1. **权限与静态加密**：`PRIVATE_ARCHIVE_DIR` 及其下所有子目录权限固定为 `0700`，数据库与日志块为 `0600`；建议所在磁盘启用系统级全盘加密（如 FileVault / LUKS）。
2. **独立调度与退避**：归档同步通过 `launchd` / `cron` 按小时或按天运行，与 `Agent Usage.app` 的 5 分钟刷新完全解耦；单机离线或超时只记录该主机的游标错误，不影响其他主机归档。
3. **容量与健康观测**：记录每个主机各数据源的游标落后时间、未封存 `open/` 字节数、封存压缩比及可用磁盘空间；磁盘剩余空间低于阈值时暂停新拉取并显式报错，不静默丢弃。

## 7. 分期实施建议

| 阶段 | 范围 | 验收标准 |
| --- | --- | --- |
| **P1：增量采集与热区落盘** | 实现 JSONL 字节游标与 SQLite 在线备份抽取；写入 `open/` 与 `archive.sqlite`；支持按 `session_id` / 时间列举与单条读取 | 人工构造追加、截断、轮转与并发 WAL 写入 fixture，验证无丢行、无重复、不阻塞源库 |
| **P2：多机归档与冷区封存** | 复用 SSH `BatchMode` 拉取多机增量流；实现按会话聚簇 + 16 MiB 分块 `xz` 封存与 SHA-256 校验 | 中断封存可幂等恢复；随机读取冷区单条记录耗时可控；与 `agent-usage fleet-sync` 并行运行无锁冲突 |
| **P3：检索与备份镜像** | 可选 FTS5 全文检索、按会话/时间清理（repack）、以及向第二块盘/备机的 `sealed/` 校验镜像 | 全文检索可定位跨机历史对话并关联回 token 统计；主备 SHA-256 校验一致 |
