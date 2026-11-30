# QB-LIB-042 targeted favorite reconciliation

## Purpose

Saving one recording should immediately fill its star. Once the write succeeds,
History should keep its current cards, images and position. A Favorites result
should change when the save changes which match groups qualify. Playback, deletion
protection and actions on other cards should continue using the accepted library.

## Relevant architecture

`App.toggleSaved` supplies the optimistic intent. `LibraryController.mutate`
reconciles through a fresh snapshot on normal completion. The native
`LibraryCoordinator` checks the current root, origin and snapshot and holds the
process-local mutation permit. `LibraryMutation` adds cross-process exclusion
and handle-bound directory authority. `library::save_game` atomically replaces
the strict metadata document. `MutationCompletion` invalidates the snapshot on
drop, including error and abandoned outcomes. Delete and retention consult live
metadata while holding mutation authority.

The History page reads from the same accepted snapshot and joins a disposable SQL
catalog. The existing SQL saved predicate counts a group if any part is saved.
The catalog key also hashes the save flag today. Both foreground and background
catalog reconciliation can write saved values derived from their own snapshots.
Managed-clip headers already demonstrate guarded publication of known fields
without obtaining a new token for the entire library.

## Scope

Apply the targeted result to save and unsave. Use the existing metadata file,
lease, snapshot, notification and query channels. Keep the general mutation and
their failure reconciliation paths available for uncertain outcomes and for
operations such as deletion. Treat `docs/product/league-data-contract.md` as the
presentation acceptance contract.

## Design

1. Add a save-specific method to `LibraryCoordinator`. Capture the selected
   part's expected media ID, validate it against live strict metadata under the
   existing mutation lease, and persist the flag with the existing atomic
   writer. Use an equal flag as a successful no-op after validation. Preserve
   conservative invalidation until the method reconciles the exact current root,
   token and media ID under the publication lock. Update that part's summary
   in the canonical snapshot and return the checked part identity and flag.
   A stale or failed amendment follows the existing invalidation and refresh
   behavior. Keep the native write and canonical publication within the existing
   mutation ownership boundary.
2. Use the accepted snapshot's saved membership in production History queries.
   Keep the catalog key tied to immutable membership and query-affecting core
   facts. Exclude the save flag so an unrelated preparation owner cannot make a
   valid History query fail by reconciling an earlier snapshot. Supply the saved
   group keys when the Favorites predicate is present and derive the displayed
   saved value for returned parts from the query's accepted snapshot. Preserve
   filtering and keyset paging in SQL. Keep the on-disk schema and existing rows
   readable. Legacy saved-column values have no authority over the production
   query following a save.
3. Apply a checked result to the frontend's accepted snapshot at the same token.
   Navigation can suppress a notice. It cannot suppress canonical reconciliation
   for a still-current snapshot. A failed, superseded or incomplete result uses
   the existing refresh and optimistic rollback. Keep existing card and image
   nodes. Match History should retain its context and pending work across the
   known save. Increment its query generation if an outstanding Favorites read
   could publish membership from before the save. A settled unfiltered page, or
   a group whose saved membership is unchanged, requires zero additional
   queries. Use one ordinary query when an affected Favorites page needs to
   admit a group, replace rows or repair its cursor. A settled last page can
   remove the last saved group's row in memory if its cursor remains valid.
4. Keep a watcher mismatch pending while the process-local mutation permit is
   held. Recompare against the accepted snapshot. The app's own saved update
   matches its reconciled snapshot. An external change can legitimately differ
   and still follows the existing catalog notification. Root replacement,
   deletion, clip changes and independent incoming recordings keep their own
   invalidation paths.

## Alternatives considered

Updating only the star would leave retention protection and filtering with
different notions of Saved. Changing the indexed scalar during the save would
still allow an older preparation snapshot to write it back. Publishing a new
snapshot token after a known scalar change would restart work tied to the old
token. The targeted amendment keeps the accepted inventory and supplies saved
membership from the same authority as the action controls.

## Milestones

1. Implement the native acknowledgement and test it against existing exclusion,
   stale-media and uncertain-completion paths.
2. Route the Favorites query through accepted saved membership and cover split
   parts, cursor ordering and competing cache owners with temporary libraries.
3. Integrate frontend acknowledgement and watcher reconciliation. Count calls
   and check retained card, image and focus identity.
4. Run the required component checks and a production WebView observation when
   the Windows environment supports the disposable test launch.

## Verification and gates

- The native save regression checks a guarded save, a repeat save, a stale
  replacement and an attempt to delete a saved part using the same still-valid
  token. Run the existing cross-process save/delete/retention tests and require
  uncertain outcomes to invalidate as before.
- The query regression keeps an older background snapshot, changes a part's
  saved value, reconciles from the older owner, and checks a supported Favorites
  page using the accepted newer snapshot. Cover multiple parts and more than one
  page. A failed save leaves the accepted membership truthful.
- Extend `App.saved.test.tsx` to count successful and failed requests. With an
  unchanged library, an ordinary save generates zero additional scans, catalog
  checks, History queries or managed-clip reconciliations. A Favorites query is
  allowed where membership changes require it. Keep the existing round-trip,
  optimistic rollback and artwork assertions. Add watcher overlap and stale
  navigation cases where the ordinary fixtures do not already cover them.
- Run `cargo test --manifest-path app/src-tauri/Cargo.toml`, the applicable Rust
  format and strict Clippy checks, `npm run test --prefix app`,
  `npm run build --prefix app` and canonical validation. Any destructive fixture
  uses a dedicated temporary library. Require the existing source, root and
  cross-process ownership checks to pass.
