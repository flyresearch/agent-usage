# 统计契约与适配注意事项

这是实现约束。当前单机可执行结构见 [src/protocol.rs](../src/protocol.rs)；字段、错误和缓存语义见 [协议 v1](protocol-v1.md)，测试调用实际 parser 和 CLI。

## 规范化口径

使用互斥 token bucket：非缓存 input、cache_read、cache_write、非 reasoning output、reasoning。只有来源明确提供 reasoning 子集时才拆分；未提供时保留在 output，不能猜测。父 bucket 的细分不能再次计入总数。负数、非整数、子集超过父计数必须诊断。

- **Codex**：input 包含 cache_read 与 cache_write，output 包含 reasoning；新格式 token_usage_record 按 response 身份计入实际 usage，token_count 仅作镜像/上下文估算检查；旧格式按累计差分与重放规则处理，不能累加每个快照。计数回退需显式策略。total-only carry 单列未分类诊断，不补到可计费分项。p2b-18 起：回退后新 total 恰等于本次 last 且从未出现过的，视为计数器在该调用处重启（按 last 精确计费，记 `counter_restarts`，不算缺口），其余回退仍记 `counter_resets`；五个分项显式为 0 而 `total_tokens>0` 的快照是上下文估算（如导入的外部历史），记 `context_estimate_records`，之后 total 与分项之差恰等于该估算时不计 carry。
- **Codex 重放（p2b-20）**：同一响应的显式模型优先于上下文推断，跨文件及缓存命中遵循相同规则。显式模型冲突失败，缺失时可由另一份重放补齐。
- **Claude Code**：input、cache read、cache creation 独立；cache TTL 是 creation 子集。p2a-5 对已识别的 TTL>creation 矛盾隔离该消息的 cache-write、保留其他独立分项，并标 invalid_cache_ttl_records；输出为已知用量，不把有争议的分项声称为真实零。同一 message/request 流式更新不能反复累加；P1 的字段 max 参考例不等于已确定所有异常更新策略。p2b-18 起 `output_tokens_details.thinking_tokens`（output 的显式子集）拆入 reasoning；`iterations` 仅在各项合计等于顶层四个分项时视为冗余明细；`speed=standard`、`inference_geo=global/not_available/空`（官方仅 `us` 加价 1.1 倍；p2b-19 补入 not_available）、`fallback_credit=null` 视为不影响计费的元数据，其他取值计入 unsupported_fields。若同一消息各阶段仅 reasoning 拆分不同，按未拆分的 output 比较。
- **agy**：gen_metadata 的 chatModel #1 → usage #4；input=#1+#2、cache_read=#5、output=#9、reasoning=#10，#3 是输出总量。时间从 native timestamp 或 steps 关联取得；不能用文件 mtime。缺少响应和模型 ID 时，仅当输出（含推理）或 #2 大于零时才计入，耗时字段本身不证明完成。显示名 #21 仅可通过显式别名映射。protobuf 映射为逆向观察，应对未知 schema 提示。
- **Hermes**：以 model usage 表为主体，含辅助调用；sessions 仅补主调用未覆盖残差，负残差须诊断。output 包含 reasoning，input 不含 cache。跨日聚合无法重建日分配时保留 interval 和 unallocated。
- **OpenClaw**：支持 SQLite 普通 JSON 和 Zstd。专属 Codex HOME 是 Codex harness 主来源；主库/runtime 对应调用仅核对。Codex 镜像需专属后端正用量，带 turn 身份时需该轮已计量，空线程或仅有上下文不能证明重复。明确的非 Codex 来源独立计入；无法确认的历史来源单列 unclassified。归属依赖可靠 linkage/明确配置，不凭模型名或当前窗口标签判断历史。
- **WorkBuddy**：以 `providerData.usage` 为每次调用的主来源，input 包含缓存读取、output 包含 reasoning；按 `messageId` 去重，不按多调用共享的 trace/轮次去重。按调用计量的记录须至少提供一个有效的缓存写字段，缺失或非零均返回 `unsupported_cache_write`。详见 [WorkBuddy adapter](workbuddy-adapter.md)。
- **DSH**：解析 v0–v4 的 `assistant/message` 与 `compaction/summary` 已记录 usage。`inputTokens` 已是未缓存输入，缓存读/写单列；`reasoningTokens` 是 `outputTokens` 的子集，先扣除再拆桶。v0–v3 旧 schema 缺失 cache/total 按可选（缺 cache 为 0）；v4 的 cache 缺失只有 `totalTokens` 能证明为零时才按 0，否则记 `unclassified_usage_records`。按稳定消息/压缩身份跨 fork/迁移/复制日志去重，v0 无 wrapper 的消息用迁移也会生成的 `legacy-message:<session>:<seq>`。v0/v1 顶层 `assistant/chunk` 不直接计数：被消息 `sourceEventSeqs`（缺失时同 turn/step）认领的为同一次完成调用，剩余 chunk 组记 `failed_call_records`。`assistant/attempt`、缺少 usage 的中断/成功消息、无 usage 的标题/联网搜索模型请求记入 `failed_call_records` 或 `unclassified_usage_records`，不当作零。详见 [DSH adapter](dsh-adapter.md)。

