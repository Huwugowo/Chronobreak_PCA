# QB-REPLAY-034 execution checkpoint

Feature: `QB-REPLAY-034`
ExecPlan: `docs/exec-plans/qb-replay-034-journal-recovery.md`
Updated: 2026-12-07

## Current milestone

All three milestones are complete. The fixed desktop build recovered the supplied recording from a copy of the pre-fix cache.

## Active unit

None.

## Completed

- Read the supplied recording sidecars and reproduced the failure through the headless preparation executable on the current checkout and the preceding release build.
- Confirmed the source of the event fingerprint mismatch and tested the exact parser on the same captured bytes.
- Verified that an existing unavailable cache entry remains settled when opened with the diagnostic parser build. Reviewed and finalized the selective retry design.
- Enabled `serde_json` exact float parsing in the app target and verified the synthetic committed-journal regression fails under the original parser and passes with the fix, while rejecting a corrupt event fingerprint.
- Added the transactional v11 requeue in `Index::open_locked`. Normal background preparation recovered a settled failure after a writer restart, retained ready work and checked History facts, and resettled a corrupt source once.
- Ran the fixed executable against the copied pre-fix cache, verified the resulting replay projections and source hashes, and compared bounded import work and ready-projection reuse on both healthy preprod fixtures.

## In flight

None.

## Remaining

None for this feature.

## Verification

- Ignored isolated fixture `build/replay-details-repro-mcz9r8ls/` contains byte-for-byte copies of the seven supplied sidecars plus a generated one-second placeholder MP4. The captured media timeline was retained for native data preparation. Windows profile access and fixture creation used an approved run outside the sandbox.
- Native app build from the current checkout compiled with `cargo.exe build --offline --manifest-path app/src-tauri/Cargo.toml --bin league-replay-app`. That build and the preceding release at the same fixture accepted and projected a confirmed history loss with 12/9/10 KDA. Native journal preparation settled as unavailable with `event revision contract: InvalidShape`, zero retained commits and zero events. The first stored event fingerprint matches the recorded decimal and differs after the default parser changes it by one ULP.
- The diagnostic build with the same Cargo command plus `--features serde_json/float_roundtrip` imported through sequence 5,406 (10,005,221 bytes), retained 1,129 commits and 136 events, and completed one overlay source with 1,016 samples. It resolved 345 of 346 effective actor references including all 12 local champion kills. The remaining unresolved turret killer is a minion. Checked hashes of all seven fixture sidecars still matched the supplied originals.
- The same exact-parsing binary opened against the old isolated app cache and left the already-settled recording unavailable over the four-second observation. The clean candidate cache and pre-fix cache are under the fixture's `appdata-debug-exact/` and `appdata-debug/` directories.
- `cargo.exe test --offline --manifest-path app/src-tauri/Cargo.toml -- --test-threads=1` passed 246 tests with 13 opt-in tests ignored. Both new regressions passed along with the real preprod replay and checksum and manifest regressions. `cargo.exe fmt --manifest-path app/src-tauri/Cargo.toml -- --check`, `cargo.exe clippy --offline --manifest-path app/src-tauri/Cargo.toml --all-targets -- -D warnings`, and the fixed desktop binary build passed.
- `node.exe node_modules/vitest/vitest.mjs run --environment node src/components/ViewerScreen.test.tsx src/replayDataController.test.ts` from `app` passed 72 tests. The equivalent direct Vitest invocation bypassed the npm command logger's sandbox write restriction.
- Ran the fixed `league-replay-app.exe --prepare-library` against the supplied sidecar copies and `appdata-upgrade-727061e2`, a copy of the settled pre-fix cache. The existing v11 cache migrated from `user_version` 0 to 1 without a reset. It reached ready with a complete overlay in 5.12 seconds, with the same checked History loss and 12/9/10 KDA. Native index reads verified sequence 5,406 at byte 10,005,221, 1,129 commits, 136 events, 12 attributed local champion kills, and 1,016 playhead samples with all 10 scoreboard rows. The prepared overlay revision matched the recovered journal and the final playhead sample showed 12/9/10. All seven original and copied sidecar hashes matched before and after preparation.
- `real_preprod_index_measurements --ignored --nocapture --test-threads=1` compared three runs per build on the same fixtures in the debug profile. The 65- and 887-commit healthy journals took 3 and 28 bounded import pages in both builds. Median import time moved from 101.0 to 103.1 ms and 1,943.2 to 2,085.8 ms respectively. Both builds reused the ready projections with zero imported batches. Median reuse times were 4.9 to 3.2 ms and 5.8 to 4.6 ms. Logs are under the ignored fixture directory.

## Deviations

None.

## Decisions

Pre-fix and corrected parsing used the same fixture and separate app caches. Keep the fixture local. Add a synthetic checked-in regression without real player identifiers or real recording bytes.

## Blockers

None. The supplied sidecars and generated fixture media verify the native data path. Visual playback with the original recording MP4 was outside the available evidence.

## Next action

None.
