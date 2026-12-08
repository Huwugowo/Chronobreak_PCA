//! Window-independent, resumable preparation. No media decoder or WebView is needed.
use crate::{
    league_index::{self, ImportProgress, Index, RankedLpProjection},
    library,
    playback_file::ApprovedRoot,
};
use anyhow::{Context, Result, ensure};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tauri::{Emitter, Manager};

mod changes;
use changes::{Changes, Watch};

const HISTORY_PREPARATION_BATCH: usize = 12;

#[derive(Default)]
struct Preparation {
    approved: Option<ApprovedRoot>,
    games: Option<Vec<library::GameSummary>>,
    completed: HashMap<PathBuf, (String, ImportProgress)>,
    facts: HashMap<PathBuf, [u8; 32]>,
    ranked_lp: HashMap<String, (String, Option<i32>)>,
    catalog_changed: bool,
    announced_catalog_token: Option<String>,
}

enum PreparedNotice<'a> {
    Catalog,
    Facts(&'a [String]),
    RankedLp(&'a [String]),
}

impl Preparation {
    fn observe_ranked_lp(
        &mut self,
        projections: Vec<RankedLpProjection>,
        announce_first: bool,
        full: bool,
    ) -> Vec<String> {
        let mut changed = Vec::new();
        for RankedLpProjection {
            bundle,
            media,
            delta,
            updated,
        } in projections
        {
            // A separate headless worker may already have projected the receipt.
            // Compare with our previous observation before treating a hint as a no-op.
            let previous = self.ranked_lp.get(&bundle).filter(|(id, _)| id == &media);
            if updated
                || match previous {
                    Some((_, previous)) => *previous != delta,
                    None => announce_first && (!full || delta.is_some()),
                }
            {
                changed.push(media.clone());
            }
            if previous.is_some() || !full || delta.is_some() {
                self.ranked_lp.insert(bundle, (media, delta));
            }
        }
        changed
    }
}

struct Background {
    root: PathBuf,
    cache: PathBuf,
    state: Preparation,
    watch: Option<Watch>,
    approved: Option<ApprovedRoot>,
    retry: Changes,
    next_attempt: Instant,
    next_rescan: Instant,
    clips_changed: bool,
    clip_ids: BTreeSet<crate::clip_bundle::ClipId>,
}
impl Background {
    fn new(root: PathBuf, cache: PathBuf) -> Self {
        Self {
            watch: None,
            root,
            cache,
            state: Preparation::default(),
            approved: None,
            retry: Changes::all(),
            next_attempt: Instant::now(),
            next_rescan: Instant::now() + Duration::from_secs(300),
            clips_changed: false,
            clip_ids: BTreeSet::new(),
        }
    }
    async fn tick(&mut self, stop: &Arc<AtomicBool>) -> Result<Vec<String>> {
        self.tick_with_notice(stop, |_, _| {}).await
    }

    async fn tick_with_notice(
        &mut self,
        stop: &Arc<AtomicBool>,
        notice: impl FnMut(&mut Preparation, PreparedNotice<'_>) + Send,
    ) -> Result<Vec<String>> {
        let now = Instant::now();
        if now < self.next_attempt {
            return Ok(Vec::new());
        }
        let mut changes = std::mem::take(&mut self.retry);
        if let Some(watch) = &self.watch {
            changes.merge(watch.take());
        }
        changes.rescan |= changes.cache_created;
        self.clips_changed |= changes.clips;
        self.clip_ids.append(&mut changes.clip_ids);
        if self.clips_changed || self.clip_ids.len() > changes::CLIP_HINT_LIMIT {
            self.clips_changed = true;
            self.clip_ids.clear();
        }
        // Native notifications can overflow or be unavailable on network storage.
        // A rare authoritative rescan also recovers missed external edits.
        let rescan_due = now >= self.next_rescan;
        if rescan_due {
            changes = Changes::all();
            self.next_rescan = now + Duration::from_secs(300);
        }
        if !changes.rescan {
            changes.bundles.retain(|bundle, discover| {
                *discover
                    || self
                        .state
                        .games
                        .as_ref()
                        .is_some_and(|games| games.iter().any(|game| &game.timestamp == bundle))
            });
        }
        if changes.is_empty() {
            return Ok(Vec::new());
        }
        let approved = ApprovedRoot::new(&self.root);
        if let Ok(root) = &approved
            && (rescan_due || self.approved.as_ref() != Some(root))
        {
            self.watch = Watch::new(&self.root, root.path(), &self.cache).ok();
            self.approved = Some(root.clone());
            changes = Changes::all();
        }
        let result = match approved {
            Ok(_) => {
                prepare_with_notice(
                    &self.root,
                    &self.cache,
                    stop,
                    &mut self.state,
                    &changes,
                    notice,
                    || self.watch.as_ref().is_some_and(Watch::has_publication),
                )
                .await
            }
            Err(error) => Err(error),
        };
        if result.is_err() || result.as_ref().is_ok_and(|(_, paused)| *paused) {
            // Keep hints across writer contention/transient errors; never spin.
            self.retry.merge(changes);
            if result.is_err() {
                self.next_attempt = Instant::now() + Duration::from_secs(5);
            }
        }
        result.map(|(replay, _)| replay)
    }
}

pub(crate) struct Owner(Arc<AtomicBool>);
impl Drop for Owner {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

fn publish_catalog(app: &tauri::AppHandle, logical_root: &Path, preparation: &mut Preparation) {
    if !preparation.catalog_changed {
        return;
    }
    let state = app.state::<crate::AppState>();
    if logical_root != state.roots.output_directory() {
        return;
    }
    // Keep the comparison out of the interval between a save's disk write and publication.
    let Ok(_mutation) = state.library.mutation_permit() else {
        return;
    };
    let Some((root, snapshot, _)) = state.library.selected_snapshot(logical_root) else {
        return;
    };
    if preparation.approved.as_ref() == Some(&root)
        && preparation
            .games
            .as_deref()
            .is_some_and(|games| same_catalog(games, &snapshot.games))
    {
        preparation.catalog_changed = false;
        preparation.announced_catalog_token = None;
    } else if preparation.announced_catalog_token.as_ref() != Some(&snapshot.token)
        && app.emit("library-catalog-changed", &snapshot.token).is_ok()
    {
        preparation.announced_catalog_token = Some(snapshot.token.clone());
    }
}

fn same_catalog(previous: &[library::GameSummary], current: &[library::GameSummary]) -> bool {
    previous.len() == current.len()
        && previous.iter().zip(current).all(|(previous, current)| {
            if previous == current {
                return true;
            }
            let mut comparable = previous.clone();
            comparable.keystone_id = current.keystone_id;
            comparable.league_result = current.league_result;
            &comparable == current
        })
}

pub(crate) fn start(app: tauri::AppHandle) -> Owner {
    let stop = Arc::new(AtomicBool::new(false));
    let cancel = Arc::clone(&stop);
    tauri::async_runtime::spawn(async move {
        let mut background: Option<Background> = None;
        while !cancel.load(Ordering::Acquire) {
            let (root, cache) = {
                let state = app.state::<crate::AppState>();
                (
                    state.roots.output_directory(),
                    state.league_index_cache.clone(),
                )
            };
            if background
                .as_ref()
                .is_none_or(|b| b.root != root || b.cache != cache)
            {
                background = Some(Background::new(root, cache));
            }
            if let Some(background) = &mut background {
                let logical_root = background.root.clone();
                let result = background
                    .tick_with_notice(&cancel, |preparation, notice| {
                        if logical_root != app.state::<crate::AppState>().roots.output_directory() {
                            return;
                        }
                        match notice {
                            PreparedNotice::Catalog => {
                                publish_catalog(&app, &logical_root, preparation)
                            }
                            PreparedNotice::Facts(media) => {
                                let _ = app.emit("league-recording-facts-prepared", media);
                            }
                            PreparedNotice::RankedLp(media) => {
                                let _ = app.emit("league-ranked-lp-prepared", media);
                            }
                        }
                    })
                    .await;
                let state = app.state::<crate::AppState>();
                if background.root != state.roots.output_directory() {
                    continue;
                }
                publish_catalog(&app, &logical_root, &mut background.state);
                if (background.clips_changed || !background.clip_ids.is_empty())
                    && let Some((root, snapshot, headers)) =
                        state.library.selected_snapshot(&background.root)
                {
                    let games_changed =
                        background.state.announced_catalog_token.as_ref() == Some(&snapshot.token);
                    let full = std::mem::take(&mut background.clips_changed);
                    let clip_ids = std::mem::take(&mut background.clip_ids);
                    let clips_changed = if (full || !clip_ids.is_empty()) && !games_changed {
                        let accepted = Arc::clone(&snapshot);
                        tokio::task::spawn_blocking(move || {
                            if full {
                                library::clip_discovery_changed(&root, &accepted, &headers)
                            } else {
                                library::managed_clip_hints_changed(
                                    &root, &accepted, &headers, clip_ids,
                                )
                            }
                        })
                        .await
                        .is_ok_and(|result| result.unwrap_or(true))
                    } else {
                        false
                    };
                    if clips_changed {
                        let _ = app.emit("library-catalog-changed", &snapshot.token);
                    }
                }
                match result {
                    Ok(media)
                        if !media.is_empty()
                            && background.root == state.roots.output_directory() =>
                    {
                        let _ = app.emit("league-data-prepared", media);
                    }
                    Ok(_) => {}
                    Err(error) => eprintln!("Chronobreak background preparation: {error}"),
                }
            }
            // Coalesce bursts. Idle ticks do not open files or SQLite.
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    });
    Owner(stop)
}

async fn prepare_ranked_lp(
    root: &Path,
    cache: &Path,
    stop: &Arc<AtomicBool>,
    state: &mut Preparation,
    changes: &Changes,
) -> Result<Vec<String>> {
    if changes.ranked_lp.is_empty() {
        return Ok(Vec::new());
    }
    let root = root.to_owned();
    let cache = cache.to_owned();
    let bundles = changes.ranked_lp.clone();
    let previous = state.approved.clone();
    let stop = Arc::clone(stop);
    let projections = tokio::task::spawn_blocking(move || {
        ensure!(!stop.load(Ordering::Acquire), "preparation stopped");
        let approved = ApprovedRoot::new(&root)?;
        ensure!(
            previous.as_ref() == Some(&approved),
            "preparation root changed"
        );
        let index = Index::open(&cache, approved.path())?;
        index.refresh_ranked_lp(&approved, &bundles, false)
    })
    .await??;
    Ok(state.observe_ranked_lp(projections, true, false))
}

#[cfg(test)]
async fn prepare(
    root: &Path,
    cache: &Path,
    stop: &Arc<AtomicBool>,
    state: &mut Preparation,
    changes: &Changes,
) -> Result<Vec<String>> {
    let mut ranked_lp = Vec::new();
    let (mut replay, _) = prepare_with_notice(
        root,
        cache,
        stop,
        state,
        changes,
        |_, notice| {
            if let PreparedNotice::RankedLp(changed) = notice {
                ranked_lp.extend_from_slice(changed);
            }
        },
        || false,
    )
    .await?;
    replay.extend(ranked_lp);
    Ok(replay)
}

async fn prepare_with_notice(
    root: &Path,
    cache: &Path,
    stop: &Arc<AtomicBool>,
    state: &mut Preparation,
    changes: &Changes,
    mut notice: impl FnMut(&mut Preparation, PreparedNotice<'_>) + Send,
    publication_pending: impl Fn() -> bool + Send,
) -> Result<(Vec<String>, bool)> {
    if changes.is_empty() {
        return Ok((Vec::new(), false));
    }
    let targets = changes
        .bundles
        .iter()
        .filter(|(bundle, discover)| {
            **discover
                || state
                    .games
                    .as_ref()
                    .is_some_and(|games| games.iter().any(|g| &g.timestamp == *bundle))
        })
        .map(|(bundle, _)| bundle.clone())
        .collect::<Vec<_>>();
    if !changes.rescan && targets.is_empty() {
        let ranked_lp = prepare_ranked_lp(root, cache, stop, state, changes).await?;
        if !ranked_lp.is_empty() {
            notice(state, PreparedNotice::RankedLp(&ranked_lp));
        }
        return Ok((Vec::new(), false));
    }
    let path = root.to_owned();
    let cancelled = Arc::clone(stop);
    let cached = state.games.clone();
    let previous_root = state.approved.clone();
    let full = changes.rescan || cached.is_none();
    let refresh = targets.clone();
    let previous_stamps = state
        .approved
        .as_ref()
        .filter(|_| !full && changes.ranked_lp.is_empty())
        .map(|approved| {
            refresh
                .iter()
                .filter_map(|bundle| {
                    let directory = approved.path().join("games").join(bundle);
                    state
                        .completed
                        .get(&directory)
                        .map(|(stamp, _)| (bundle.clone(), stamp.clone()))
                })
                .collect::<HashMap<_, _>>()
        })
        .unwrap_or_default();
    let discovery = tokio::task::spawn_blocking(move || {
        let approved = ApprovedRoot::new(&path)?;
        let full = full || previous_root.as_ref() != Some(&approved);
        let mut saved_only = !full && !refresh.is_empty() && previous_stamps.len() == refresh.len();
        ensure!(!cancelled.load(Ordering::Acquire), "preparation stopped");
        let games = if full {
            // Preparation does not need clip inventory, storage usage, or media probes.
            library::published_games(approved.path(), || {
                ensure!(!cancelled.load(Ordering::Acquire), "preparation stopped");
                Ok(())
            })?
        } else {
            let mut games = cached.unwrap_or_default();
            let mut affected = false;
            for bundle in refresh {
                ensure!(!cancelled.load(Ordering::Acquire), "preparation stopped");
                let published = library::published_game(approved.path(), &bundle);
                if saved_only {
                    saved_only = published
                        .as_ref()
                        .zip(games.iter().find(|game| game.timestamp == bundle))
                        .is_some_and(|(next, previous)| {
                            if next.saved == previous.saved {
                                return false;
                            }
                            let mut old = previous.clone();
                            old.saved = next.saved;
                            old == *next
                                && league_index::source_stamp(
                                    &approved.path().join("games").join(&bundle),
                                )
                                .is_ok_and(|stamp| stamp == previous_stamps[&bundle])
                        });
                }
                let previous_count = games.len();
                games.retain(|game| game.timestamp != bundle);
                affected |= games.len() != previous_count || published.is_some();
                games.extend(published);
            }
            if !affected {
                return Ok(None);
            }
            games.sort_by(library::compare_games);
            games
        };
        Ok::<_, anyhow::Error>(Some((approved, games, path, full, saved_only)))
    })
    .await??;
    let Some((approved, games, logical_root, full, saved_only)) = discovery else {
        // A directory can exist long before either final file is published.
        let ranked_lp = prepare_ranked_lp(root, cache, stop, state, changes).await?;
        if !ranked_lp.is_empty() {
            notice(state, PreparedNotice::RankedLp(&ranked_lp));
        }
        return Ok((Vec::new(), false));
    };
    if saved_only {
        state.games = Some(games);
        state.catalog_changed = true;
        notice(state, PreparedNotice::Catalog);
        return Ok((Vec::new(), false));
    }
    // Share the UI's approved identity for cache ownership and source reads.
    // Keep the configured path separately so alias retargeting still invalidates work.
    let library_root = approved.path().to_owned();
    let games = Arc::new(games);
    let mut changed = Vec::new();
    // Reconcile even an empty library. A fresh UI and the headless helper use
    // the same stable catalog identity, independent of UI admission tokens.
    let projected_lp = {
        let root = library_root.clone();
        let cache = cache.to_owned();
        let games = Arc::clone(&games);
        let lp_targets = changes.ranked_lp.clone();
        let approved = approved.clone();
        let logical_root = logical_root.clone();
        let cancelled = Arc::clone(stop);
        tokio::task::spawn_blocking(move || {
            let check = || {
                ensure!(!cancelled.load(Ordering::Acquire), "preparation stopped");
                ensure!(
                    ApprovedRoot::new(&logical_root)? == approved,
                    "preparation root changed"
                );
                Ok(())
            };
            let mut index = Index::open_for_card_preparation(&cache, root.as_path(), &check)?;
            index.reconcile(&games, "background")?;
            if full || !lp_targets.is_empty() {
                index.refresh_ranked_lp(&approved, &lp_targets, full)
            } else {
                Ok(Vec::new())
            }
        })
        .await??
    };
    // Keep the previous catalog on writer contention so retries still see a
    // pending removal as a change.
    let same_root = state.approved.as_ref() == Some(&approved);
    if !same_root {
        state.completed.clear();
        state.facts.clear();
        state.ranked_lp.clear();
    } else {
        let bundles: HashSet<_> = games
            .iter()
            .map(|game| std::ffi::OsStr::new(&game.timestamp))
            .collect();
        state.completed.retain(|directory, _| {
            directory
                .file_name()
                .is_some_and(|name| bundles.contains(name))
        });
        state.facts.retain(|directory, _| {
            directory
                .file_name()
                .is_some_and(|name| bundles.contains(name))
        });
        state
            .ranked_lp
            .retain(|bundle, _| bundles.contains(std::ffi::OsStr::new(bundle)));
    }
    state.catalog_changed |= !same_root
        || !state
            .games
            .as_deref()
            .is_some_and(|previous| same_catalog(previous, &games));
    state.approved = Some(approved.clone());
    state.games = Some(Arc::unwrap_or_clone(games));
    let targets = targets.into_iter().collect::<HashSet<_>>();
    let candidates = state
        .games
        .iter()
        .flatten()
        .filter(|game| full || targets.contains(&game.timestamp))
        .cloned()
        .collect::<Vec<_>>();
    // The accepted order is newest first. Publish checked facts as each
    // bounded batch finishes, before touching any recording's journal.
    let mut current = Vec::new();
    for batch in candidates.chunks(HISTORY_PREPARATION_BATCH) {
        let root = approved.clone();
        let logical_root = logical_root.clone();
        let cache = cache.to_owned();
        let batch = batch
            .iter()
            .map(|game| {
                let directory = root.path().join("games").join(&game.timestamp);
                let completed = state
                    .completed
                    .get(&directory)
                    .map(|(stamp, _)| stamp.clone());
                (game.clone(), directory, completed)
            })
            .collect::<Vec<_>>();
        let cancelled = Arc::clone(stop);
        let pending = tokio::task::spawn_blocking(move || {
            let check = || {
                ensure!(!cancelled.load(Ordering::Acquire), "preparation stopped");
                ensure!(
                    ApprovedRoot::new(&logical_root)? == root,
                    "preparation root changed"
                );
                Ok(())
            };
            let mut index = Index::open_for_card_preparation(&cache, root.path(), &check)?;
            let mut pending = Vec::with_capacity(batch.len());
            for (game, directory, completed) in batch {
                check()?;
                let (stamp, facts) = match league_index::preparation_stamps(&directory) {
                    Ok(stamps) => stamps,
                    Err(error) => {
                        eprintln!("Chronobreak source preparation deferred: {error}");
                        continue;
                    }
                };
                let restoring = completed.as_ref() == Some(&stamp);
                if restoring && index.preparation_is_current(&game, &stamp).unwrap_or(false) {
                    continue;
                }
                let updated = match index.history_recording(root.path(), &game, false, &check) {
                    Ok(source) => (source.stamp == stamp).then_some(source.history_updated),
                    Err(error) => {
                        check()?;
                        eprintln!("Chronobreak card facts unavailable: {error}");
                        None
                    }
                };
                pending.push((game, directory, stamp, facts, restoring, updated));
            }
            Ok::<_, anyhow::Error>(pending)
        })
        .await??;
        let mut changed_facts = Vec::new();
        for (game, directory, stamp, facts, restoring, updated) in pending {
            if let Some(updated) = updated
                && state
                    .facts
                    .insert(directory.clone(), facts)
                    .map_or(updated, |previous| previous != facts)
                && let Some(media) = &game.media_id
            {
                changed_facts.push(media.as_str().to_owned());
            }
            current.push((game, directory, stamp, restoring));
        }
        if !changed_facts.is_empty() {
            notice(state, PreparedNotice::Facts(&changed_facts));
        }
        tokio::task::yield_now().await;
    }
    let ranked_lp = state.observe_ranked_lp(projected_lp, same_root, full);
    notice(state, PreparedNotice::Catalog);
    if !ranked_lp.is_empty() {
        notice(state, PreparedNotice::RankedLp(&ranked_lp));
    }
    for (game, directory, stamp, restoring) in current {
        if stop.load(Ordering::Acquire) {
            break;
        }
        loop {
            if publication_pending() {
                return Ok((changed, true));
            }
            let root = approved.clone();
            let library_root = library_root.clone();
            let logical_root = logical_root.clone();
            let cache = cache.to_owned();
            let game = game.clone();
            let cancelled = Arc::clone(stop);
            let result = tokio::task::spawn_blocking(move || {
                let check = || {
                    ensure!(!cancelled.load(Ordering::Acquire), "preparation stopped");
                    ensure!(
                        ApprovedRoot::new(&logical_root)? == root,
                        "preparation root changed"
                    );
                    Ok(())
                };
                check()?;
                let mut index = Index::open(&cache, library_root.as_path())?;
                let media = game
                    .media_id
                    .as_ref()
                    .context("recording media unavailable")?;
                match index.prepare_recording(library_root.as_path(), &game, &check) {
                    Ok(false) => return Ok(None),
                    Ok(true) => {}
                    Err(error) => {
                        check()?;
                        index.preparation_failed(library_root.as_path(), &game)?;
                        eprintln!("Chronobreak optional recording data unavailable: {error}");
                    }
                }
                index.progress(media, 0).map(Some)
            })
            .await?;
            match result {
                Ok(Some(progress)) => {
                    if restoring
                        || state
                            .completed
                            .get(&directory)
                            .is_none_or(|(_, previous)| previous != &progress)
                    {
                        changed.push(progress.media_id.as_str().to_owned());
                    }
                    state
                        .completed
                        .insert(directory.clone(), (stamp.clone(), progress));
                    break;
                }
                Ok(None) => {}
                Err(error) => {
                    return Err(error);
                }
            }
            if stop.load(Ordering::Acquire) {
                break;
            }
            // The writer and connection have been released. Cooperate with
            // other work without imposing a delay for every committed prefix.
            tokio::task::yield_now().await;
        }
    }
    Ok((changed, false))
}

/// Called before Tauri startup, so the recorder can prepare data while the window is closed.
pub fn headless(args: &[std::ffi::OsString]) -> Result<()> {
    ensure!(
        args.len() == 2,
        "expected --prepare-library <absolute library>"
    );
    let root = PathBuf::from(&args[1]);
    ensure!(root.is_absolute(), "library must be absolute");
    let data = crate::config::preparation_data_directory()?;
    std::fs::create_dir_all(&data)?;
    let lock_path = data.join("league-preparation-owner.lock");
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)?;
    ensure!(
        !std::fs::symlink_metadata(&lock_path)?.is_symlink(),
        "preparation lock type"
    );
    if lock.try_lock().is_err() {
        return Ok(());
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .context("preparation runtime")?;
    runtime.block_on(async {
        let stop = Arc::new(AtomicBool::new(false));
        let mut background = Background::new(root.clone(), data.join("league-index"));
        loop {
            if let Err(error) = background.tick(&stop).await {
                eprintln!("Chronobreak headless preparation: {error}");
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::league_index::{HistoryQuery, OverlayQuery, ScopeQuery};
    use chronobreak_replay_time::MediaId;

    #[tokio::test]
    async fn saved_only_notification_updates_catalog_comparison_without_opening_the_index() {
        let directory = tempfile::tempdir().unwrap();
        let root = ApprovedRoot::new(directory.path()).unwrap();
        let cache = tempfile::tempdir().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        library::tests::write_matched_game(root.path(), "100", "2026-08-06T10:00:00Z", false);
        let mut state = Preparation::default();
        prepare(
            root.path(),
            cache.path(),
            &stop,
            &mut state,
            &Changes::all(),
        )
        .await
        .unwrap();
        let old = state.games.as_ref().unwrap().clone();
        let _writer = Index::open(cache.path(), root.path()).unwrap();
        let owner = crate::library_mutation::LibraryMutation::acquire(root.path(), &root).unwrap();
        library::save_game(&owner, "100", true).unwrap();
        drop(owner);
        let mut changes = Changes::default();
        changes.bundles.insert("100".into(), true);
        let mut catalog_notice = false;
        let (replay, paused) = prepare_with_notice(
            root.path(),
            cache.path(),
            &stop,
            &mut state,
            &changes,
            |_, notice| {
                catalog_notice |= matches!(notice, PreparedNotice::Catalog);
            },
            || false,
        )
        .await
        .unwrap();
        let new = state.games.as_ref().unwrap();
        assert!(catalog_notice && replay.is_empty() && !paused);
        assert!(new[0].saved && !same_catalog(&old, new));
        let acknowledged =
            library::build_library_snapshot(root.path(), "", "scan".into(), || Ok(())).unwrap();
        assert!(same_catalog(&acknowledged.games, new));
        assert_eq!(
            league_index::catalog_key(&old).unwrap(),
            acknowledged.catalog_key
        );
    }

    #[tokio::test]
    async fn publishes_newest_checked_cards_before_older_cards() {
        let directory = tempfile::tempdir().unwrap();
        let root = ApprovedRoot::new(directory.path()).unwrap();
        let cache = tempfile::tempdir().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let count = HISTORY_PREPARATION_BATCH + 1;
        for i in 0..count {
            library::tests::write_matched_game_with_media(
                root.path(),
                &(100 + i).to_string(),
                &format!("2026-08-06T10:{i:02}:00Z"),
                false,
                &MediaId::new_v4(),
                &(9007199254740993_u64 + i as u64).to_string(),
            );
        }
        let mut state = Preparation::default();
        let mut published = 0;
        prepare_with_notice(
            root.path(),
            cache.path(),
            &stop,
            &mut state,
            &Changes::all(),
            |_, notice| {
                let PreparedNotice::Facts(changed) = notice else {
                    return;
                };
                let writer = Index::open(cache.path(), root.path()).unwrap();
                drop(writer);
                let page = Index::reader(cache.path(), root.path())
                    .unwrap()
                    .history(
                        &HistoryQuery {
                            limit: count as u16,
                            ..Default::default()
                        },
                        count,
                    )
                    .unwrap();
                assert_eq!(page.rows.len(), count);
                assert_eq!(
                    changed.len(),
                    if published == 0 {
                        HISTORY_PREPARATION_BATCH
                    } else {
                        1
                    }
                );
                published += changed.len();
                for (i, row) in page.rows.iter().enumerate() {
                    assert_eq!(row.game.timestamp, (100 + count - 1 - i).to_string());
                    assert_eq!(row.history_ready, i < published);
                }
            },
            || true,
        )
        .await
        .unwrap();
        assert_eq!(published, count);
    }

    #[test]
    fn card_preparation_waits_for_short_writer_handoff() {
        let directory = tempfile::tempdir().unwrap();
        let root = ApprovedRoot::new(directory.path()).unwrap();
        let cache = tempfile::tempdir().unwrap();
        let owner = Index::open(cache.path(), root.path()).unwrap();
        let (contended, observed) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            let (cache, root) = (cache.path(), root.path());
            let preparation = scope.spawn(move || {
                let checks = std::cell::Cell::new(0);
                Index::open_for_card_preparation(cache, root, &|| {
                    let count = checks.get();
                    checks.set(count + 1);
                    if count == 1 {
                        contended.send(()).unwrap();
                        released.recv_timeout(Duration::from_secs(1)).unwrap();
                    }
                    Ok(())
                })
                .is_ok()
            });
            observed.recv_timeout(Duration::from_secs(1)).unwrap();
            drop(owner);
            release.send(()).unwrap();
            assert!(preparation.join().unwrap());
        });
    }

    #[tokio::test]
    async fn card_notification_precedes_replay_and_survives_a_new_publication_hint() {
        let directory = tempfile::tempdir().unwrap();
        let root = ApprovedRoot::new(directory.path()).unwrap();
        let cache = tempfile::tempdir().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let mut state = Preparation::default();
        library::tests::write_matched_game(root.path(), "100", "2026-08-06T10:00:00Z", true);
        prepare(
            root.path(),
            cache.path(),
            &stop,
            &mut state,
            &Changes::all(),
        )
        .await
        .unwrap();
        assert!(std::mem::take(&mut state.catalog_changed));
        let query = HistoryQuery {
            limit: 1,
            ..Default::default()
        };
        let original = Index::reader(cache.path(), root.path())
            .unwrap()
            .history(&query, 1)
            .unwrap();
        let existing_group = original.rows[0].game.match_group.clone();
        assert!(original.next.is_none());
        let new_media = MediaId::new_v4();
        let split_media = MediaId::new_v4();
        library::tests::write_matched_game_with_media(
            root.path(),
            "101",
            "2026-08-05T10:00:00Z",
            false,
            &new_media,
            "9007199254740994",
        );
        library::tests::write_matched_game_with_media(
            root.path(),
            "102",
            "2026-08-07T10:00:00Z",
            false,
            &split_media,
            "9007199254740993",
        );
        let mut hints = Changes::default();
        hints
            .bundles
            .extend([("101".into(), true), ("102".into(), true)]);
        let mut notified = false;
        let (replay, paused) = prepare_with_notice(
            root.path(),
            cache.path(),
            &stop,
            &mut state,
            &hints,
            |state, notice| {
                if !matches!(notice, PreparedNotice::Catalog) {
                    return;
                }
                assert!(state.catalog_changed);
                let snapshot =
                    library::build_library_snapshot(root.path(), "", "scan".into(), || Ok(()))
                        .unwrap();
                let reader = Index::reader(cache.path(), root.path()).unwrap();
                reader.require_catalog(&snapshot.catalog_key).unwrap();
                let history = |query: &HistoryQuery| {
                    reader
                        .history_for_snapshot(query, snapshot.match_count, &snapshot)
                        .unwrap()
                };
                assert_eq!(snapshot.match_count, 2);
                assert_eq!(
                    snapshot
                        .games
                        .iter()
                        .filter(|game| game.match_group == existing_group)
                        .count(),
                    2
                );
                for game in &snapshot.games {
                    let progress = reader.prepared_progress(root.path(), game).unwrap();
                    assert!(progress.history_ready);
                    let expected = if game.timestamp == "100" {
                        "ready"
                    } else {
                        "pending"
                    };
                    assert_eq!(progress.status, expected);
                }
                let first = history(&query);
                assert_eq!(first.rows[0].game.match_group, existing_group);
                let second = history(&HistoryQuery {
                    after: first.next,
                    ..query.clone()
                });
                assert_eq!(second.rows[0].media_id, new_media);
                assert!(second.next.is_none());
                let favorites = history(&HistoryQuery {
                    saved_only: Some(true),
                    ..query.clone()
                });
                assert_eq!(favorites.rows.len(), 1);
                assert_eq!(favorites.rows[0].game.match_group, existing_group);
                assert!(favorites.next.is_none());
                notified = true;
            },
            || true,
        )
        .await
        .unwrap();
        assert!(notified && paused && replay.is_empty());
        assert_eq!(
            prepare(root.path(), cache.path(), &stop, &mut state, &hints)
                .await
                .unwrap()
                .len(),
            2
        );
    }

    #[tokio::test]
    async fn ranked_lp_hints_announce_headless_projection_once_per_value() {
        use chronobreak_league_data::{RANKED_LP_FILE, RankedLp};

        let directory = tempfile::tempdir().unwrap();
        let root = ApprovedRoot::new(directory.path()).unwrap();
        let cache = tempfile::tempdir().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let bundle =
            library::tests::write_matched_game(root.path(), "100", "2026-08-05T10:00:00Z", false);
        let context_path = bundle.join("league_match.json");
        let mut context: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&context_path).unwrap()).unwrap();
        context["queue_id"] = 420.into();
        std::fs::write(context_path, serde_json::to_vec(&context).unwrap()).unwrap();

        let mut desktop = Preparation::default();
        prepare(
            root.path(),
            cache.path(),
            &stop,
            &mut desktop,
            &Changes::all(),
        )
        .await
        .unwrap();
        let game = &desktop.games.as_ref().unwrap()[0];
        let media = game.media_id.clone().unwrap();
        let receipt_path = bundle.join(RANKED_LP_FILE);
        let hints = Changes {
            ranked_lp: BTreeSet::from(["100".into()]),
            ..Changes::default()
        };
        let headless_projects = || {
            Index::open(cache.path(), root.path())
                .unwrap()
                .refresh_ranked_lp(&root, &hints.ranked_lp, false)
                .unwrap();
        };
        let projected_value = || {
            Index::reader(cache.path(), root.path())
                .unwrap()
                .history(
                    &crate::league_index::HistoryQuery {
                        limit: 1,
                        ..Default::default()
                    },
                    1,
                )
                .unwrap()
                .rows[0]
                .ranked_lp_delta
        };
        assert_eq!(projected_value(), None);

        for delta in [Some(19), Some(0), None] {
            if let Some(delta) = delta {
                let receipt = RankedLp {
                    schema_version: 1,
                    media_id: media.clone(),
                    game_id: "9007199254740993".into(),
                    queue_id: 420,
                    delta,
                };
                std::fs::write(&receipt_path, serde_json::to_vec(&receipt).unwrap()).unwrap();
            } else {
                std::fs::remove_file(&receipt_path).unwrap();
            }
            headless_projects();
            assert_eq!(projected_value(), delta);
            for expected in [vec![media.as_str()], Vec::new(), Vec::new()] {
                let announced = prepare(root.path(), cache.path(), &stop, &mut desktop, &hints)
                    .await
                    .unwrap();
                assert_eq!(announced, expected);
            }
        }
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn preparation_matches_ui_cache_and_writer_for_path_spellings() {
        let library = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        let approved = ApprovedRoot::new(library.path()).unwrap();
        let other_approved = ApprovedRoot::new(other.path()).unwrap();
        crate::library::tests::write_matched_game(
            library.path(),
            "100",
            "2026-08-05T10:00:00Z",
            false,
        );
        crate::library::tests::write_matched_game(
            other.path(),
            "200",
            "2026-08-05T10:00:00Z",
            false,
        );
        let stop = Arc::new(AtomicBool::new(false));
        let spellings = [
            library.path().to_owned(),
            PathBuf::from(library.path().to_str().unwrap().replace('\\', "/")),
            approved.path().to_owned(),
        ];
        assert_ne!(spellings[0].as_os_str(), spellings[2].as_os_str());
        for spelling in &spellings {
            let mut background = Background::new(spelling.clone(), cache.path().to_owned());
            background.tick(&stop).await.unwrap();
            let games = crate::library::list_games(approved.path()).unwrap();
            let reader = Index::reader(cache.path(), approved.path()).unwrap();
            assert_eq!(
                reader
                    .prepared_progress(approved.path(), &games[0])
                    .unwrap()
                    .status,
                "ready"
            );
            let source = reader
                .scopes(games[0].media_id.as_ref().unwrap())
                .unwrap()
                .remove(0)
                .source;
            let descriptor =
                crate::library::replay_descriptor(approved.path(), "", "100", String::new())
                    .unwrap();
            let overlay = reader
                .overlay_page(
                    &OverlayQuery {
                        scope: ScopeQuery {
                            media_id: source.media_id,
                            run_id: source.run_id,
                            epoch: source.epoch,
                        },
                        after: None,
                        revision: None,
                        limit: 128,
                        include_scoreboard: true,
                    },
                    &descriptor.media_timeline,
                )
                .unwrap();
            assert!(!overlay.samples.is_empty());
        }
        let databases = std::fs::read_dir(cache.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .path()
                    .extension()
                    .is_some_and(|extension| extension == "sqlite3")
            })
            .count();
        assert_eq!(databases, 1);

        let _writer = Index::open(cache.path(), approved.path()).unwrap();
        for spelling in &spellings {
            assert!(
                prepare(
                    spelling,
                    cache.path(),
                    &stop,
                    &mut Preparation::default(),
                    &Changes::all()
                )
                .await
                .is_err()
            );
        }
        prepare(
            other.path(),
            cache.path(),
            &stop,
            &mut Preparation::default(),
            &Changes::all(),
        )
        .await
        .unwrap();
        assert_ne!(
            league_index::cache_path(cache.path(), approved.path()),
            league_index::cache_path(cache.path(), other_approved.path())
        );
        assert_eq!(
            Index::reader(cache.path(), other_approved.path())
                .unwrap()
                .history(
                    &crate::league_index::HistoryQuery {
                        limit: 10,
                        ..Default::default()
                    },
                    1
                )
                .unwrap()
                .rows[0]
                .game
                .timestamp,
            "200"
        );
    }

    #[tokio::test]
    async fn replacement_does_not_reuse_the_previous_library_catalog() {
        let directory = tempfile::tempdir().unwrap();
        let logical_root = directory.path().join("library");
        std::fs::create_dir(&logical_root).unwrap();
        let cache = tempfile::tempdir().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let mut state = Preparation::default();
        crate::library::tests::write_matched_game(
            &logical_root,
            "100",
            "2026-08-05T10:00:00Z",
            false,
        );
        prepare(
            &logical_root,
            cache.path(),
            &stop,
            &mut state,
            &Changes::all(),
        )
        .await
        .unwrap();
        let previous = state.approved.clone().unwrap();
        std::fs::rename(&logical_root, directory.path().join("previous")).unwrap();
        std::fs::create_dir(&logical_root).unwrap();
        crate::library::tests::write_matched_game(
            &logical_root,
            "200",
            "2026-08-06T10:00:00Z",
            false,
        );
        let approved = ApprovedRoot::new(&logical_root).unwrap();
        assert_ne!(approved, previous);
        // A replacement between the background observer and preparation must
        // invalidate the cached catalog even if only an incremental hint arrives.
        let mut changes = Changes::default();
        changes.bundles.insert("200".into(), true);
        prepare(&logical_root, cache.path(), &stop, &mut state, &changes)
            .await
            .unwrap();
        assert_eq!(state.games.as_ref().unwrap().len(), 1);
        let page = Index::reader(cache.path(), approved.path())
            .unwrap()
            .history(
                &crate::league_index::HistoryQuery {
                    limit: 10,
                    ..Default::default()
                },
                1,
            )
            .unwrap();
        assert_eq!(page.rows.len(), 1);
        assert_eq!(page.rows[0].game.timestamp, "200");
    }

    #[tokio::test]
    async fn prepares_without_a_window_survives_restart_and_recovers_a_reset_cache() {
        let directory = tempfile::tempdir().unwrap();
        let root = ApprovedRoot::new(directory.path()).unwrap();
        let cache = tempfile::tempdir().unwrap();
        crate::library::tests::write_matched_game(
            root.path(),
            "100",
            "2026-08-05T10:00:00Z",
            false,
        );
        let stop = Arc::new(AtomicBool::new(false));
        let mut completed = Preparation::default();
        assert_eq!(
            prepare(
                root.path(),
                cache.path(),
                &stop,
                &mut completed,
                &Changes::all()
            )
            .await
            .unwrap()
            .len(),
            1
        );
        let games = library::list_games(root.path()).unwrap();
        let game = &games[0];
        {
            let reader = Index::reader(cache.path(), root.path()).unwrap();
            assert_eq!(
                reader.prepared_progress(root.path(), game).unwrap().status,
                "ready"
            );
            let source = reader
                .scopes(game.media_id.as_ref().unwrap())
                .unwrap()
                .remove(0)
                .source;
            let query = OverlayQuery {
                scope: ScopeQuery {
                    media_id: source.media_id,
                    run_id: source.run_id,
                    epoch: source.epoch,
                },
                after: None,
                revision: None,
                limit: 128,
                include_scoreboard: true,
            };
            let descriptor =
                library::replay_descriptor(root.path(), "", "100", String::new()).unwrap();
            let cached = reader
                .overlay_page(&query, &descriptor.media_timeline)
                .unwrap();
            assert!(!cached.samples.is_empty());
            let writer = Index::open(cache.path(), root.path()).unwrap();
            let computed = writer
                .compute_overlay_page(&query, &descriptor.media_timeline)
                .unwrap();
            assert_eq!(
                serde_json::to_value(cached).unwrap(),
                serde_json::to_value(computed).unwrap()
            );
        }
        assert!(
            prepare(
                root.path(),
                cache.path(),
                &stop,
                &mut completed,
                &Changes::all()
            )
            .await
            .unwrap()
            .is_empty()
        );
        crate::league_index::reset::reset(
            cache.path(),
            root.path(),
            &games,
            "new-ui-token",
            &|| Ok(()),
        )
        .unwrap();
        assert_eq!(
            prepare(
                root.path(),
                cache.path(),
                &stop,
                &mut completed,
                &Changes::all()
            )
            .await
            .unwrap()
            .len(),
            1
        );
        let mut restarted = Preparation::default();
        prepare(
            root.path(),
            cache.path(),
            &stop,
            &mut restarted,
            &Changes::all(),
        )
        .await
        .unwrap();
        assert_eq!(
            Index::reader(cache.path(), root.path())
                .unwrap()
                .prepared_progress(root.path(), game)
                .unwrap()
                .status,
            "ready"
        );
    }
    #[tokio::test]
    async fn idle_and_unpublished_telemetry_need_no_library_or_index_access() {
        let directory = tempfile::tempdir().unwrap();
        let root = ApprovedRoot::new(directory.path()).unwrap();
        let cache = tempfile::tempdir().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let mut background = Background::new(root.path().into(), cache.path().into());
        background.tick(&stop).await.unwrap();
        // Model idle notifications while the library cannot be read and the writer is owned.
        background.watch = None;
        background.retry = Changes::default();
        let _writer = Index::open(cache.path(), root.path()).unwrap();
        background.root = root.path().join("unavailable");
        assert!(background.tick(&stop).await.unwrap().is_empty());
        background.retry.bundles.insert("200".into(), false);
        assert!(background.tick(&stop).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn unpublished_discovery_skips_writer_and_recovery_finds_missed_publication() {
        let directory = tempfile::tempdir().unwrap();
        let root = ApprovedRoot::new(directory.path()).unwrap();
        let cache = tempfile::tempdir().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let mut background = Background::new(root.path().into(), cache.path().into());
        background.tick(&stop).await.unwrap();
        background.watch = None;

        let bundle = root.path().join("games/100");
        std::fs::create_dir_all(&bundle).unwrap();
        std::fs::write(bundle.join("video.partial.mp4"), b"growing media").unwrap();
        let writer = Index::open(cache.path(), root.path()).unwrap();
        background.retry.bundles.insert("100".into(), true);
        assert!(background.tick(&stop).await.unwrap().is_empty());
        drop(writer);

        crate::library::tests::write_matched_game(
            root.path(),
            "100",
            "2026-08-05T10:00:00Z",
            false,
        );
        assert!(background.tick(&stop).await.unwrap().is_empty());
        background.next_rescan = Instant::now();
        assert_eq!(background.tick(&stop).await.unwrap().len(), 1);
        let games = library::list_games(root.path()).unwrap();
        let reader = Index::reader(cache.path(), root.path()).unwrap();
        assert_eq!(
            reader
                .prepared_progress(root.path(), &games[0])
                .unwrap()
                .status,
            "ready"
        );
    }
    #[tokio::test]
    async fn prepares_only_changed_bundles_and_keeps_other_search_facts_ready() {
        let directory = tempfile::tempdir().unwrap();
        let root = ApprovedRoot::new(directory.path()).unwrap();
        let cache = tempfile::tempdir().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        crate::library::tests::write_matched_game(
            root.path(),
            "100",
            "2026-08-05T10:00:00Z",
            false,
        );
        let other = crate::library::tests::write_matched_game_with_media(
            root.path(),
            "101",
            "2026-08-06T10:00:00Z",
            false,
            &MediaId::new_v4(),
            "9007199254740994",
        );
        let mut state = Preparation::default();
        prepare(
            root.path(),
            cache.path(),
            &stop,
            &mut state,
            &Changes::all(),
        )
        .await
        .unwrap();
        assert!(std::mem::take(&mut state.catalog_changed));
        let original = state.completed[&other].clone();
        let media = state
            .games
            .as_ref()
            .unwrap()
            .iter()
            .find(|g| g.timestamp == "100")
            .unwrap()
            .media_id
            .clone()
            .unwrap();
        // If an unrelated bundle were scanned, its invalid metadata would remove it.
        std::fs::write(other.join("metadata.json"), b"invalid unrelated metadata").unwrap();
        std::fs::write(
            root.path().join("games/100/league_history_result.json"),
            b"unavailable optional result",
        )
        .unwrap();
        let mut changes = Changes::default();
        changes.bundles.insert("100".into(), false);
        let mut facts_notices = Vec::new();
        let (replay_notices, _) = prepare_with_notice(
            root.path(),
            cache.path(),
            &stop,
            &mut state,
            &changes,
            |_, notice| {
                if let PreparedNotice::Facts(changed) = notice {
                    facts_notices.extend_from_slice(changed);
                }
            },
            || false,
        )
        .await
        .unwrap();
        assert_eq!(facts_notices, [media.as_str()]);
        assert!(replay_notices.is_empty());
        assert_eq!(state.completed[&other], original);
        assert_eq!(state.games.as_ref().unwrap().len(), 2);
        assert!(!state.catalog_changed);
        // A new publication must not invalidate unchanged recordings' search readiness.
        crate::library::tests::write_matched_game_with_media(
            root.path(),
            "102",
            "2026-08-07T10:00:00Z",
            false,
            &MediaId::new_v4(),
            "9007199254740995",
        );
        changes.bundles.clear();
        changes.bundles.insert("102".into(), true);
        prepare(root.path(), cache.path(), &stop, &mut state, &changes)
            .await
            .unwrap();
        assert!(std::mem::take(&mut state.catalog_changed));
        let reader = Index::reader(cache.path(), root.path()).unwrap();
        let query = crate::league_index::HistoryQuery {
            limit: 10,
            participant_riot_id: Some("Player#EUW".into()),
            ..Default::default()
        };
        let page = reader.history(&query, 3).unwrap();
        assert!(page.rows.iter().any(|row| row.media_id == media));
        drop(reader);
        changes.bundles.clear();
        changes.bundles.insert("101".into(), true);
        prepare(root.path(), cache.path(), &stop, &mut state, &changes)
            .await
            .unwrap();
        assert!(!state.completed.contains_key(&other));
        assert_eq!(state.games.as_ref().unwrap().len(), 2);
        assert!(state.catalog_changed);
    }
    #[tokio::test]
    async fn writer_contention_retains_work_and_retries_with_backoff() {
        let directory = tempfile::tempdir().unwrap();
        let root = ApprovedRoot::new(directory.path()).unwrap();
        let cache = tempfile::tempdir().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        crate::library::tests::write_matched_game(
            root.path(),
            "100",
            "2026-08-05T10:00:00Z",
            false,
        );
        let writer = Index::open(cache.path(), root.path()).unwrap();
        let mut background = Background::new(root.path().into(), cache.path().into());
        assert!(background.tick(&stop).await.is_err());
        assert!(!background.retry.is_empty());
        assert!(background.next_attempt > Instant::now());
        assert!(background.tick(&stop).await.unwrap().is_empty());
        drop(writer);
        background.next_attempt = Instant::now();
        assert_eq!(background.tick(&stop).await.unwrap().len(), 1);
        assert!(background.retry.is_empty());

        background.watch = None;
        std::fs::remove_dir_all(root.path().join("games/100")).unwrap();
        let writer = Index::open(cache.path(), root.path()).unwrap();
        background.retry.bundles.insert("100".into(), true);
        assert!(background.tick(&stop).await.is_err());
        drop(writer);
        background.next_attempt = Instant::now();
        background.tick(&stop).await.unwrap();
        Index::reader(cache.path(), root.path())
            .unwrap()
            .require_catalog(&league_index::catalog_key(&[]).unwrap())
            .unwrap();
    }
    #[tokio::test]
    async fn upgrade_retries_failed_journals_once_and_reuses_healthy_replays() {
        let directory = tempfile::tempdir().unwrap();
        let root = ApprovedRoot::new(directory.path()).unwrap();
        let cache = tempfile::tempdir().unwrap();
        library::tests::write_matched_game(root.path(), "100", "2026-08-05T10:00:00Z", false);
        let corrupt_media = MediaId::parse("11111111-2222-4333-8444-555555555556").unwrap();
        let corrupt = library::tests::write_matched_game_with_media(
            root.path(),
            "102",
            "2026-08-07T10:00:00Z",
            false,
            &corrupt_media,
            "9007199254740995",
        );
        std::fs::write(
            corrupt.join("league_observations.jsonl"),
            b"invalid journal",
        )
        .unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let mut state = Preparation::default();
        prepare(
            root.path(),
            cache.path(),
            &stop,
            &mut state,
            &Changes::all(),
        )
        .await
        .unwrap();

        let recovery_media = MediaId::parse("11111111-2222-4333-8444-555555555557").unwrap();
        let recovery = library::tests::write_matched_game_with_media(
            root.path(),
            "101",
            "2026-08-06T10:00:00Z",
            false,
            &recovery_media,
            "9007199254740993",
        );
        let result_bytes =
            serde_json::to_vec(&library::tests::result_fixture(&recovery_media)).unwrap();
        let result_path = recovery.join("league_result.json");
        std::fs::write(&result_path, &result_bytes).unwrap();
        let journal_path = recovery.join("league_observations.jsonl");
        let journal_bytes = std::fs::read(&journal_path).unwrap();
        let games = library::list_games(root.path()).unwrap();
        let game = |bundle: &str| games.iter().find(|game| game.timestamp == bundle).unwrap();
        {
            let mut writer = Index::open(cache.path(), root.path()).unwrap();
            writer
                .history_recording(root.path(), game("101"), false, &|| Ok(()))
                .unwrap();
            writer.preparation_failed(root.path(), game("101")).unwrap();
        }
        let db = rusqlite::Connection::open(league_index::cache_path(cache.path(), root.path()))
            .unwrap();
        db.pragma_update(None, "user_version", 0).unwrap();
        let history_facts = || {
            db.query_row(
                "SELECT history_stamp, result_json, facts_current FROM recordings WHERE bundle='101'",
                [],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, bool>(2)?)),
            ).unwrap()
        };
        let history_before = history_facts();
        assert!(history_before.2);
        let progress = |bundle| {
            Index::reader(cache.path(), root.path())
                .unwrap()
                .prepared_progress(root.path(), game(bundle))
                .unwrap()
        };
        let healthy_before = progress("100");
        assert_eq!(healthy_before.status, "ready");
        assert_eq!(progress("101").status, "unavailable");
        assert_eq!(progress("102").status, "unavailable");
        db.execute_batch(
            "CREATE TRIGGER forbid_healthy_reimport BEFORE INSERT ON commits
             WHEN (SELECT bundle FROM recordings WHERE media_id=NEW.media_id)='100'
             BEGIN SELECT RAISE(ABORT, 'healthy replay was reimported'); END;",
        )
        .unwrap();

        // Simulate a writer restart after migration, before any journal retry.
        drop(Index::open(cache.path(), root.path()).unwrap());
        assert_eq!(progress("101").status, "pending");
        assert_eq!(progress("102").status, "pending");
        assert_eq!(history_facts(), history_before);
        prepare(
            root.path(),
            cache.path(),
            &stop,
            &mut Preparation::default(),
            &Changes::all(),
        )
        .await
        .unwrap();
        assert_eq!(progress("100"), healthy_before);
        assert_eq!(progress("101").status, "ready");
        assert_eq!(history_facts(), history_before);
        let corrupt_after = progress("102");
        assert_eq!(corrupt_after.status, "unavailable");

        drop(Index::open(cache.path(), root.path()).unwrap());
        assert_eq!(progress("102"), corrupt_after);
        assert_eq!(std::fs::read(journal_path).unwrap(), journal_bytes);
        assert_eq!(std::fs::read(result_path).unwrap(), result_bytes);
    }

    #[tokio::test]
    async fn isolates_a_corrupt_recording_and_prunes_removed_bundles() {
        let directory = tempfile::tempdir().unwrap();
        let root = ApprovedRoot::new(directory.path()).unwrap();
        let cache = tempfile::tempdir().unwrap();
        let bad = crate::library::tests::write_matched_game(
            root.path(),
            "101",
            "2026-08-06T10:00:00Z",
            false,
        );
        let metadata = bad.join("metadata.json");
        let json: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&metadata).unwrap()).unwrap();
        let old = json["media_id"].as_str().unwrap().to_owned();
        std::fs::write(
            &metadata,
            serde_json::to_string(&json)
                .unwrap()
                .replace(&old, "11111111-2222-4333-8444-555555555556"),
        )
        .unwrap();
        std::fs::write(bad.join("league_observations.jsonl"), b"broken").unwrap();
        crate::library::tests::write_matched_game(
            root.path(),
            "100",
            "2026-08-05T10:00:00Z",
            false,
        );
        let stop = Arc::new(AtomicBool::new(false));
        let mut completed = Preparation::default();
        prepare(
            root.path(),
            cache.path(),
            &stop,
            &mut completed,
            &Changes::all(),
        )
        .await
        .unwrap();
        let games = library::list_games(root.path()).unwrap();
        let reader = Index::reader(cache.path(), root.path()).unwrap();
        for game in &games {
            assert_eq!(
                reader.prepared_progress(root.path(), game).unwrap().status,
                if game.timestamp == "100" {
                    "ready"
                } else {
                    "unavailable"
                }
            );
        }
        drop(reader);
        std::fs::remove_dir_all(&bad).unwrap();
        prepare(
            root.path(),
            cache.path(),
            &stop,
            &mut completed,
            &Changes::all(),
        )
        .await
        .unwrap();
        assert!(!completed.completed.contains_key(&bad));
    }
}
