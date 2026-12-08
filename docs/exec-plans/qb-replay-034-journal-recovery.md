# QB-REPLAY-034 Recover replays rejected during journal import

## Purpose

Chronobreak must display recorded events, playhead statistics, and the scoreboard for a valid recording whose journal contains a timestamp that requires correctly rounded JSON parsing. The same recording must recover through ordinary background preparation when an earlier app cached an import failure.

## Relevant planning-time architecture

The recorder serializes typed event revisions with a SHA-256 fingerprint of the normalized event JSON and a separate digest for the set of response variants. Actor attribution is excluded from the event fingerprint. The journal separately anchors the original bytes with checksummed commits, a media/run binding, and a committed position. See `league-data/src/observation/events.rs`, `league-data/src/observation/journal.rs`, and `app/src-tauri/src/league_index/import.rs`.

The desktop app and recorder-owned headless app mode share the native journal importer and v11 SQLite cache. Background preparation validates each source stamp and projects card facts before importing at most 32 committed batches per unit. `Index::open_locked` owns additive index migrations under the existing cross-process writer lease. Read-only replay commands consume the checked projections.

A failed import clears the journal projection and records `telemetry_status='unavailable'` with the source stamp. A later preparation skips an identical settled stamp. Checked card facts and final result reads remain independently available. Once the source imports completely, the app derives unambiguous bare-name actor links using the validated roster in the same source epoch. Replay and search consume these effective links.

## Scope and non-goals

Correct the desktop journal reader and give previously rejected journal projections one recovery attempt through normal preparation. Preserve the journal wire format, original fingerprints, strict validation, recorder acquisition path, and existing playback and notification contracts. Audio capture and additional EOG outcome interpretation belong to separate work.

## Exploration findings

In the affected journal, the first event is a `GameStart` at sequence 337. Its serialized `source_time` is `0.015173300169408321`. The app's current JSON parser reads that number as `0.01517330016940832`, an adjacent float that serializes differently. The stored fingerprint matches the recorded value. Recomputing the fingerprint after the lossy parse causes the revision contract check to reject the journal. Both post-game results validate, and Match History selects the confirmed history loss.

The cache does not retain the reason for an old unavailable import. The failed-import path leaves neither a cached journal header nor a committed position. Previously ready projections and later overlay failures have separate persisted state.

## Chosen design and rationale

Enable serde_json's `float_roundtrip` feature on the desktop app dependency. This gives both embedded and headless journal imports correctly rounded values through their existing shared decoder. The recorder is a separate build and retains its current dependency configuration. No additional parse, quantization, fallback hash, or source-format change is needed.

Add a one-time transaction in the writer-owned index initialization path. Record successful completion with the cache's SQLite `user_version`, which is independent of the existing v11 cache identity and filename. When the marker is absent, update only recordings with unavailable telemetry, a settled source stamp, no cached journal header, source identity, committed position or checkpoint, and zero recorded tail bytes. Change the telemetry status to pending and clear its source stamp. Leave their checked history stamps, result facts, and catalog data intact. Update the migration marker in the same transaction. An interruption must leave both changes unapplied or both committed. Keep steady-state writer opening to the existing readiness query and an inexpensive marker check.

Ordinary startup/recovery preparation reconciles pending entries through its existing scheduler. An actually corrupt or unavailable source settles again through the normal failure path, with no repeated requeue on later writer opens. Already-ready sources reuse their current projections and source revisions. The migration covers an upgrade from an older app to the corrected app. A downgrade that lets an older writer fail the same import again requires separate recovery. Do not add a polling or replay-open recovery path.

## Rejected alternatives and planning decisions

Changing, rounding, or trusting the stored fingerprint would weaken the existing invariant or break compatibility with valid journals already captured. Rewriting journals would disturb checksums and durable source authority. Bumping the cache filename/schema identity or clearing every recording would repeat unrelated work. Relaxing the actor validation would change attribution semantics even though bare-name links already derive after a successful import.

## Milestones

1. Reproduce the numeric failure in a small synthetic committed journal through the native replay preparation path. Enable exact parsing in the desktop app and demonstrate the original timestamp, event digest, and strict corrupt-source rejection.
2. Apply the one-time selective requeue. Exercise old failed, ready, and still-corrupt sources in one disposable cache. Confirm normal background preparation recovers the first, preserves the second, and settles the third once.
3. Run preparation and native replay reads against a disposable copy of the complete supplied sidecars. Verify final result, timeline, scoreboard and effective actor attribution, then run affected app baselines and compare healthy-source import work.

## Verification design

- Test in the app target's dependency graph, which enables the feature on the shared decoder. Add a small regression with a synthetic `GameStart` event at the exact affected decimal. Build the revision through the production tracker with the exact source number and commit it with the real journal writer. Prepare through the app importer and require the event and committed position. A valid commit with a wrong revision fingerprint must still be rejected. Reuse existing checksum/manifest corruption tests.
- Seed a pre-fix v11 cache with settled unavailable telemetry at the same source stamp. Include a healthy already-prepared recording and a permanently invalid source. Exercise the normal preparer entry point. Check that card facts remain current before and after the replay retry, the healthy source does not reimport, and reopening the writer does not requeue the invalid source again.
- Replay the seven sidecars supplied for the reported match, copied into a dedicated scratch library. Use a generated placeholder MP4 for a native data-path check when original media is unavailable, retaining the supplied timeline metadata. Assert the confirmed history loss and 12/9/10 KDA, manifest position at sequence 5,406, 136 events, a complete selected-source overlay and local kills resolved through effective actor references. Check the original and copied sidecar hashes before and after. Keep the originals and disposable copies out of Git.
- Run the native importer, preparation, and real preprod replay regressions, Rust app tests/format/strict Clippy, frontend viewer tests and canonical feature validation from `docs/development/VERIFICATION.md`.

## Performance and reliability gates

Compare healthy-source bounded imports on the same fixtures with baseline and candidate builds. Record imported batches, elapsed time, and reused projection behavior. Require the existing batch limit and a single journal pass, with no new polling, duplicate decode, full-cache rebuild, or added work during replay open. Demonstrate that writer restart and an uninterrupted migration produce the same result and that healthy entries retain their original prepared revisions.
