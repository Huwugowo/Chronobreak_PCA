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

The release probe `tools/library_benchmark/history_presentation.mjs` runs one
scenario per invocation, with a cold and warm launch for each build. The runner
stops starting samples when fewer than 15 seconds remain in its 55-second
budget. Its additional recording bundles use the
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

## November 30 compact History and artwork follow-up

Ordinary misses and patch refreshes now share a six-permit artwork queue keyed
by exact cache path. A foreground miss can join an existing refresh, and a
failed job backs off for both paths. The card leaves item IDs of zero as empty
slots. The legacy build made ten item-0 requests across the seven observed
cards, including in the available-artwork scenarios.

The indexed Master Yi fixture result used 99,176 bytes, including 76,451 bytes
of source facts and 20,220 bytes of normalized team data. A History card used
1,385 bytes of that result's compact facts. The first 50 rows of the prepared
80-match library used 61,934 bytes of summary and compact facts, down from
1,857,993 bytes with full results. The compact fields share the SQLite recording
row and source stamp. Existing caches keep their replay projections and acquire
the compact fields during background preparation. The dense 50-match test
admitted one full page at 92,250 bytes. Its 4,981,800-byte legacy inputs required
continuation. The legacy-cache upgrade fixture retained ready replay data.

The revised WebView probe compares fixture values, participant names and teams,
local markers, seven item slots, artwork URLs, and successful image decode.
Only the missing case accepts the expected failed Akali portraits. The legacy
arm also verifies that its item-0 requests resolve to visually empty slots.
It records WebView attachment and confirms the isolated profile is released
after graceful close before relaunch. Two alternating pairs per scenario
completed all 24 launches and 12 warm replay round trips. Each sample checked
seven cards and decoded 99 images, or 89 with 10 expected Akali placeholders.

| Scenario | Cache | First visible, baseline → candidate (ms) | Complete, baseline → candidate (ms) | Incomplete frames, baseline → candidate |
| --- | --- | ---: | ---: | ---: |
| Initially empty | Cold | 2243 → 2698 | 5583 → 3448 | 198.5 → 45 |
| Initially empty | Warm | 827 → 1080 | 1470 → 1129 | 35 → 2 |
| Missing artwork | Cold | 2171 → 2657 | 4218 → 4240 | 119.5 → 94 |
| Missing artwork | Warm | 923 → 908 | 2793 → 2787 | 109 → 94 |
| Patch rollover | Cold | 2200 → 2794 | 3129 → 3194 | 52.5 → 24 |
| Patch rollover | Warm | 974 → 1080 | 1518 → 1105 | 30 → 1 |

One empty-cache baseline pair took 7,943 ms to complete cold versus 3,577 ms
for the candidate. The other took 3,223 versus 3,319 ms. The cold median is
sensitive to that baseline outlier. Missing-artwork cold completion was within
63 ms in both pairs. The previous 958 ms regression and pre-WebView warm
timeout did not recur. The new launches exited cleanly and released their
profiles, which removes one possible source of the earlier timeout. Its
original cause is undetermined. Cold first visibility remained 400–600 ms
later, and the 400 ms reveal setting is still in effect. The raw matrix and
launch diagnostics are in `build/history-presentation-ElTFAs`.

An additional missing-artwork pair captured the Akali request in WebView
resource timings. Each launch made one browser request for the portrait
shared by ten image nodes. The request took 2,028–2,050 ms, and the last card
settled 4–13 ms after it ended. A direct Windows curl request through the
fixture proxy reproduced the connection refusal in 2,032 ms. This explains
the remaining missing-artwork wait in both builds. The shared download queue
regression covers multiple backend callers independently of WebView request
coalescing. See `build/history-presentation-zigSSl/report.json`.

The native app suite passed 242 tests with 13 opt-in tests ignored. Type
checking, all 647 frontend tests, the production desktop build, Rust formatting
and strict Clippy passed.

## November 30 cold startup follow-up

Cached-artwork traces on the same 80-match fixture put the first candidate
History query at 17–28 ms. Its first cards entered layout at about 2.37 s and
the checked facts arrived about 700–830 ms later. Cold library refresh itself
took 1.37–1.48 s. The roughly eight-second baseline outlier reproduced with
`index preparation already owned` in stderr. The earlier empty-cache outlier
reported the same collision. The worker waited five seconds before retrying.
See `build/history-presentation-WdY75q/report.json` and
`build/history-presentation-I7IORA/report.json`.

Preparation now publishes checked facts in newest-first batches of up to 12
recordings, uses one SQLite writer per batch, and releases that writer before
notifying the UI. It allows up to 150 ms for a short writer handoff while
keeping the existing backoff for sustained contention. The 400 ms card reveal
deadline stays in effect.

Seven final matched comparisons took 12.8–21.0 s each. All 28 launches and 14
warm replay returns verified fixture values, participant order and identity,
item slots, decoded artwork, and the intended missing-artwork placeholder.
Every launch released its WebView profile. Five cold launches exceeded the
runner's graceful-close budget after measurement and used its PID-scoped
termination fallback before warm launch. Times below are milliseconds from
process launch. Each pair uses the original baseline and the final build.

| Artwork | Pair | Cold first visible | Cold complete | Warm first visible | Warm complete |
| --- | --- | ---: | ---: | ---: | ---: |
| Cached | `1BGQXV` | 2133 → 2408 | 2814 → 2474 | 740 → 1027 | 1468 → 1048 |
| Missing | `BcG6fs` | 2094 → 2279 | 4120 → 4113 | 708 → 919 | 2764 → 2787 |
| Empty | `1dEbx6` | 2102 → 2384 | 7759 → 2483 | 733 → 1053 | 1140 → 1070 |
| Rollover | `PiJ3YC` | 2071 → 2238 | 2962 → 2253 | 945 → 1020 | 1504 → 1070 |

Both empty-cache baseline trials hit writer contention. The reversed pair
(`GDoTrw`) took 8,432/3,582 ms to complete cold. The baseline in the additional
cached (`idkL3q`) and rollover (`X6mBBB`) pairs hit the same race. In the first
cached pair the candidate took 1,354 ms to attach to WebView, compared with
310 ms in the repeat. No final candidate reported the writer collision or
timed out. With missing artwork the checked facts arrived 726 ms earlier
cold, and the browser still needed about two seconds for its single missing
portrait request. Reports are under `build/history-presentation-<pair>`.

The native app suite passed 244 tests with 13 opt-in tests ignored, including
checks for early batch visibility and the bounded writer handoff. Type
checking, the desktop production build, Rust formatting, and strict Clippy
passed. First visible cards still appeared later in the steady comparisons,
keeping the responsiveness criterion open.
