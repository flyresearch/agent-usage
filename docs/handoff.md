# Contributor handoff

Start with AGENTS.md, then [setup](minimal-usage.md), [validation](minimal-validation.md), and [protocol](protocol-v1.md).

## Current baseline

Package 0.2.7 is experimental; source parser version r30, snapshot schema v1, and app-owned fleet store schema 3 (per-host collector config is not pinned by the coordinator). The implemented surface includes [sixteen agent families](minimal-usage.md) with local JSON, JSONL, SQLite and CSV inputs, local/SSH fleet orchestration, atomic last-good aggregation, and a separate native macOS UI fork. Hosts explicitly choose paths, automatic Pi, OpenCode and Kimi locations, or rule-based Codex and Claude Code discovery.

Use the [validation record](minimal-validation.md) for commands, native platforms and the [r25 deployment checks](minimal-validation.md#r25-fleet-validation). A fresh checkout contains no operational config, logs, snapshots or credentials. Run `discover` privately and review explicit source paths before collecting.

Since p2b-17, valid model IDs pass through by default. Explicit aliases win. Legacy `pattern` filters are ignored. Parser r29 adds opt-in `model_name_policy.strip_prefixes` for passthrough sources, preserving raw model hashes for replay checks. Upgrade every reader of the config before adding the field. Choose `explicit` only for an alias-only allowlist. agy #21 display names always require an alias. See the [model policy](automatic-model-names-design.md).

The separate macOS app adapts the original Syrtis target. The earlier standalone UI is a transition build. The current product target is [full Syrtis replacement](development-plan.md). Earlier interaction checks and the [first-release ledger](first-release.md) cover narrower milestones. The extended trial is paused, and final observation and release qualification remain open.

## Parser r30

Codex response replay checks precede dated fallback attribution. An alias to
`unknown` redacts the model and counts toward unknown coverage even if a fallback
applies that day. Cached aliases are checked against the original model digest.
The first collection rebuilds r29 caches. Snapshot schema v1 remains compatible.

## Collector 0.2.7

Adds the optional `model_fallbacks` setting: per source ID, dated ranges that
name the model for records whose log carries no usable model name (old Kimi
CLI logs, for example). A logged model is never replaced, records without a
day stay `unknown`, and named records no longer count as unknown models.
Ranges are validated and checked against cached projections like aliases. A
configuration without the setting keeps its identity. Parser, cache rules and
snapshot schema stay at r28/v1. See
[setup](minimal-usage.md#模型与来源配置) and the
[validation record](minimal-validation.md#dated-model-fallbacks).

## Collector 0.2.6

Adds fixed-location automatic sources `qwen-auto`, `grok-auto`, `gemini-auto`,
`dsh-auto`, `workbuddy-auto`, `agy-auto` and `hermes-auto`. They check the
locations `discover` already lists and, once found, read them as the matching
manual adapter. OpenClaw and the export importers stay manual. An automatic
source that finds no location at all is now `empty` without a coverage gap, so
every automatic source can be enabled on every host; a location that exists
without logs keeps the existing gap rule of its manual adapter. Parser, cache
rules and snapshot schema stay at r28/v1. See
[setup](minimal-usage.md#自动发现固定位置的来源) and the
[validation record](minimal-validation.md#fixed-location-automatic-sources).

## Collector 0.2.5

An automatic source (`pi-auto`, `opencode-auto`, `kimi-auto`, `codex-auto`,
`claude-auto`) that finds nothing on a host, typically a harness not used there
yet, no longer fails the whole collection with `source_missing`. It stays in the
snapshot under its configured ID with `files=0` and status `empty`, so hosts can
be configured before first use. Pi, OpenCode and Kimi keep their rule that an
empty location makes `coverage_complete` false; Codex and Claude Code follow
their manual adapters, where an empty source does not. Explicit extra `paths`
that match nothing still fail with `source_missing`. Parser, cache rules and
snapshot schema stay at r28/v1. See the
[validation record](minimal-validation.md#automatic-sources-before-first-use).

## Collector 0.2.4 · Parser r28

Codex response records whose reasoning exceeds output, while input+output and
the reported total agree, no longer fail the source with
`invalid_reasoning_subset`. As for Pi, the parent output is kept, reasoning is
not split out, and the record adds `unclassified_usage_records` (the source
becomes `partial`). Only the response-format path is lenient; legacy
`token_count` counters stay strict. See [Codex response usage](codex-response-usage.md)
and the [validation record](minimal-validation.md#codex-reasoning-split-r28).
No snapshot schema change.

## Collector 0.2.3 · Parser r27

Fixes a Codex undercount. Codex can write a `token_count` mirror whose total
already includes the newest response while `last_token_usage` still repeats the
previously verified response. r26 rejected such a file with
`unmatched_response_mirror`, so the whole source failed and none of its usage
was counted. r27 accepts that mirror only under the exact conditions in
[Codex response usage](codex-response-usage.md); every other mismatch still
fails. Counted usage and cached results for other files do not change, but the
revision bump rebuilds caches. No snapshot schema change. See the
[validation record](minimal-validation.md#codex-lagging-mirror-r27).

## Collector 0.2.2

Replaces the 0.2.1 `codex-magpie-auto` special case with directory rules.
Opt-in `codex-auto` and `claude-auto` sources walk HOME, override directories
and configured roots on each collection, recognise session roots by layout
(Codex `sessions/YYYY/MM/DD/rollout-*`, Claude `<.claude*>/projects/*/*.jsonl`)
and expand into one `codex-jsonl` / `claude-jsonl` source per root with a
path-free derived ID. Roots already listed by a manual source stay with it.
Parser, cache rules and snapshot schema stay at r26/v1. `codex-magpie-auto` is
removed and now returns `unsupported_adapter`; use `codex-auto` instead. Older
collectors reject the new adapters, so upgrade a host's collector before
switching its config. See
[setup](minimal-usage.md#按目录规则自动发现-codex-和-claude-code) and the
[validation record](minimal-validation.md#directory-rule-discovery).

## Collector 0.2.0

[Shared Fleet refresh](fleet.md#concurrent-coordinators) changes coordination
and result freshness. It originally shipped with parser r25. Run
`cargo test --locked --test shared_refresh -- --nocapture` for real-process
concurrency, forced refresh, crash recovery, invalidation and timeout checks.

## Parser r26

Adds `kimi-auto` and reconciles Kimi Code wire 1.5 steps across forks, child agents and auxiliary operations. See the [qualification record](minimal-validation.md#kimi-wire-qualification). No snapshot schema change.

## Parser r25

Retires model prefix filtering for every harness. A legacy `pattern` policy loads as the default for all sources and is omitted on save. Refresh to rebuild cached projections and replace previous snapshots.

## Parser r24

Adds opt-in `pi-auto` and `opencode-auto`, handles Pi reasoning and cache-write subsets, and passes qualified model IDs through across agents. Update readers before publishing extended IDs. See the [versioning rules](development-plan.md#版本命名与升级规则).

## Parser p2b-23

Rebuilds file projections for OpenCode migration and fork matching, Grok prompt/event replay and call-count validation, Kimi Code request identity and mirror diagnostics, and VS Code Copilot chat spans. Snapshot schema stays at v1. See [accounting](data-contract.md) and [regression tests](../tests/harness.rs).

## Parser p2b-22

Adds six session readers and three offline imports. See [source paths](minimal-usage.md) and [accounting](data-contract.md). Upgrade the report reader and UI before enabling new sources. Synthetic fixture acceptance does not qualify deployed binaries or provider exports.

## Parser p2b-21

Adds the `dsh-jsonl` DeepSeek Harness adapter. It reads `session*.jsonl(.zstd)` event logs, counts completed `assistant/message` and `compaction/summary` usage, splits DSH's reasoning subset, deduplicates stable message/compaction identities across fork and migration copies (v0–v4), marks unclaimed legacy chunk groups as failed calls, and exposes failed attempts and unmetered request events as coverage gaps. See the [DSH adapter](dsh-adapter.md).

The frozen local DSH 0.3.0-rc.3 corpus matched independent raw-event aggregation for message count and all five token buckets; coverage remained partial because title requests have no usage record. The [validation record](minimal-validation.md) records the synthetic suite. No fleet rollout of p2b-21 is claimed.

## Parser p2b-20

The collector automatically rebuilds incompatible caches. Codex response models take priority across replays and cache hits. OpenClaw Codex mirrors require counted backend usage. agy timing alone cannot establish completion.

Revision `da7ae0d` passed the [rollout checks](minimal-validation.md#native-rollout). A separate SSH entry point initially remained on the old parser. The [shared-cache procedure](operations.md#shared-caches) covers this failure mode. Verify current deployment from each coordinator's latest report.

## Important invariants

- Preserve mutually exclusive token buckets and explicit coverage gaps.
- Do not sum Codex response usage and its token-count mirrors.
- Keep fork owner identity fixed across inherited metadata; uncertain legacy prefixes are not child usage.
- Claude identity or streaming conflicts must not become independent duplicate calls.
- Cache-write uncertainty propagates across streamed versions and cache hits.
- Failed collection does not overwrite the saved successful snapshot.
- CLI collections sharing config/cache/output directories hold OS locks through publication. Keep empty lock markers in place; library callers must hold CollectionLocks explicitly.
- Configuration is rechecked after locking and before publication; this is not a transaction with non-cooperating editors.
- Never use session text, tool arguments, credentials, file mtime, or guessed billing values to fill missing usage.
- No private raw logs, machine inventories, absolute user paths, or credentials belong in commits or bug reports.

## Next work and deferred scope

Menu-bar filtering and metric consistency have direct Computer Use evidence. Resume the extended trial only when requested, then audit observer completion, state continuity, failure recovery and resource trends before declaring the first release complete. Do not restart an observer merely because a poll times out.

Broader historical/headless formats, byte-level tail parsing and platforms beyond the qualified targets remain deferred. SQLite adapters, source-machine directory locking for local and SSH invocations, multi-host aggregation and native UI integration are already implemented within the documented scope.

Keep behavior and cache/parser revisions synchronized. Run the documented checks before changes are submitted. MIT applies to this repository; preserve third-party attribution in third_party and the provenance review. Do not claim full upstream-engine compatibility: the complete upstream Rust engine has not been executed as part of this baseline.


## Chronological implementation checkpoints

All sections below are historical. Version numbers, host counts, UI targets, observer states and references to unfinished work describe each checkpoint only. Use the current baseline above for present status.

### First-release goal checkpoint

The requested end state includes the UI, five source families and multi-host
operation. Track the complete requirements in [first-release.md](first-release.md);
do not redefine completion around the currently implemented local collector.
The agy adapter and SQLite runtime metadata are implemented; remote source and
platform checks, OpenClaw, fleet aggregation, full native UI qualification and the trial
window remain open. A separate local Syrtis fork at v2.7.0 contains an offline SwiftUI target
under offline-ui. It builds into an independent locally signed app bundle, and
local configuration/refresh, restored snapshots, source diagnostics and agent
filtering have been exercised through the native UI. Fleet/host flows remain
pending; no commit, push, or distribution release is implied by this work.

### Hermes checkpoint

The Hermes adapter and optional interval/category protocol fields are implemented; see [hermes-adapter.md](hermes-adapter.md). Ten actual-path tests pass, including committed WAL and residual handling. Native macOS x86_64 source-machine counter comparison passed. The separate offline Swift consumer accepts and validates interval rows; nine data-layer checks pass. OpenClaw, fleet aggregation and remaining first-release qualification are still pending.

### OpenClaw checkpoint

OpenClaw SQLite/Zstd and dedicated Codex attribution are implemented in parser p2b-3; see [openclaw-adapter.md](openclaw-adapter.md). Eleven actual-path tests and a native Intel source-machine comparison passed. Raw runtime usage is never added to totals. Historical ambiguous records remain unclassified; do not present this as complete billing coverage. Multi-host collection/store, full UI fleet flows and the trial remain open.

### Fleet CLI checkpoint

`fleet-sync` and read-only `fleet-report` implement bounded local/SSH execution and transactional SQLite last-good state. Configuration generations plus attempt serials reject stale callbacks; failed hosts retain snapshots, uncollected hosts remain absent, and changed-config snapshots are excluded. Fourteen new actual store/runner/CLI tests pass; real two-host collection includes all five agent families. Remote config-lock conflict/recovery was verified. See [fleet.md](fleet.md). The separate native UI still consumes the single-host envelope and must be extended; four-host qualification and trial remain open.

### Native fleet UI checkpoint

The separate local UI fork now accepts fleet envelopes, shows host freshness/error states, filters host/agent/model/date before aggregation, and offers five-minute auto-refresh. Fifteen Swift data/process checks pass, including nonblocking timeout and output bounds. Actual local + SSH refresh, remote conflict/recovery and filtering were verified in the native app. Bundle notices are copied from an explicitly provided collector source checkout. Four-host/platform checks and the trial remain open.

### Additional-machine format checkpoint

Actual Intel-host collection exposed in-scope Claude subagent symlinks, explicit Codex task-boundary resets and Claude terminal input/cache repartitioning. These are now handled under narrow evidence-based rules in parser p2b-4; scope-expanding links and unexplained counter conflicts remain errors. Synthetic regressions cover both arrival orders, cross-file/warm-cache reconciliation, unresolved provisional records and forged/replayed task boundaries. Native Windows GNU test execution has passed; real source qualification is being completed. Test bundles can set `AGENT_USAGE_TEST_BINARY` to an explicit relocated executable; production does not read this override. Windows was added to the CI matrix, but no new remote CI run is implied without a push.

### Four-host qualification checkpoint

All four configured machines now collect successfully using parser p2b-4, and the native UI has shown all four as fresh in one refresh. Current test evidence: 151 native Rust tests on macOS arm64 and Intel, 143 native tests on Windows x86_64 GNU (Unix-specific cases are excluded), and 16 Swift decoder/process checks. Windows formatting and Clippy passed. The Windows release executable was checked with a system-only PATH and imports only Windows system DLLs; actual Codex/Claude collection and warm-cache reuse passed. Intel agy counters matched an independent readonly projection. No hosted Windows CI run or publication is implied.

A local private observer is reading the UI fleet store once per minute for the planned 24-hour trial; the app owns five-minute collection. It records only numeric/state metadata and checks aggregate consistency. Do not claim the observation window complete until its actual completion record and samples are audited. The goal remains active; remaining work includes the trial, resource/rollback audit, precise failed-source reporting and native menu-bar interaction qualification.

### Operations closeout checkpoint

Collector source attribution now reaches optional fleet `failed_source_id` and visible host/source error labels. App-owned store schema 2 upgrades transactionally; readonly schema-1 reports remain supported. An isolated native UI source failure retained exactly the prior known total, identified the source, and cleared after recovery; real four-host settings were restored. A paired app/state rollback backup was created privately, and the old bundled collector successfully read that paired store. See [operations.md](operations.md).

Cached projections now pass outbound validation before publication, open intervals that lose both aggregate bounds normalize into one unallocated bucket, and per-worker receipt time is captured before waiting for slower batch peers. Regression tests cover these boundaries. Menu-bar reopening is confirmed by the user and subsequent native inspection. The live 24-hour state observer and a separate resource observer remain running; initial profiles pass the documented targets, but the full-window trend is not yet qualified.

### Local-mode identity and trial continuity

The native local mode now checks collector configuration identity on restore
and before publishing successful output. The UI writes only validated output
under its own refresh lock, retaining prior snapshots on failure. A real
collector integration check covers changed configuration, failure retention and
recovery; run `make offline-integration COLLECTOR_BINARY=ABSOLUTE_BINARY_PATH` in
the UI fork. Standard standalone checks report explicitly when that integration
check was not requested.

Private host labels now match the approved inventory; source paths were not
changed. The trial records this configuration transition. A source inventory
decrease was observed and independently reproduced without cache; the UI now
explains that moving/removing source logs can reduce successful historical
aggregation. Rollback backups include fleet and source configurations as well
as the app/state pair. The full 24-hour observation remains pending.

Latest closeout verification: 158 local Rust tests pass; the Windows CLI identity
check also passed, and configuration identity matched all four deployed
collectors. Swift checks passed with the real collector integration enabled
(18 checks total). The trial is still in progress; no full-window completion
claim, commit, push or distribution release has been made.

### Trial audit tool

`scripts/audit-trial.py` summarizes the private state/resource observations
without emitting host IDs or usage totals. Six synthetic tests exercise its
window, recovery, label-mapping, resource and diagnostic boundaries. In-flight
unfinished markers that later succeed in the same attempt are separated from
actual error/retry recovery. See [validation-matrix.md](validation-matrix.md)
for the completion evidence map; elapsed time alone is not an acceptance result.

### Syrtis UI adaptation correction

The separate offline-ui executable is now a transition fallback. Active UI work
adapts the original Syrtis target at the pinned fork revision: its native status
item, popover, cards, charts, client tabs and settings remain the implementation.
The existing UsageDataSource seam now has a collector/fleet adapter and an
explicit offline startup lane. The original Rust/FFI and Sparkle are linked by
that target; do not repeat the transition app's no-linkage claim for it.
Provider/account/updater/Discord initialization is bypassed in the fleet lane.

The original target builds, its unbundled selftest passes, and eight adapter
projection checks pass both unbundled and in the local bundle. The user confirmed original-popover opening, normal rendering, readable models,
and machine/Agent/model/daily filtering. Message counts and amount are still
unavailable; the user explicitly called out this gap. Prior independent-UI tests and trial samples do not qualify the
new UI build. See the UI fork's canonical offline-agent-usage document for the
integration files, build commands and unsupported-metric presentation rules.

### Message counts and price estimates

p2b-5 exports additive row `messages` counts with explicit partial coverage;
parser revision invalidates older cached projections. The current-price estimate
lives in the UI consumer, using a bundled versioned USD directory and exact
controlled model-label matches. No provider calls or price auto-updates run at
collection/UI startup. Historical actual cost and subscription charges are not
inferred. Unknown model/rate rows remain unpriced; the UI shows priced-token
coverage and the baseline assumptions. See data-contract.md and the UI fork's
pricing-estimates.md for semantics and provenance.

Latest metric verification: 162 local Rust tests and formatting/Clippy pass;
Intel native full suite passed before the final zero-token response refinement,
and the affected Hermes/OpenClaw native suites passed again afterward. Windows
native final suite passes 153 checks. Swift core has 22 passing checks including
real collector integration; original Syrtis projection checks pass 9 cases and
its unbundled selftest passes. All four configured collectors have been updated
to p2b-5 and returned fresh snapshots with known counts. The original-target
actual-report check confirms available estimates and explicit partial counting
coverage; private percentages and usage values remain outside Git.

Computer Use verified the real original Syrtis popover after finding and fixing
an outdated configured collector path that stripped additive count fields.
Actual Agent/host switches, daily/model views and the rendered screenshot now
show consistent metered counts and estimates. The app-owned collector rebinding
regression is implemented and tested; custom CLI paths remain untouched. Swift
core checks now total 23; original-target projection checks remain 9. Runtime
config and rendered private figures are not stored in Git.

### WorkBuddy source checkpoint

Parser p2b-7 adds the bounded [WorkBuddy JSONL adapter](workbuddy-adapter.md).
The native UI consumer accepts the new agent label. Private source configuration
and installed/remote collectors are not changed by this source checkpoint.

### Offline analysis dimensions

Parser p2b-8 retains optional hourly and controlled execution-role dimensions.
Daily totals and deduplicated response counts are unchanged. UI hourly analysis
must report unallocated-hour tokens, and Agents analysis must retain unknown
attribution. Older deployed collectors remain readable with unknown dimensions.
The native fork enables Hourly, Stats and Agents with offline estimates and
scoped filtering; these views do not provide subscription quotas or live rates.

### Recent activity and optional online quota

Parser p2b-9 adds the bounded [recent activity report](recent-activity.md).
Historical collection remains local-only. The native UI now has separate opt-in
live-metrics and Codex app-server quota settings. The latter is an independent
UI bridge; it is not a collector/provider-login dependency. Unsupported quota
providers and old collectors must remain unavailable/partial, never zero.

### Fleet p2b-9 rollout qualification

The configured macOS arm64, two macOS Intel and Windows GNU collectors now run
parser p2b-9 from collector revision `d140eb4`. Each remote candidate passed
native configuration-identity and real-source collection checks before replacing
the existing executable. The Windows native suite passed 178 tests; its candidate
also executed with only Windows system directories on PATH. Remote executable,
configuration and cache rollback copies, plus the central store backup, remain
private. Source configurations and configured source sets were not expanded.

A subsequent four-host refresh returned fresh p2b-9 snapshots with recent-activity
reports on all hosts. The native UI's actual-report projection check passed for
hourly/role totals and coverage reporting. This closes the old-collector protocol
gap, not historical attribution gaps: missing timestamps/roles, unsupported recent
Hermes interval activity and other source coverage limits remain explicitly partial.

### Compaction model attribution

Parser p2b-11 attributes a Codex (and OpenClaw Codex backend) compaction response
only when the compacted event's compaction response ID matches the latest
response record. The model comes from the event's previous turn settings or,
when absent, from the turn context re-emitted next for the same turn. The model
must have a configured alias. Missing or mismatched evidence still yields unknown.

### Legacy WorkBuddy, compressed Codex rollouts, and read-only discovery

- Parser `p2b-13` (`08b1f2f`) handles legacy WorkBuddy JSONL usage records alongside current records.
- Parser `p2b-14` accepts WorkBuddy `acp-terminal-state` and `context-usage` records as non-metered metadata.
- Parser `p2b-15` skips other WorkBuddy record types without usage-like keys and counts them in `unknown_type_records` (coverage stays incomplete); usage-like unknown records still fail.
- Parser `p2b-16` scopes Claude records that lack `requestId` to their `sessionId` when deduplicating. Local OpenAI-compatible backends (for example llama.cpp serving qwen4) emit counter message ids such as `msg_2` that repeat across sessions; before this, unrelated calls merged and failed with `conflicting_stream_update`. Records with `requestId` are deduplicated exactly as before.
- Collector revision `479a89b` adds streaming zstd decompression for `*.jsonl.zst` files in `codex-jsonl` and `openclaw-codex-jsonl` sources; corrupted streams fail explicitly rather than silently returning zero.
- CLI revision `e28ccb1` adds the read-only `agent-usage discover` subcommand to inspect standard local agent directories during initial setup without modifying files or changing explicit-path enforcement in `collect`.
