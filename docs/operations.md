# Local operation, qualification and rollback

The native app and collectors are trial builds. No hosted service or remote
daemon is installed. The app defaults to a five-minute refresh interval,
with separate [live metrics](recent-activity.md) settings. Collectors run only
when invoked. Closing the dashboard keeps the menu-bar app available.
Use the menu-bar **Quit Agent Usage** action to stop automatic refresh.

## Failure and freshness

A failed host retains its last-good snapshot. `failed_source_id`, when known,
identifies a controlled configured source label; it never contains a path,
session ID or body. The source view explicitly says it is displaying the previous
successful snapshot. Configuration/state/transport failures may have no source
ID. A subsequent success clears the failure details.

An active log can change during a scan. `source_changed_during_scan` is a
retryable failure: the previous snapshot remains available and the next refresh
retries. Unknown/missing sources are not replaced by zero. Removing logs followed
by a successful scan can reduce known historical usage; this is not a permanent
ledger.

Freshness uses the center's per-worker completion time minus any source reuse age. A slow peer cannot
renew the receipt time of a result that completed earlier. Hosts
are not sampled at one global instant. Activating a changed fleet configuration excludes
old-generation snapshots from current totals until matching collection succeeds.
A host-local source edit does not change the fleet generation. See the
[identity and inclusion rules](fleet.md#snapshot-and-failure-semantics).

## Shared caches

One host may be reached through the app bundle, a standalone CLI and SSH
from another coordinator. A lock prevents simultaneous writes. It cannot
prevent successive collectors with different parser versions or source
configuration fingerprints from invalidating each other's cache.

1. Inventory every configured executable, source config and cache path privately.
   Resolve aliases on the source machine. Compare `config-id --config PRIVATE_CONFIG`
   for each executable. This checks identity only. Read `parser_version` from
   a full collection or the embedded host snapshot. Recent binaries also
   expose `--version` without collecting. Neither version string identifies
   a unique build.
2. Before upgrading, save each distinct executable and its cache, the source and
   fleet configs, and a consistent backup of each coordinator store. Verify a
   candidate with a separate cache. For a bundled binary, preserve and verify
   the signed app as a unit.
3. Align every entry point sharing a cache. If different versions or source
   configurations must coexist, give them separate cache files. Directory
   locks still apply. Starting with 0.2.0, matching Fleet workers [share a
   snapshot](fleet.md#concurrent-coordinators). If `collection_busy` persists,
   check for older executables, direct collections or overlapping syncs on
   one coordinator store. Check `collection_timeout` separately.
4. Alternate refreshes from each coordinator, then check their saved reports
   after automatic refresh. Confirm the expected parser, host identity,
   source fingerprint and `fresh` state. Compare per-source hits, file counts
   and bytes read. Expect an initial rebuild after a version change.
5. Investigate repeated zero hits on unchanged JSONL files. Check that `cache`
   is set and the same file is being used. Active SQLite companions, including
   an empty WAL, intentionally prevent reuse. Do not delete journal files,
   change source journal mode or force a checkpoint to improve hit rates.

An upgrade can leave one coordinator fresh on an older parser. The p2b-20
rollout reproduced this with two entry points. After aligning them, alternating
and scheduled refreshes retained cache hits on both coordinators.

## Daily version audit

Run this once a day and after each rollout on a coordinator with one local
host. Use the same account, SSH aliases and known hosts as the app. Keep the
configuration, approved baseline and output in private directories outside Git.

```sh
python3 scripts/check-fleet-versions.py --config PRIVATE_FLEET_CONFIG --store PRIVATE_FLEET_DB --baseline PRIVATE_BASELINE --output PRIVATE_REPORT
```

The baseline is a JSON object with `collector_version`, `parser_version` and
`hosts` keyed by fleet host ID. Each host needs `collector`, the lowercase
SHA-256 of the approved executable at that host's fleet entry point. Optional
`extra` entries map a short label to `path` and `sha256`. Include every additional
SSH or app-owned collector path used by other centers, each UI executable and
the Mac bundle's Info.plist. Use absolute paths on the source host. Compute
hashes from tested artifacts after signing, separately per platform and package.
Record the reviewed revisions alongside the baseline. Never regenerate it
from unchecked installed files. Review it whenever routing or installations change.

The check hashes files in place, executes only the pinned local coordinator's
`fleet-report` and never starts a refresh or installs software. A zero exit
requires matching files, matching snapshot versions and fresh snapshots for
every host. Inspect `checked_at` to detect missed runs. Investigate
`mismatch`, `missing`, `unavailable`, `not_configured` and `untracked` separately.
For an offline host, restore connectivity and rerun before diagnosing drift.
Review the other centers' own reports after each deployment. This checks the
approved rollout, not whether a new upstream commit has been published.

## Store compatibility

The app-owned fleet store has SQLite `application_id=0x41555347`. The writable
store uses WAL and `synchronous=NORMAL`. These settings apply only to the
app-owned store. Schema 2
adds optional failed-source metadata. Schema 3 drops the per-host `fingerprint`
pin column. Opening for refresh upgrades schemas 0-2 transactionally while
retaining snapshots. Read-only reporting can read schemas 1-3 without migrating
them. Future unsupported schema versions are rejected.
Source databases are separate: this migration never applies to agent databases.

The JSON fleet envelope remains schema 1; `failed_source_id` is additive and
optional. Collector failure envelopes add optional `source_id`. Known tokens,
source status and completeness retain their existing meaning.

## Rollback procedure

1. Pause automatic refresh on all coordinators sharing the affected cache. Quit the custom app and let any in-flight collector invocation end. No broad
   process termination is needed; source-config locks are released on exit.
2. Preserve the current app, private connection configuration, fleet configuration,
   per-host collector configurations and app-owned fleet store together. For an online state copy, use SQLite's backup operation; do
   not copy a live main DB while ignoring its WAL. Do not copy or alter source
   agent databases for this procedure.
3. Restore a previously qualified app and its paired private state backup to
   their original local locations. Keep the newer state separately until the
   rollback is verified. An older collector that cannot open the current schema needs
   its paired older-schema backup, not an attempted in-place schema downgrade.
4. Open the restored app and check host identities, last-success times and known
   totals before refreshing. A read-only report with the older bundled collector
   and its paired backup has been exercised successfully.
5. Restore standalone and SSH entry points sharing the cache to compatible versions. Restore the matching cache or let it rebuild. Resume scheduling and repeat the shared-cache checks.
6. To stop using this fork entirely, quit it and use the original application.
   The custom bundle identifier, app-support directory and collector directories
   are separate; the original app/settings have not been replaced. Collector
   configuration and generated state can remain private for later reuse.

## Qualification evidence and remaining window

See [native validation](minimal-validation.md) for the latest checks and
[the evidence map](validation-matrix.md) for the remaining release gates.
The earlier observation campaign used finite private observers for host
state and resource samples. The extended trial is paused. No observer needs
to be installed or started for ordinary operation.

The original trial targets were a warm successful
four-host refresh within 30 seconds, idle UI CPU below 5% after startup and user
interaction settle, UI RSS below 512 MiB, and local collector peak RSS below
1 GiB. Cold parsing and explicit offline timeouts are assessed separately;
per-host invocation deadlines remain configured independently. Early warm and idle samples met these targets on the earlier build. Startup/interaction CPU
spikes are not idle samples. The full observation window and resource trend must
still be audited before claiming trial completion.

Private configurations, host inventories, samples, usage values, snapshots,
rollback artifacts and screenshots remain outside the public repository.

## Single-host identity

Single-host UI snapshots are bound to the current configuration fingerprint.
The readonly `config-id --config PRIVATE_CONFIG` command computes the collector
identity without opening source directories or databases. The UI validates a
received/restored snapshot against that identity and only then atomically
publishes its local snapshot. Failed reads preserve the prior file; a changed
configuration cannot reuse it as current data. Local UI refreshes share an OS
lock through validation/publication.
