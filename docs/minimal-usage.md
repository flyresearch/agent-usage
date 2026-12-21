# 本地配置与使用

本页介绍实验版 CLI 的单机采集。多机调度和最近成功快照的保存方式见 [Fleet 指南](fleet.md)。每个使用者都需要建立自己的配置；仓库不包含来源日志、可直接使用的实机配置或预生成快照。

## 构建与配置

    cargo build --release --locked

在仓外建立配置目录和状态目录（Unix 建议目录权限 0700、配置文件权限 0600）。使用 convenience script 时，默认位置为：

| 文件 | 默认位置 |
|---|---|
| 配置 | $HOME/.config/agent-usage/config.json |
| 缓存 | $HOME/.local/share/agent-usage/cache.json |
| 快照 | $HOME/.local/share/agent-usage/snapshot.json |

支持 XDG_CONFIG_HOME/XDG_DATA_HOME，也可通过 AGENT_USAGE_CONFIG、AGENT_USAGE_STATE_DIR 指定位置。目录须已存在，且配置、缓存、快照所在目录需要允许创建锁标记文件。

运行 `./target/release/agent-usage discover` 可以只读检查本机标准位置，以及按目录规则识别的 Codex、Claude Code 会话目录（列出的 ID 与 `codex-auto` / `claude-auto` 展开的一致）。用 `--home PRIVATE_ABSOLUTE_HOME` 指定检查目录时不会合并环境变量中的候选目录。输出含本机路径，请留在本机。审核后将需要的来源写入私有配置，`collect` 只读取配置中列出的来源及其选用的自动来源。

