# DeepSeek Harness JSONL adapter

`dsh-jsonl` reads DeepSeek Harness (DSH) session-event logs from explicitly
configured directories, normally `$DSH_HOME/sessions` (default
`~/.dsh/sessions`). It emits agent `dsh`. It does not read the projcache under
`~/.dsh/storages` or credentials, and never uses or exports message content or
tool arguments.

```json
{"id":"dsh-main","adapter":"dsh-jsonl","paths":["REPLACE_WITH_PRIVATE_DSH_SESSIONS_DIRECTORY"]}
```

Paths must be absolute in the private configuration. Collection uses the same
explicit-path, overlap, lock, cache, and last-good rules as other adapters.
Discovery looks only at `~/.dsh/sessions` (and `DSH_HOME/sessions` when that
override is included).

## Format and identity

- The directory is walked recursively. A candidate is a file whose basename
  starts with `session` and ends in `.jsonl` or `.jsonl.zstd`; this matches
  current `session.v4.jsonl.zstd` and older generations without treating
  unrelated DSH JSON as usage. Headers with version 0–4 are accepted; an
  unknown future version fails with `unsupported_session_version`.
- `.jsonl.zstd` is a concatenation of Zstandard frames, not one frame. Frames
  are decoded as a stream. When DSH is appending, fully decoded records are
  counted and a cut final frame sets `pending_files` with
  `coverage_complete=false`; the next scan reparses the whole file after it
  changes. `source_changed_during_scan` still protects a changing regular file.
- Usage comes only from `assistant/message` and `compaction/summary`. For the
  former, the route is `data.message.source.{provider,model}`; for the latter it
  is `data.{provider,model}`.
- `inputTokens` is uncached input. `reasoningTokens` is an optional subset of
  `outputTokens`; subtract it before publishing the mutually exclusive output
  bucket. In the observed v0–v3 schema `cacheWriteTokens` and `totalTokens` are
  commonly absent; for those versions a missing cache bucket is zero and a
  present `totalTokens` must equal input + caches + output. In v4 a missing
  cache bucket is inferred zero only when `totalTokens - outputTokens` equals
  the known prompt buckets. If a total is missing with an unreported cache
  bucket, or a reported total leaves extra prompt tokens unexplained, the
  record increments `unclassified_usage_records` and contributes no guessed
  tokens or messages. A last-generation `totalTokens` cannot be less than the
  output or the known prompt; with both cache buckets present it must equal
  their sum with input and output (reasoning is already inside output).
- Each metered `assistant/message` or `compaction/summary` is one known message
  (response/API call). A reported all-zero usage still counts once.
  `compaction/summary` is included because it is a billed call that DSH's own
  session totals omit.
- The stable identity is `data.message.id` for an assistant message and
  `data.compactionId` for a summary. DSH preserves these across fork and
  migration copies; both the object id and the identity are hashed, never
  exported. For a v0 message without the wrapper (`data.content` plus
  `data.provenance`), the deterministic id
  `legacy-message:<sessionId>:<seq>` matches the id assigned by DSH's v0→v1
  migration. If an event lacks an id entirely, a fallback identity is derived
  from kind, time, turn, step, raw model/provider, and the five normalized
  buckets; sequence is deliberately absent so a copy with renumbered sequence
  deduplicates too. Identical copies count once; conflicting tokens, model,
  provider, day, or hour fail as `conflicting_replay`. Seeded forks therefore
  need no prefix subtraction. Deduplication is per configured source ID: put
  all copied DSH roots for one host in a single source entry, as with
  WorkBuddy.
- The provider is exported as a deterministic `provider-<12 hex>` hash label
  (the same convention as OpenClaw; it is not salted anonymity). Model labels
  follow the [model naming policy](automatic-model-names-design.md).
  Millisecond `time` values become Asia/Singapore days and hours; a missing or
  invalid time leaves the row unallocated and increments `missing_time_records`.

## Coverage boundaries

- `assistant/attempt` is a failed, retried, or cancelled model attempt that can
  be billed; it increments `failed_call_records` and its tokens are not added.
  A `assistant/message` marked `interrupted: true` without usage also increments
  `failed_call_records`. Any other `assistant/message` without usage increments
  `unclassified_usage_records`.
- `session/title-llm-request` and `web/deepseek-search-llm-request` log model
  calls without recording usage. Each increments
  `unclassified_usage_records`; these counts are per parsed file and may repeat
  for copied fork events. `compaction/summary` with `llmStreamCall: true` but no
  usage has the same gap. Raw gap counters count occurrences; a copied event can
  repeat them even though its tokens deduplicate.
- In the v0/v1 top-level chunk format, `assistant/chunk` records are never
  counted as usage directly. A message's `sourceEventSeqs` (or, when absent,
  the same turn/step) marks its completed stream; remaining chunk groups become
  one `failed_call_records` gap each, so an abandoned stream is not reported
  complete. In v2–v4 streaming is embedded in `assistant/message` /
  `assistant/attempt` `stream` arrays and the settled event is the authority.
  Other non-usage event types are skipped. A not-yet-handled event type
  containing a key with `usage` in its name (case-insensitive, at any depth)
  fails with `unsupported_usage_record` rather than silently disappearing. This
  avoids treating unrelated `maxTokens` configuration fields as usage.
- Invalid counts, negative/non-integer tokens, reasoning greater than output,
  a contradictory reported total, malformed complete JSON lines, and duplicate
  identities with conflicting accounting fail explicitly. Only this adapter's
  truncated-final-frame case turns a read error into a pending-file gap.

The adapter does not populate `execution_role` from DSH metadata yet. That
dimension remains unknown rather than being guessed from directory names or
agent presets.

## Evidence boundary

Synthetic tests exercise the real parser, collector, and zstd reader: disjoint
buckets, provider hashing, time bucketing, stable-id deduplication across a
seeded fork, seq-insensitive fallback identity, warm-cache reuse, v0–v3 legacy
optional-cache/legacy-provenance forms, orphan and referenced chunk groups,
unprovable cache splits, missing time, zero-token messages, compaction
summaries, attempts and unmetered requests, invalid usage, conflicting replays,
and a truncated final frame that heals on the next scan. Frozen local DSH
0.3.0-rc.3 (v4) and earlier v0 corpora both matched independent raw-event
aggregation for message counts and all five token buckets. The only uncovered
calls observed there were title/search requests without usage. No Windows
qualification or upstream parity claim is made.

The implementation was written independently after reviewing the public DSH
0.3.0-rc.3 event types and the MIT-licensed tokscale-core `dsh` parser at
`2d64ec420e696486278e2190d1a1cef663008589`. No parser code was copied; unlike
that parser, this adapter rejects malformed complete lines and surfaces failed
attempts, unmetered requests, and truncated frames as explicit coverage.