## 快照与完整性

信封包含 schema/collector/parser 版本、host_id、配置指纹、生成时间、时区和 complete。按来源、模型、日期、时间依据、小时、角色、用量类型、后端和 provider 标签分组；统一 Asia/Singapore，缺失或无法精确分配的日期使用未分摊桶并给 time_basis。

coverage 区分可信 token、无法分配日期、未知总量基数、来源未分类和不支持字段。complete 表示启用来源读取成功，不等于历史覆盖完整；UI 必须保留这一区别。

只输出允许的数字和受控标签，快照和诊断不输出原始 session/thread ID、用户路径、正文、工具参数或邮箱。目录规则来源的 ID 只含配置前缀和路径摘要，不含路径本身。SSH 主机与路径配置留在本地私有文件，示例使用虚构值。

中心只接受当前 Fleet 代次和尝试序号下通过校验、host_id 匹配的完整快照，按主机原子替换 last-good 后跨机求和。主机单独修改来源配置不会改变 Fleet 代次。失败保留旧快照；未采集机器不是零。首次失败、过期结果和配置变更必须有明确状态。

## 证据范围

实际 Rust parser、collector 和 CLI 使用人工 fixture 验证。参考算术与有限的来源对拍无法证明全部历史格式或计费完整。当前平台与实机检查见[验证记录](minimal-validation.md)。

## Observed streaming refinements (p2b-4)

- Codex: an exact `total == last` reset is accepted at a previously unseen explicit task ID only when the matching turn context differs from the preceding usage turn. Replayed/mismatched task IDs do not authorize small regressions. Resets remain diagnosed.
- Claude: an initial zero-output message without cache fields can precede a terminal message that partitions the same combined input into input/cache-read/cache-write. Only matching message identity, explicit terminal/cache fields and exact input conservation authorize replacement in either arrival order. Unknown or contradictory updates still fail; unresolved provisional input is unclassified rather than presented as noncached input.
- A regular JSONL symlink whose canonical target is already inside the same configured root is an excluded duplicate alias. Directory, dangling, out-of-scope and other-format links remain rejected. The exclusion has an explicit `deduplicated_symlink_files` count.

## 已计量响应/API 调用计数（p2b-5）

每行新增 `messages: {known, complete}`。这是已识别用量对应的助手响应/API 调用数，不是用户消息数、工具消息数、日志行数或对话轮数。去重、镜像剔除和流式归并先于计数汇总；计数相加检查溢出。

- 新版 Codex 按 response 身份计一次；旧累计 token_count 无可靠响应数，保留未知。
- Claude 按已归并的 message/request 身份计一次，未完成的 provisional 用量不计。
- agy 有 response 身份时计一次；无身份 generation 保留未知。
- Hermes 优先读取可选 `session_model_usage.api_call_count`，缺字段/null 时未知，非法负数失败。会话残差仍未知，不把聚合行数当调用数。
- WorkBuddy 按已去重的 `providerData.messageId` 计量，聚合片段、失败标记和元数据不增加已知调用数。
- DSH 按消息/压缩身份去重后，每个 `assistant/message` 和 `compaction/summary` 计一次已识别调用；`assistant/attempt` 与未计量请求不产生已知调用数。
- OpenClaw 已认可的非 Codex assistant 用量事件按原去重身份计一次；runtime/mirror 不计，专属 Codex 来源遵循 Codex 规则。

同一汇总行可同时包含已知计数与未知部分：known 相加，complete 为各部分的逻辑与。旧快照缺字段时等价于 `{known:0, complete:false}`，不是已验证的真实零。计数覆盖仅限已识别用量，不声明全部历史对话完整。

## 小时与执行角色维度（p2b-8）

快照行增加可选 `hour`（0–23，Asia/Singapore）与 `execution_role`
（`main` / `subagent`）。字段缺失表示未知，不默认为 00:00 或主代理。
`hour` 仅允许出现在有 day 的 `event_timestamp` 行；旧快照、Hermes 区间汇总
和存在时间冲突的流式记录保留未知小时。小时桶与未分摊小时的行合计仍等于总量。
累计差分按其用量事件时间归桶，不声称能还原区间内每次调用的准确时刻。

