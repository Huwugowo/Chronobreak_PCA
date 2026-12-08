# League data acquisition and preparation

The recorder collects facts; the app prepares local read models ahead of the
screens that use them. Opening a view or seeking never requests League data.
Precise media/game clock calibration remains independent of event precision.

## Acquisition

Live `gamestats`, `playerlist`, and `eventdata` polling is deliberately retained.
Clock calibration, match/account association, timestamped events (including
multikills), and player snapshots with dead/alive and respawn state still come
from the existing Live Client collector. This change does not replace those
facts with minute-spaced match-history timeline frames. Replay APIs are unused.

The Live Client event collector compares each fetched body with the last
queue-admitted, strictly decoded body in the same source epoch. A byte-identical
repeat can reference that observation when every source event has an ID. The
writer checks the reference in queue order and commits fresh timing evidence
with empty revisions, or repeats the base response's normalization gap.
Changed bodies and bodies with unidentified events take the full path.
The cache owns at most one 4 MiB allocation, including spare buffer capacity,
separately from the writer queue. Oversized allocations take the full path.
The reference is transient. Source resets clear it, and journal progress
still advances only after the batch is flushed.

Committed checkpoint updates validate roster references transactionally using
shared immutable player payloads. They materialize a full current roster only
when a checkpoint snapshot is requested, including before serialization; source
resets also discard any pending roster. Index imports read the current epoch
without forcing a full roster after each commit. Journal writers reuse entry
and commit-frame serialization buffers, with growth requests capped at the
existing byte limits. Every commit retains its existing checksum, write, flush
and file-sync boundary, and stored journal/checkpoint formats are unchanged.

After recording closes, the service submits the confirmed match/account binding
to two independent acquisition paths:

- The existing finite EOG collector and its ledger remain in place. Its result is
  `league_result.json`.
- The history collector requests `/lol-match-history/v1/games/{gameId}`. It joins
  participants to identities by participant ID, requires the exact game ID and
  local PUUID, and normalizes accepted final facts into
  `league_history_result.json`. Boolean player wins determine the outcome, with a
  recognized team result as fallback. Conflicting local player/team results are rejected. Team wins,
  objective totals/first-objective flags, and available surrender indicators are
  retained. Missing values stay unknown; early-ending flags do not prove a remake.

History retries at 2, 5, 15, 30, 60, 120, then 300 second intervals. The bounded
24-job ledger `league_history_jobs.json` persists admission, the next attempt,
accepted results, and installation completion. It is written on transitions,
not every idle tick. Completed jobs make room for later games. If all 24 jobs are
still pending, the oldest is evicted so permanently unavailable matches cannot block new games.
The retained admission order and pending work survive a service restart; fetched
facts can be shared across recording splits of the same match/account. Credentials are never persisted. Requests are bounded
and use the existing single LCU HTTP permit.

Facts install atomically into the original directory allocation only after its
canonical recording/match identity is available. Removed directories are never
recreated. History is preferred when valid; EOG remains a fallback and its bytes
are preserved for comparison. Final match duration and acquisition receipts do
not replace the recorded video/game clock mapping. No end timestamp is invented
from game creation plus duration.

Ranked LP uses the same coordinator and ledger. A confirmed capture process end
starts at most four small current-notification GET attempts over 90 seconds for
ranked solo/duo or flex. Recording splits share that budget. Exact game, queue,
current account and a qualifying post-game cause are required. The first
accepted signed delta is persisted before guarded, no-overwrite installation of
`league_ranked_lp.json`. Capture publication and match results are independent
of LP availability. Unmatched or unavailable adjustments remain absent.

The optional LP receipt has its own targeted index update and never enters the
replay source fingerprint. Each paged History query looks up agreed LP in a
partial index by match group, including when the representative recording has
no receipt. A rebuilt cache recovers the scalar from the same local receipts.

LCU timeline acquisition is intentionally absent from this implementation: no
current feature needs its additional minute-spaced data, and it cannot replace
the useful live events/player states. Spell usage/cooldowns are not synthesized.

