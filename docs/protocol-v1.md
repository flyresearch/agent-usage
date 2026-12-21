# 采集配置与快照 v1

当前解析器为 `r29`。单机配置与快照的可执行结构见 [protocol.rs](../src/protocol.rs)，多机报告见 [Fleet 指南](fleet.md)。配置使用 JSON，拒绝未知键。

| 命令 | 行为 |
|---|---|
| `discover [--home PRIVATE_ABSOLUTE_HOME]` | 只读列出标准位置及按目录规则识别的候选来源。输出含路径，须留在本机 |
| `config-id --config PRIVATE_CONFIG` | 读取单机配置，输出主机 ID 和指纹，不检查来源可用性 |
| `collect --config PRIVATE_CONFIG [--cache PRIVATE_CACHE] [--output PRIVATE_SNAPSHOT] [--summary]` | 采集全部启用来源。指定输出时保存完整快照，摘要选项只改变 stdout |
| `report --snapshot PRIVATE_SNAPSHOT` | 校验已保存快照并输出 `usage_summary`，不扫描来源 |
| `fleet-sync --config PRIVATE_FLEET_CONFIG --store PRIVATE_FLEET_DB` | 激活 Fleet 配置并刷新各主机 |
| `fleet-report --config PRIVATE_FLEET_CONFIG --store PRIVATE_FLEET_DB` | 只读查看当前已激活配置的报告 |

配置和缓存文件可用相对路径，父目录须已存在。来源必须使用绝对路径，文件和目录规则见[使用指南](minimal-usage.md)。只有显式选用的自动来源才查找 HOME 和环境变量（见下文“自动来源”）；配置中的路径不展开环境变量或 `~`。根路径规范化后检查重叠，重复物理文件会失败。仅跳过指向同一来源根内、可正常枚举的受支持日志文件的符号链接，并记录 `deduplicated_symlink_files`。目录链接、悬空链接和越界链接均失败。

## 配置

```json
{
  "schema_version": 1,
  "host_id": "example-host",
  "sources": [
    {"id": "codex-main", "adapter": "codex-jsonl", "paths": ["REPLACE_WITH_PRIVATE_ABSOLUTE_DIRECTORY"]},
    {"id": "claude-main", "adapter": "claude-jsonl", "paths": ["REPLACE_WITH_PRIVATE_ABSOLUTE_DIRECTORY"]}
  ],
  "model_aliases": {"example-provider-model": "example-model"}
}
```

这只是占位示意，需在仓外私有配置中替换目录。adapter 支持 `codex-jsonl`、`claude-jsonl`、`workbuddy-jsonl`、`dsh-jsonl`、`agy-sqlite`、`hermes-sqlite`、`openclaw-sqlite`、`openclaw-codex-jsonl`、`opencode-sqlite`、`opencode-json`、`pi-jsonl`、`pi-auto`、`opencode-auto`、`kimi-jsonl`、`kimi-auto`、`codex-auto`、`claude-auto`、`qwen-jsonl`、`qwen-auto`、`grok-jsonl`、`grok-auto`、`gemini-chats`、`gemini-auto`、`dsh-auto`、`workbuddy-auto`、`agy-auto`、`hermes-auto`、`copilot-otel`、`cursor-export`、`antigravity-jsonl`；其他值返回 `unsupported_adapter`。source ID 不得重复。host_id/source_id/显式别名值限 1–64 位 ASCII 字母数字及 `._-`，操作者应使用不含个人信息的受控标签。model_aliases 的键不会导出，且始终优先；默认按 `passthrough` 导出有效模型 ID，r24 起支持命名空间和版本标签。r29 起可在 `passthrough` 下设置 `model_name_policy.strip_prefixes`，按配置剥离一层 provider 前缀，快照和报告使用处理后的模型 ID。r25 起读取旧 `pattern` 配置时忽略整项，全来源自动识别。模型名不合规或缺失时归入 `unknown`，保留 token 并标记 coverage。如需严格白名单，设置 `model_name_policy` 为 `{"mode":"explicit"}`，细节见 [自动模型名称设计](automatic-model-names-design.md)。配置应保留于来源机器，不能入库。

