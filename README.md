# agent-usage

**Experimental local usage collector for Codex, Claude Code, DeepSeek Harness (DSH), Antigravity CLI (agy), Hermes, OpenClaw, WorkBuddy, OpenCode, Pi, Kimi, Qwen Code, Grok Build and Gemini CLI.** Offline imports also support Copilot OTel, Cursor exports and Antigravity IDE usage JSONL.

Read explicitly configured JSON, JSONL or CSV directories or supported SQLite sources on the source machine, normalize token usage, and export versioned JSON snapshots. Summaries group known usage by agent and model; snapshots also retain daily/hourly buckets and known main/subagent roles. Collection does not access login credentials, refresh tokens, contact model providers, or upload session contents.

The experimental CLI 0.2.7 uses parser `r30`, snapshot schema 1 and fleet store schema 3. Earlier versions have been exercised on macOS arm64/x86_64, Linux aarch64, and Windows x86_64 GNU. A separate native macOS UI is being qualified. Historical coverage remains incomplete. It reports **known usage**, not an authoritative billing statement.

## Quick start

Requires Rust/Cargo 1.91 or newer. The [CI workflow](.github/workflows/ci.yml) pins Rust 1.91.1.

```sh
cargo build --release --locked
./target/release/agent-usage --version
```

`--version` prints the collector and parser versions as JSON without reading any configuration or usage sources.

Create a private JSON config outside this checkout using the [setup guide](docs/minimal-usage.md). Use explicit absolute paths, select [automatic Pi, OpenCode and Kimi discovery](docs/minimal-usage.md#自动发现-piopencode-和-kimi) to resolve their known locations, or let [directory rules](docs/minimal-usage.md#按目录规则自动发现-codex-和-claude-code) find Codex and Claude Code session directories anywhere under HOME and extra roots on each collection. To inspect candidates during setup, run `./target/release/agent-usage discover` (read-only) and review the paths before saving your config.

```sh
./target/release/agent-usage collect --config PRIVATE_CONFIG --cache PRIVATE_CACHE --output PRIVATE_SNAPSHOT --summary
./target/release/agent-usage report --snapshot PRIVATE_SNAPSHOT
```

After configuring the standard private locations, the convenience script supports:

```sh
./scripts/usage.sh refresh
./scripts/usage.sh report
```

A failed collection leaves the saved snapshot unchanged. stdout contains JSON only; diagnostics use fixed error codes on stderr. Config, cache, and output directories must already exist and allow lock marker creation. Direct collections sharing those directories fail fast with `collection_busy`. Fleet workers [wait and reuse matching snapshots](docs/fleet.md#concurrent-coordinators) within their invocation deadline. `report` remains available.

## Coverage matters

- Mutually exclusive buckets: non-cached input, cache read, cache write, non-reasoning output, and reasoning.
- Codex response records and token-count mirrors are not added twice. Claude streaming updates are reconciled by message/request identity.
- Missing dates remain unallocated; no file-mtime substitution.
- Missing historical usage, ambiguous fork prefixes, contradictory cache fields, and unknown models remain visible in coverage.
- `complete=true` means configured sources were read successfully. It does **not** imply `coverage_complete=true` or complete historical billing.
- Deleted source files disappear from the next successful snapshot. This is not a permanent ledger.

## Fleet and cache behavior

[Configure a fleet](docs/fleet.md) to collect on demand over local processes or SSH.
The coordinator runs up to four collectors by default and stores the last successful
snapshot for each host. A separate native macOS app can schedule refreshes.
Use `fleet-report` to check freshness without launching collectors.

Unchanged JSONL files reuse cached projections. Modified files are parsed in full.
agy and Hermes may reuse quiescent database projections. SQLite companion
files and the OpenClaw SQLite adapter require fresh reads. When multiple coordinators share a cache, [check every executable
path](docs/operations.md#shared-caches) during upgrades to prevent repeated cold scans.

By default, model IDs including provider namespaces and version tags may appear in snapshots. Upgrade older readers before switching collectors. Use
[`model_name_policy`](docs/automatic-model-names-design.md) with mode `explicit`
for an alias-only allowlist. In passthrough mode, optional
`model_name_policy.strip_prefixes` removes one configured gateway namespace
across eligible sources before grouping. agy display names always require explicit aliases.

## Development

```sh
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo fmt --check
```

Tests use synthetic data and exercise the actual parser, collector, and CLI.

## Documentation

- **Get started** · [Local setup](docs/minimal-usage.md) · [Fleet configuration](docs/fleet.md) · [Operations and rollback](docs/operations.md)
- **Interpret results** · [Protocol](docs/protocol-v1.md) · [Data contract](docs/data-contract.md) · [Model policy](docs/automatic-model-names-design.md) · [Recent activity](docs/recent-activity.md)
- **Inspect adapters** · [Codex responses](docs/codex-response-usage.md) · [Codex forks](docs/codex-fork-usage.md) · [Claude streaming](docs/data-contract.md#observed-streaming-refinements-p2b-4) · [agy](docs/agy-adapter.md) · [Hermes](docs/hermes-adapter.md) · [OpenClaw](docs/openclaw-adapter.md) · [WorkBuddy](docs/workbuddy-adapter.md) · [DSH](docs/dsh-adapter.md)
- **Develop and verify** · [Validation](docs/minimal-validation.md) · [Evidence map](docs/validation-matrix.md) · [Roadmap](docs/development-plan.md) · [Contributor handoff](docs/handoff.md)
- **Related work** · [Pricing catalog rollout](docs/automatic-pricing-design.md) · [Raw archive proposal](docs/raw-archive-design.md)

## License and provenance

MIT — see [LICENSE](LICENSE). The token-selection rules were reviewed against pinned upstream sources; adaptations and differences are documented in [dependency-review.md](docs/dependency-review.md). Preserve the [tokscale-core MIT notice](third_party/tokscale-core/LICENSE). This project is independent and is not an official billing or usage product of the supported providers.