## Preparation and persistence

The app has a `--prepare-library <absolute library>` mode that starts before
Tauri initialization. It runs without a window, WebView, playback server, media
probe, or decoder. A packaged recorder launches its sibling app in this mode,
hidden and below normal process priority, and owns its lifetime. Without that
sibling executable, preparation runs when the app is opened.

An app-owned preparation task also observes the configured library. Both paths
share a local, disposable SQLite cache and a cross-process writer lock. WAL
readers remain independent. Preparation uses the captured `ApprovedRoot` final
path for cache identity, writer ownership and source reads, matching accepted UI
commands regardless of the configured Windows path spelling. It separately
revalidates the logical path against that captured approval before each unit,
so alias retargeting and directory replacement still invalidate work.
The cached catalog is bound to its captured approval; a different approval
requires full discovery even when only an incremental notification arrives.
Preparation checks pending card facts newest first in batches of up to 12
recordings before importing any full journal. It releases the writer after each
batch and notifies the desktop about checked facts that became available or
changed. Card freshness has its own source stamp and `history_ready` status.
Desktop preparation also notifies Match History when the catalog differs from
the accepted snapshot. History reconciles that snapshot and reruns the current
filtered page at its existing cursor. A new publication hint can interrupt replay
preparation between bounded units so an older replay import cannot delay new
card facts. Journal imports retain validated card facts between bounded batches.
A result or source change requires revalidation.
Each preparation unit streams at most 32 committed journal batches into one
atomic SQL transaction, or reconstructs one bounded overlay page, then releases
the writer and connection and yields without a fixed inter-unit delay. Every
journal commit still passes checksum, sequence, scope and checkpoint-state
validation, with cancellation/root checks before and after its SQL projection.
The unit publishes its final checkpoint and committed-prefix rows together;
interruption rolls back that unit, leaving the previous prefix resumable.
Prepared SQL statements are reused within the unit. No database connection is
retained across ownership boundaries, so cache reset cannot leave a worker
writing an obsolete database. Journal import reuses card facts only when the
checked source stamp, recording summary and media timeline still match. The
cache stores queryable projections, while the authoritative journal retains the
raw records. New imports do not populate the unused legacy `records` table.
Existing caches remain compatible and are not rebuilt for this change. The
preparer uses native filesystem notifications, coalesced over one second, to
refresh and prepare only affected published recordings. Idle ticks do not scan
the library, hash sources, or open SQLite. Unpublished live journal/manifest
writes require no preparation. Windows can also report a bundle directory
modified as its children change. A directory modification alone does not
request discovery. Bundle creation, removal and renames and changes to the
final metadata or video remain discovery hints. A targeted discovery that
finds no previously or currently published bundle stops before opening SQLite.
Clip inventory is never scanned by this worker.
Startup, root/cache replacement and notification errors/overflow request an
authoritative games scan. A five-minute recovery scan catches missed events or
filesystems without notifications. Recovery fingerprints each source once for
the cache readiness check and still checks completed overlays against their
committed revisions. Card preparation allows up to 150 ms for a writer handoff.
Sustained contention retains the dirty work with a five-second backoff. Each
bounded page checks ownership independently. Unchanged summaries keep their search
facts current when other recordings enter/leave the catalog. A bad recording
settles as unavailable for its source version without blocking later recordings.

Desktop journal decoding preserves the exact floating-point values used in
event fingerprints. The cache upgrade queues one background retry for settled
failures without a retained journal projection. Checked card facts and healthy
prepared sources stay current. A source that still fails settles through the
normal unavailable state.

Catalog identity depends on actual library membership/basic metadata, rather
than a window-specific admission token. Source fingerprints include both final
result files, metadata other than the saved flag, the observation manifest and
journal generation. A checked favorite change amends the accepted snapshot
under its existing token. The saved flag is independent of the catalog key.
History uses the accepted snapshot for saved flags and Favorites membership.
The observer skips SQLite work for a change limited to Saved on an already
prepared recording. UI admission checks the accepted snapshot and root.
Reset holds the same writer lock through quarantine/replacement; subsequent
preparation rebuilds from the recording sources. Source files remain authoritative.