执行角色只读取明确元数据：Claude 的 `isSidechain` 标志，以及 Codex 的
session source（明确的 CLI/IDE/exec/appServer 或 subagent 来源）。不凭模型名、
工具参数或可自定义代理名称推断；其他来源暂不提供角色。仅导出上述受控标签，
不导出代理名称。流式记录对小时/角色有分歧时保持未知；重放不额外增加用量。
调用数仍是已计量响应数，不是对话轮数。

## 近期速率（p2b-9）

`recent_activity` 保留最近十分钟已去重的事件秒桶。tokens/min 表示已落盘
Token 的十分钟平均速率，包含输入、缓存和输出，不表示模型生成速度。
未知事件时间、区间汇总、不完整记录和旧版本缺字段均保持覆盖限制；不得用
每日总量或上下文窗口水位推算速率。详见 [近期活动协议](recent-activity.md)。

## p2b-22 引入的本地来源（p2b-23 口径）

- OpenCode 使用消息 ID 跨旧 JSON 和两代 SQLite 表去重。相同身份的不同计数拒绝采集。跨表迁移和跨会话 fork 可能更换行 ID。没有共同 ID 时，只有创建和完成毫秒时间、模型、provider 及五项用量都相同的非零记录才参与匹配。保留所有不同的内嵌 ID，以及同一代存储同一会话内的最大并存条数。这是启发式去重，缺少计时证据时仍可能重复，完全同值且无内嵌 ID 的独立调用也可能碰撞。input、output、reasoning 和 cache.read/write 独立。
- r24 起，Pi 将 reasoning 从 output 中拆出，cacheWrite1h 作为 cacheWrite 子集校验。子集超过父计数时保留父计数并标记覆盖缺口。r28 起 Codex response 记录同样处理 reasoning 超过 output 的情况（记 `unclassified_usage_records`），旧格式累计仍严格失败。Pi 使用 assistant message 的 usage，优先用响应 ID，其次用消息 ID 与原始时间。
- Kimi CLI 旧版使用 StatusUpdate.token_usage 和 message_id，缺少模型时保持 unknown。早期平铺的 Kimi Code 事件保留原有请求身份及镜像校验。
- r26 起，Kimi Code 嵌套事件以 usage.record 计量，按 agent、step.begin 的 UUID 和步骤内调用序号去重。只有同 UUID 的 step.end 与唯一调用的五个分项相符时才采用实际模型，用户显式别名优先。step.end、turn.ended 与父代理的 subagent.completed 均不另加量。子代理汇总按身份和用量摘要核对子文件，缺失或不符时报告缺口。
- wire 1.5 的 session 和 prediction 记录按辅助请求计量。压缩只记录别名时保留别名。被取消且未记录用量的压缩保留失败诊断。对未知协议的非 turn 用量不推测。
- Qwen 和 Gemini 在 total 可用时核对缓存是否已含在输入中。没有 total 时 Qwen 按 prompt 已含缓存，Gemini 有缓存时保留缺口。tool 归入输入，thoughts 独立。Gemini JSONL 同一文件的同 ID 更新保留末次，拒绝总数回退。
- Grok 只计 turn_completed.usage。以 sessionId 内的 prompt_id 优先，eventId 作为后备，并通过同时出现两者的记录关联重放。模型归属或分项冲突拒绝刷新。modelUsage 必须与父计数核平，modelCalls 完整时核对总和。单模型可继承父级次数，多模型缺少明细时保留未知，不分摊父级次数。根据 totalTokens 判断 reasoning 是否已包含在 output 中。上下文计数不替代用量。
- Copilot 只计已完成的 OTel chat span，包括带显式 span 类型的 CLI 记录和 VS Code copilot-chat 导出的无类型 client span，按 traceId/spanId 去重，忽略日志和 invoke_agent 汇总。缓存从输入、推理从输出扣除。仅有汇总或日志的文件视为未计量。
- Cursor 读取单份 JSON 或 CSV。两列输入分别代表缓存写和普通输入，CSV 必须与 Total Tokens 一致。保留同值行，不推测请求数。JSON 的 partial 会降低覆盖。导出自带费用不替代本地估算。
- Antigravity IDE 只读取已有的 usage 导出，按 responseId 去重，模型可由相同 sessionId 的 session_meta 补充。不读取桌面凭据，不尝试跨 IDE 和 CLI 猜测重复。
