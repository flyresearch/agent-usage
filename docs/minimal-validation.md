# Validation status

The experimental CLI supports single-host and fleet collection. The checks
below cover the implemented contracts. Historical gaps, unsupported formats
and unknown models remain visible even after a successful refresh.

## Reproducible checks

```sh
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo fmt --check
cargo build --release --locked
python3 -B -m unittest discover -s tests -p 'test_trial_audit.py'
```

The p2b-20 local macOS x86_64 checkpoint ran 238 passing Rust tests. One
ignored lock-holder helper is invoked as a subprocess by another test.
Counts vary by platform. The [CI workflow](../.github/workflows/ci.yml)
defines a separate hosted matrix. A native run does not establish CI status.

The p2b-21 local macOS arm64 checkpoint ran 250 passing Rust tests, including
twelve new DSH adapter tests. Frozen local DSH 0.3.0-rc.3 (v4) and earlier v0
corpora matched independent raw-event aggregation for message counts and all
five token buckets. Coverage was still partial because title/search request
records have no usage; no fleet rollout of p2b-21 is claimed.

| Contract | Actual implementation tests |
|---|---|
| Codex counters, forks, model replays and compaction | [Response tests](../tests/codex_records.rs), [collector](../tests/collector.rs) |
| Claude streaming, aliases, cache uncertainty and physical files | [Collector](../tests/collector.rs), [naming policy](../tests/model_policy.rs) |
| Read-only databases, WAL, evidence and attribution | [agy](../tests/agy.rs), [Hermes](../tests/hermes.rs), [OpenClaw](../tests/openclaw.rs) |
| WorkBuddy per-call usage, legacy data and metadata | [WorkBuddy](../tests/workbuddy.rs) |
| DSH usage, stable-id dedup, coverage gaps and cut zstd frame | [DSH](../tests/dsh.rs) |
| Time, role and ten-minute activity projections | [Dimensions](../tests/analysis_dimensions.rs), [recent activity](../tests/recent_activity.rs) |
| Discovery, locking, failed publication and saved reports | [Discovery](../tests/discover.rs), [locking](../tests/locking.rs), [CLI](../tests/cli.rs) |
| Worker pool, timeouts, store migration, stale results and recovery | [Fleet CLI](../tests/fleet_cli.rs), [transport](../tests/fleet_transport.rs), [store](../tests/fleet_store.rs) |

## Native rollout

On 2026-12-16, collector revision `da7ae0d` (parser p2b-20) was exercised on
macOS arm64 and x86_64, Linux aarch64 and Windows x86_64 GNU. The rollout
compared the previous collector with cold and warm candidate scans using
isolated caches. Four hosts had identical rows. On three active hosts one
Codex or Claude row grew alongside new records. No rows disappeared or
token components decreased. Both observed agy projections agreed.

All seven configured hosts returned fresh snapshots after retrying a lock
conflict. The persisted report had `complete=true` and
`coverage_complete=false`. These are observations of the configured sources,
not independent billing reconciliation or proof that every edge case occurred.