Overlay and scoreboard samples are materialized in SQLite before a recording is
reported ready. Revision-bound continuation state makes preparation resumable;
a source change invalidates stale prepared rows. Persistent optional-data errors
settle as unavailable for that source version rather than endless UI polling.

## UI reads

Ordinary recording/catalog status commands are read-only. Explicit maintenance
remains a separate write operation. History queries, scopes, event windows and
overlay pages read local SQLite. The viewer mounts media independently and
reads final recording facts separately from timeline and overlay reads. A
checked facts change refreshes the matching viewer and affected History rows.
An LP-only receipt refreshes the displayed match group. Replay preparation
notices reuse healthy scopes, windows and overlay data on the same revision.
History queries start from the accepted snapshot while catalog status discovery
continues. Each query checks the exact catalog key in its SQLite read transaction.
The existing recording projection stores a compact History payload with final
outcome, card stats and participant display facts. The preparer publishes it with
the same checked result and source stamp. Existing caches gain the column in place
and keep their replay projections. A row prepared by an older build uses its
checked result until background preparation fills the compact payload.
The existing keyset cursor resumes a page shortened by the checked-facts input
budget from its last returned match.
Status polling refreshes queries when preparation changes. An early query that
encounters unavailable or incomplete data can catch up once after discovery.
Background refreshes retain the foreground loading state, and equal roster
contents retain their mounted nodes.
Known stale card facts are withheld until their source stamp is validated again.

At desktop startup, Data Dragon publishes the newest complete local manifest
cache before awaiting its online version check. A background patch check can
cache newer manifests for the next launch without changing the window's active
artwork URLs. When the requested patch lacks an icon, the route can immediately
serve an older icon whose manifest identity agrees with the requested asset. It
queues a background download for the exact patch. Requests with no cached icon
await the same queue, which shares one job per exact cache path, limits concurrent
downloads to six, and briefly backs off after a failure. Exact downloads are
published atomically. Fallback responses remain uncached, so a later lookup can
use the refreshed icon. Only exact-patch responses receive the immutable cache
directive. Empty History item slots make no artwork request.
Match History prepares approaching cards independently and
reveals each when its checked facts and local artwork are ready. After 400 ms an
approaching card can show available content and remain playable while late facts
or artwork settle.

Scoreboard enrichment begins during idle time after the compact replay overlay,
before the first TAB press. Its panel stays mounted while hidden so its existing
bounded asset preloader can warm icons; seek/playback work pauses preloading.
This does not promise that every remote icon is cached before opening a replay.
Missing assets continue to use the existing cached/placeholder behavior.

## Evidence and limits

Automated fixtures cover history identity/outcomes and restart-safe installation
without overwriting EOG, history precedence/fallback, background preparation
without a window, cached overlay equivalence, cache reset/restart, corrupt-source
isolation, and removed-bundle pruning. The existing recorder, backend, frontend
and shared-data suites exercise the surrounding contracts.

Actual League history availability, payload completeness, and in-game resource
impact still need observation in real games. No live-game performance or instant
availability claim follows from these fixture checks. Cold/new libraries can
still need initial preparation; UI reads do not cause that preparation.

Verification after the targeted review on 2026-11-03: all 573 frontend tests
passed; the app backend suite passed (172 tests, 10 explicitly ignored), as did
the recorder all-target/all-feature suite (270 library tests plus 13 binary/example
tests, 12 explicitly ignored) and 33 shared League-data tests. Fixtures include
native sidecar notifications, unchanged/unpublished idle behavior, targeted
preparation, writer contention/backoff and bounded history overflow after restart.
Type checking, frontend production build, Rust formatting and Clippy with warnings
denied passed. Hardware/packaged-runtime checks marked ignored were not run.
