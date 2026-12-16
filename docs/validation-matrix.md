# Implementation and validation evidence

The [current goal](development-plan.md) extends beyond the [first-release
milestone](first-release.md). See [reproducible checks and native rollout](minimal-validation.md)
for the latest collector evidence. The extended trial remains paused.

| Requirement | Implementation | Direct verification | Qualification boundary |
|---|---|---|---|
| Seven agent families | Codex, Claude, WorkBuddy and DSH JSONL plus agy, Hermes and OpenClaw SQLite and dedicated Codex logs | Actual Rust parser/collector suites; readonly source-machine comparisons | Historical unmetered, unclassified and unknown fields remain explicit |
| Mutually exclusive token buckets | protocol::Tokens and adapter normalization | Subset, overflow, reset, stream/replay and residual fixtures | Known usage, not a complete billing statement |
| Multi-directory source isolation | collector path validation and physical-file tracking | Overlap/hardlink rejection, in-scope alias dedup and out-of-scope link rejection | No automatic archive/VM/WSL discovery |
| WAL-aware readonly sources | sqlite::open_readonly and read transactions | Committed/uncommitted WAL tests on native platforms; source-machine reads | App-owned store writes are separate from source reads |
| Host collection and deadlines | fleet::transport and a worker pool (default 4, configurable 1–16) | Actual local/SSH/PowerShell collection; timeout, bounded output and quoting checks | Killing SSH does not prove immediate remote termination |
| Atomic last-good replacement | fleet::store | Repeated import, independent-host addition, restart, generation/attempt fencing and schema upgrade tests | Successful source deletion/move can lower historical totals |
| Failure/source reporting | collect_detailed, failure envelope and failed_source_id | CLI-to-fleet tests and isolated native UI failure/recovery | Source ID may be absent for configuration/state/transport errors |
| Freshness and configuration identity | per-worker receipt time, host_id check, config-id (single-host UI) | Slow-peer timestamp regression; local restore/config-change real-collector integration | Noncooperating file editors are not an atomic FS/DB transaction |
| Native UI | Original Syrtis target in a separate fork | Earlier popover and filter interaction checks, original-target projection tests | Transition UI tests do not qualify a new desktop build |
| Menu-bar lifecycle | Native status item and popover | Reopening and filtering checked on earlier builds | Recheck the current application for release |
| Collector isolation | Explicit file and CLI entry points | Dependency review and controlled-output tests | SSH transport uses configured identities. Optional online features belong to the separate UI |
| Native collection | macOS arm64/x86_64, Linux aarch64, Windows x86_64 GNU | Real scans on all four targets | Does not imply full native test suites on every target or hosted MSVC results |
| Shared cache upgrades | Parser version and source fingerprint invalidate a cache | Cross-version misses reproduced, then two coordinators retained warm hits after correction | Concurrent calls can still contend for directory locks |
| Rollback | Paired private app, configuration and store backup | Older bundled collector reads its paired fleet config/store | Source logs are not restored by an aggregate-state backup |
| Performance | Cached JSONL scans, bounded subprocess output, async UI | Cold/warm measurements, alternating refreshes and earlier process samples | Targets apply to the configured workload; final trend audit pending |
| Historical 24-hour trial | Finite private state/resource observers | Minute-level state samples, aggregate consistency and failure/recovery evidence | Full-window acceptance remains unverified. The current goal requires a separate longer trial |

## Final observation audit

Run the actual audit utility against the private observation files:

```sh
python3 scripts/audit-trial.py --observations PRIVATE_OBSERVATIONS --resources PRIVATE_RESOURCES --events PRIVATE_EVENTS
python3 -m unittest discover -s tests -p 'test_trial_audit.py'
```

The utility emits JSON without host IDs or usage totals. It reports elapsed time,
observation gaps, mismatch/error counts, verified label changes and resource
samples. A transient unfinished-attempt marker followed by success of that same
attempt is distinguished from a failed attempt followed by a retry. An elapsed
window alone is never a success verdict: `review_required` remains true.

Before accepting an observation window, verify that the observers ended normally, inspect
the completion record, assess any gaps or errors and evaluate resource trends.
Keep all private observations and artifacts outside Git. Synthetic tests and a
short healthy run do not substitute for the requested observation window.
