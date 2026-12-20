# On-demand fleet collection

One SQLite store holds the last successful snapshot of each host.
A worker takes the next host as soon as it finishes. The default is four
workers, capped at the number of hosts. Local hosts execute the configured
collector directly. Remote hosts use system OpenSSH with BatchMode, strict host-key verification,
connect timeout and keepalives. No remote daemon, credential copy or provider
request is introduced. Existing SSH identities and agent sockets may be used.

Create a private fleet configuration and state directory outside the checkout.
Keep both separate from each local collector's config/cache directory: CLI locks
are directory-scoped, and the parent must not hold its child's collector lock.
Each host also retains its own existing collector source configuration. Example
paths and hosts below are fictional; substitute explicit absolute paths. Remote
paths are quoted literally, without HOME or shell-variable expansion.

```json
{
  "schema_version": 1,
  "max_concurrency": 4,
  "timeout_seconds": 120,
  "stale_after_seconds": 900,
  "hosts": [
    {
      "host_id": "local-one",
      "transport": {
        "kind": "local",
        "executable": "/opt/agent-usage/bin/agent-usage",
        "config": "/var/lib/agent-usage/collector/config.json",
        "cache": "/var/lib/agent-usage/collector/cache.json"
      }
    },
    {
      "host_id": "remote-one",
      "transport": {
        "kind": "ssh",
        "destination": "operator@synthetic-host",
        "executable": "/opt/agent-usage/bin/agent-usage",
        "config": "/var/lib/agent-usage/collector/config.json",
        "cache": "/var/lib/agent-usage/collector/cache.json",
        "shell": "posix"
      }
    }
  ]
}
```

| Setting | Default | Accepted range |
|---|---:|---|
| `max_concurrency` | 4 | 1–16 workers |
| `timeout_seconds` | 120 | 1–3600 seconds per invocation |
| `stale_after_seconds` | 900 | 1–86400 seconds since receipt |

Configure 1–64 hosts with unique IDs. The defaults apply when the settings
are omitted. The example starts at most two workers because it has two hosts.

Each host owns its collector source configuration; the fleet configuration does
not copy or pin it. The coordinator accepts a snapshot when its `host_id` matches
and the store generation/attempt serials are current. A host's collector config
can be edited at any time (aliases, sources, model-name policy) without touching
the fleet configuration; the snapshot's own `configuration_fingerprint` records
which config produced it. `configuration_fingerprint` is not a fleet host field
and is rejected there. `cache` may be null. Windows SSH invocation supports `shell=powershell`,
with a UTF-16LE encoded command to avoid outer-shell interpretation; native
Windows GNU execution and the PowerShell SSH transport have been qualified. POSIX path quoting is exercised against
an actual shell with spaces, quotes and metacharacters.

```sh
agent-usage fleet-sync --config PRIVATE_FLEET_CONFIG --store PRIVATE_FLEET_DB
agent-usage fleet-report --config PRIVATE_FLEET_CONFIG --store PRIVATE_FLEET_DB
```

`fleet-sync` activates the configuration, invokes collectors, replaces successful
host snapshots transactionally and returns a `fleet_snapshot`. Per-host failure
still returns a report with exit 0; inspect `complete` and host states. A command
or storage/configuration failure returns the ordinary error envelope and nonzero
exit. `fleet-report` opens an existing store read-only, does not invoke collectors
and does not create missing databases. It requires the currently activated fleet
configuration. During sync the coordinator rechecks its fleet configuration
after locking, on each host result and before returning the report. These
checks cannot synchronize changes made by noncooperating editors.

## Concurrent coordinators

Collector 0.2.0 coalesces local and SSH Fleet requests on the source machine.
Upgrade all source executables before starting upgraded coordinators. Old
workers do not support the internal `collect --shared-ms N` option. No new
service, port or configuration field is required.

- Automatic `fleet-sync` may return a successful snapshot up to 15 seconds old.
  `fleet-sync --force` bypasses earlier results but joins a scan that generates
  a result after this worker starts. Direct `collect` still scans immediately
  or fails fast on contention. `fleet-report` stays read-only.
- Workers retry the existing group of OS locks with jittered 50–500 ms delays.
  Each failed attempt releases partially acquired locks. Waiting consumes the
  same host timeout as process startup, transport and scanning. After acquiring
  the locks the worker rechecks configuration and the latest result. A null
  cache disables disk sharing but still allows waiting.
- Beside each cache a private `.agent-usage-<digest>.flight` file holds only a
  running marker, a sanitized failure or a normalized result. It is atomically
  replaced, including before starting a scan. A crashed writer releases the
  locks and the next worker can take over. A failed scan is reported to
  overlapping callers. A subsequent request can retry immediately.
- Reuse checks versions, source identities, resolved roots, configuration,
  digest, model policy and snapshot invariants. The digest detects accidental
  damage. As with the parser cache, the directory must be trusted. Keep the
  file private and out of source control.
- A reused snapshot retains `generated_at` and its original scan counters.
  Only reused results include `reuse_age_ms` (0–15000). The center subtracts
  that source-local duration from completion time when setting `last_success_at`.
  A later read does not reset the reuse period. No source/center clock offset
  is assumed.

## Snapshot and failure semantics

- Each host has `state`, `included`, `last_success_at`, `last_attempt_at`, `error`,
  an optional `failed_source_id`, and an optional full normalized `snapshot`.
- `fresh` means a successful receipt within the configured age. Source history
  coverage still comes from the contained snapshot; freshness is not billing
  completeness.
- `stale` retains and includes the last-good snapshot after error or expiry.
  The center uses receipt time adjusted for reuse age.
  Center clock rollback also marks data stale.
- `never_collected` has no snapshot and contributes no invented zero. Fleet
  `totals` is null if no current-generation host snapshot exists.
- `configuration_changed` may retain the prior snapshot for inspection, but
  `included=false` excludes it from current totals until a matching success.
- Fleet `complete` requires every configured host to be fresh. Fleet
  `coverage_complete` additionally requires all host coverage to be complete.
- Repeated import replaces the host snapshot, never increments it. Different
  hosts add independently. Removing a host excludes it on activation.

The top-level `configuration_fingerprint` identifies the serialized fleet
configuration, including scheduling settings. Activating a different fingerprint
starts a new generation for all hosts. Changing only a source configuration on
a host leaves that generation intact. A failed refresh can therefore retain
a snapshot from the host's previous source configuration. Check the embedded
fingerprint when the distinction matters.

Configuration generations and per-host attempt serials fence old successes and
failures, including A-to-B-to-A config changes. Interrupted attempts remain
explicit after restart. Source errors and unknown protocol responses cannot
become successful zero snapshots. Fixed, allowlisted failure codes are retained;
raw stdout/stderr, SSH addresses and remote command text are not exported.

Output is bounded to 64 MiB per host and each invocation has a deadline. Killing
a timed-out SSH client does not prove the remote collector stopped immediately;
its existing source-config lock protects subsequent refreshes until it exits.
Remote collector results are never accepted after the timeout. No broad process
cleanup is used. The GUI must run orchestration away from its main actor.

## Verification

Run `fleet-sync` and inspect each host's `state`, `included`, `error`,
`snapshot.parser_version` and `snapshot.sources[].cache_hits`. Then run
`fleet-report` with the same configuration and store. A successful CLI exit
alone does not show that all collectors were updated.

The [validation record](minimal-validation.md) separates fixture tests from
native collection. See [operations](operations.md#shared-caches) for shared
cache troubleshooting, upgrades, rollback and trial limits.