### 自动来源

`pi-auto`、`opencode-auto`、`kimi-auto` 每轮查找各自的固定标准位置，展开后保持原 source ID。

`codex-auto` 和 `claude-auto` 是目录规则来源，每条规则最多配置一个。每轮采集按目录结构识别会话根目录，查找范围包括 HOME、相应覆盖变量和 XDG 基础目录，以及来源 `paths` 中的额外根目录，然后把来源展开为每个根目录一个 `codex-jsonl` / `claude-jsonl` 来源：

```json
{"id": "codex", "adapter": "codex-auto", "paths": ["/srv/agents/*/data"]}
```

- `paths` 可为空。每项须为绝对路径，可在单个路径段内用 `*`、`?` 通配（不支持 `**`、`~` 或变量）。每项展开后须至少找到一个会话根目录，否则返回 `source_missing`。
- 规则来源若一个根目录都没找到，保留为声明的 ID，`files=0`、状态 `empty`，不展开、也不使整次采集失败。目录出现后，下次采集改为展开后的来源。
- 展开后的 source ID 为 `<配置 id>.<8 位十六进制>`。后缀取根目录相对 HOME 的路径（HOME 外取绝对路径）做 SHA-256 后的前 8 位。同一布局在各主机和多次运行间 ID 相同，快照不含路径。配置 ID 须留出 9 个字符，展开后不超过 64 位。
- 其他来源已列出的相同根目录归该来源，不重复读取。嵌套重叠仍返回 `overlapping_paths`。
- `model_name_policy.sources` 中的配置 ID 覆盖其展开出的全部来源。
- 0.2.7 起可选 `model_fallbacks`：按来源 ID 和统计日为缺少模型名的记录指定模型，规则来源的配置 ID 覆盖其展开出的全部来源，见 [使用说明](minimal-usage.md#模型与来源配置)。

旧版采集器会以 `unsupported_adapter` 拒绝这两个 adapter。0.2.1 的 `codex-magpie-auto` 已移除，用 `codex-auto` 代替。

指纹是结构化配置的 SHA-256，包含主机、来源路径和顺序、别名及命名策略。自动发现时，快照配置指纹仍匹配不访问来源的 `config-id`。缓存指纹基于展开后的配置，路径集、策略或解析器修订变化会使缓存失效。Fleet 顶层指纹针对独立的多机配置，不能与嵌套单机指纹比较。

## 成功快照

- `schema_version=1`、`collector_version`、`parser_version`、`host_id`、`configuration_fingerprint`。
- `generated_at` 为 RFC3339 UTC，`timezone=Asia/Singapore`。
- `complete=true` 表示所有已配置来源读取成功；`coverage_complete` 表示当前解析范围内无已知缺口，不保证日志保留完整或历史从未删除。
- `sources[]`：source_id、status (`ok`/`empty`/`partial`/`unmetered`)、files、cache_hits、bytes_read、coverage。
- `rows[]` 包含 `source_id`、`agent`、`model`、`day`、`time_basis`、`tokens` 和 `messages`。支持的 agent 为 `codex`、`claude`、`workbuddy`、`dsh`、`agy`、`hermes`、`openclaw`、`opencode`、`pi`、`kimi`、`qwen`、`grok`、`gemini`、`copilot`、`cursor` 和 `antigravity`。
- `day` 为新加坡日期或 null。事件用 `event_timestamp`，同日区间用 `aggregate_interval`，跨日或开放区间用 `unallocated_interval`，缺少可用时间用 `unallocated`。
- 可选维度包括 `hour`、`execution_role`、`usage_kind`、`interval`、`backend` 和 `provider`。同一模型同一天可有多行。快照可含 `recent_activity` 和 `sqlite_version`。
- `tokens` 和 `totals` 均为五个互斥非负 u64 整数：input、cache_read、cache_write、output、reasoning。求和溢出失败，不饱和截断。JavaScript 消费者须使用可保留 u64 精度的 JSON 解析方式。
- `cost=null`，未估算费用。

`coverage` 记录计数，不含原始值。以下为常用字段，完整定义见 [Coverage](../src/protocol.rs)。

| 诊断 | 解释 |
|---|---|
| `usage_records`、`mirrored_usage_records` | 观察到的用量记录及镜像，不能直接当作调用数 |
| `counter_restarts`、`counter_resets` | 前者表示已确认的重启，本身不造成缺口。后者保留覆盖缺口 |
| `failed_call_records`、`unclassified_usage_records` | 失败或中断的调用、无法确认计量的记录。费用和用量不能当成真实零 |
| `pending_files`、`unmetered_files` | 待补齐末行的文件、无法恢复计量的文件 |
| `missing_time_records`、`unallocated_tokens` | 缺少可靠时间的记录数与无法分配日期的已知 token 数 |
| `unknown_model_records` | 模型缺失或不符合命名策略，已确认的用量仍计入 |

unknown_total_carry 是各日志累计 total 与已知 input+output 差额的最高值之和，不是可信可计费分项。相同日志的复制可能使此诊断计数重复；不可与 totals 相加。

缺时间或流式消息跨日时 day=null；不以文件 mtime 补时间。日桶加未分摊严格等于 totals。total-only carry 不在此等式内。可安全忽略的未知字段记入 coverage，无法解释的用量结构可能使采集失败。unsupported_fields 可能包括供应商新增的非 token 元数据，不能直接解释为缺失 token 数。unknown_type_records 是未识别类型且不含用量类键的记录数（目前仅 WorkBuddy），只表示有未审核的记录类型，不代表缺失 token。

## 失败与原子性

单机采集失败或命令级错误返回 exit 1，stdout 输出如下结构，不含部分统计。若可归因，`source_id` 为受控来源标签。stderr 仅含固定错误码。stdout 写出失败返回 exit 2。

```json
{"schema_version":1,"complete":false,"error":"source_missing","source_id":"codex-main"}
```

来源不存在、损坏的完整记录、非法计数及无法解释的身份冲突均会失败。没有选中文件的目录标为 `empty`。来源状态 `ok` 仍可能存在未知模型等覆盖缺口，需要同时查看 `coverage_complete`、调用数和诊断。不能根据总量为零判断来源可用性。

Fleet 单机失败仍可返回 exit 0 的多机报告。中心验证完整快照和主机身份，并检查 Fleet 配置代次和尝试序号。它检查单机指纹的格式，不要求在 Fleet 配置中预填或匹配该指纹。失败保留最近成功结果，是否纳入总量取决于[主机状态](fleet.md#snapshot-and-failure-semantics)。

## p2b-21 DSH 适配器

新增 `dsh-jsonl`：读取显式配置的 DSH `sessions` 目录下 `session*.jsonl(.zstd)`，解析 v0–v4，输出 `agent=dsh`。`assistant/message` 与 `compaction/summary` 各自计一次调用；DSH 的 `inputTokens` 已是未缓存输入，`reasoningTokens` 是 `outputTokens` 的子集，拆分后输出五个互斥桶。v0–v3 旧 schema 缺失 cache/total 按可选（缺 cache 为 0）；v4 的 cache 缺失只有 `totalTokens` 能证明为零才按 0，否则记 `unclassified_usage_records`。稳定的消息/压缩 id 跨 fork/迁移/复制日志去重（v0 legacy message 的 id 与迁移一致）。v0/v1 顶层 `assistant/chunk` 不直接算；未被消息认领的 chunk 组记 `failed_call_records`。`assistant/attempt`、无 usage 的中断/缺失消息和未计量请求（标题、联网搜索）进入 `failed_call_records` 或 `unclassified_usage_records`，保留覆盖缺口。详见 [DSH adapter](dsh-adapter.md)。

## p2b-20 计量修订

快照结构保持 v1，旧解析缓存自动失效。Codex 重放采用响应自身的模型，明确模型冲突返回 `conflicting_response_replay`。agy 的 #21 显示名只接受显式别名。缺乏完成证据的耗时记录和缺乏计量证据的 OpenClaw 镜像计入 `unclassified_usage_records`，使 `coverage_complete=false`。

## 缓存与一致性边界

可选缓存使用临时文件 + 原子替换，Unix 权限由 tempfile 限制为当前用户。内容仅为计数、时间桶、受控模型及哈希身份/路径，不能共享到远端或入库。缓存属于私有、可信的本地状态，未设计对恶意篡改的认证。损坏缓存报错，调用者可移走后重建。

未变 JSONL 文件按 size/mtime/文件身份（Unix 含 ctime）命中，不重读日志。变更文件重新解析整个文件；不是字节级增量 tail。末行没有换行时整个末行延期，后续追加后重新读取。读取前后元数据变化会报 `source_changed_during_scan`，调用者重试；跨文件不是文件系统全局事务。同机多个入口共享配置或状态目录时由下述协作锁互斥。

缓存不会保留已删除文件的历史；成功重扫可能降低 totals。当前元数据失效策略针对普通本地文件系统，不承诺对保留所有元数据的外部内容篡改或网络文件系统强一致。活跃大文件尚未实现字节增量读取，历史 fork 支持有边界。

### 读取量与命中数

`cache_hits` 统计复用的文件数。`bytes_read` 的口径因来源而异，不能直接作为物理磁盘 IO。JSONL 统计重新解析的文件长度（压缩日志按压缩大小），agy 统计选中的 BLOB，OpenClaw 统计读取或解压后的事件载荷，Hermes 没有测量物理页读取量。零字节不表示零用量。

## 摘要与覆盖率

成功才原子发布快照；输出路径不能覆盖配置/缓存/来源，不能跟随输出 symlink。report 不采集来源，只验证并汇总保存的快照，仍需看 generated_at 判断时点。summary 使用 known_tokens / known_total_tokens，明确不是完整账单。

Codex raw counters 现在是 input-inclusive/cache-read/output-inclusive/reasoning/cache-write 五维，cache-write 是 input 子集，非缓存 input 同时扣除读写缓存。旧格式 fork 仅在 turn UUIDv7 毫秒部分严格晚于 child 创建部分时进入自己的用量；同毫秒、旧 ID、回退均不猜测。无法可靠归属的前缀仍列 coverage。

已识别无 usage 的早期 Codex transcript 增加 unmetered_files；不能估算成 token 或解释成真实零。Claude TTL 子计数超过父 creation 时增加 invalid_cache_ttl_records，并隔离消息的 cache-write，其他独立分项保留；不确定性跨流式版本与缓存传播。任一上述计数非零，coverage_complete=false；来源状态为 partial 或 unmetered。其他 IO、类型、JSON、身份与含混累计错误仍使整轮失败。

缓存 JSON 写入增加缓冲；文件集合/内容未变时不重写缓存。缓存与快照不是一个跨文件事务，单次失败可能留下可用新缓存但不会替换旧成功快照。SSH 启动的 CLI 同样使用来源机目录锁。锁无法防止不同版本交替使共享缓存失效，详见[运维指南](operations.md#shared-caches)。

详细操作见[使用指南](minimal-usage.md)，平台和实机验证范围见[验证记录](minimal-validation.md)。

## 本地协作锁

Fleet 从 0.2.0 起在来源端等待同一组锁，并可[复用 15 秒内的快照](fleet.md#concurrent-coordinators)。复用时保留原始 generated_at，附带来源端测得的 reuse_age_ms。

直接运行 collect 自动持有配置、缓存和输出目录的 .agent-usage.lock，直到快照发布完成。使用非阻塞系统锁：冲突返回 collection_busy、complete=false、exit 1，不修改缓存/快照；report 继续只读。不同目录互不影响，同目录中不同文件也会互斥。锁标记为空且持续保留，进程退出由系统释放锁，不使用超时/PID 猜测回收。

获锁后与发布前的配置语义复核失败返回 configuration_changed。它不构成针对非协作编辑器的原子版本栅栏；修改配置应避开采集过程。库调用者需显式持有 locking::CollectionLocks 并覆盖 publish 调用。

## agy SQLite 来源

adapter=agy-sqlite 支持显式数据库文件或目录下直接的 .db/.sqlite 文件，不递归扫描备份。agy 和 Hermes 仅在无 -wal、-shm、-journal 伴随文件且文件标识、元数据和前 100 字节摘要匹配时使用静止库缓存。存在伴随文件时重新执行只读事务，读取已提交 WAL。OpenClaw SQLite 每次重新查询。信封/summary 的 sqlite_version 记录实际链接版本。

agy 相关诊断包括 missing_identity_records、ambiguous_time_records、unclassified_usage_records。前两项分别表示没有稳定 response 身份和时间关联冲突；最后一项表示不能把该行认作已完成调用。它们使 coverage_complete=false；unclassified 记录不加入已知总量。来源 agy 的数字映射和边界见 [adapter 文档](agy-adapter.md)。

## Hermes 区间与 OpenClaw 后端

- [Hermes](hermes-adapter.md) 的 `usage_kind` 可为 `main`、`auxiliary` 或 `residual`。`interval.start` 和 `interval.end` 为 RFC3339 时间或 null。两端同日才能按日分配。跨日或仅有一端时保留区间，两端均缺失时使用 `unallocated`。诊断包括辅助调用、残差、负残差及孤立记录。
- [OpenClaw](openclaw-adapter.md) 的专属 Codex 日志输出 `agent=openclaw` 和 `backend=codex`。SQLite 中已确认的其他调用保留传输 API 作为 `backend`，可选的 `provider` 为哈希标签。两个字段都参与分组和重放检查。`runtime_usage_records` 仅供诊断，`missing_backend_threads` 记录缺少后端证据的线程数。

## 调用数与分析维度

- `rows[].messages` 包含 `known`（u64）和 `complete`（布尔值），表示去重后可确认的响应或 API 调用数。旧快照缺失此字段时视为未知。合并时已知值相加，完整性取逻辑与。`report` 输出合并计数。按来源的规则见[数据契约](data-contract.md)。
- `hour` 为新加坡时间 0–23，仅允许出现在有日期的 `event_timestamp` 行。`execution_role` 为 `main` 或 `subagent`。缺失时均为未知。日统计需要合并相同日期下不同小时和角色的行。
- Claude 的 provisional 和 terminal 阶段保留在解析缓存中，便于跨文件合并。无法确认终态的输入保留为 `unclassified_usage_records`，不计入已知总量。详见[流式更新规则](data-contract.md#observed-streaming-refinements-p2b-4)。
- 采集器始终输出 `cost=null`。UI 的[参考价估算](automatic-pricing-design.md)不写回原始快照。

## 近期活动

完整快照中的 `recent_activity` 包含 `as_of`（Unix 秒）、`window_seconds`（600）、`coverage_complete`、`unlocated_records`、`future_records`、`unsupported_sources` 和 `buckets`。旧快照缺失该对象表示不支持近期速率。

每个桶包含 `timestamp`、`agent`、标量 `tokens` 和 `messages`。桶在 `(as_of - 600, as_of]` 内按时间和 Agent 唯一，token 合计不能超过历史总量。近期活动和历史覆盖有各自的完整性标记。详见[近期活动](recent-activity.md)。

## 多机报告

`fleet_snapshot` 的 `hosts[]` 包含主机状态、是否参与汇总、时间、错误和可选的完整单机快照。可归因的失败使用 `failed_source_id`。没有可纳入的快照时 `totals=null`。报告版本仍为 1，中心存储为 schema 3，详见[状态语义](fleet.md#snapshot-and-failure-semantics)和[存储兼容性](operations.md#store-compatibility)。
