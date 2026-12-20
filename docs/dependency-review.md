# 解析依赖与来源审查

审查基线：[`Nanako0129/tokscale-core`](https://github.com/Nanako0129/tokscale-core/tree/fcb85923e5544488f98001cfa390740d0009b9da)，固定 revision `fcb85923e5544488f98001cfa390740d0009b9da`。已读取该 revision 的 `Cargo.toml`、`LICENSE`、`UPSTREAM.md`、`src/sessions/codex.rs` 和 `src/sessions/claudecode.rs`。

许可证为 MIT，版权 Junho Yeo；归属全文保存在 [third_party/tokscale-core/LICENSE](../third_party/tokscale-core/LICENSE)。本仓 parser 的计数选择参考并适配了该版本的 Codex total/last 状态分支及 Claude message/request 更新规则，保留归属；未复制私有调查探针。

## 选择

不将整个 tokscale-core 作为生产依赖。本轮是经过审查的窄范围规则适配，不是完整引擎 fork，也不承诺兼容所有上游格式。原因：

- 原 crate 没有只编译这两个 parser 的 feature 边界，直接依赖还会链接 reqwest、tokio、rusqlite、zstd 和 pricing/provider 模块。
- 文件 parser 返回消息数组，部分 IO/JSON 错误被跳过；时间可退回 mtime，与本仓失败及时间契约不兼容。
- scanner 会涉及额外目录/sidecar 和共享缓存；本仓要求仅扫描显式来源，持久化投影不能含原始身份或内容。

## 明确差异

| 情况 | 固定上游行为 | 本仓行为 |
|---|---|---|
| total + last | 使用 last，total 用于去重与基线 | 按 last 计量并校验回退；区分 counter_restarts、counter_resets 和含混回退错误，见[数据契约](data-contract.md) |
| 只有 total | 正常差分；回退时换基线并跳过 | 正常差分；回退拒绝整轮 |
| 非法子集/负数 | 多处 clamp | 拒绝整轮 |
| total-only carry | 不进入互斥分项 | 单列 coverage，不补入分项 |
| Claude streaming | 逐字段 max | 可比较更新取较大值；允许证据完整的终态输入重分类，其他交叉冲突失败 |
| 缺时间 | 可能使用 mtime | 未分摊 |
| 时间归属 | 可使用前一事件/turn 起点 | 当前 usage 事件时间；跨日 Claude 修订未分摊 |
| fork/replay | 含复杂 fork 状态机 | 现代 thread 身份校验；legacy 严格 UUIDv7 毫秒边界；含混归属拒绝或明确列 coverage |
| headless、工具内容 token 估算 | 支持多种附加路径 | 不估算；已知 usage 信封位于不支持的记录形态时拒绝，不递归搜索正文 |
| 模型 | 原始/规范化模型名 | 别名优先，合法模型 ID 默认透传，来源策略可收紧，agy 显示名只允许显式别名 |

实际运行的是本仓 parser。未构建/运行完整上游 crate，不能宣称完成上游运行对拍或覆盖其全部语义。

## 构建依赖

精确版本由 `Cargo.lock` 固定。通用依赖包括 serde 1.0.229、serde_json 1.0.154、chrono 0.4.45、sha2 0.10.9、walkdir 2.5.0、tempfile 3.27.0、same-file 1.0.6。均为公开 Rust 基础库；serde/serde_json/tempfile/sha2/chrono 的已下载 Cargo 元数据为 MIT OR Apache-2.0，walkdir/same-file 为 Unlicense/MIT。本轮未对所有传递依赖进行安全审计；不把固定版本解释为安全保证。

当前生产依赖包含 SQLite 和 Zstd，未引入 HTTP client、GUI、provider SDK 或自动更新模块。使用 `cargo build --locked`，不调用 agent 程序、凭据加载或在线额度接口。

Unix 按设备号和 inode 去重，Windows 按卷序列号和文件索引去重，无须在整个扫描期间持有全部文件句柄。仅其他平台的备用实现保留句柄并限制为 4096 个文件。已验证目标见[原生验证](minimal-validation.md#native-rollout)。

## 补充审查记录

p2a-2 进一步明确偏离：无累计基线时 last-only→total-only 拒绝；Claude fallback 身份与带 requestId 身份混用拒绝，而不是默认为两个调用。Codex 显式 usage 模型更新上下文已与参考规则一致。详见协议与代码审查修复记录。


p2a-3 另审查官方 openai/codex 固定 commit `092d3acd6bec3e3a14bdc7e7a2810ab628ab759d` 的 protocol/session/compaction 调用链，许可证 Apache-2.0。没有复制其实现或新增上游 crate 依赖；根据已确认数据契约新增本地 response 观测 adapter，证据见 [专项记录](codex-response-usage.md)。这不改变“未运行完整上游 tokscale-core parser”的验收边界。


p2b-21 的 DSH adapter 参考公开的 DSH 0.3.0-rc.3 事件 schema，以及 MIT 许可的 tokscale-core `dsh` parser（revision `2d64ec420e696486278e2190d1a1cef663008589`，engine PR #66）。没有复制 parser 代码，也没有引入新依赖；本仓实现按自己的严格 JSON、覆盖和去重契约独立完成，差异见 [DSH adapter](dsh-adapter.md)。

P2b 引入固定 rusqlite 0.40.2（MIT），bundled libsqlite3-sys 0.38.2（许可证与 SQLite public-domain 来源见发布包元数据）。只启用 bundled，不引入扩展加载或 provider 网络模块。链接版本在运行输出中记录；readonly/WAL 行为由真实 adapter 的合成 DB 测试验证。当前该绑定的 bundled 运行库实测为 SQLite 3.53.2。此前“无 SQLite 依赖”的描述仅适用于 P2a 历史基线。agy 字段适配来源仍是同一固定 tokscale-core revision，保留现有 MIT 归属。

## Zstd event decoding

The OpenClaw adapter and compressed Codex rollout reader use crates.io `zstd = 0.13.3` (MIT), pinned in Cargo.toml and Cargo.lock. Published crate provenance is zstd-rs revision `52e9d41a645fb49edcf1ed3df765f380dbcf13b2`. Locked transitive bindings are zstd-safe 7.3.0 and zstd-sys 2.1.1+zstd.1.5.7 (BSD-3-Clause), the latter from revision `9167d35a0d9bfdd7ce2c983c0cdc56acbdab6526`; bundled upstream Zstandard is 1.5.7. Licenses are retained under third_party/zstd, third_party/zstd-safe, and third_party/zstd-sys. Default Rust features are disabled; there is no dynamic extension loading, dictionary builder or provider initialization. OpenClaw event decoding enforces a 16 MiB cap. Codex JSONL uses streaming decompression. No private probe code was copied into the adapter.

## Additional harness formats

Reviewed the on-disk formats in [tokscale-core sessions](https://github.com/Nanako0129/tokscale-core/tree/2d64ec420e696486278e2190d1a1cef663008589/src/sessions) at the UI gitlink `2d64ec420e696486278e2190d1a1cef663008589` (MIT, Junho Yeo, attribution above). Independently implemented OpenCode, Pi, Kimi, Qwen, Grok and Gemini projections. No upstream scanner, configuration lookup, fallback model, filesystem time fallback or provider code is linked. Grok uses recorded totals to check reasoning overlap.

For the same gitlink, reviewed Copilot span attributes, Cursor dashboard headers and Antigravity usage export fields. The collector implements local imports only. CSV parsing uses [rust-csv](https://github.com/BurntSushi/rust-csv) csv 1.4.0 and csv-core 0.1.13 (Unlicense/MIT) with [ryu](https://github.com/dtolnay/ryu) 1.0.23 (Apache-2.0 OR BSL-1.0), pinned by Cargo.lock with registry checksums.

For r26 the Kimi format was checked against isolated runs of Kimi CLI 1.40.0
and [@moonshot-ai/kimi-code 2.10.1](https://www.npmjs.com/package/@moonshot-ai/kimi-code/v/2.10.1)
(MIT, Moonshot AI). Reviewed the wire 1.5 usage scope declarations in that
fixed package. No Kimi code, runtime dependency, login or updater is bundled.
