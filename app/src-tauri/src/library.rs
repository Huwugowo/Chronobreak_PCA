use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use chronobreak_replay_time::{
    GameCalibrationV2, GameTick, MappedReplayTime, MappingUnavailableReason, MediaId,
    MediaTimelineV2, REPLAY_TICKS_PER_SECOND, REPLAY_TIME_SCHEMA_VERSION,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::clip_bundle::{ClipDescriptor, ClipId, Inventory};
use crate::config;
use crate::directory_guard::{DirectoryGuard, is_missing, open_regular, reject_reparse};
use crate::library_mutation::LibraryMutation;

pub(crate) const METADATA_JSON: &str = "metadata.json";
const VIDEO_MP4: &str = "video.mp4";
pub(crate) const UNMATCHED_RECORDINGS: &str = "unmatched-recordings";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GameSummary {
    pub media_id: Option<MediaId>,
    #[serde(default)]
    pub match_group: Option<String>,
    pub timestamp: String,
    pub champion: String,
    pub game_mode: String,
    pub duration_ms: u64,
    pub recorded_at: String,
    pub kills: u32,
    pub deaths: u32,
    pub assists: u32,
    pub summoner_spells: Vec<String>,
    pub keystone_id: Option<u32>,
    pub items: Vec<GameItemSummary>,
    pub participants: Vec<ReplayParticipant>,
    pub saved: bool,
    pub incomplete: bool,
    pub video_size_bytes: u64,
    pub video_available: bool,
    pub league_result: Option<chronobreak_league_data::Summary>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct GameItemSummary {
    pub item_id: u32,
    pub slot: u32,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ClipSummary {
    pub filename: String,
    pub game_timestamp: String,
    pub clip_timestamp: String,
    pub duration_ms: u64,
    pub file_size_bytes: u64,
    pub thumbnail_path: Option<String>,
    pub thumbnail_url: Option<String>,
    pub video_url: String,
    pub source_champion: Option<String>,
    pub source_date: Option<String>,
}

/// Lightweight clip display data. Duration is optional and never probed by a core scan.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub(crate) struct LibraryClip {
    pub filename: String,
    pub game_timestamp: String,
    pub clip_timestamp: String,
    pub duration_ms: Option<u64>,
    pub file_size_bytes: u64,
    pub thumbnail_path: Option<String>,
    pub thumbnail_url: Option<String>,
    pub video_url: String,
    pub source_champion: Option<String>,
    pub source_date: Option<String>,
}

/// Disposable results derived from one completed filesystem scan.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub(crate) struct LibrarySnapshot {
    pub token: String,
    pub games: Vec<GameSummary>,
    #[serde(skip)]
    pub saved_media: Arc<HashSet<MediaId>>,
    #[serde(skip)]
    pub catalog_key: String,
    #[serde(skip)]
    pub match_count: usize,
    pub clips: Vec<LibraryClip>,
    pub managed_clip_count: usize,
    pub usage: StorageUsage,
    pub archive_error: Option<String>,
    #[serde(skip)]
    pub newly_archived: RecordingUsage,
    #[serde(skip)]
    pub managed_clips: Arc<Inventory>,
    #[serde(skip)]
    pub managed_clip_order: Arc<Vec<ClipId>>,
    #[serde(skip)]
    pub managed_clip_stamp: String,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RecordingUsage {
    pub count: u64,
    pub bytes: u64,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
pub struct StorageUsage {
    pub games_bytes: u64,
    pub clips_bytes: u64,
    pub game_count: u64,
    pub clip_count: u64,
}

impl StorageUsage {
    pub(crate) fn include_archive(&mut self, archived: RecordingUsage) {
        self.game_count += archived.count;
        self.games_bytes += archived.bytes;
    }
}

/// Compare the clip collection after a watcher hint without rescanning games.
#[cfg(test)]
pub(crate) fn clip_inventory_changed(
    root: &crate::playback_file::ApprovedRoot,
    snapshot: &LibrarySnapshot,
) -> Result<bool> {
    clip_discovery_changed(root, snapshot, &ClipHeaderUpdates::new())
}

pub(crate) type ClipHeaderUpdates = HashMap<ClipId, crate::playback_file::FileFacts>;

pub(crate) fn clip_discovery_changed(
    root: &crate::playback_file::ApprovedRoot,
    snapshot: &LibrarySnapshot,
    headers: &ClipHeaderUpdates,
) -> Result<bool> {
    let _guard = crate::directory_guard::guard_root(root)?;
    let accepted: HashMap<_, _> = snapshot
        .clips
        .iter()
        .map(|clip| (clip.filename.as_str(), clip))
        .collect();
    let mut usage = StorageUsage {
        games_bytes: 0,
        game_count: 0,
        clips_bytes: 0,
        clip_count: 0,
    };
    let mut matched = 0;
    let mut changed = false;
    let managed = scan_clip_inventory(root.path(), &|| Ok(()), |entry, bytes| {
        usage.clips_bytes += bytes;
        usage.clip_count += 1;
        let path = entry.path();
        let Some(filename) = path.file_stem().and_then(|name| name.to_str()) else {
            return;
        };
        if parse_clip_filename(filename).is_none() {
            return;
        }
        matched += 1;
        changed |= !accepted.get(filename).is_some_and(|clip| {
            clip.file_size_bytes == bytes
                && clip.thumbnail_path.is_some() == path.with_extension("jpg").exists()
        });
    })?;
    usage.clips_count_from(&managed);
    Ok(changed
        || matched != accepted.len()
        || managed.len() != snapshot.managed_clips.len()
        || managed
            .into_iter()
            .any(|(id, clip)| !same_clip(snapshot, headers, &id, Some(clip)))
        || usage.clip_count != snapshot.usage.clip_count
        || usage.clips_bytes != snapshot.usage.clips_bytes)
}

pub(crate) fn managed_clip_hints_changed(
    root: &crate::playback_file::ApprovedRoot,
    snapshot: &LibrarySnapshot,
    headers: &ClipHeaderUpdates,
    ids: impl IntoIterator<Item = ClipId>,
) -> Result<bool> {
    let guard = crate::directory_guard::guard_root(root)?;
    let collection = guard.optional_child("clips")?;
    for id in ids {
        let observed = collection
            .as_ref()
            .and_then(|folder| ClipDescriptor::inspect(folder, id.clone()).ok());
        if !same_clip(snapshot, headers, &id, observed) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn same_clip(
    snapshot: &LibrarySnapshot,
    headers: &ClipHeaderUpdates,
    id: &ClipId,
    observed: Option<ClipDescriptor>,
) -> bool {
    let expected = snapshot.managed_clips.get(id);
    match (expected, observed) {
        (Some(expected), Some(mut observed)) => {
            if let Some(header) = headers.get(id) {
                if header != &observed.header {
                    return false;
                }
                observed.header = expected.header.clone();
            }
            expected == &observed
        }
        (None, None) => true,
        _ => false,
    }
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
pub struct AutoDeleteResult {
    pub deleted_count: u64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum EventRelation {
    Ally,
    Enemy,
    Neutral,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReplayParticipant {
    pub summoner_name: String,
    pub champion: String,
    pub relation: EventRelation,
    #[serde(default)]
    pub is_local: bool,
}

/// Selected recording media authority, independent of semantic projections.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub(crate) struct ReplayDescriptor {
    pub snapshot_token: String,
    pub game_timestamp: String,
    pub video_url: String,
    pub media_timeline: MediaTimelineV2,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct MetadataDocument {
    schema_version: u32,
    media_id: MediaId,
    media_timeline: MediaTimelineV2,
    recorded_at: String,
    game_mode: Option<String>,
    local_player_summoner_name: Option<String>,
    local_player_champion: Option<String>,
    local_player_team: Option<String>,
    encoder_used: String,
    #[serde(rename = "recording_codec")]
    _recording_codec: String,
    #[serde(rename = "recording_profile")]
    _recording_profile: String,
    #[serde(rename = "recording_resolution")]
    _recording_resolution: String,
    #[serde(rename = "capture_backend")]
    _capture_backend: String,
    #[serde(rename = "capture_adapter_luid")]
    _capture_adapter_luid: Option<String>,
    #[serde(rename = "capture_adapter_name")]
    _capture_adapter_name: Option<String>,
    #[serde(rename = "capture_output")]
    _capture_output: Option<String>,
    #[serde(rename = "encoder_interop")]
    _encoder_interop: Option<String>,
    #[serde(rename = "media_runtime_id")]
    _media_runtime_id: String,
    #[serde(rename = "capture_support_label")]
    _capture_support_label: String,
    #[serde(rename = "source_frames_surfaced")]
    _source_frames_surfaced: u64,
    #[serde(rename = "source_frames_superseded")]
    _source_frames_superseded: u64,
    #[serde(rename = "cfr_duplicates")]
    _cfr_duplicates: u64,
    #[serde(rename = "cfr_discards")]
    _cfr_discards: u64,
    #[serde(rename = "pool_recreations")]
    _pool_recreations: u64,
    #[serde(rename = "capture")]
    _capture: Option<CaptureMetadataDocument>,
    // Recorder-only file-generation proof. Preserve on save; playback authority
    // remains the independently checked canonical media timeline.
    #[serde(
        default,
        rename = "publication",
        skip_serializing_if = "Option::is_none"
    )]
    _publication: Option<serde_json::Map<String, serde_json::Value>>,
    saved: bool,
}
#[derive(Debug, Serialize)]
pub(crate) struct LeagueFacts {
    pub media_id: MediaId,
    pub local_player_name: Option<String>,
    pub league_match: Option<crate::league_match::LeagueMatch>,
    pub league_result: Option<chronobreak_league_data::ResultFile>,
}
pub(crate) fn league_facts(root: &Path, bundle: &str, media: &MediaId) -> Result<LeagueFacts> {
    let directory = root.join("games").join(bundle);
    let metadata = read_metadata(&directory.join(METADATA_JSON))?;
    anyhow::ensure!(
        &metadata.media_id == media,
        "recording facts identity changed"
    );
    let candidate = crate::league_match::read(&directory, media);
    let result = crate::league_result::read(&directory, media, candidate.as_ref());
    Ok(LeagueFacts {
        media_id: media.clone(),
        local_player_name: metadata.local_player_summoner_name,
        league_match: candidate,
        league_result: result,
    })
}

pub(crate) struct ExportRecordingAuthority {
    pub media_timeline: MediaTimelineV2,
    pub encoder_used: String,
    pub game: crate::clip_bundle::ClipGame,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct AudioCaptureSummaryDocument {
    #[serde(deserialize_with = "audio_schema_version")]
    schema_version: u32,
    requested_source: String,
    outcome: String,
    output: String,
    observed_frames: u64,
    confirmed_silent_frames: u64,
    written_frames: u64,
    valid_written_frames: u64,
    non_silent_written_frames: u64,
    inferred_idle_frames: u64,
    unavailable_fill_frames: u64,
    startup_missing_frames: u64,
    late_valid_frames: u64,
    late_non_silent_frames: u64,
    late_packets: u64,
    maximum_lateness_frames: u64,
    discarded_frames: u64,
    pre_epoch_trimmed_frames: u64,
    pre_roll_overwritten_frames: u64,
    discontinuities: u64,
    reopen_count: u64,
    first_valid_qpc_100ns: Option<u64>,
    last_valid_qpc_100ns: Option<u64>,
    delivery_allowance_ms: u32,
    maximum_delivery_delay_100ns: u64,
    maximum_lead_frames: u64,
    tail_overhang_frames: u64,
    last_residual_frames: i64,
    maximum_residual_frames: u64,
    last_error: Option<String>,
}

fn audio_schema_version<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<u32, D::Error> {
    let version = u32::deserialize(deserializer)?;
    if version != 1 {
        return Err(serde::de::Error::custom(
            "unsupported audio summary version",
        ));
    }
    Ok(version)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CaptureMetadataDocument {
    #[serde(rename = "schema_version")]
    _schema_version: u32,
    #[serde(rename = "backend")]
    _backend: String,
    #[serde(rename = "diagnostics_abi")]
    _diagnostics_abi: u32,
    #[serde(rename = "support_label")]
    _support_label: String,
    #[serde(rename = "capture_adapter_luid")]
    _capture_adapter_luid: String,
    #[serde(rename = "encoder_adapter_luid")]
    _encoder_adapter_luid: String,
    #[serde(rename = "capture_adapter_name")]
    _capture_adapter_name: String,
    #[serde(rename = "capture_output")]
    _capture_output: String,
    #[serde(rename = "encoder_backend")]
    _encoder_backend: String,
    #[serde(rename = "encoder_interop")]
    _encoder_interop: String,
    #[serde(rename = "media_runtime_id")]
    _media_runtime_id: String,
    #[serde(rename = "source_format")]
    _source_format: String,
    #[serde(rename = "converted_format")]
    _converted_format: String,
    #[serde(rename = "host_readback")]
    _host_readback: bool,
    #[serde(rename = "gpu_stages")]
    _gpu_stages: Vec<String>,
    #[serde(rename = "frame_pool_capacity")]
    _frame_pool_capacity: u32,
    #[serde(rename = "capture_output_pool_capacity")]
    _capture_output_pool_capacity: u32,
    #[serde(rename = "filter_buffered_frame_limit")]
    _filter_buffered_frame_limit: u32,
    #[serde(rename = "encoder_depth")]
    _encoder_depth: u32,
    #[serde(rename = "progress_stall_timeout_seconds")]
    _progress_stall_timeout_seconds: u32,
    #[serde(rename = "maximum_texture_bytes")]
    _maximum_texture_bytes: u64,
    #[serde(rename = "source_frames_surfaced")]
    _source_frames_surfaced: u64,
    #[serde(rename = "source_frames_superseded")]
    _source_frames_superseded: u64,
    #[serde(rename = "encoded_frames")]
    _encoded_frames: u64,
    #[serde(rename = "muxed_bytes")]
    _muxed_bytes: u64,
    #[serde(rename = "cfr_duplicates")]
    _cfr_duplicates: u64,
    #[serde(rename = "cfr_discards")]
    _cfr_discards: u64,
    #[serde(rename = "pool_recreations")]
    _pool_recreations: u64,
    #[serde(rename = "first_qpc_100ns")]
    _first_qpc_100ns: i64,
    #[serde(rename = "latest_qpc_100ns")]
    _latest_qpc_100ns: i64,
    #[serde(rename = "terminal_progress")]
    _terminal_progress: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    audio: Option<AudioCaptureSummaryDocument>,
}

/// The caller owns blocking admission and supplies a cheap cancellation check.
/// No media runtime or external probe is used on this path.
pub(crate) fn build_library_snapshot(
    output_directory: &Path,
    origin: &str,
    token: String,
    check_current: impl Fn() -> Result<()>,
) -> Result<LibrarySnapshot> {
    build_library_snapshot_with(
        output_directory,
        origin,
        token,
        check_current,
        read_game_summary,
    )
}

fn build_library_snapshot_with(
    output_directory: &Path,
    origin: &str,
    token: String,
    check_current: impl Fn() -> Result<()>,
    read_summary: impl FnMut(&Path, String) -> GameSummary,
) -> Result<LibrarySnapshot> {
    let inventory = scan_games(output_directory, &check_current, read_summary)?;
    finish_library_snapshot(
        output_directory,
        origin,
        token,
        check_current,
        inventory,
        None,
    )
}

pub(crate) fn refresh_library_snapshot(
    logical: &Path,
    root: &crate::playback_file::ApprovedRoot,
    origin: &str,
    token: String,
    check_current: impl Fn() -> Result<()>,
) -> Result<LibrarySnapshot> {
    let mut inventory = scan_games(root.path(), &check_current, read_game_summary)?;
    let mut archive_error = None;
    let mut newly_archived = RecordingUsage::default();
    if inventory.iter().any(unmatched_recording) {
        let result = LibraryMutation::acquire(logical, root).and_then(|owner| {
            archive_unmatched(&owner, &mut inventory, &check_current, &mut newly_archived)
        });
        if let Err(error) = result {
            archive_error = Some(format!(
                "Some unmatched recordings remain in the recording folder. {error:#}"
            ));
        }
    }
    let mut snapshot = finish_library_snapshot(
        root.path(),
        origin,
        token,
        check_current,
        inventory,
        archive_error,
    )?;
    snapshot.newly_archived = newly_archived;
    Ok(snapshot)
}

pub(crate) fn finish_library_snapshot(
    output_directory: &Path,
    origin: &str,
    token: String,
    check_current: impl Fn() -> Result<()>,
    inventory: Vec<GameSummary>,
    archive_error: Option<String>,
) -> Result<LibrarySnapshot> {
    let mut usage = StorageUsage {
        games_bytes: inventory.iter().map(|game| game.video_size_bytes).sum(),
        game_count: inventory.len() as u64,
        clips_bytes: 0,
        clip_count: 0,
    };
    let games: Vec<_> = inventory.into_iter().filter(usable_recording).collect();
    let saved_media = Arc::new(
        games
            .iter()
            .filter(|game| game.saved)
            .filter_map(|game| game.media_id.clone())
            .collect(),
    );
    let catalog_key = crate::league_index::catalog_key(&games)?;
    let match_count = games
        .iter()
        .filter_map(|game| game.match_group.as_deref())
        .collect::<HashSet<_>>()
        .len();
    let sources = games
        .iter()
        .map(|game| (game.timestamp.as_str(), game))
        .collect::<HashMap<_, _>>();
    let mut clips = Vec::new();
    check_current()?;
    let clips_directory = output_directory.join("clips");
    let managed_clips = scan_clip_inventory(
        output_directory,
        &check_current,
        |entry, file_size_bytes| {
            let path = entry.path();
            // All existing MP4 entries count toward storage, even without a displayable ID.
            usage.clips_bytes += file_size_bytes;
            usage.clip_count += 1;
            let Some(filename) = path.file_stem().and_then(|value| value.to_str()) else {
                return;
            };
            let Some((game_timestamp, clip_timestamp)) = parse_clip_filename(filename) else {
                return;
            };
            let thumbnail = clips_directory.join(format!("{filename}.jpg"));
            let has_thumbnail = thumbnail.exists();
            let source = sources.get(game_timestamp);
            clips.push(LibraryClip {
                filename: filename.to_owned(),
                game_timestamp: game_timestamp.to_owned(),
                clip_timestamp: clip_timestamp.to_owned(),
                duration_ms: None,
                file_size_bytes,
                thumbnail_path: has_thumbnail.then(|| thumbnail.to_string_lossy().into_owned()),
                thumbnail_url: has_thumbnail.then(|| format!("{origin}/clips/{filename}.jpg")),
                video_url: format!("{origin}/clips/{filename}.mp4"),
                source_champion: source.map(|game| game.champion.clone()),
                source_date: source.map(|game| game.recorded_at.clone()),
            });
        },
    )?;
    usage.clips_count_from(&managed_clips);
    let mut managed_clip_order = managed_clips.keys().cloned().collect::<Vec<_>>();
    managed_clip_order.sort_unstable();
    let mut stamp = Sha256::new();
    for id in &managed_clip_order {
        let descriptor = &managed_clips[id];
        let facts = descriptor.stamp();
        stamp.update(id.as_str().as_bytes());
        stamp.update((facts.len() as u64).to_le_bytes());
        stamp.update(facts.as_bytes());
    }
    let managed_clip_stamp = format!("inventory:{:x}", stamp.finalize());
    check_current()?;
    clips.sort_by(|left, right| right.clip_timestamp.cmp(&left.clip_timestamp));
    Ok(LibrarySnapshot {
        token,
        games,
        saved_media,
        catalog_key,
        match_count,
        clips,
        managed_clip_count: managed_clips.len(),
        usage,
        archive_error,
        newly_archived: RecordingUsage::default(),
        managed_clips: Arc::new(managed_clips),
        managed_clip_order: Arc::new(managed_clip_order),
        managed_clip_stamp,
    })
}

impl StorageUsage {
    fn clips_count_from(&mut self, clips: &Inventory) {
        self.clip_count += clips.len() as u64;
        self.clips_bytes += clips.values().map(|clip| clip.video.length()).sum::<u64>();
    }
}

fn scan_clip_inventory(
    output: &Path,
    check_current: &impl Fn() -> Result<()>,
    mut flat_mp4: impl FnMut(fs::DirEntry, u64),
) -> Result<Inventory> {
    let path = output.join("clips");
    let mut clips = Inventory::new();
    let Some(entries) = read_library_directory(&path)? else {
        return Ok(clips);
    };
    let mut collection = None;
    for entry in entries {
        check_current()?;
        let entry = entry.context("failed to read a clips directory entry")?;
        let kind = entry.file_type()?;
        if kind.is_file() && entry.path().extension().is_some_and(|ext| ext == "mp4") {
            let bytes = entry.metadata().map(|metadata| metadata.len()).unwrap_or(0);
            flat_mp4(entry, bytes);
        } else if kind.is_dir() {
            let leaf = entry.file_name();
            let Some(id) = leaf.to_str().and_then(|name| ClipId::parse(name).ok()) else {
                continue;
            };
            if collection.is_none() {
                let root = crate::playback_file::ApprovedRoot::new(output)?;
                let guard = crate::directory_guard::guard_root(&root)?;
                let clips = guard.child("clips", false)?;
                collection = Some((guard, clips));
            }
            // An incomplete or foreign bundle is outside the managed library.
            if let Some((_, collection)) = &collection
                && let Ok(descriptor) = ClipDescriptor::inspect(collection, id.clone())
            {
                clips.insert(id, descriptor);
            }
        }
    }
    Ok(clips)
}

fn read_library_directory(path: &Path) -> Result<Option<fs::ReadDir>> {
    match fs::read_dir(path) {
        Ok(entries) => Ok(Some(entries)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error)
            .with_context(|| format!("failed to read library directory {}", path.display())),
    }
}

pub fn list_games(output_directory: &Path) -> Result<Vec<GameSummary>> {
    published_games(output_directory, || Ok(()))
}

pub(crate) fn published_games(
    output_directory: &Path,
    check: impl Fn() -> Result<()>,
) -> Result<Vec<GameSummary>> {
    Ok(scan_games(output_directory, check, read_game_summary)?
        .into_iter()
        .filter(usable_recording)
        .collect())
}

/// Reread one published bundle using the same admission rules as a catalog scan.
pub(crate) fn published_game(root: &Path, timestamp: &str) -> Option<GameSummary> {
    if !valid_game_id(timestamp) {
        return None;
    }
    let directory = root.join("games").join(timestamp);
    if !directory.is_dir() {
        return None;
    }
    let game = read_game_summary(&directory, timestamp.into());
    usable_recording(&game).then_some(game)
}

fn usable_recording(game: &GameSummary) -> bool {
    !game.incomplete && game.video_available && game.media_id.is_some()
}

fn unmatched_recording(game: &GameSummary) -> bool {
    usable_recording(game) && game.match_group.is_none()
}

fn archive_unmatched(
    owner: &LibraryMutation,
    inventory: &mut Vec<GameSummary>,
    check_current: &impl Fn() -> Result<()>,
    newly_archived: &mut RecordingUsage,
) -> Result<()> {
    let games = owner.games()?;
    let destination = owner.unmatched()?;
    let mut error = None;
    inventory.retain(|game| {
        if !unmatched_recording(game) {
            return true;
        }
        let result = (|| -> Result<Option<u64>> {
            check_current()?;
            let source = games.removal_target(std::ffi::OsStr::new(&game.timestamp))?;
            let metadata = read_metadata_file(open_regular(
                &source.path().join(METADATA_JSON),
                false,
                false,
            )?)?;
            anyhow::ensure!(
                Some(&metadata.media_id) == game.media_id.as_ref(),
                "recording changed since discovery"
            );
            let bytes = recording_video_size(source.path())?;
            if crate::league_match::inspect(source.path(), &metadata.media_id)?.is_some() {
                return Ok(None);
            }
            check_current()?;
            source.move_directory_into(&destination)?;
            Ok(Some(bytes))
        })();
        match result {
            Ok(Some(bytes)) => {
                newly_archived.count += 1;
                newly_archived.bytes += bytes;
                false
            }
            Ok(None) => true,
            Err(cause) => {
                error.get_or_insert_with(|| cause.context(format!("Recording {}", game.timestamp)));
                true
            }
        }
    });
    error.map_or(Ok(()), Err)
}

fn archive_usage(root: &Path) -> Result<RecordingUsage> {
    let archive = root.join(UNMATCHED_RECORDINGS);
    let metadata = match fs::symlink_metadata(&archive) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(RecordingUsage::default());
        }
        Err(error) => return Err(error.into()),
    };
    reject_reparse(&metadata)?;
    let archive = DirectoryGuard::open(&archive)?;
    let mut count = 0;
    let mut bytes = 0;
    for entry in fs::read_dir(&archive.path)? {
        let entry = entry?;
        let metadata = fs::symlink_metadata(entry.path())?;
        if !entry.file_name().to_str().is_some_and(valid_game_id)
            || !metadata.is_dir()
            || reject_reparse(&metadata).is_err()
        {
            continue;
        }
        count += 1;
        if let Ok(video) = fs::symlink_metadata(entry.path().join(VIDEO_MP4))
            && video.is_file()
            && reject_reparse(&video).is_ok()
        {
            bytes += video.len();
        }
    }
    Ok(RecordingUsage { count, bytes })
}

fn scan_games(
    output_directory: &Path,
    check_current: impl Fn() -> Result<()>,
    mut read_summary: impl FnMut(&Path, String) -> GameSummary,
) -> Result<Vec<GameSummary>> {
    check_current()?;
    let games_directory = output_directory.join("games");
    let Some(entries) = read_library_directory(&games_directory)? else {
        return Ok(Vec::new());
    };

    let mut games = Vec::new();
    for entry in entries {
        check_current()?;
        let entry = entry.context("failed to read a games directory entry")?;
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let timestamp = entry.file_name().to_string_lossy().into_owned();
        if !valid_game_id(&timestamp) {
            continue;
        }
        games.push(read_summary(&path, timestamp));
    }

    games.sort_by(compare_games);
    Ok(games)
}

pub(crate) fn replay_descriptor(
    output_directory: &Path,
    origin: &str,
    timestamp: &str,
    snapshot_token: String,
) -> Result<ReplayDescriptor> {
    if !valid_game_id(timestamp) {
        bail!("invalid game identifier");
    }
    let directory = output_directory.join("games").join(timestamp);
    let metadata = read_metadata(&directory.join(METADATA_JSON))?;
    recording_video_size(&directory)?;
    Ok(ReplayDescriptor {
        snapshot_token,
        game_timestamp: timestamp.to_owned(),
        video_url: format!("{origin}/games/{timestamp}/video.mp4"),
        media_timeline: metadata.media_timeline,
    })
}

/// Check the published MP4's opening structure without reading media payloads.
/// Publication owns codec/sample validation; this rejects unreadable, non-media
/// and truncated opening boxes, not arbitrary later bitstream corruption.
fn recording_video_size(directory: &Path) -> Result<u64> {
    let mut file =
        fs::File::open(directory.join(VIDEO_MP4)).context("recording video is unavailable")?;
    checked_video_size(&mut file)
}

fn checked_video_size(file: &mut fs::File) -> Result<u64> {
    use std::io::{Read, Seek, SeekFrom};

    let info = file
        .metadata()
        .context("could not inspect recording video")?;
    anyhow::ensure!(
        info.is_file() && info.len() > 0,
        "recording video is unavailable"
    );
    let length = info.len();
    let mut offset = 0_u64;
    let mut movie = false;
    let mut media = false;
    // Native fragmented and conventional MP4 both expose these opening boxes
    // with only a handful of header reads. Never walk an unbounded box chain.
    for _ in 0..64 {
        anyhow::ensure!(
            length.saturating_sub(offset) >= 8,
            "truncated recording MP4 header"
        );
        file.seek(SeekFrom::Start(offset))?;
        let mut header = [0_u8; 8];
        file.read_exact(&mut header)?;
        let short_size = u32::from_be_bytes(header[..4].try_into()?);
        let (size, header_size) = match short_size {
            0 => (length - offset, 8),
            1 => {
                let mut extended = [0_u8; 8];
                file.read_exact(&mut extended)?;
                (u64::from_be_bytes(extended), 16)
            }
            size => (u64::from(size), 8),
        };
        anyhow::ensure!(
            size >= header_size && size <= length - offset,
            "invalid or truncated recording MP4 box"
        );
        let kind = &header[4..];
        if offset == 0 {
            anyhow::ensure!(
                kind == b"ftyp" && size >= header_size + 8,
                "recording is not MP4"
            );
        }
        movie |= kind == b"moov" && size > header_size;
        media |= kind == b"mdat" && size > header_size;
        if movie && media {
            return Ok(length);
        }
        offset += size;
        if offset == length {
            break;
        }
    }
    bail!("recording MP4 has no usable opening movie/media boxes")
}

pub fn list_clips(
    output_directory: &Path,
    origin: &str,
    ffprobe: Option<&Path>,
) -> Result<Vec<ClipSummary>> {
    let clips_directory = output_directory.join("clips");
    if !clips_directory.exists() {
        return Ok(Vec::new());
    }

    let games = list_games(output_directory)?
        .into_iter()
        .map(|game| (game.timestamp.clone(), game))
        .collect::<HashMap<_, _>>();
    let mut clips = Vec::new();
    for entry in fs::read_dir(&clips_directory).with_context(|| {
        format!(
            "failed to read clips directory {}",
            clips_directory.display()
        )
    })? {
        let entry = entry.context("failed to read a clips directory entry")?;
        let path = entry.path();
        if !path.is_file() || path.extension().and_then(|value| value.to_str()) != Some("mp4") {
            continue;
        }
        let Some(filename) = path.file_stem().and_then(|value| value.to_str()) else {
            continue;
        };
        let Some((game_timestamp, clip_timestamp)) = parse_clip_filename(filename) else {
            continue;
        };
        let thumbnail = clips_directory.join(format!("{filename}.jpg"));
        let source = games.get(game_timestamp);
        clips.push(ClipSummary {
            filename: filename.to_owned(),
            game_timestamp: game_timestamp.to_owned(),
            clip_timestamp: clip_timestamp.to_owned(),
            duration_ms: ffprobe
                .and_then(|tool| probe_duration_ms(tool, &path))
                .unwrap_or(0),
            file_size_bytes: entry.metadata().map(|metadata| metadata.len()).unwrap_or(0),
            thumbnail_path: thumbnail
                .exists()
                .then(|| thumbnail.to_string_lossy().into_owned()),
            thumbnail_url: thumbnail
                .exists()
                .then(|| format!("{origin}/clips/{filename}.jpg")),
            video_url: format!("{origin}/clips/{filename}.mp4"),
            source_champion: source.map(|game| game.champion.clone()),
            source_date: source.map(|game| game.recorded_at.clone()),
        });
    }
    clips.sort_by(|left, right| right.clip_timestamp.cmp(&left.clip_timestamp));
    Ok(clips)
}

pub(crate) fn storage_usage(output_directory: &Path) -> Result<(StorageUsage, RecordingUsage)> {
    // Storage inventory includes retained attempts, independently of history.
    let games = scan_games(output_directory, || Ok(()), read_game_summary)?;
    let archived = archive_usage(output_directory)
        .context("could not read the unmatched recordings folder")?;
    let games_bytes = games.iter().map(|game| game.video_size_bytes).sum();
    let mut usage = StorageUsage {
        games_bytes,
        clips_bytes: 0,
        game_count: games.len() as u64,
        clip_count: 0,
    };
    let clips = scan_clip_inventory(output_directory, &|| Ok(()), |_, bytes| {
        usage.clips_bytes += bytes;
        usage.clip_count += 1;
    })?;
    usage.clips_count_from(&clips);
    usage.include_archive(archived);
    Ok((usage, archived))
}

#[cfg(test)]
pub(crate) fn save_game(owner: &LibraryMutation, timestamp: &str, saved: bool) -> Result<()> {
    save_game_checked(owner, timestamp, None, saved)
}

pub(crate) fn save_game_checked(
    owner: &LibraryMutation,
    timestamp: &str,
    expected: Option<&MediaId>,
    saved: bool,
) -> Result<()> {
    if !valid_game_id(timestamp) {
        bail!("invalid game identifier");
    }
    let games = owner.games()?;
    let game = games.child(timestamp, false)?;
    let metadata_path = game.path.join(METADATA_JSON);
    let mut metadata = read_metadata_file(
        open_regular(&metadata_path, false, false)
            .context("incomplete recordings cannot be saved")?,
    )?;
    let _video = if let Some(expected) = expected {
        anyhow::ensure!(
            &metadata.media_id == expected,
            "recording identity changed since scan"
        );
        let mut video = open_regular(&game.path.join(VIDEO_MP4), false, false)
            .context("recording video is unavailable")?;
        checked_video_size(&mut video)?;
        Some(video)
    } else {
        None
    };
    if metadata.saved == saved {
        return Ok(());
    }
    metadata.saved = saved;
    let mut bytes = serde_json::to_vec_pretty(&metadata).context("failed to serialize metadata")?;
    bytes.push(b'\n');
    config::write_atomic(&metadata_path, &bytes)
}

/// Use the save writer's document shape so a rewrite changes only the ignored favorite bit.
pub(crate) fn metadata_without_saved(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut metadata: MetadataDocument = serde_json::from_slice(bytes)?;
    metadata.saved = false;
    Ok(serde_json::to_vec(&metadata)?)
}

pub(crate) fn delete_game(owner: &LibraryMutation, timestamp: &str) -> Result<()> {
    if !valid_game_id(timestamp) {
        bail!("invalid game identifier");
    }
    let games = owner.games()?;
    let game = games.removal_target(std::ffi::OsStr::new(timestamp))?;
    if !game.is_directory()? {
        bail!("recording does not exist");
    }
    // Saved intent is media metadata, independent of optional telemetry. An
    // unreadable metadata file cannot safely authorize destructive deletion.
    if read_metadata_file(open_regular(
        &game.path().join(METADATA_JSON),
        false,
        false,
    )?)?
    .saved
    {
        bail!("saved recordings must be unsaved before deletion");
    }
    game.remove_tree().context("failed to delete recording")
}

pub(crate) fn delete_clip(owner: &LibraryMutation, filename: &str) -> Result<()> {
    if parse_clip_filename(filename).is_none() {
        bail!("invalid clip filename");
    }
    let clips = owner.clips()?;
    clips
        .removal_target(std::ffi::OsStr::new(&format!("{filename}.mp4")))?
        .remove_file()
        .context("failed to delete clip")?;
    match clips.removal_target(std::ffi::OsStr::new(&format!("{filename}.jpg"))) {
        Ok(thumbnail) => thumbnail
            .remove_file()
            .context("failed to delete thumbnail")?,
        Err(error) if is_missing(&error) => {}
        Err(error) => return Err(error).context("failed to delete thumbnail"),
    }
    Ok(())
}

pub(crate) fn run_auto_delete(
    owner: &LibraryMutation,
    auto_delete_days: u32,
) -> Result<AutoDeleteResult> {
    run_auto_delete_at(owner, auto_delete_days, OffsetDateTime::now_utc())
}

fn run_auto_delete_at(
    owner: &LibraryMutation,
    auto_delete_days: u32,
    now: OffsetDateTime,
) -> Result<AutoDeleteResult> {
    if auto_delete_days == 0 {
        return Ok(AutoDeleteResult { deleted_count: 0 });
    }
    let threshold = time::Duration::days(i64::from(auto_delete_days));
    let mut deleted_count = 0;
    for collection in [owner.optional_games()?, owner.optional_unmatched()?]
        .into_iter()
        .flatten()
    {
        deleted_count += delete_old_recordings(&collection, now, threshold)?;
    }
    Ok(AutoDeleteResult { deleted_count })
}

fn delete_old_recordings(
    games: &DirectoryGuard,
    now: OffsetDateTime,
    threshold: time::Duration,
) -> Result<u64> {
    let mut deleted_count = 0;
    // Neither a published snapshot nor an earlier scan authorizes removal. The
    // library lease and exact recording handle span fresh eligibility and effects.
    for entry in fs::read_dir(&games.path)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(timestamp) = name.to_str().filter(|name| valid_game_id(name)) else {
            continue;
        };
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let game = match games.removal_target(std::ffi::OsStr::new(timestamp)) {
            Ok(game) => game,
            Err(error) if is_missing(&error) => continue,
            Err(error) => return Err(error),
        };
        if !game.is_directory()? {
            continue;
        }
        let Ok(metadata) = open_regular(&game.path().join(METADATA_JSON), false, false)
            .and_then(read_metadata_file)
        else {
            continue;
        };
        if metadata.saved || recording_video_size(game.path()).is_err() {
            continue;
        }
        let Ok(recorded_at) = OffsetDateTime::parse(&metadata.recorded_at, &Rfc3339) else {
            continue;
        };
        if now - recorded_at <= threshold {
            continue;
        }
        game.remove_tree()
            .context("failed to auto-delete recording")?;
        deleted_count += 1;
    }
    Ok(deleted_count)
}

fn read_game_summary(directory: &Path, timestamp: String) -> GameSummary {
    let video_size_bytes = fs::metadata(directory.join(VIDEO_MP4))
        .map(|metadata| {
            if metadata.is_file() {
                metadata.len()
            } else {
                0
            }
        })
        .unwrap_or(0);
    let metadata_path = directory.join(METADATA_JSON);
    let Ok(metadata) = read_metadata(&metadata_path) else {
        return incomplete_summary(timestamp, video_size_bytes);
    };
    let mut game = game_summary_from_bundle(video_size_bytes, timestamp, &metadata);
    // Expected invalid/unfinished attempts remain in the private inventory only.
    game.video_available = recording_video_size(directory).is_ok();
    game.incomplete = !game.video_available;
    if game.video_available {
        let candidate = crate::league_match::read(directory, &metadata.media_id);
        game.match_group = candidate
            .as_ref()
            .map(|candidate| candidate.group_key.clone());
        if let Some(result) =
            crate::league_result::read(directory, &metadata.media_id, candidate.as_ref())
        {
            game.keystone_id = result
                .local_player
                .as_ref()
                .and_then(|player| player.perks.first())
                .and_then(|perk| perk.id)
                .and_then(|id| u32::try_from(id).ok())
                .filter(|id| *id > 0);
            game.league_result = Some(result.summary());
        }
    }
    game
}

fn game_summary_from_bundle(
    video_size_bytes: u64,
    timestamp: String,
    metadata: &MetadataDocument,
) -> GameSummary {
    GameSummary {
        media_id: Some(metadata.media_id.clone()),
        match_group: None,
        timestamp,
        champion: metadata
            .local_player_champion
            .clone()
            .unwrap_or_else(|| "Unknown".to_owned()),
        game_mode: metadata
            .game_mode
            .clone()
            .unwrap_or_else(|| "Unknown".to_owned()),
        duration_ms: display_duration_ms(&metadata.media_timeline),
        recorded_at: metadata.recorded_at.clone(),
        // History and replay semantics live in the indexed source data. These
        // compatibility fields deliberately carry no inferred event history.
        kills: 0,
        deaths: 0,
        assists: 0,
        summoner_spells: Vec::new(),
        keystone_id: None,
        items: Vec::new(),
        participants: Vec::new(),
        saved: metadata.saved,
        incomplete: false,
        video_size_bytes,
        video_available: video_size_bytes > 0,
        league_result: None,
    }
}

fn incomplete_summary(timestamp: String, video_size_bytes: u64) -> GameSummary {
    GameSummary {
        media_id: None,
        match_group: None,
        recorded_at: String::new(),
        timestamp,
        champion: "Unknown".to_owned(),
        game_mode: "Unknown".to_owned(),
        duration_ms: 0,
        kills: 0,
        deaths: 0,
        assists: 0,
        summoner_spells: Vec::new(),
        keystone_id: None,
        items: Vec::new(),
        participants: Vec::new(),
        saved: false,
        incomplete: true,
        video_size_bytes,
        video_available: video_size_bytes > 0,
        league_result: None,
    }
}

pub(crate) fn recording_export_authority(
    directory: &Path,
    game: Option<crate::clip_bundle::ClipGame>,
) -> Result<ExportRecordingAuthority> {
    let metadata = read_metadata(&directory.join(METADATA_JSON))?;
    let game = game.unwrap_or_else(|| export_game_context(directory, &metadata));
    Ok(ExportRecordingAuthority {
        media_timeline: metadata.media_timeline,
        encoder_used: metadata.encoder_used,
        game,
    })
}

fn export_game_context(
    directory: &Path,
    metadata: &MetadataDocument,
) -> crate::clip_bundle::ClipGame {
    use crate::clip_bundle::display_label;
    let candidate = crate::league_match::read(directory, &metadata.media_id);
    let result = crate::league_result::read(directory, &metadata.media_id, candidate.as_ref());
    let date = OffsetDateTime::parse(&metadata.recorded_at, &Rfc3339)
        .ok()
        .map(|_| metadata.recorded_at.clone());
    let mut game = crate::clip_bundle::ClipGame {
        match_group: candidate.as_ref().map(|value| value.group_key.clone()),
        played_at: date.clone(),
        part_recorded_at: date,
        champion: display_label(metadata.local_player_champion.as_deref()),
        account: display_label(candidate.as_ref().map(|value| value.local_riot_id.as_str()))
            .or_else(|| display_label(metadata.local_player_summoner_name.as_deref())),
        queue_id: candidate.as_ref().map(|value| value.queue_id),
        mode: display_label(candidate.as_ref().map(|value| value.game_mode.as_str()))
            .or_else(|| display_label(metadata.game_mode.as_deref())),
        ..Default::default()
    };
    if let Some(result) = result {
        game.apply_final_result(&result);
    }
    game
}

fn read_metadata(path: &Path) -> Result<MetadataDocument> {
    read_metadata_file(fs::File::open(path).context("recording metadata is unavailable")?)
}

fn read_metadata_file(file: fs::File) -> Result<MetadataDocument> {
    use std::io::Read;
    const MAX_METADATA_BYTES: u64 = 64 * 1024;
    let info = file
        .metadata()
        .context("could not inspect recording metadata")?;
    if !info.is_file() || info.len() > MAX_METADATA_BYTES {
        bail!("recording metadata exceeds its bounded format")
    }
    let mut bytes = Vec::new();
    file.take(MAX_METADATA_BYTES + 1)
        .read_to_end(&mut bytes)
        .context("could not read recording metadata")?;
    if bytes.len() as u64 > MAX_METADATA_BYTES {
        bail!("recording metadata exceeds its bounded format")
    }
    let metadata: MetadataDocument =
        serde_json::from_slice(&bytes).context("recording metadata is malformed")?;
    if metadata.schema_version != REPLAY_TIME_SCHEMA_VERSION {
        bail!("rebuild development library: metadata.json is not schema version 2")
    }
    metadata
        .media_timeline
        .validate()
        .context("rebuild development library: metadata.json media_timeline is invalid")?;
    if metadata.media_id != metadata.media_timeline.media_id {
        bail!("rebuild development library: metadata.json media_id does not match media_timeline")
    }
    if metadata._recording_codec != metadata.media_timeline.video.codec
        || metadata._capture_backend != metadata.media_timeline.producer.backend
        || metadata._media_runtime_id != metadata.media_timeline.producer.media_runtime_id
    {
        bail!(
            "rebuild development library: metadata.json recorder facts do not match media_timeline"
        )
    }
    if let Some(capture) = &metadata._capture
        && (capture._schema_version != 1
            || capture._backend != metadata._capture_backend
            || capture._media_runtime_id != metadata._media_runtime_id)
    {
        bail!(
            "rebuild development library: metadata.json capture facts do not match recorder facts"
        )
    }
    Ok(metadata)
}

pub(crate) fn map_game_tick(
    calibration: Option<&GameCalibrationV2>,
    game_tick: GameTick,
    media_timeline: &MediaTimelineV2,
) -> Result<MappedReplayTime> {
    match calibration {
        Some(calibration) => calibration
            .map_game_tick(game_tick, media_timeline.video.replay_end)
            .context("rebuild development library: game-log affine mapping is invalid"),
        None => Ok(MappedReplayTime::Unavailable {
            reason: MappingUnavailableReason::CalibrationUnavailable,
        }),
    }
}

fn display_duration_ms(media_timeline: &MediaTimelineV2) -> u64 {
    media_timeline.video.replay_end.get() / (REPLAY_TICKS_PER_SECOND / 1_000)
}

#[cfg(test)]
fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<T> {
    let bytes = fs::read(path).with_context(|| {
        format!(
            "rebuild development library: failed to read {}",
            path.display()
        )
    })?;
    serde_json::from_slice(&bytes).with_context(|| {
        format!(
            "rebuild development library: failed to parse {}",
            path.display()
        )
    })
}

pub(crate) fn compare_games(left: &GameSummary, right: &GameSummary) -> Ordering {
    match (left.incomplete, right.incomplete) {
        (false, true) => Ordering::Less,
        (true, false) => Ordering::Greater,
        _ => right
            .recorded_at
            .cmp(&left.recorded_at)
            .then_with(|| right.timestamp.cmp(&left.timestamp)),
    }
}

fn parse_clip_filename(filename: &str) -> Option<(&str, &str)> {
    let (game_timestamp, clip_timestamp) = filename.split_once('_')?;
    (valid_game_id(game_timestamp) && valid_timestamp(clip_timestamp))
        .then_some((game_timestamp, clip_timestamp))
}

pub(crate) fn valid_game_id(game_id: &str) -> bool {
    let Some((timestamp, suffix)) = game_id.split_once('-') else {
        return valid_timestamp(game_id);
    };
    if !valid_timestamp(timestamp) || !valid_timestamp(suffix) || suffix.contains('-') {
        return false;
    }
    suffix
        .parse::<u32>()
        .is_ok_and(|value| (1..1000).contains(&value) && value.to_string() == suffix)
}

pub(crate) fn valid_timestamp(timestamp: &str) -> bool {
    !timestamp.is_empty() && timestamp.bytes().all(|byte| byte.is_ascii_digit())
}

pub(crate) fn valid_clip_asset(filename: &str) -> bool {
    let Some((stem, extension)) = filename.rsplit_once('.') else {
        return false;
    };
    matches!(extension, "mp4" | "jpg") && parse_clip_filename(stem).is_some()
}

fn probe_duration_ms(ffprobe: &Path, path: &Path) -> Option<u64> {
    let mut command = Command::new(ffprobe);
    command.args([
        "-v",
        "error",
        "-show_entries",
        "format=duration",
        "-of",
        "default=noprint_wrappers=1:nokey=1",
    ]);
    command.arg(path);
    hide_console(&mut command);
    let output = command.output().ok()?;
    if !output.status.success() {
        return None;
    }
    let seconds = String::from_utf8(output.stdout)
        .ok()?
        .trim()
        .parse::<f64>()
        .ok()?;
    (seconds.is_finite() && seconds >= 0.0).then_some((seconds * 1_000.0).round() as u64)
}

#[cfg(windows)]
fn hide_console(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn hide_console(_command: &mut Command) {}

#[cfg(test)]
pub(crate) mod tests {
    use std::path::PathBuf;

    use chronobreak_replay_time::{
        AudioTimelineV2, CalibrationStatus, ContainerTimelineV2, GameCalibrationV2, MediaPts,
        ProducerEvidenceV2, Rational, ReplayTick, SignedReplayTick, VideoTimelineV2,
    };
    use serde_json::json;
    use tempfile::tempdir;

    use super::*;

    const MEDIA_ID: &str = "123e4567-e89b-42d3-a456-426614174000";
    const RECORDING_VIDEO: &[u8] = include_bytes!("../testdata/recording.mp4");

    fn timeline() -> MediaTimelineV2 {
        MediaTimelineV2 {
            schema_version: REPLAY_TIME_SCHEMA_VERSION,
            replay_ticks_per_second: REPLAY_TICKS_PER_SECOND,
            media_id: MediaId::parse(MEDIA_ID).unwrap(),
            video: VideoTimelineV2 {
                codec: "h264".to_owned(),
                profile: Some("High".to_owned()),
                time_base: Rational::positive(1, 15_360, "video time base").unwrap(),
                first_pts: MediaPts::new(0),
                frame_rate: Rational::positive(60, 1, "frame rate").unwrap(),
                frame_count: chronobreak_replay_time::FrameBoundary::new(600).unwrap(),
                one_past_last_pts: MediaPts::new(153_600),
                replay_end: ReplayTick::new(480_000_000).unwrap(),
                exact_cfr: true,
            },
            audio: AudioTimelineV2 {
                present: true,
                codec: Some("aac".to_owned()),
                sample_rate: Some(48_000),
                time_base: Some(Rational::positive(1, 48_000, "audio time base").unwrap()),
                first_pts: Some(MediaPts::new(0)),
                replay_start: Some(SignedReplayTick::new(0).unwrap()),
                replay_end: Some(SignedReplayTick::new(480_000_000).unwrap()),
            },
            container: ContainerTimelineV2 {
                start_seconds: Rational::new(0, 1).unwrap(),
                duration_seconds: Rational::positive(10, 1, "duration").unwrap(),
            },
            producer: ProducerEvidenceV2 {
                backend: "native".to_owned(),
                expected_frame_rate: Rational::positive(60, 1, "expected frame rate").unwrap(),
                expected_frame_count: chronobreak_replay_time::FrameBoundary::new(600).unwrap(),
                media_runtime_id: "test-runtime".to_owned(),
            },
            capture: None,
        }
    }

    fn available_calibration() -> serde_json::Value {
        serde_json::to_value(GameCalibrationV2 {
            status: CalibrationStatus::Available,
            sample_count: 5,
            first_game_tick: Some(GameTick::new(0).unwrap()),
            last_game_tick: Some(GameTick::new(20_000_000).unwrap()),
            replay_tick_at_game_zero: Some(SignedReplayTick::new(-48_000_000).unwrap()),
            maximum_rtt_game_ticks: 1_000,
            maximum_residual_game_ticks: 1,
            uncertainty_game_ticks: 1,
        })
        .unwrap()
    }

    // The disposable index tests need committed source observations.  This is
    // deliberately a source fixture: no library-facing snapshot or replay
    // projection is written alongside the recording media.
    fn write_index_source_fixture(directory: &Path, media_id: &MediaId) {
        use chronobreak_league_data::observation as obs;
        let source = obs::SourceEpoch {
            media_id: media_id.clone(),
            run_id: MediaId::parse("123e4567-e89b-42d3-a456-426614174001").unwrap(),
            epoch: 0,
        };
        let header = obs::journal::Header::new(&source);
        let file = fs::File::create(directory.join("league_observations.jsonl")).unwrap();
        let mut writer = obs::journal::Writer::new(file, header.clone()).unwrap();
        let mut state = obs::checkpoint::State::new(header, writer.position().clone());
        let evidence = |id, endpoint, game_stats| obs::Evidence {
            id: obs::ObservationId(id),
            source: source.clone(),
            endpoint,
            timing: obs::RequestTiming {
                start_us: id * 1_000,
                end_us: id * 1_000 + 10,
                received_at: "2026-08-05T10:00:00Z".into(),
            },
            game_stats,
            calibration: Some(obs::ObservationId(1)),
        };
        let calibration: GameCalibrationV2 =
            serde_json::from_value(available_calibration()).unwrap();
        let player = obs::RosterPlayer {
            participant: Some(obs::ParticipantId(1)),
            riot_id: Some("Player#EUW".into()),
            team: Some("ORDER".into()),
            champion_name: Some("Syndra".into()),
            level: Some(2),
            scores: Some(obs::Scores {
                creep_score: Some(8),
                ..Default::default()
            }),
            ..Default::default()
        };
        let roster = |id, game_stats| obs::Record::RosterObservation {
            evidence: evidence(
                id,
                obs::Endpoint::PlayerList,
                Some(obs::ObservationId(game_stats)),
            ),
            roster: obs::roster::RosterObservation {
                full: true,
                references: vec![obs::roster::PayloadId(1)],
                payloads: vec![obs::roster::SharedPlayer {
                    id: obs::roster::PayloadId(1),
                    player: player.clone(),
                }],
            },
        };
        let tracker = obs::events::EventTracker::new(source.clone());
        let resolved_local = || {
            vec![obs::events::ActorReference {
                participant: Some(obs::ParticipantId(1)),
                status: obs::events::ActorStatus::Resolved,
            }]
        };
        let unresolved = || {
            vec![obs::events::ActorReference {
                participant: None,
                status: obs::events::ActorStatus::Unresolved,
            }]
        };
        let events = tracker
            .prepare(
                &source,
                vec![
                    obs::Event {
                        source_id: Some(0),
                        source_time: Some(0.into()),
                        game_tick: Some(GameTick::new(0).unwrap()),
                        name: Some("ChampionKill".into()),
                        killer: Some("Player#EUW".into()),
                        victim: Some("Enemy#EUW".into()),
                        actors: Some(
                            [
                                (obs::events::ActorRole::Killer, resolved_local()),
                                (obs::events::ActorRole::Victim, unresolved()),
                            ]
                            .into(),
                        ),
                        ..Default::default()
                    },
                    obs::Event {
                        source_id: Some(1),
                        source_time: Some(1.into()),
                        game_tick: Some(GameTick::new(1_000_000).unwrap()),
                        name: Some("ChampionKill".into()),
                        killer: Some("Enemy#EUW".into()),
                        victim: Some("Player#EUW".into()),
                        actors: Some(
                            [
                                (obs::events::ActorRole::Killer, unresolved()),
                                (obs::events::ActorRole::Victim, resolved_local()),
                            ]
                            .into(),
                        ),
                        ..Default::default()
                    },
                    obs::Event {
                        source_id: Some(2),
                        source_time: Some(2.into()),
                        game_tick: Some(GameTick::new(2_000_000).unwrap()),
                        name: Some("DragonKill".into()),
                        stolen: Some(true),
                        recipient: Some("Player#EUW".into()),
                        actors: Some(
                            [(obs::events::ActorRole::Recipient, resolved_local())].into(),
                        ),
                        ..Default::default()
                    },
                ],
            )
            .unwrap();
        let rows = vec![
            obs::Record::Calibration {
                evidence: evidence(1, obs::Endpoint::GameStats, None),
                calibration,
            },
            obs::Record::Observation {
                observation: Box::new(obs::Observation::Success {
                    evidence: evidence(2, obs::Endpoint::GameStats, None),
                    payload: obs::Payload::GameStats(obs::GameStats {
                        game_tick: Some(GameTick::new(0).unwrap()),
                        game_mode: Some("CLASSIC".into()),
                        ..Default::default()
                    }),
                }),
            },
            obs::Record::LocalParticipant {
                evidence: evidence(3, obs::Endpoint::PlayerList, Some(obs::ObservationId(2))),
                participant: obs::ParticipantId(1),
            },
            roster(3, 2),
            obs::Record::Observation {
                observation: Box::new(obs::Observation::Success {
                    evidence: evidence(4, obs::Endpoint::GameStats, None),
                    payload: obs::Payload::GameStats(obs::GameStats {
                        game_tick: Some(GameTick::new(3_000_000).unwrap()),
                        game_mode: Some("CLASSIC".into()),
                        ..Default::default()
                    }),
                }),
            },
            roster(5, 4),
            obs::Record::EventObservation {
                evidence: evidence(6, obs::Endpoint::Events, Some(obs::ObservationId(4))),
                revisions: events.revisions().to_vec(),
            },
        ];
        let position = writer.commit(&rows).unwrap();
        state.apply(&rows, &position).unwrap();
        fs::write(
            directory.join("league_checkpoint.json"),
            state.snapshot().encode().unwrap(),
        )
        .unwrap();
        fs::write(
            directory.join("game_log.json"),
            obs::manifest::Manifest::from_checkpoint(state.snapshot())
                .encode()
                .unwrap(),
        )
        .unwrap();
    }

    pub(crate) fn write_game(
        root: &Path,
        timestamp: &str,
        recorded_at: &str,
        saved: bool,
    ) -> PathBuf {
        write_game_with_media(
            root,
            timestamp,
            recorded_at,
            saved,
            &MediaId::parse(MEDIA_ID).unwrap(),
        )
    }

    fn write_game_with_media(
        root: &Path,
        timestamp: &str,
        recorded_at: &str,
        saved: bool,
        media_id: &MediaId,
    ) -> PathBuf {
        let game = root.join("games").join(timestamp);
        fs::create_dir_all(&game).unwrap();
        fs::write(game.join(VIDEO_MP4), RECORDING_VIDEO).unwrap();
        let media_timeline = MediaTimelineV2 {
            media_id: media_id.clone(),
            ..timeline()
        };
        fs::write(
            game.join(METADATA_JSON),
            serde_json::to_vec(&json!({
                "schema_version": 2,
                "media_id": media_id,
                "media_timeline": media_timeline,
                "recorded_at": recorded_at,
                "game_mode": "CLASSIC",
                "local_player_summoner_name": "Player#EUW",
                "local_player_champion": "Syndra",
                "local_player_team": "ORDER",
                "encoder_used": "nvenc",
                "recording_codec": "h264",
                "recording_profile": "high",
                "recording_resolution": "1920x1080",
                "capture_backend": "native",
                "capture_adapter_luid": null,
                "capture_adapter_name": null,
                "capture_output": null,
                "encoder_interop": null,
                "media_runtime_id": "test-runtime",
                "capture_support_label": "fixture",
                "source_frames_surfaced": 0,
                "source_frames_superseded": 0,
                "cfr_duplicates": 0,
                "cfr_discards": 0,
                "pool_recreations": 0,
                "capture": null,
                "saved": saved
            }))
            .unwrap(),
        )
        .unwrap();
        write_index_source_fixture(&game, media_id);
        game
    }

    pub(crate) fn write_matched_game(
        root: &Path,
        timestamp: &str,
        recorded_at: &str,
        saved: bool,
    ) -> PathBuf {
        write_matched_game_with_media(
            root,
            timestamp,
            recorded_at,
            saved,
            &MediaId::parse(MEDIA_ID).unwrap(),
            "9007199254740993",
        )
    }

    pub(crate) fn write_matched_game_with_media(
        root: &Path,
        timestamp: &str,
        recorded_at: &str,
        saved: bool,
        media_id: &MediaId,
        game_id: &str,
    ) -> PathBuf {
        let game = write_game_with_media(root, timestamp, recorded_at, saved, media_id);
        let mut candidate = crate::league_match::fixture(media_id);
        candidate["game_id"] = game_id.into();
        fs::write(
            game.join("league_match.json"),
            serde_json::to_vec(&candidate).unwrap(),
        )
        .unwrap();
        game
    }

    fn mutation(root: &Path) -> LibraryMutation {
        let approved = crate::playback_file::ApprovedRoot::new(root).unwrap();
        LibraryMutation::acquire(root, &approved).unwrap()
    }

    include!("replay_descriptor_tests.rs");
    include!("league_match_tests.rs");

    fn core_snapshot(root: &Path) -> Result<LibrarySnapshot> {
        build_library_snapshot(
            root,
            "http://127.0.0.1:9000/cap/test",
            "test-scan".into(),
            || Ok(()),
        )
    }

    #[test]
    fn refresh_archives_complete_unmatched_bundles_and_retains_saved_or_incomplete() {
        let root = tempdir().unwrap();
        let root = root.path();
        let date = "2026-08-05T10:00:00Z";
        let missing = write_game(root, "100", date, false);
        let invalid = write_game(root, "101", date, true);
        fs::write(invalid.join("league_match.json"), b"invalid match context").unwrap();
        let matched = write_matched_game(root, "102", "2026-08-14T10:00:00Z", false);
        let partial = write_game(root, "103", date, false);
        fs::write(partial.join(VIDEO_MP4), b"partial").unwrap();
        let clip = root.join("clips/100_1.mp4");
        fs::create_dir(clip.parent().unwrap()).unwrap();
        fs::write(&clip, RECORDING_VIDEO).unwrap();
        let original: Vec<_> = fs::read_dir(&missing)
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                (entry.file_name(), fs::read(entry.path()).unwrap())
            })
            .collect();
        let before = core_snapshot(root).unwrap();
        let approved = crate::playback_file::ApprovedRoot::new(root).unwrap();
        let refresh = || {
            refresh_library_snapshot(root, &approved, "", "archive-test".into(), || Ok(())).unwrap()
        };
        let after = refresh();
        assert_eq!(after.archive_error, None);
        assert_eq!(after.newly_archived.count, 2);
        assert_eq!(after.newly_archived.bytes, 2 * RECORDING_VIDEO.len() as u64);
        assert_eq!(after.usage.game_count, 2);
        assert_eq!(storage_usage(approved.path()).unwrap().0, before.usage);
        assert_eq!(after.games.len(), 1);
        assert_eq!(after.games[0].timestamp, "102");
        assert!(after.games[0].match_group.is_some());
        let archive = root.join(UNMATCHED_RECORDINGS);
        assert!(!missing.exists() && !invalid.exists() && matched.exists() && partial.exists());
        for (name, bytes) in original {
            assert_eq!(fs::read(archive.join("100").join(name)).unwrap(), bytes);
        }
        assert_eq!(after.clips[0].filename, "100_1");
        assert_eq!(fs::read(&clip).unwrap(), RECORDING_VIDEO);
        assert_eq!(refresh().archive_error, None);

        let partial_archive = archive.join("104");
        fs::create_dir(&partial_archive).unwrap();
        fs::copy(
            partial.join(METADATA_JSON),
            partial_archive.join(METADATA_JSON),
        )
        .unwrap();
        fs::copy(partial.join(VIDEO_MP4), partial_archive.join(VIDEO_MP4)).unwrap();
        let owner = mutation(root);
        let now = OffsetDateTime::parse("2026-08-15T10:00:00Z", &Rfc3339).unwrap();
        assert_eq!(run_auto_delete_at(&owner, 3, now).unwrap().deleted_count, 1);
        assert!(!archive.join("100").exists());
        assert!(archive.join("101").is_dir() && partial_archive.is_dir() && partial.is_dir());
        assert!(matched.is_dir() && clip.is_file());
    }

    #[test]
    fn refresh_reports_unmatched_archive_collision_and_preserves_source() {
        let root = tempdir().unwrap();
        let root = root.path();
        let source = write_game(root, "100", "2026-08-05T10:00:00Z", false);
        let destination = root.join(UNMATCHED_RECORDINGS).join("100");
        fs::create_dir_all(&destination).unwrap();
        fs::write(destination.join(VIDEO_MP4), b"existing").unwrap();
        let approved = crate::playback_file::ApprovedRoot::new(root).unwrap();
        let snapshot =
            refresh_library_snapshot(root, &approved, "", "collision-test".into(), || Ok(()))
                .unwrap();
        assert!(
            snapshot
                .archive_error
                .as_deref()
                .is_some_and(|error| error.contains("Recording 100"))
        );
        assert_eq!(snapshot.games[0].match_group, None);
        assert_eq!(fs::read(source.join(VIDEO_MP4)).unwrap(), RECORDING_VIDEO);
        assert_eq!(fs::read(destination.join(VIDEO_MP4)).unwrap(), b"existing");
    }

    #[test]
    fn refresh_preserves_source_when_archive_collection_is_invalid() {
        let root = tempdir().unwrap();
        let root = root.path();
        let source = write_game(root, "100", "2026-08-05T10:00:00Z", false);
        fs::write(root.join(UNMATCHED_RECORDINGS), b"not a directory").unwrap();
        let approved = crate::playback_file::ApprovedRoot::new(root).unwrap();
        let snapshot =
            refresh_library_snapshot(root, &approved, "", "guard-test".into(), || Ok(())).unwrap();
        assert!(snapshot.archive_error.is_some());
        assert_eq!(fs::read(source.join(VIDEO_MP4)).unwrap(), RECORDING_VIDEO);
    }

    #[test]
    fn snapshot_derives_all_views_from_one_summary_read_per_game_without_probes() {
        let root = tempdir().unwrap();
        write_game(root.path(), "1786000000", "2026-08-05T10:00:00Z", false);
        write_game(root.path(), "1786000001-1", "2026-08-06T10:00:00Z", true);
        let clips = root.path().join("clips");
        fs::create_dir(&clips).unwrap();
        // Deliberately non-media fixture bytes: core scan must not depend on probing.
        fs::write(clips.join("1786000000_100.mp4"), b"clip-one").unwrap();
        fs::write(clips.join("1786000000_100.jpg"), b"thumbnail").unwrap();
        fs::write(clips.join("999_200.mp4"), b"source-less").unwrap();
        fs::write(clips.join("unrecognized.mp4"), b"storage-only").unwrap();
        fs::write(clips.join("1786000000_300.MP4"), b"ignored-extension").unwrap();
        fs::create_dir(clips.join("1786000000_400.mp4")).unwrap();
        fs::create_dir(root.path().join("games/not-a-game")).unwrap();
        let mut reads = HashMap::new();
        let snapshot = build_library_snapshot_with(
            root.path(),
            "http://127.0.0.1:9000/cap/test",
            "one-scan".into(),
            || Ok(()),
            |path, timestamp| {
                *reads.entry(timestamp.clone()).or_insert(0) += 1;
                let game = read_game_summary(path, timestamp);
                // Change the backing files after their read. Clip enrichment and
                // storage must use the collected summary, not re-read these files.
                fs::write(path.join(METADATA_JSON), b"changed after read").unwrap();
                fs::write(path.join(VIDEO_MP4), b"changed media length").unwrap();
                game
            },
        )
        .unwrap();
        assert_eq!(reads.len(), 2);
        assert!(reads.values().all(|count| *count == 1));
        assert_eq!(
            snapshot
                .games
                .iter()
                .map(|g| g.timestamp.as_str())
                .collect::<Vec<_>>(),
            ["1786000001-1", "1786000000"]
        );
        assert!(snapshot.games.iter().all(|game| !game.incomplete));
        assert_eq!(
            snapshot.usage,
            StorageUsage {
                games_bytes: 2 * RECORDING_VIDEO.len() as u64,
                clips_bytes: 31,
                game_count: 2,
                clip_count: 3
            }
        );
        assert_eq!(
            snapshot
                .clips
                .iter()
                .map(|clip| clip.filename.as_str())
                .collect::<Vec<_>>(),
            ["999_200", "1786000000_100"]
        );
        let orphan = &snapshot.clips[0];
        assert_eq!(orphan.source_champion, None);
        assert_eq!(orphan.source_date, None);
        assert_eq!(orphan.thumbnail_url, None);
        let sourced = &snapshot.clips[1];
        assert_eq!(sourced.source_champion.as_deref(), Some("Syndra"));
        assert_eq!(
            sourced.source_date.as_deref(),
            Some(snapshot.games[1].recorded_at.as_str())
        );
        assert_eq!(sourced.file_size_bytes, 8);
        assert!(sourced.thumbnail_path.is_some());
        assert_eq!(
            sourced.thumbnail_url.as_deref(),
            Some("http://127.0.0.1:9000/cap/test/clips/1786000000_100.jpg")
        );
        assert!(snapshot.clips.iter().all(|clip| clip.duration_ms.is_none()));
        assert!(serde_json::to_value(&snapshot).unwrap()["clips"][0]["duration_ms"].is_null());
        // A later explicit scan is rebuilt from disk, not the previous result.
        let rebuilt = core_snapshot(root.path()).unwrap();
        assert!(rebuilt.games.is_empty());
        assert_eq!(rebuilt.usage.games_bytes, 40);
    }

    #[test]
    fn snapshot_requires_strict_media_without_reading_optional_source_data() {
        let root = tempdir().unwrap();
        write_game(root.path(), "100", "2026-08-05T10:00:00Z", false);
        let limited = write_game(root.path(), "101", "2026-08-05T10:00:00Z", true);
        let mut limited_metadata: serde_json::Value =
            read_json(&limited.join(METADATA_JSON)).unwrap();
        for key in [
            "local_player_summoner_name",
            "local_player_champion",
            "local_player_team",
            "game_mode",
        ] {
            limited_metadata.as_object_mut().unwrap().remove(key);
        }
        fs::write(
            limited.join(METADATA_JSON),
            serde_json::to_vec(&limited_metadata).unwrap(),
        )
        .unwrap();
        for leaf in [
            "game_log.json",
            "league_checkpoint.json",
            "league_match.json",
            "league_result.json",
        ] {
            fs::write(limited.join(leaf), b"invalid optional League data").unwrap();
        }
        let invalid = write_game(root.path(), "102", "2026-08-05T10:00:00Z", false);
        fs::write(invalid.join(METADATA_JSON), b"invalid").unwrap();
        let v1 = write_game(root.path(), "103", "2026-08-05T10:00:00Z", false);
        let mut metadata: serde_json::Value =
            serde_json::from_slice(&fs::read(v1.join(METADATA_JSON)).unwrap()).unwrap();
        metadata["schema_version"] = json!(1);
        fs::write(
            v1.join(METADATA_JSON),
            serde_json::to_vec(&metadata).unwrap(),
        )
        .unwrap();
        let no_video = write_game(root.path(), "104", "2026-08-05T10:00:00Z", false);
        fs::remove_file(no_video.join(VIDEO_MP4)).unwrap();
        fs::create_dir(root.path().join("games/105")).unwrap();
        let partial = root.path().join("games/105/video.partial.mp4");
        let diagnostic = root.path().join("games/105/recorder.log");
        fs::write(&partial, b"preserve recoverable media").unwrap();
        fs::write(&diagnostic, b"preserve failure evidence").unwrap();
        let empty = write_game(root.path(), "106", "2026-08-05T10:00:00Z", false);
        fs::write(empty.join(VIDEO_MP4), []).unwrap();
        let directory_video = write_game(root.path(), "107", "2026-08-05T10:00:00Z", false);
        fs::remove_file(directory_video.join(VIDEO_MP4)).unwrap();
        fs::create_dir(directory_video.join(VIDEO_MP4)).unwrap();
        let junk = write_game(root.path(), "108", "2026-08-05T10:00:00Z", false);
        fs::write(junk.join(VIDEO_MP4), b"junk").unwrap();
        let truncated = write_game(root.path(), "109", "2026-08-05T10:00:00Z", false);
        fs::write(truncated.join(VIDEO_MP4), &RECORDING_VIDEO[..64]).unwrap();
        let snapshot = core_snapshot(root.path()).unwrap();
        assert_eq!(snapshot.usage.game_count, 10);
        assert_eq!(
            snapshot.usage.games_bytes,
            4 * RECORDING_VIDEO.len() as u64 + 68
        );
        assert_eq!(storage_usage(root.path()).unwrap().0, snapshot.usage);
        assert_eq!(snapshot.games.len(), 2);
        assert!(snapshot.games.iter().all(usable_recording));
        assert_eq!(list_games(root.path()).unwrap(), snapshot.games);
        assert!(
            snapshot
                .games
                .iter()
                .find(|g| g.timestamp == "101")
                .is_some_and(|g| g.saved
                    && g.champion == "Unknown"
                    && g.game_mode == "Unknown"
                    && g.participants.is_empty())
        );
        assert!(snapshot.games.iter().all(|g| {
            replay_descriptor(root.path(), "test-origin", &g.timestamp, "token".into()).is_ok()
        }));
        assert!(
            snapshot
                .games
                .iter()
                .find(|g| g.timestamp == "100")
                .is_some_and(|g| !g.incomplete && g.video_available)
        );
        for timestamp in ["102", "103", "104", "105", "106", "107", "108", "109"] {
            assert!(
                replay_descriptor(root.path(), "test-origin", timestamp, "token".into()).is_err()
            );
        }
        assert_eq!(core_snapshot(root.path()).unwrap().games, snapshot.games);
        assert_eq!(fs::read(partial).unwrap(), b"preserve recoverable media");
        assert_eq!(fs::read(diagnostic).unwrap(), b"preserve failure evidence");
        assert_eq!(fs::read(invalid.join(METADATA_JSON)).unwrap(), b"invalid");
        assert_eq!(fs::read(junk.join(VIDEO_MP4)).unwrap(), b"junk");
        assert_eq!(
            fs::read(truncated.join(VIDEO_MP4)).unwrap(),
            &RECORDING_VIDEO[..64]
        );
    }

    #[test]
    fn snapshot_missing_directories_are_empty_but_enumeration_failures_are_errors() {
        let root = tempdir().unwrap();
        let empty = core_snapshot(root.path()).unwrap();
        assert_eq!(
            empty.usage,
            StorageUsage {
                games_bytes: 0,
                clips_bytes: 0,
                game_count: 0,
                clip_count: 0
            }
        );
        for name in ["games", "clips"] {
            let blocked = root.path().join(name);
            fs::write(&blocked, b"not a directory").unwrap();
            assert!(core_snapshot(root.path()).is_err());
            fs::remove_file(blocked).unwrap();
        }
    }

    #[test]
    fn snapshot_cancellation_stops_between_game_entries() {
        use std::cell::Cell;
        let root = tempdir().unwrap();
        for timestamp in ["100", "101", "102"] {
            write_game(root.path(), timestamp, "2026-08-05T10:00:00Z", false);
        }
        let reads = Cell::new(0);
        let result = build_library_snapshot_with(
            root.path(),
            "test-origin",
            "cancelled".into(),
            || {
                anyhow::ensure!(reads.get() == 0, "superseded");
                Ok(())
            },
            |path, timestamp| {
                reads.set(reads.get() + 1);
                read_game_summary(path, timestamp)
            },
        );
        assert!(result.is_err());
        assert_eq!(reads.get(), 1);
    }

    #[test]
    fn save_requires_and_preserves_strict_schema_v2_metadata() {
        let root = tempdir().unwrap();
        let game = write_game(root.path(), "1786000000", "2026-08-05T10:00:00Z", false);
        save_game(&mutation(root.path()), "1786000000", true).unwrap();
        let metadata: MetadataDocument = read_metadata(&game.join(METADATA_JSON)).unwrap();
        assert!(metadata.saved);
        assert_eq!(metadata.media_id.as_str(), MEDIA_ID);
    }

    #[test]
    fn audio_summary_is_optional_strict_and_preserved_by_save() {
        let root = tempdir().unwrap();
        let game = write_game(root.path(), "42", "2026-10-30T00:00:00Z", false);
        let path = game.join(METADATA_JSON);
        let original: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let summary =
            serde_json::to_value(league_replay_recorder::poller::AudioCaptureSummaryV1::default())
                .unwrap();
        let mut capture = json!({
            "schema_version":1,"backend":original["capture_backend"],"diagnostics_abi":1,
            "support_label":"fixture","capture_adapter_luid":"1","encoder_adapter_luid":"1",
            "capture_adapter_name":"fixture","capture_output":"fixture","encoder_backend":"nvenc",
            "encoder_interop":"fixture","media_runtime_id":original["media_runtime_id"],
            "source_format":"BGRA","converted_format":"NV12","host_readback":false,"gpu_stages":[],
            "frame_pool_capacity":2,"capture_output_pool_capacity":1,"filter_buffered_frame_limit":0,
            "encoder_depth":4,"progress_stall_timeout_seconds":15,"maximum_texture_bytes":0,
            "source_frames_surfaced":0,"source_frames_superseded":0,"encoded_frames":0,"muxed_bytes":0,
            "cfr_duplicates":0,"cfr_discards":0,"pool_recreations":0,"first_qpc_100ns":1,
            "latest_qpc_100ns":1,"terminal_progress":true
        });
        for with_audio in [false, true] {
            if with_audio {
                capture["audio"] = summary.clone();
            }
            let mut value = original.clone();
            value["capture"] = capture.clone();
            fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
            read_metadata(&path).unwrap();
            save_game(&mutation(root.path()), "42", true).unwrap();
            let saved: serde_json::Value =
                serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            assert_eq!(saved["capture"], capture);
        }
        for bad in [json!({"foreign":1}), json!({"schema_version":2})] {
            let mut changed = summary.clone();
            for (key, value) in bad.as_object().unwrap() {
                changed[key] = value.clone();
            }
            assert!(
                serde_json::from_value::<AudioCaptureSummaryDocument>(changed.clone()).is_err()
            );
            assert!(
                serde_json::from_value::<league_replay_recorder::poller::AudioCaptureSummaryV1>(
                    changed
                )
                .is_err()
            );
        }
    }

    #[test]
    fn publication_receipt_is_optional_preserved_and_does_not_relax_other_fields() {
        let root = tempdir().unwrap();
        let game = write_game(root.path(), "42", "2026-10-30T00:00:00Z", false);
        let path = game.join(METADATA_JSON);
        let mut value: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let receipt = json!({"version":1,"media_id":MEDIA_ID,"directory":{"volume":1,"file_id":[1]},
            "media":{"volume":1,"file_id":[2]},"length":5,"last_write":3});
        value["publication"] = receipt.clone();
        fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
        assert!(!list_games(root.path()).unwrap()[0].incomplete);
        replay_descriptor(root.path(), "http://localhost", "42", "fixture".into()).unwrap();
        save_game(&mutation(root.path()), "42", true).unwrap();
        let mut saved: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved["publication"], receipt);
        assert_eq!(saved["saved"], true);
        saved["foreign_field"] = json!(1);
        fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
        assert!(read_metadata(&path).is_err());
    }

    #[test]
    #[ignore = "requires sentinel-marked QUEUEBACK_RECOVERY_FIXTURE_LIBRARY from generated recorder recovery fixture"]
    fn generated_recovered_recording_admits_one_playable_library_entry() {
        let fixture =
            PathBuf::from(std::env::var_os("QUEUEBACK_RECOVERY_FIXTURE_LIBRARY").unwrap());
        assert!(
            fixture
                .join("QUEUEBACK_GENERATED_RECOVERY_FIXTURE")
                .is_file()
        );
        let root = tempdir().unwrap();
        let game = root.path().join("games/42");
        fs::create_dir_all(&game).unwrap();
        for leaf in [METADATA_JSON, VIDEO_MP4] {
            fs::copy(fixture.join("games/42").join(leaf), game.join(leaf)).unwrap();
        }
        for _ in 0..2 {
            let games = list_games(root.path()).unwrap();
            assert_eq!(games.len(), 1);
            assert!(!games[0].incomplete);
            replay_descriptor(root.path(), "http://localhost", "42", "fixture".into()).unwrap();
        }
        save_game(&mutation(root.path()), "42", true).unwrap();
        let metadata = read_metadata(&game.join(METADATA_JSON)).unwrap();
        assert!(metadata.saved);
        assert!(metadata._publication.is_some());
    }

    #[test]
    fn excludes_incomplete_bundles_without_removing_them() {
        let root = tempdir().unwrap();
        write_game(root.path(), "1786000000", "2026-08-05T10:00:00Z", false);
        let incomplete = root.path().join("games").join("1786000001");
        fs::create_dir_all(&incomplete).unwrap();
        fs::write(incomplete.join(VIDEO_MP4), b"partial").unwrap();
        let games = list_games(root.path()).unwrap();
        assert_eq!(games.len(), 1);
        assert!(!games[0].incomplete);
        assert_eq!(fs::read(incomplete.join(VIDEO_MP4)).unwrap(), b"partial");
    }

    #[test]
    fn conventional_and_fragmented_recordings_share_replay_admission() {
        let root = tempdir().unwrap();
        let game = write_game(root.path(), "100", "2026-08-05T10:00:00Z", false);
        for bytes in [
            RECORDING_VIDEO,
            include_bytes!("../testdata/recording-fragmented.mp4").as_slice(),
        ] {
            fs::write(game.join(VIDEO_MP4), bytes).unwrap();
            assert_eq!(list_games(root.path()).unwrap().len(), 1);
            replay_descriptor(root.path(), "origin", "100", "token".into()).unwrap();
            assert_eq!(fs::read(game.join(VIDEO_MP4)).unwrap(), bytes);
        }
    }

    #[test]
    fn history_keystone_uses_only_validated_local_final_facts() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/preprod-library/library/games");
        for (id, keystone) in [("1792431584", 9923), ("1792432630", 8112)] {
            let root = tempdir().unwrap();
            let target = root.path();
            for name in [METADATA_JSON, "league_match.json", "league_result.json"] {
                fs::copy(fixtures.join(id).join(name), target.join(name)).unwrap();
            }
            fs::write(target.join(VIDEO_MP4), RECORDING_VIDEO).unwrap();
            assert_eq!(
                read_game_summary(target, id.into()).keystone_id,
                Some(keystone)
            );
            let result_path = target.join("league_result.json");
            let original: serde_json::Value =
                serde_json::from_slice(&fs::read(&result_path).unwrap()).unwrap();
            for value in [
                serde_json::Value::Null,
                json!(0),
                json!(u64::from(u32::MAX) + 1),
            ] {
                let mut changed = original.clone();
                changed["local_player"]["perks"][0]["id"] = value;
                fs::write(&result_path, serde_json::to_vec(&changed).unwrap()).unwrap();
                assert_eq!(read_game_summary(target, id.into()).keystone_id, None);
            }
            let mut changed = original;
            changed["media_id"] = json!("11111111-2222-4333-8444-555555555555");
            fs::write(&result_path, serde_json::to_vec(&changed).unwrap()).unwrap();
            let summary = read_game_summary(target, id.into());
            assert!(summary.keystone_id.is_none() && summary.league_result.is_none());
            fs::remove_file(result_path).unwrap();
            assert!(read_game_summary(target, id.into()).keystone_id.is_none());
        }
    }

    #[test]
    fn validates_clip_asset_names() {
        assert!(valid_clip_asset("1786000000_1786000100.mp4"));
        assert!(valid_clip_asset("1786000000_1786000100.jpg"));
        assert!(valid_clip_asset("1786000000-1_1786000100.mp4"));
        assert!(!valid_clip_asset("../video.mp4"));
        assert!(!valid_clip_asset("1786000000_notes.mp4"));
    }

    #[test]
    fn accepts_only_canonical_recorder_collision_suffixes_as_game_ids() {
        assert!(valid_game_id("1786000000"));
        assert!(valid_game_id("1786000000-1"));
        assert!(valid_game_id("1786000000-999"));
        assert!(!valid_game_id("1786000000-0"));
        assert!(!valid_game_id("1786000000-01"));
        assert!(!valid_game_id("1786000000-1000"));
        assert!(!valid_game_id("1786000000-1-2"));
        assert!(!valid_game_id("../1786000000-1"));
    }
}