| 适配器 | `paths` 中每一项的类型 |
|---|---|
| `codex-jsonl`、`openclaw-codex-jsonl` | 递归读取目录中的 `.jsonl` 和 `.jsonl.zst`，两者须使用独立目录 |
| `claude-jsonl`、[`workbuddy-jsonl`](workbuddy-adapter.md) | 递归读取目录中的 `.jsonl` |
| `pi-auto` / `opencode-auto` / `kimi-auto` | 每轮查找标准位置，`paths` 可为空或补充绝对路径 |
| `codex-auto` / `claude-auto` | 每轮按目录规则查找会话根目录，`paths` 可为空或补充额外根目录（支持单段通配） |
| `opencode-sqlite` / `opencode-json` | OpenCode 的 opencode.db、opencode-next.db 文件 / storage/message 目录 |
| `pi-jsonl` | Pi agent/sessions 目录 |
| `kimi-jsonl` | Kimi CLI 或 Kimi Code 的 sessions 目录，仅 wire.jsonl |
| `qwen-jsonl` | Qwen projects 目录，仅 chats/*.jsonl |
| `grok-jsonl` | Grok sessions 目录，仅 updates.jsonl |
| `gemini-chats` | Gemini tmp 目录，仅 chats 下 JSON 和 JSONL |
| `copilot-otel` | 显式配置 Copilot OTel 文件导出的专用目录，含轮转的 *.jsonl |
| `cursor-export` | 每个来源只放一份 dashboard CSV 或含 usageEventsDisplay 的 JSON，账期不可重叠 |
| `antigravity-jsonl` | IDE 已导出的 session_meta / usage JSONL 目录，与 agy 的数据库分开 |
| [`dsh-jsonl`](dsh-adapter.md) | 递归读取目录中的 DSH `session*.jsonl` 与 `session*.jsonl.zstd`（通常配置 `$DSH_HOME/sessions`） |
| [`agy-sqlite`](agy-adapter.md) | 数据库文件，或只检查直接子文件的目录（`.db`、`.sqlite`） |
| [`hermes-sqlite`](hermes-adapter.md)、[`openclaw-sqlite`](openclaw-adapter.md) | 数据库文件，逐个列出 |

Copilot 和 Cursor 的导出目录需手动选择，不自动启用遥测或同步。仅导入可信的本地文件，避免重复配置同一账号或同时导入镜像数据。配置新来源前先同步升级汇总端和 UI，旧版会拒绝未知 agent。

将示例占位符换成已授权的绝对路径。配置文件内不会展开 `~` 或环境变量。

```json
{
  "schema_version": 1,
  "host_id": "example-host",
  "sources": [
    {"id": "codex-main", "adapter": "codex-jsonl", "paths": ["REPLACE_WITH_PRIVATE_CODEX_DIRECTORY"]},
    {"id": "claude-main", "adapter": "claude-jsonl", "paths": ["REPLACE_WITH_PRIVATE_CLAUDE_DIRECTORY"]}
  ],
  "model_aliases": {"example-provider-model": "example-model"}
}
```

### 自动发现固定位置的来源

Pi 和 OpenCode 从 r24 起支持自动发现，Kimi 从 r26 起支持，Qwen Code、Grok Build、Gemini CLI、DSH、WorkBuddy、agy 和 Hermes 从 Collector 0.2.6 起支持。每次 `collect` 都在来源机器上重新查找，不执行 harness 或改写配置。

```json
[
  {"id":"pi","adapter":"pi-auto","paths":[]},
  {"id":"opencode","adapter":"opencode-auto","paths":[]},
  {"id":"kimi","adapter":"kimi-auto","paths":[]}
]
```

后七类按下表查找（与 `discover` 的位置相同）。找到后按对应的手动 adapter 读取，规则与手动来源完全相同：

| adapter | 查找位置 | 按此读取 |
|---|---|---|
| `qwen-auto` | `~/.qwen/projects` | `qwen-jsonl` |
| `grok-auto` | `~/.grok/sessions` | `grok-jsonl` |
| `gemini-auto` | `~/.gemini/tmp` | `gemini-chats` |
| `dsh-auto` | `~/.dsh/sessions`、`DSH_HOME/sessions` | `dsh-jsonl` |
| `workbuddy-auto` | `~/.workbuddy/projects`、`~/.codebuddy/projects` | `workbuddy-jsonl` |
| `agy-auto` | `~/.gemini/antigravity-cli/conversations` | `agy-sqlite` |
| `hermes-auto` | `~/.hermes/state.db` | `hermes-sqlite` |

OpenClaw 不提供自动来源：主库与专属 Codex HOME 须成对配置，后者位置因安装而异，误配会与 Codex 重复计量。Copilot OTel、Cursor 导出和 Antigravity IDE 缓存是导出文件，位置由导出者决定，也须手动配置。

- Pi 查找 `~/.pi/agent/sessions`、`~/.pi/free-agent/sessions`、Pi Free 模型散列目录下的 sessions，以及 `PI_CODING_AGENT_DIR` 下的 sessions 和 `PI_CODING_AGENT_SESSION_DIR`。额外的 `--session-dir` 目录可补入 `paths`。
- OpenCode 查找默认和 `XDG_DATA_HOME` 下的 opencode 目录，读取旧版 `storage/message`、`opencode.db`、`opencode-next.db` 及已知渠道数据库。支持 `OPENCODE_DB` 绝对路径或相对数据目录的文件名。额外路径可填数据库文件或旧消息目录。
- Kimi 查找 `~/.kimi/sessions`、`~/.kimi-code/sessions`、`KIMI_SHARE_DIR` 和 `KIMI_CODE_HOME` 下的 sessions。只读递归匹配 `wire.jsonl`，包含子代理。优先用同一来源覆盖所有根目录，避免跨来源重复计量。迁移后请保留旧 wire，历史聊天导入可能不含原始用量。
- 只使用采集进程可见的环境变量。这些来源只检查固定位置，不遍历 HOME、归档或备份。一个位置都没找到时（这台机器还没用过该工具），来源仍以配置的 ID 出现在快照中，`files=0`、状态 `empty`，不算覆盖缺口，因此可以在所有机器上预先启用。位置存在但没有日志时，与对应手动来源相同：Pi、OpenCode、Kimi、Qwen、Grok 和 Gemini 记为覆盖缺口（`coverage_complete=false`），因为空位置既不能证明有用量，也不能证明真为零。手填在 `paths` 中的路径不存在时仍返回 `source_missing`。自动发现与同一来源中手填的相同路径只读一次，不要再配置指向它们的手动来源。若某个目录必须持续存在，可将其显式加入 `paths`。

### 按目录规则自动发现 Codex 和 Claude Code

Collector 0.2.2 起支持。不按应用名写死路径：每次 `collect` 按会话目录的结构规则查找，凡符合规则的目录都会被发现，例如 `~/.codex/sessions`、其他工具用独立 `CODEX_HOME` 保存的会话（如 `~/.local/share/<工具>/codex/sessions`），以及额外根目录下的同类目录。

```json
[
  {"id":"codex","adapter":"codex-auto","paths":[]},
  {"id":"claude","adapter":"claude-auto","paths":["/srv/agents/*/data"]}
]
```

| 规则 | 识别条件 | 计量 |
|---|---|---|
| `codex-auto` | 名为 `sessions` 的目录，内有 `YYYY/MM/DD/rollout-*.jsonl[.zst]`，或直接含 `rollout-*` 文件。`.openclaw/codex/sessions` 除外 | `codex-jsonl` |
| `claude-auto` | 父目录名为 `.claude`、`claude` 或 `.claude-*` / `claude_*` 的 `projects` 目录，其子目录含 `*.jsonl` | `claude-jsonl` |

- **查找范围**：HOME。另外查找 `CODEX_HOME/sessions`、`CLAUDE_CONFIG_DIR/projects`（这两处不要求目录名）、`XDG_DATA_HOME` 和 `XDG_CONFIG_HOME`，以及 `paths` 中的额外根目录。`paths` 每项须为绝对路径，可在单个路径段内用 `*`、`?` 通配。每项须至少找到一个会话目录，否则返回 `source_missing`。
- **范围限制**：会话目录最多在查找根目录下 6 层（已知最深为 `.local/share/<工具>/<CODEX_HOME>/sessions`，5 层）。不跟随符号链接，不跨文件系统，找到会话目录后不再深入。跳过的目录如下，需要时把目录显式加入 `paths` 或改用手动来源：
  - 版本库、依赖和构建目录：`.git`、`node_modules`、`target`。
  - 缓存和工具链。
  - 回收站，以及名称含 backup / archive 的目录和虚拟机目录。
  - 凭据目录：`.ssh`、`.gnupg`、`.aws` 等。
  - 根目录以下名为 `home` / `Users` 的目录。这类目录通常是其他机器的镜像 HOME、容器根目录或沙箱 HOME。
  - HOME 下的 `Library`、`Documents`、`Desktop`、`Downloads` 等系统或隐私目录。读取这些目录可能触发 macOS 隐私授权。
- **只读**：只列出目录项，不打开会话正文或凭据，也不改写配置。候选会话目录或配置的根目录不可读时返回 `source_unreadable`，与会话无关的不可读目录直接跳过。
- **来源 ID**：每个会话根目录展开为一个来源，ID 为 `<配置 id>.<8 位十六进制>`，后缀是该目录相对 HOME 路径的摘要。原生 Codex 与包装工具的会话因此可以区分，各机同一布局的 ID 相同，快照中不出现路径。运行 `discover` 可在本机查看 ID 与路径的对应关系。
- **与手动来源共存**：其他来源已配置的相同目录仍归该来源，保留原 ID，不重复计量。只要来源以手动方式写入，就能固定显示名称，规则来源只补充新增目录。手动来源包含（或位于）规则发现的目录时返回 `overlapping_paths`。每条规则最多配置一个规则来源。
- **缺失与删除**：规则来源一个目录都没找到时（例如新机器还没用过该工具），以配置的 ID 显示为 `empty`、`files=0`，不使整次采集失败，与目录存在但没有会话的手动来源相同；可以先在新机器上配置，等工具用过后自动生效。`paths` 中的额外根目录找不到时仍返回 `source_missing`。某个目录被删除后，下一次成功快照不再包含该来源，与删除日志文件相同。需要持续存在的目录请写成手动来源。
- **迁移**：0.2.1 的 `codex-magpie-auto` 已移除，改用 `codex-auto`。手动配置的 `codex-jsonl` / `claude-jsonl` 可以保留，再加上规则来源。旧版采集器会以 `unsupported_adapter` 拒绝新 adapter，须先升级采集器再修改配置。

### 模型与来源配置

仅启用需要的来源；可以只保留一个 source。路径可以多个，但禁止重复、重叠或重复物理文件。不要将完整 HOME、归档、备份或登录凭据目录当作来源。

model_aliases 的键是本地来源中的模型名，值是允许导出的标签。值限 1–64 位 ASCII 字母数字及 ._-，应选不含私人信息的标签。`model_aliases` 始终优先；默认（未配置 `model_name_policy`）时，有效的原始模型 ID 可原样导出，包括命名空间和版本标签。模型缺失或不符合规则时使用 `unknown`。修改配置会使缓存失效。

r30 起，别名值 `unknown` 表示主动隐藏模型。直接命中及剥离前缀后命中该别名的记录都计入 `unknown_model_records`，即使当天配置了 `model_fallbacks` 也保留为 `unknown`。

如需显式控制，可配置 `model_name_policy`：`mode` 支持 `passthrough`（`sources` 为空表示全部来源直出，或映射各 `source_id` 到 `[]`）或 `explicit`（仅允许 `model_aliases`）。r25 起旧 `pattern` 配置自动失效，无需逐个添加模型或来源。细节见 [自动模型名称设计](automatic-model-names-design.md)。

若网关给模型加了一层固定命名空间，先将所有读取该配置的采集器升级至 r29 或以上，确认配置编辑器能保留新字段。以下是可合入本机配置的 Magpie 示例，已有 `passthrough.sources` 时保留原授权范围。

```json
{
  "model_name_policy": {
    "mode": "passthrough",
    "strip_prefixes": ["codex/", "deepseek/", "openrouter-free/"]
  }
}
```

每个前缀作用于所有允许透传的来源。仅在同名前缀的所有模型都应合并时列入。先保留已有 `model_aliases`，核对重新采集后的报告，再删除与剥离结果相同的逐型号映射，保留例外及脱敏映射。带命名空间的结果如 `cohere/north-mini-code:free` 由剥离规则产生，不能写入别名值。使用 `explicit` 的主机继续逐个授权别名。

日志里没有模型名的记录（如旧版 Kimi CLI 的 `StatusUpdate`）可以用 `model_fallbacks` 按日期指定模型，键为来源 ID（规则来源写配置 ID，覆盖其展开出的全部来源）：

```json
"model_fallbacks": {"kimi-auto": [
  {"until": "2026-04-13", "model": "example-model-a"},
  {"from": "2026-04-13", "model": "example-model-b"}
]}
```

`from` 含当天、`until` 不含当天，日期按快照的统计日（UTC+8），省略表示不设边界；各段须按时间顺序排列且不重叠，模型名的规则与别名值相同。它只补缺失或不合规的模型名，不覆盖日志里记录的模型；没有日期的记录仍为 `unknown`。被补上的记录不再计入 `unknown_model_records`，所以只在有依据时使用，并在运维记录里写明依据。需要 0.2.7 及以上的采集器。

这些值也直接用于 UI 模型名称。日常使用应为已核对的模型配置可读名称；不要把验证阶段的 `model-哈希` 匿名标签当作最终显示名称。快照中的模型 ID 与定价目录精确匹配，未定价的模型仍保留名称。修改来源或模型策略后重新采集即可。Fleet 的 host 对象不接受 `configuration_fingerprint`。单机快照保留生成它的配置指纹。agy 的 #21 显示名始终需要显式别名。

## 使用

    ./scripts/usage.sh refresh
    ./scripts/usage.sh report

refresh 读取配置并采集，成功后原子替换快照；report 仅汇总已保存快照，不扫描来源。刷新失败后 report 仍可能显示旧结果，请检查 generated_at 和刷新退出码。与进行中的采集共享配置或状态目录时，另一次 refresh 会立即返回 collection_busy，等当前采集结束后重试即可；report 无需等待。

也可直接指定所有文件：

    ./target/release/agent-usage --help
    ./target/release/agent-usage collect --config PRIVATE_CONFIG --cache PRIVATE_CACHE --output PRIVATE_SNAPSHOT --summary
    ./target/release/agent-usage report --snapshot PRIVATE_SNAPSHOT

省略 --summary 输出完整快照；省略 --output 不保存；省略 --cache 全量重读。stdout 始终为 JSON，错误诊断到 stderr，失败非零退出。输出不能覆盖配置、缓存或来源，也不跟随输出 symlink。Unix 新建的缓存/快照权限为 0600。

## 解释结果

complete=true 表示本轮来源读取/解析成功。coverage_complete=false 表示已知缺口。known_total_tokens / known_tokens 是按当前规则可恢复、可归属的分项，不是完整账单。

- unmetered_files：已识别早期格式没有 usage；不能当成从未使用。
- unclassified_fork_prefix_records：缺少可靠归属的 legacy fork 前缀未计入子线程可信用量。
- invalid_cache_ttl_records：Claude TTL 子计数超过 creation 父计数，该消息的 cache-write 被隔离为未知，其他独立分项保留。
- unknown_model_records、unsupported_fields 等保留模型/字段覆盖限制；字段个数不是未知 token 的数量。

负数、非整数、损坏 JSONL、缺失来源、身份冲突和含混累计切换仍失败，不发布部分快照。日桶加未分摊等于已知总量。费用当前为 null。

## 限制

已验证的平台与范围见[验证记录](minimal-validation.md)。变更的 JSONL 文件整份重读，删除来源日志可能降低下一次成功快照的总量。agy 和 Hermes 只在符合[静止库条件](protocol-v1.md#agy-sqlite-来源)时复用缓存。OpenClaw SQLite 每轮查询。缓存和快照分别原子替换，未提供永久账本。

共享同一份缓存的入口应使用相同解析器版本和配置指纹。升级后若每次都像首次扫描一样慢，请按[多中心检查步骤](operations.md#shared-caches)排查。

## 并发与配置变更

CLI 在配置、缓存和快照目录中使用固定的空文件 .agent-usage.lock 持有操作系统排他锁，范围为目录：同目录中的不同配置或状态文件也会互斥。不同目录且不共享状态的采集可独立运行。该文件仅是稳定的锁载体，不保存 PID、路径或配置内容；Unix 新建权限为 0600。

进程正常退出或被终止后，操作系统自动释放锁；标记文件仍保留。采集期间不要删除标记文件或移动这些目录，否则可能破坏锁身份。锁是本地、协作式保护，不是远端分布式锁；旧版本 CLI 和直接调用 library 的程序不会自动参与。

CLI 获锁后和发布前会重新读取配置，语义变化、删除或损坏返回 configuration_changed，保留旧快照；仅空白/键顺序变化不会失败。这是边界复核，不是配置编辑器与快照之间的原子事务，仍应避免在采集过程中修改配置。发生晚期配置变化时，可重建的缓存可能已更新，但不会发布旧配置的快照。

配置/状态目录不能放在来源日志目录内；锁文件不能是 symlink、目录或含内容的现有文件。collection_busy、lock_open_failed 等错误不会泄露实际路径或秘密。
