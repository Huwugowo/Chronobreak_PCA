# How prepared match data reaches the screen

Reviewed on 25 November 2026 against `25782e8`. The [proposed consumption contract](../product/league-data-contract.md#consumption-and-presentation) describes the intended experience. The findings below come from the current source, checked-in tests and existing production WebView traces.

## What the player sees on launch

The first Match History card can appear in pieces even when the recorder supplied everything. History can render a playable summary from the filesystem snapshot before it receives the checked SQLite row. Until that row arrives, it can draw empty stat and roster slots. The first page query also waits for every page of catalog status checks, including recordings outside the visible page. Once the row and artwork URLs exist, the card mounts images with lazy loading and asynchronous decoding. A valid disk cache or a ready Data Dragon manifest does not establish that the pixels are on screen. [Card selection and fields](../../app/src/components/LibraryScreen.tsx#L241) · [History query admission](../../app/src/historyController.ts#L140) · [Catalog status reads](../../app/src-tauri/src/league_index_commands.rs#L302) · [Local artwork startup](../../app/src-tauri/src/ddragon.rs#L68)

The 25 November empty-artwork-cache comparison isolates part of that experience. Its probe followed the Master Yi card in a two-recording library. It checked for CS 136, ten roster images, item art, image completion, successful-image decoding and a subsequent paint opportunity. All four cold baseline runs resolved 22 images. Times below are milliseconds from launch.

| Cold baseline run | CS marker present | Card visible | Images decoded | Complete paint opportunity |
| --- | ---: | ---: | ---: | ---: |
| 1 | 979 | 997 | 1,444 | 1,474 |
| 2 | 1,001 | 1,018 | 1,487 | 1,517 |
| 3 | 1,065 | 1,083 | 1,501 | 1,533 |
| 4 | 1,093 | 1,111 | 2,447 | 2,476 |

The CS marker preceded visibility every time. Attributing the following delay to database loading would misdiagnose this fixture. The bounded-reveal prototype still exposed incomplete content on all four cold runs and was removed. The separate final-build comparison also had a cold run with CS at 982 ms and decoded images at 5,360 ms despite a seeded disk artwork cache. Neither trace separates local delivery, scheduling and decode costs. For the next `QB-UI-006` comparison, record when each visible card’s checked fields, expected image URLs and decoded assets become available. Compare time to usable paint, visible incomplete frames and time to a usable partial card under failure. Track the slow runs alongside the median. The fixture’s ten portraits are an expectation for this match only. Raw reports are `build/history-readiness-jP7AZ8/report.json` and `build/history-readiness-lj4WqY/report.json`. [Recorded comparisons and fixture conditions](../../feature-list.json)

## What changes after the library opens

| Interaction | Current behavior and its consequence |
| --- | --- |
| A new match finishes | The preparer discovers the changed bundle and commits inexpensive card facts before it imports journals or constructs replay overlays. The desktop emits the catalog and prepared-data notifications after that preparation tick returns. A settled History window can therefore wait for replay work to learn about an already-queryable card. An independent refresh can see it sooner. Publish the checked membership/card change at its own commit boundary. The open page must still validate the part against its current library. [Card commit and subsequent replay loop](../../app/src-tauri/src/league_preparation.rs#L393) · [Desktop notification](../../app/src-tauri/src/league_preparation.rs#L173) |
| A late result or LP value arrives | The writer can target one recording. The desktop receives media IDs, and History refreshes its current page if any ID belongs to the accepted library. Group keys and equal roster/stat values already preserve mounted elements. A changed outcome can legitimately move a match into a filtered result. An LP-only change to an off-page match has no such effect on an unfiltered page. Use that distinction when deciding which consumer needs another read. [Prepared event handler](../../app/src/historyController.ts#L103) · [Stable card fields](../../app/src/components/LibraryScreen.tsx#L310) · [LP rendering regression](../../app/src/components/LibraryScreen.test.tsx) |
| Favorite or delete one part | The star responds immediately and the write persists the selected part’s saved flag. In the favorite integration fixture, success still incurs another snapshot scan, catalog check, History query and managed-clip reconciliation. The card and artwork survive. The mutation guard also reconciles partial failures, stale selections and other writers. Preserve that protection. A future narrower refresh should prove it can acknowledge a saved change without invalidating unrelated content. Delete must recheck protection and the actual remaining parts. Independent exported clips survive source deletion. [Favorite request counts and DOM assertions](../../app/src/App.saved.test.tsx#L160) · [Native save and delete](../../app/src-tauri/src/library.rs#L980) · [Mutation ownership](../../app/src-tauri/src/library_coordinator.rs#L813) · [Clip ownership](../architecture/media-library.md) |
| Filter, page and return from replay | Committed criteria already query a bounded, grouped SQLite page. Stale responses are rejected and the previous result is identified while updating. Typing into the champion picker works on local suggestions. Two settled replay round trips in the favorite fixture incurred zero additional scans, status checks, History queries or clip reconciliations and retained the card and images. A catalog change during replay is reconciled on return. Scroll and keyboard-focus restoration on an ordinary History round trip still need an explicit observation. [Query and cursor admission](../../app/src/historyController.ts#L112) · [Native History query](../../app/src-tauri/src/league_index_commands.rs#L383) · [Deferred catalog refresh](../../app/src/App.tsx#L562) · [Round-trip assertions](../../app/src/App.saved.test.tsx#L179) |

One further cost is worth measuring before changing storage. History builds display fields from the indexed summary and result on each read. On the recorded-roster fallback, stats and participants independently select the same latest checked observation. Reusing that selection could simplify the reader. Nothing in the paint traces attributes the artwork delay to this work. [History row construction](../../app/src-tauri/src/league_index/query.rs#L766)

## What happens in replay

Opening a part validates its media identity and time mapping, then mounts the player independently of League details. Within the details path, the controller awaits the selected recording’s final/context sidecar read before checking its journal revision or requesting the first event window. A slow optional result can hold up an already-prepared timeline. A selected-media notification repeats the facts and status reads even when only an unrelated field changed. If the journal revision is healthy and unchanged, the current controller already retains its scopes, event window and overlay pages. Let timeline and final facts become available independently and keep usable details visible through a narrow update. [Player and details startup](../../app/src/components/ViewerScreen.tsx#L267) · [Facts and readiness ordering](../../app/src/replayDataController.ts#L127) · [Native facts read](../../app/src-tauri/src/league_index_commands.rs#L572) · [Revision reuse tests](../../app/src/replayDataController.test.ts#L88)

A seek within loaded coverage already resolves the overlay from the selected source in memory. Moving the viewport beyond the loaded event window can require another bounded query. Keep the distinction between the requested thumb position and the frame actually presented. One remaining limit is that the compact lookup can keep returning the last sample after a recording gap, and the scoreboard’s “latest recorded observation” label gives no age. Matrix T08 provides the rule for explaining such evidence. A historical value can carry its observation time or coverage without inventing a new sampling cadence. [Event windows](../../app/src/replayDataController.ts#L219) · [Overlay lookup](../../app/src/replayOverlayController.ts#L52) · [Scoreboard caption](../../app/src/components/ReplayScoreboard.tsx#L136) · [Frame authority](../architecture/replay-time.md)

The six paired Graves scrubs recorded under `QB-REPLAY-028` illustrate the measurement choice. Median release-to-dispatch improved from 52.4 to 19.1 ms, while release-to-exact-frame went from 102.1 to 106.3 ms. Both builds showed all six target frames. Drag durations and native dispatch counts differed, so the small comparison establishes neither a playback speedup nor a cause for the difference. [Recorded seek evidence](../../feature-list.json)

## Smallest useful follow-up

For `QB-UI-006`, use the existing first-paint fixture to test whether preparing the visible card’s local images earlier actually removes incomplete frames. Keep the slow/offline case playable and a second ready card independently visible. For `QB-LIB-041`, start with History open and settled, then publish a new matched fixture while deliberately holding replay preparation. The new card should become usable while replay work is still held, and an older card should keep its images and focus. These two observations distinguish a browser presentation problem from a delayed publication signal. Both can be tested using the existing recorder output, index and playback path.

## November 30 artwork and card measurements

The archived 5,390 ms completed-card run had facts at 982 ms and decoded
artwork at 5,360 ms. Its isolated cache started with the 16.22.1 icons. The app
downloaded 28 matching paths under 16.23.1, with new PNG writes spanning 3,977 ms.
All 28 paths already existed in the seeded older patch. Several roster portraits
were in the final burst. The cache rollover added network fetches to the apparent
local-image delay. These timestamps cannot apportion the remaining time between
HTTP, rendering and decoding. Evidence is in `build/history-readiness-lj4WqY`.

The release baseline and candidate both exited during Windows profile
initialization before opening WebView in the managed session. A side-by-side
browser fixture exercised the real Match History component at `25782e8` and on the
current tree. Both arms used the same predecoded Ahri champion icon and item art
and received the same checked card facts at a controlled delay. Frames below are
animation-frame observations of visible content and image readiness. Complete
presentation also required successful browser image decode. Earlier sequential
trials had one-second animation-frame gaps. The three pairs per scenario below
had maximum gaps of 17–20 ms.

| Check | Baseline median | Candidate median |
| --- | ---: | ---: |
| First visible, 140 ms facts | 6 ms | 154 ms |
| Complete, 140 ms facts | 170 ms | 169 ms |
| Visible incomplete frames, 140 ms facts | 9 | 0 |
| First visible, 550 ms facts | 11 ms | 428 ms |
| Complete, 550 ms facts | 581 ms | 581 ms |
| Visible incomplete frames, 550 ms facts | 33 | 8 |

The slow case exercises the playable partial card. The browser fixture isolates
renderer behavior on warm local assets. The current production cold/warm timing
comparison remains blocked. The raw browser samples and temporary fixture are
under `build/history-presentation-browser-20261130`.

## November 30 production follow-up

The regular Windows session reached production WebView on an isolated library
with 80 distinct matches and two intact replay journals. The initial fully prepared
History page needed 3,078,233 bytes of checked inputs. The old reader rejected it
at its 2 MiB input limit, leaving only the basic cards. The reader now returns a
short page with a continuation cursor. A native regression traverses a dense
50-match result across that boundary and verifies the entire order.

Across the three cold-empty exploratory runs per arm, median incomplete frames
fell from 59 to 37 and median time to complete presentation rose from 3,254 to
3,904 ms. The first cold rollover pair completed in 5,944 versus 3,624 ms and
observed 205 versus 46 incomplete frames. The candidate populated exact-patch
artwork. Warm baseline failures and intervening rebuild activity prevent a
completion claim from this run. Raw observations are in
`build/history-presentation-x5mLAl/report.json`.

The release probe `tools/library_benchmark/history_presentation.mjs` runs a
short matched comparison by default. Its additional recording bundles use the
same two fixture templates, with fewer oversized result payloads so the legacy
baseline can return a valid warmed page. It records launch-to-first-visible and
launch-to-settled-presentation times, sampled incomplete frames, available
images and settled placeholders. It also checks rollover fills the exact patch
cache and exercises replay navigation with the settled warm cards.

The post-fix production run captured 11 of 12 launches from one matched pair per
scenario. Times are milliseconds from process launch. Each timed sample covered
seven viewport cards.

| Scenario | Cache | First visible, baseline → candidate | Complete, baseline → candidate | Incomplete frames, baseline → candidate |
| --- | --- | ---: | ---: | ---: |
| Initially empty | Cold | 2646 → 2613 | 4366 → 3412 | 100 → 47 |
| Initially empty | Warm | 944 → 1078 | 1666 → 1394 | 40 → 19 |
| Missing artwork | Cold | 2082 → 2551 | 4275 → 5233 | 129 → 161 |
| Patch rollover | Cold | 2114 → 2584 | 8077 → 8016 | 351 → 326 |
| Patch rollover | Warm | 754 → 877 | 2089 → 1227 | 77 → 21 |

Both cold missing-artwork arms settled with 20 placeholders. The warm candidate
for this scenario hit the launch deadline before WebView attachment. All other
warm launches passed the replay round trip, and both rollover builds populated
exact-patch Akali artwork. The slower cold missing-artwork result and absent warm
observation leave the performance gate open. Raw observations are in
`build/history-presentation-V4llmZ/report.json`.