A second coordinator still called an older standalone binary on a shared
cache. Alternating the two versions reproduced repeated cache misses. After
aligning the executable, both coordinators retained hits during alternating
and scheduled refreshes. Both reports showed p2b-20 across the fleet.
See [shared caches](operations.md#shared-caches). Deployment can change after
this checkpoint. Keep addresses, paths, logs and raw measurements private.

## Optional local qualification

Run comparisons only on explicitly selected local logs:

```sh
cargo build --locked --examples
python3 scripts/compare-local.py codex-jsonl PRIVATE_CODEX_ROOT --limit 12
python3 scripts/compare-local.py codex-jsonl PRIVATE_CODEX_ROOT --fork-only --limit 100
python3 scripts/compare-local.py claude-jsonl PRIVATE_CLAUDE_ROOT --limit 12
```

Read matched, errors, changed, and oracle_unqualified separately. The Python oracle intentionally excludes cases it cannot qualify; an excluded case is not a pass. No paths, session identities, message contents, or raw model names should be exported. Do not upload private qualification output or logs in bug reports.

Cold/warm performance depends on the selected corpus and filesystem. Measure your own environment; this repository keeps private per-host measurements, inventories and performance traces outside Git.

## r25 fleet validation

On 2026-12-20, collector `e98adb7` passed qualification on seven hosts
across macOS arm64 and x86_64, Linux aarch64 and Windows x86_64. Each
candidate ran against a separate cache before installation. All three
coordinators subsequently reported seven fresh, included hosts with matching
configuration identities and parser revisions. The [version audit](operations.md#daily-version-audit)
verified all 15 expected file hashes against tested artifacts.

Pi and OpenCode were enabled on the two hosts with existing histories.
Local inference checks covered a first turn, continuation, a read tool call
and a fork. Both harnesses recorded five model calls each. Collected token
deltas matched the provider totals, including after replay of fork history.
The live OpenCode test exercised the SQLite `message` table. Coverage of
`session_message` still relies on synthetic tests.

At verification time no included row had an unknown model. Historical
coverage remained partial. Failed calls, unclassified records and expired
prices still require separate interpretation. Installed macOS report checks
used the same active rates as the UI. Machine identities, configuration,
usage data and rollback artifacts remain outside this repository.

## Remaining boundaries

Full upstream-engine parity, broader historical formats and byte-level
incremental parsing remain open. The separate native UI has its own tests.
Short collection runs cannot qualify the [extended trial](development-plan.md)
or establish sustained CPU, memory or battery performance. The [evidence
map](validation-matrix.md) separates completed checks from outstanding work.

## p2b-22 harness checks

Run `cargo test --locked --test harness`. Synthetic inputs exercise the actual
collector, including WAL visibility, migration replay, model and token accounting,
coverage, partial tails and overlapping exports. No machine configuration or real
session data is required. These checks do not establish fleet rollout or complete
historical coverage.

## Kimi wire qualification

Run `cargo test --locked --test kimi` and `cargo test --locked --test harness`.
The r26 macOS checks used isolated Kimi CLI 1.40.0 and Kimi Code 2.10.1
(wire 1.5) with synthetic prompts and an OpenAI-compatible provider. Compare
completed provider usage, including cached input, with the deduplicated wire
and cold and warm collector totals. The live checks included continuation,
a read tool, a fork, a child agent and automatic context compaction. An
interrupted request had no final usage and remained a gap. Three concurrent
local Fleet stores shared one scan. Prediction scope has synthetic tests only.

The official migration test imported the conversation but omitted historical
usage. Keeping the old wire alongside it preserved measured totals without
duplication. Legacy sessions with no model evidence remain unknown. Test
installs and data were isolated from the user's actual CLI configurations.

## Directory-rule discovery

Run `cargo test --locked --test rule_discovery` and `--test discover`.
Synthetic homes cover:

- Codex roots in `~/.codex`, a wrapper's XDG data directory, a project-local
  `CODEX_HOME` and wildcard extra roots outside HOME, plus Claude roots in
  `.claude` and `.claude-work`.
- Skipped copies: archives, backups, dependency trees, `Library`, nested
  `home` trees, OpenClaw's Codex home, too-deep, empty or non-Codex
  `sessions`, Qwen `projects`, and symlink loops.
- Collection behaviour: `source_missing` before installation and when a
  configured root stops matching, per-run rescans, warm-cache reuse,
  unchanged config identity, and IDs that match `discover`.
- Configuration rules: manual sources keeping their roots and IDs, the overlap
  error, one rule source per rule, override variables and passthrough scope.

On a macOS source machine (Collector 0.2.2 release build, temporary configs
only), `codex-auto` found `~/.codex/sessions` and the codex-magpie
`CODEX_HOME` sessions root without naming either; `claude-auto` found
`~/.claude/projects`. A mirrored Linux home under HOME was skipped. A manual
`codex-jsonl` / `claude-jsonl` config with the same roots and IDs produced the
same file counts. 2,372 of 2,373 rows were identical; the remaining row was
the current day, which live sessions appended to between the two runs. Adding
both rule sources to the host's existing manual config added no sources and no
usage. `discover` on that HOME took about 0.8 s. Fleet rollout is not part of
this check.

## Codex lagging mirror (r27)

`tests/codex_records.rs` covers the accepted case (a mirror lagging by one
response, also repeatedly) and the cases that must still fail: a total that did
not move or moved by a different amount, compaction in between, a last value
that is not the previously verified response, a second lagging repeat for the
same response, and no earlier mirror with a total.

On a Linux aarch64 source machine (temporary configs and caches only), r26
failed a Codex sessions root of 18 files with `unmatched_response_mirror`. One
file ended with a mirror whose last value repeated the previous response while
its total included the newest one. With r27 that file parsed with 6 response
records and 6 mirrors, and its total equalled the sum of the response records.
The other 17 files gave identical rows and coverage under r26 and r27, and the
whole root collected completely with no unknown models. On a macOS source
machine, r26 and r27 produced identical rows (572 keys) and coverage for every
configured source.

## Codex reasoning split (r28)

`tests/codex_records.rs` checks that a response record with reasoning above
output keeps the parent output, reports one `unclassified_usage_records` even
when replayed, still verifies its mirror, does not reject later valid reasoning
after a dropped cumulative split, and that legacy counters still fail with
`invalid_reasoning_subset`.

## Automatic sources before first use

`tests/discover.rs` checks that `pi-auto` and `opencode-auto` with nothing
installed collect successfully as `empty` sources with an unchanged
configuration identity and `coverage_complete=false`. `tests/rule_discovery.rs`
checks that `codex-auto` and `claude-auto` with nothing found are reported
`empty` without failing, that an unused rule source sits next to a populated one
and keeps its passthrough policy, that a later root replaces the empty entry,
and that extra `paths` matching nothing still fail with `source_missing`.

## Fixed-location automatic sources

`tests/discover.rs` enables all seven fixed-location automatic sources added in
0.2.6 on an empty HOME: each is `empty` and the host has no coverage gap. An
existing Grok location without logs is `empty` with `coverage_complete=false`.
A Qwen fixture in the default location is read as `qwen-jsonl` with its usage
counted, the configuration identity stays the same throughout, and a missing
explicit extra path still fails with `source_missing`. The Pi/OpenCode check
from 0.2.5 now expects no coverage gap when nothing is installed.

## Dated model fallbacks

`tests/model_fallbacks.rs` collects a Kimi legacy fixture whose records carry
no model name, with ranges before and from a boundary day. Records on either
side get the configured models, a record that logs its own model keeps it, and
a record without a timestamp stays `unknown`, the only unknown counted; cold
and warm collections match and totals equal those without the setting.
Malformed, unordered, overlapping or unknown-source ranges are rejected with
`invalid_config`, and a configuration without the setting does not serialize
it.
