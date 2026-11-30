use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::pin::Pin;
#[cfg(feature = "replay-benchmark")]
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::task::{Context as TaskContext, Poll};
use std::time::Duration;
#[cfg(feature = "replay-benchmark")]
use std::time::Instant;

use anyhow::{Context, Result};
use axum::body::{Body, Bytes};
use axum::extract::{Path as AxumPath, State};
use axum::http::header::{
    ACCEPT_RANGES, CACHE_CONTROL, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, RANGE,
};
use axum::http::{HeaderMap, HeaderValue, Method, Request, Response, StatusCode};
use axum::routing::any;
use axum::{Extension, Router};
use chronobreak_replay_time::MediaTimelineV2;
use serde::Serialize;
use tokio::fs::File;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeekExt, ReadBuf, SeekFrom};
use tokio::net::TcpListener;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio_util::io::ReaderStream;

use crate::clip_bundle::{ClipId, Inventory, THUMBNAIL};
use crate::ddragon;
use crate::library::{valid_clip_asset, valid_game_id};
use crate::music;
use crate::playback_file::{self, ApprovedRoot, FileFacts, FileScope};
use crate::playback_policy::{self, BoundServer, DeliveryPolicy};
use crate::replay_index::{self, ReplayIndex};

const HEVC_PROBE: &[u8] = include_bytes!("../resources/hevc-probe.mp4");
const MAX_CONNECTIONS: usize = 64;
const INDEX_CACHE_CAPACITY: usize = 4;
const INDEX_LEASE_CAPACITY: usize = 8;
#[cfg(feature = "replay-benchmark")]
const BENCHMARK_REQUEST_CAPACITY: usize = 4096;

#[derive(Debug, Default)]
pub struct PlaybackMetrics {
    requests: AtomicU64,
    range_requests: AtomicU64,
    response_bytes: AtomicU64,
    completed_streams: AtomicU64,
    cancelled_streams: AtomicU64,
    active_connections: AtomicU64,
    peak_connections: AtomicU64,
    rejected_connections: AtomicU64,
    rejected_requests: AtomicU64,
    active_streams: AtomicU64,
    peak_streams: AtomicU64,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
pub struct ServerMetrics {
    pub requests: u64,
    pub range_requests: u64,
    pub response_bytes: u64,
    pub completed_streams: u64,
    pub cancelled_streams: u64,
    pub active_connections: u64,
    pub peak_connections: u64,
    pub rejected_connections: u64,
    pub rejected_requests: u64,
    pub active_streams: u64,
    pub peak_streams: u64,
}

impl PlaybackMetrics {
    pub fn snapshot(&self) -> ServerMetrics {
        ServerMetrics {
            requests: self.requests.load(Ordering::Relaxed),
            range_requests: self.range_requests.load(Ordering::Relaxed),
            response_bytes: self.response_bytes.load(Ordering::Relaxed),
            completed_streams: self.completed_streams.load(Ordering::Relaxed),
            cancelled_streams: self.cancelled_streams.load(Ordering::Relaxed),
            active_connections: self.active_connections.load(Ordering::Relaxed),
            peak_connections: self.peak_connections.load(Ordering::Relaxed),
            rejected_connections: self.rejected_connections.load(Ordering::Relaxed),
            rejected_requests: self.rejected_requests.load(Ordering::Relaxed),
            active_streams: self.active_streams.load(Ordering::Relaxed),
            peak_streams: self.peak_streams.load(Ordering::Relaxed),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RouteClass {
    GameVideo,
    Clip,
    BuiltInMusic,
    ImportedMusic,
    HevcProbe,
    Ddragon,
}

#[cfg(feature = "replay-benchmark")]
#[derive(Debug, Clone, Serialize)]
pub struct RequestLifecycle {
    pub schema_version: u32,
    pub run_id: String,
    pub scenario_id: String,
    pub trial_id: String,
    pub monotonic_ms: f64,
    pub source: String,
    pub kind: String,
    pub request_id: u64,
    pub route_class: RouteClass,
    pub method: String,
    pub status: u16,
    pub range_start: Option<u64>,
    pub range_end: Option<u64>,
    pub declared_bytes: u64,
    pub delivered_bytes: u64,
    pub started_ms: f64,
    pub first_byte_ms: Option<f64>,
    pub completed_ms: f64,
    pub outcome: String,
}

#[cfg(feature = "replay-benchmark")]
#[derive(Debug, Clone, Serialize)]
pub struct RequestTelemetrySnapshot {
    pub capacity: u64,
    pub high_water_mark: u64,
    pub overwritten_records: u64,
    pub active_streams: u64,
    pub peak_active_streams: u64,
    pub pending_records: u64,
    pub requests: Vec<RequestLifecycle>,
}

#[cfg(feature = "replay-benchmark")]
#[derive(Debug, Default)]
struct RequestBuffer {
    records: VecDeque<RequestLifecycle>,
    high_water_mark: u64,
}

#[cfg(feature = "replay-benchmark")]
#[derive(Debug)]
pub struct BenchmarkRequestTelemetry {
    run_id: String,
    scenario_id: String,
    trial_id: String,
    monotonic_offset_ms: f64,
    started_at: Instant,
    next_request_id: AtomicU64,
    active_streams: AtomicU64,
    peak_active_streams: AtomicU64,
    overwritten_records: AtomicU64,
    buffer: Mutex<RequestBuffer>,
}

#[cfg(feature = "replay-benchmark")]
impl BenchmarkRequestTelemetry {
    pub fn new(
        run_id: String,
        scenario_id: String,
        trial_id: String,
        monotonic_offset_ms: f64,
    ) -> Self {
        Self {
            run_id,
            scenario_id,
            trial_id,
            monotonic_offset_ms,
            started_at: Instant::now(),
            next_request_id: AtomicU64::new(1),
            active_streams: AtomicU64::new(0),
            peak_active_streams: AtomicU64::new(0),
            overwritten_records: AtomicU64::new(0),
            buffer: Mutex::new(RequestBuffer::default()),
        }
    }

    fn elapsed_ms(&self) -> f64 {
        self.monotonic_offset_ms + self.started_at.elapsed().as_secs_f64() * 1_000.0
    }

    fn begin(self: &Arc<Self>, route_class: RouteClass, method: &Method) -> PendingRequest {
        let active = self.active_streams.fetch_add(1, Ordering::Relaxed) + 1;
        self.peak_active_streams
            .fetch_max(active, Ordering::Relaxed);
        PendingRequest {
            telemetry: Arc::clone(self),
            request_id: self.next_request_id.fetch_add(1, Ordering::Relaxed),
            route_class,
            method: method.as_str().to_owned(),
            started_ms: self.elapsed_ms(),
            finished: false,
        }
    }

    fn push(&self, record: RequestLifecycle) {
        let mut buffer = self
            .buffer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if buffer.records.len() == BENCHMARK_REQUEST_CAPACITY {
            buffer.records.pop_front();
            self.overwritten_records.fetch_add(1, Ordering::Relaxed);
        }
        buffer.records.push_back(record);
        buffer.high_water_mark = buffer.high_water_mark.max(buffer.records.len() as u64);
    }

    pub fn take(&self, maximum: usize) -> RequestTelemetrySnapshot {
        let mut buffer = self
            .buffer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let count = maximum.min(buffer.records.len());
        let requests = buffer.records.drain(..count).collect::<Vec<_>>();
        RequestTelemetrySnapshot {
            capacity: BENCHMARK_REQUEST_CAPACITY as u64,
            high_water_mark: buffer.high_water_mark,
            overwritten_records: self.overwritten_records.load(Ordering::Relaxed),
            active_streams: self.active_streams.load(Ordering::Relaxed),
            peak_active_streams: self.peak_active_streams.load(Ordering::Relaxed),
            pending_records: buffer.records.len() as u64,
            requests,
        }
    }
}

#[cfg(feature = "replay-benchmark")]
struct PendingRequest {
    telemetry: Arc<BenchmarkRequestTelemetry>,
    request_id: u64,
    route_class: RouteClass,
    method: String,
    started_ms: f64,
    finished: bool,
}

#[cfg(feature = "replay-benchmark")]
impl PendingRequest {
    fn finish(
        mut self,
        status: StatusCode,
        range: Option<(u64, u64)>,
        declared_bytes: u64,
        delivered_bytes: u64,
        first_byte: bool,
        outcome: &str,
    ) {
        let completed_ms = self.telemetry.elapsed_ms();
        self.telemetry.push(RequestLifecycle {
            schema_version: 1,
            run_id: self.telemetry.run_id.clone(),
            scenario_id: self.telemetry.scenario_id.clone(),
            trial_id: self.telemetry.trial_id.clone(),
            monotonic_ms: completed_ms,
            source: "server".to_owned(),
            kind: "request_lifecycle".to_owned(),
            request_id: self.request_id,
            route_class: self.route_class,
            method: self.method.clone(),
            status: status.as_u16(),
            range_start: range.map(|(start, _)| start),
            range_end: range.map(|(_, end)| end),
            declared_bytes,
            delivered_bytes,
            started_ms: self.started_ms,
            first_byte_ms: first_byte.then_some(completed_ms),
            completed_ms,
            outcome: outcome.to_owned(),
        });
        self.finished = true;
        self.telemetry
            .active_streams
            .fetch_sub(1, Ordering::Relaxed);
    }

    fn stream(
        mut self,
        status: StatusCode,
        range: (u64, u64),
        declared_bytes: u64,
    ) -> RequestTracker {
        self.finished = true;
        RequestTracker {
            telemetry: Arc::clone(&self.telemetry),
            request_id: self.request_id,
            route_class: self.route_class,
            method: self.method.clone(),
            status,
            range,
            declared_bytes,
            delivered_bytes: 0,
            started_ms: self.started_ms,
            first_byte_ms: None,
            finished: false,
        }
    }
}

#[cfg(feature = "replay-benchmark")]
impl Drop for PendingRequest {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        let completed_ms = self.telemetry.elapsed_ms();
        self.telemetry.push(RequestLifecycle {
            schema_version: 1,
            run_id: self.telemetry.run_id.clone(),
            scenario_id: self.telemetry.scenario_id.clone(),
            trial_id: self.telemetry.trial_id.clone(),
            monotonic_ms: completed_ms,
            source: "server".to_owned(),
            kind: "request_lifecycle".to_owned(),
            request_id: self.request_id,
            route_class: self.route_class,
            method: self.method.clone(),
            status: 499,
            range_start: None,
            range_end: None,
            declared_bytes: 0,
            delivered_bytes: 0,
            started_ms: self.started_ms,
            first_byte_ms: None,
            completed_ms,
            outcome: "cancelled".to_owned(),
        });
        self.telemetry
            .active_streams
            .fetch_sub(1, Ordering::Relaxed);
    }
}

#[cfg(feature = "replay-benchmark")]
struct RequestTracker {
    telemetry: Arc<BenchmarkRequestTelemetry>,
    request_id: u64,
    route_class: RouteClass,
    method: String,
    status: StatusCode,
    range: (u64, u64),
    declared_bytes: u64,
    delivered_bytes: u64,
    started_ms: f64,
    first_byte_ms: Option<f64>,
    finished: bool,
}

#[cfg(feature = "replay-benchmark")]
impl RequestTracker {
    fn observe(&mut self, bytes: u64) {
        if bytes > 0 && self.first_byte_ms.is_none() {
            self.first_byte_ms = Some(self.telemetry.elapsed_ms());
        }
        self.delivered_bytes = self.delivered_bytes.saturating_add(bytes);
    }

    fn complete(&mut self) {
        self.finish("completed");
    }

    fn finish(&mut self, outcome: &str) {
        if self.finished {
            return;
        }
        self.finished = true;
        let completed_ms = self.telemetry.elapsed_ms();
        self.telemetry.push(RequestLifecycle {
            schema_version: 1,
            run_id: self.telemetry.run_id.clone(),
            scenario_id: self.telemetry.scenario_id.clone(),
            trial_id: self.telemetry.trial_id.clone(),
            monotonic_ms: completed_ms,
            source: "server".to_owned(),
            kind: "request_lifecycle".to_owned(),
            request_id: self.request_id,
            route_class: self.route_class,
            method: self.method.clone(),
            status: self.status.as_u16(),
            range_start: Some(self.range.0),
            range_end: Some(self.range.1),
            declared_bytes: self.declared_bytes,
            delivered_bytes: self.delivered_bytes,
            started_ms: self.started_ms,
            first_byte_ms: self.first_byte_ms,
            completed_ms,
            outcome: outcome.to_owned(),
        });
        self.telemetry
            .active_streams
            .fetch_sub(1, Ordering::Relaxed);
    }
}

#[cfg(feature = "replay-benchmark")]
impl Drop for RequestTracker {
    fn drop(&mut self) {
        self.finish("cancelled");
    }
}

pub(crate) struct OutputDirectory {
    path: PathBuf,
    root: ApprovedRoot,
    indexes: VecDeque<Arc<IndexedRecording>>,
    leases: Vec<IndexLease>,
    replay_lease_epoch: u64,
    clip_assets: Arc<Inventory>,
    clip_capability: String,
}

impl OutputDirectory {
    pub(crate) fn new(path: PathBuf) -> Result<Self> {
        let root = ApprovedRoot::new(&path)?;
        Ok(Self {
            path,
            root,
            indexes: VecDeque::new(),
            leases: Vec::new(),
            replay_lease_epoch: 0,
            clip_assets: Arc::default(),
            clip_capability: playback_policy::random_capability()?,
        })
    }
}

pub(crate) struct IndexedRecording {
    facts: FileFacts,
    timeline: MediaTimelineV2,
    index: ReplayIndex,
}

struct IndexLease {
    token: String,
    game: String,
    recording: Arc<IndexedRecording>,
}

pub struct MediaRoots {
    output_directory: RwLock<OutputDirectory>,
    imported_music_preview: RwLock<Option<(String, PathBuf)>>,
}

impl MediaRoots {
    pub(crate) fn publish_clips(&self, root: &ApprovedRoot, clips: Arc<Inventory>) {
        let mut directory = self
            .output_directory
            .write()
            .unwrap_or_else(|p| p.into_inner());
        if &directory.root == root {
            directory.clip_assets = clips;
        }
    }

    pub(crate) fn clip_capability(&self) -> String {
        self.output_directory
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clip_capability
            .clone()
    }

    fn clip_delivery(
        &self,
        id: &ClipId,
        asset: &str,
        query: Option<&str>,
    ) -> Option<(ApprovedRoot, PathBuf, FileFacts, &'static str)> {
        let directory = self
            .output_directory
            .read()
            .unwrap_or_else(|p| p.into_inner());
        let token = query?.strip_prefix("g=")?;
        if token != directory.clip_capability {
            return None;
        }
        let clip = directory.clip_assets.get(id)?;
        let (leaf, facts, content_type) = match asset {
            "video" => (clip.video_leaf.as_str(), &clip.video, "video/mp4"),
            "thumbnail" => (THUMBNAIL, &clip.thumbnail, "image/jpeg"),
            _ => return None,
        };
        Some((
            directory.root.clone(),
            clip.directory.join(leaf),
            facts.clone(),
            content_type,
        ))
    }

    pub fn new(output_directory: PathBuf) -> Result<Self> {
        Ok(Self {
            output_directory: RwLock::new(OutputDirectory::new(output_directory)?),
            imported_music_preview: RwLock::new(None),
        })
    }

    pub fn output_directory(&self) -> PathBuf {
        self.output_directory
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .path
            .clone()
    }

    /// Clone logical and approved paths from the same publication, without I/O.
    /// Library callers take their coordinator guard before this read guard.
    pub(crate) fn output_pair(&self) -> (PathBuf, ApprovedRoot) {
        let directory = self
            .output_directory
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        (directory.path.clone(), directory.root.clone())
    }

    fn output_root(&self) -> ApprovedRoot {
        self.output_directory
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .root
            .clone()
    }

    pub(crate) fn prepare_replay_index(
        &self,
        root: &ApprovedRoot,
        game: &str,
        timeline: &MediaTimelineV2,
    ) -> Option<Arc<IndexedRecording>> {
        let path = game_video_path(root, game);
        let mut file = playback_file::open_file(&path, FileScope::Root(root)).ok()?;
        let facts = playback_file::file_facts(&file).ok()?;
        {
            let directory = self
                .output_directory
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if &directory.root != root || directory.leases.len() == INDEX_LEASE_CAPACITY {
                return None;
            }
            if let Some(recording) = directory
                .indexes
                .iter()
                .chain(directory.leases.iter().map(|lease| &lease.recording))
                .find(|recording| recording.facts == facts && &recording.timeline == timeline)
            {
                return Some(Arc::clone(recording));
            }
        }
        let index = replay_index::prepare(&mut file, facts.length(), timeline)?;
        if playback_file::file_facts(&file).ok()? != facts {
            return None;
        }
        Some(Arc::new(IndexedRecording {
            facts,
            timeline: timeline.clone(),
            index,
        }))
    }

    pub(crate) fn lease_replay_index(
        &self,
        epoch: u64,
        root: &ApprovedRoot,
        game: String,
        recording: Arc<IndexedRecording>,
    ) -> Option<String> {
        let token = playback_policy::random_capability().ok()?;
        let mut directory = self
            .output_directory
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if epoch != directory.replay_lease_epoch
            || &directory.root != root
            || directory.leases.len() == INDEX_LEASE_CAPACITY
        {
            return None;
        }
        directory
            .indexes
            .retain(|entry| !Arc::ptr_eq(entry, &recording));
        if directory.indexes.len() == INDEX_CACHE_CAPACITY {
            directory.indexes.pop_front();
        }
        directory.indexes.push_back(Arc::clone(&recording));
        // An active URL owns its layout independently of the reusable cache.
        directory.leases.push(IndexLease {
            token: token.clone(),
            game,
            recording,
        });
        Some(token)
    }

    pub(crate) fn replay_lease_epoch(&self) -> u64 {
        self.output_directory
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .replay_lease_epoch
    }

    pub(crate) fn reset_replay_leases(&self) {
        let mut directory = self
            .output_directory
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        directory.replay_lease_epoch = directory.replay_lease_epoch.wrapping_add(1);
        directory.leases.clear();
    }

    pub(crate) fn release_replay_index(&self, token: &str) {
        self.output_directory
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .leases
            .retain(|lease| lease.token != token);
    }

    fn replay_delivery(
        &self,
        game: &str,
        query: Option<&str>,
    ) -> Option<(ApprovedRoot, Option<Arc<IndexedRecording>>)> {
        let directory = self
            .output_directory
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut index = None;
        for pair in query.unwrap_or_default().split('&') {
            let (key, token) = pair.split_once('=').unwrap_or((pair, ""));
            if key == "qb_index" {
                if index.is_some() {
                    return None;
                }
                let lease = directory
                    .leases
                    .iter()
                    .find(|lease| lease.game == game && lease.token == token)?;
                index = Some(Arc::clone(&lease.recording));
            }
        }
        Some((directory.root.clone(), index))
    }

    pub(crate) fn set_output_directory(&self, mut directory: OutputDirectory) {
        // Publish the logical path and validated delivery snapshot together, after
        // the caller has successfully persisted settings.
        let mut current = self
            .output_directory
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        directory.replay_lease_epoch = current.replay_lease_epoch.wrapping_add(1);
        *current = directory;
    }

    pub fn register_imported_music_preview(&self, path: PathBuf) -> Result<String> {
        let path = playback_file::approve_import(&path)?;
        let token = playback_policy::random_capability()?;
        *self
            .imported_music_preview
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some((token.clone(), path));
        Ok(token)
    }

    pub fn release_imported_music_preview(&self, token: &str) {
        let mut preview = self
            .imported_music_preview
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if preview
            .as_ref()
            .is_some_and(|(current, _)| current == token)
        {
            *preview = None;
        }
    }

    fn imported_music_preview(&self, token: &str) -> Option<PathBuf> {
        self.imported_music_preview
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            .filter(|(registered, _)| registered == token)
            .map(|(_, path)| path.clone())
    }
}

#[derive(Clone)]
struct PlaybackState {
    roots: Arc<MediaRoots>,
    metrics: Arc<PlaybackMetrics>,
    #[cfg(feature = "replay-benchmark")]
    benchmark_requests: Option<Arc<BenchmarkRequestTelemetry>>,
    ddragon_cache: PathBuf,
    champion_lookups: Arc<ddragon::ChampionLookups>,
    ddragon_root: ApprovedRoot,
    ddragon_client: reqwest::Client,
    allow_ddragon_network: bool,
}

struct CountingReader<R> {
    inner: R,
    metrics: Arc<PlaybackMetrics>,
    expected_bytes: u64,
    consumed_bytes: u64,
    completed: bool,
    #[cfg(feature = "replay-benchmark")]
    request: Option<RequestTracker>,
}

impl<R> CountingReader<R> {
    #[cfg(not(feature = "replay-benchmark"))]
    fn new(inner: R, metrics: Arc<PlaybackMetrics>, expected_bytes: u64) -> Self {
        Self::stream_started(&metrics);
        Self {
            inner,
            metrics,
            expected_bytes,
            consumed_bytes: 0,
            completed: false,
        }
    }

    #[cfg(feature = "replay-benchmark")]
    fn new(
        inner: R,
        metrics: Arc<PlaybackMetrics>,
        expected_bytes: u64,
        request: Option<RequestTracker>,
    ) -> Self {
        Self::stream_started(&metrics);
        Self {
            inner,
            metrics,
            expected_bytes,
            consumed_bytes: 0,
            completed: false,
            request,
        }
    }

    fn stream_started(metrics: &PlaybackMetrics) {
        let active = metrics.active_streams.fetch_add(1, Ordering::Relaxed) + 1;
        metrics.peak_streams.fetch_max(active, Ordering::Relaxed);
    }
}

impl<R: AsyncRead + Unpin> AsyncRead for CountingReader<R> {
    fn poll_read(
        self: Pin<&mut Self>,
        context: &mut TaskContext<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let this = self.get_mut();
        let filled_before = buffer.filled().len();
        let result = Pin::new(&mut this.inner).poll_read(context, buffer);
        match &result {
            Poll::Ready(Ok(())) => {
                let bytes_read = buffer.filled().len().saturating_sub(filled_before) as u64;
                this.metrics
                    .response_bytes
                    .fetch_add(bytes_read, Ordering::Relaxed);
                this.consumed_bytes = this.consumed_bytes.saturating_add(bytes_read);
                #[cfg(feature = "replay-benchmark")]
                if let Some(request) = &mut this.request {
                    request.observe(bytes_read);
                }
                if !this.completed && this.consumed_bytes >= this.expected_bytes {
                    this.completed = true;
                    this.metrics
                        .completed_streams
                        .fetch_add(1, Ordering::Relaxed);
                    #[cfg(feature = "replay-benchmark")]
                    if let Some(request) = &mut this.request {
                        request.complete();
                    }
                }
            }
            Poll::Ready(Err(_)) =>
            {
                #[cfg(feature = "replay-benchmark")]
                if let Some(request) = &mut this.request {
                    request.finish("error");
                }
            }
            Poll::Pending => {}
        }
        result
    }
}

impl<R> Drop for CountingReader<R> {
    fn drop(&mut self) {
        self.metrics.active_streams.fetch_sub(1, Ordering::Relaxed);
        if !self.completed && self.consumed_bytes < self.expected_bytes {
            self.metrics
                .cancelled_streams
                .fetch_add(1, Ordering::Relaxed);
        }
    }
}

pub async fn start(
    bound: BoundServer,
    roots: Arc<MediaRoots>,
    metrics: Arc<PlaybackMetrics>,
    ddragon_cache: PathBuf,
    #[cfg(feature = "replay-benchmark")] benchmark_requests: Option<Arc<BenchmarkRequestTelemetry>>,
    allow_ddragon_network: bool,
) -> Result<String> {
    let ddragon_client = reqwest::Client::builder()
        .timeout(Duration::from_secs(12))
        .build()
        .context("failed to build the Data Dragon asset client")?;
    std::fs::create_dir_all(&ddragon_cache).context("could not create Data Dragon cache")?;
    let ddragon_root = ApprovedRoot::new(&ddragon_cache)?;
    let state = PlaybackState {
        roots,
        metrics,
        #[cfg(feature = "replay-benchmark")]
        benchmark_requests,
        ddragon_cache,
        champion_lookups: Arc::default(),
        ddragon_root,
        ddragon_client,
        allow_ddragon_network,
    };
    let base_url = bound.policy.base_url();
    let metrics = Arc::clone(&state.metrics);
    let router = media_router(state);
    let policy = Arc::new(bound.policy);
    let admission = (policy, Arc::clone(&metrics));
    // Router layers run after route matching. This outer fallback authenticates
    // and strips the capability before the inner media router chooses a route.
    let router =
        Router::new()
            .fallback_service(router)
            .layer(axum::middleware::from_fn_with_state(
                admission,
                admit_request,
            ));
    let listener = TcpListener::from_std(bound.listener)?;
    tauri::async_runtime::spawn(serve_connections(listener, router, metrics));
    Ok(base_url)
}

fn media_router(state: PlaybackState) -> Router {
    Router::new()
        .route("/games/{timestamp}/video.mp4", any(game_video))
        .route("/clips/{filename}", any(clip_asset))
        .route("/clips/{id}/{asset}", any(managed_clip_asset))
        .route("/music/{filename}", any(built_in_music))
        .route("/music-preview/{token}", any(imported_music_preview))
        .route("/probe/hevc.mp4", any(hevc_probe))
        .route("/ddragon/{version}/{kind}/{asset}", any(ddragon_asset))
        .with_state(state)
}

async fn admit_request(
    State((policy, metrics)): State<(Arc<DeliveryPolicy>, Arc<PlaybackMetrics>)>,
    mut request: Request<Body>,
    next: axum::middleware::Next,
) -> Response<Body> {
    let (mut response, origin) = match policy.admit(&mut request) {
        Ok(origin) => {
            let response = if request.method() == Method::OPTIONS {
                empty_response(StatusCode::NO_CONTENT, "application/octet-stream")
            } else {
                next.run(request).await
            };
            (response, origin)
        }
        Err(status) => {
            metrics.rejected_requests.fetch_add(1, Ordering::Relaxed);
            (empty_response(status, "application/octet-stream"), None)
        }
    };
    playback_policy::response_headers(&mut response, origin);
    response
}

struct ConnectionGuard {
    _permit: OwnedSemaphorePermit,
    metrics: Arc<PlaybackMetrics>,
}

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        self.metrics
            .active_connections
            .fetch_sub(1, Ordering::Relaxed);
    }
}

async fn serve_connections(listener: TcpListener, router: Router, metrics: Arc<PlaybackMetrics>) {
    use hyper::server::conn::http1;
    use hyper_util::{
        rt::{TokioIo, TokioTimer},
        service::TowerToHyperService,
    };
    let permits = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    loop {
        let (socket, _) = match listener.accept().await {
            Ok(connection) => connection,
            Err(_) => {
                // Avoid a hot loop on resource exhaustion; no request data is logged.
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let Ok(permit) = Arc::clone(&permits).try_acquire_owned() else {
            metrics.rejected_connections.fetch_add(1, Ordering::Relaxed);
            drop(socket);
            continue;
        };
        let active = metrics.active_connections.fetch_add(1, Ordering::Relaxed) + 1;
        metrics
            .peak_connections
            .fetch_max(active, Ordering::Relaxed);
        let guard = Arc::new(ConnectionGuard {
            _permit: permit,
            metrics: Arc::clone(&metrics),
        });
        let service = TowerToHyperService::new(router.clone().layer(Extension(Arc::clone(&guard))));
        tokio::spawn(async move {
            let _guard = guard;
            // HTTP/1 owns at most one handler/response body on each admitted connection.
            // Do not impose a total lifetime: a valid recording can play for hours.
            let _ = http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(Duration::from_secs(10))
                .max_headers(32)
                .max_buf_size(16 * 1024)
                .serve_connection(TokioIo::new(socket), service)
                .await;
        });
    }
}

async fn game_video(
    State(state): State<PlaybackState>,
    AxumPath(timestamp): AxumPath<String>,
    request: Request<Body>,
) -> Response<Body> {
    if !valid_game_id(&timestamp) {
        return empty_response(StatusCode::NOT_FOUND, "video/mp4");
    }
    let Some((root, index)) = state
        .roots
        .replay_delivery(&timestamp, request.uri().query())
    else {
        return empty_response(StatusCode::NOT_FOUND, "video/mp4");
    };
    let path = game_video_path(&root, &timestamp);
    serve_file(
        state,
        request,
        &path,
        FileScope::Root(&root),
        "video/mp4",
        RouteClass::GameVideo,
        index,
    )
    .await
}

fn game_video_path(root: &ApprovedRoot, game: &str) -> PathBuf {
    root.path().join("games").join(game).join("video.mp4")
}

async fn clip_asset(
    State(state): State<PlaybackState>,
    AxumPath(filename): AxumPath<String>,
    request: Request<Body>,
) -> Response<Body> {
    if !valid_clip_asset(&filename) {
        return empty_response(StatusCode::NOT_FOUND, "application/octet-stream");
    }
    let content_type = if filename.ends_with(".jpg") {
        "image/jpeg"
    } else {
        "video/mp4"
    };
    let root = state.roots.output_root();
    let path = root.path().join("clips").join(filename);
    serve_file(
        state,
        request,
        &path,
        FileScope::Root(&root),
        content_type,
        RouteClass::Clip,
        None,
    )
    .await
}

async fn managed_clip_asset(
    State(state): State<PlaybackState>,
    AxumPath((id, asset)): AxumPath<(String, String)>,
    request: Request<Body>,
) -> Response<Body> {
    let delivery = ClipId::parse(&id).ok().and_then(|id| {
        state
            .roots
            .clip_delivery(&id, &asset, request.uri().query())
    });
    let Some((root, path, facts, content_type)) = delivery else {
        return empty_response(StatusCode::NOT_FOUND, "application/octet-stream");
    };
    serve_file(
        state,
        request,
        &path,
        FileScope::Clip(&root, &facts),
        content_type,
        RouteClass::Clip,
        None,
    )
    .await
}

async fn hevc_probe(State(state): State<PlaybackState>, request: Request<Body>) -> Response<Body> {
    serve_embedded(
        state,
        request,
        HEVC_PROBE,
        "video/mp4",
        RouteClass::HevcProbe,
    )
    .await
}

async fn built_in_music(
    State(state): State<PlaybackState>,
    AxumPath(filename): AxumPath<String>,
    request: Request<Body>,
) -> Response<Body> {
    let Some(bytes) = music::bytes_for(&filename) else {
        return empty_response(StatusCode::NOT_FOUND, "audio/mpeg");
    };
    serve_embedded(
        state,
        request,
        bytes,
        "audio/mpeg",
        RouteClass::BuiltInMusic,
    )
    .await
}

async fn imported_music_preview(
    State(state): State<PlaybackState>,
    AxumPath(token): AxumPath<String>,
    request: Request<Body>,
) -> Response<Body> {
    let Some(path) = state.roots.imported_music_preview(&token) else {
        return empty_response(StatusCode::NOT_FOUND, "application/octet-stream");
    };
    let content_type = match path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        _ => return empty_response(StatusCode::NOT_FOUND, "application/octet-stream"),
    };
    serve_file(
        state,
        request,
        &path,
        FileScope::Exact(&path),
        content_type,
        RouteClass::ImportedMusic,
        None,
    )
    .await
}

async fn ddragon_asset(
    State(state): State<PlaybackState>,
    AxumPath((version, kind, asset)): AxumPath<(String, String, String)>,
    request: Request<Body>,
) -> Response<Body> {
    if !valid_method(request.method()) {
        return empty_response(StatusCode::METHOD_NOT_ALLOWED, "image/png");
    }
    let path = match ddragon::ensure_asset(
        &state.ddragon_client,
        &state.ddragon_cache,
        &state.champion_lookups,
        &version,
        &kind,
        &asset,
        state.allow_ddragon_network,
    )
    .await
    {
        Ok(path) => path,
        Err(error) => {
            eprintln!("Data Dragon asset unavailable: {error}");
            return empty_response(StatusCode::NOT_FOUND, "image/png");
        }
    };
    let exact_version = path.starts_with(state.ddragon_cache.join(&version));
    let root = state.ddragon_root.clone();
    let mut response = serve_file(
        state,
        request,
        &path,
        FileScope::Root(&root),
        "image/png",
        RouteClass::Ddragon,
        None,
    )
    .await;
    // Versioned icons are immutable. Browser reuse avoids repeated local requests
    // and lets low-priority preloads serve later scoreboard positions directly.
    // Errors remain uncached so a later download/cache repair can recover.
    if exact_version && response.status().is_success() {
        response.headers_mut().insert(
            CACHE_CONTROL,
            HeaderValue::from_static("private, max-age=31536000, immutable"),
        );
    }
    response
}

async fn serve_embedded(
    state: PlaybackState,
    request: Request<Body>,
    bytes: &'static [u8],
    content_type: &'static str,
    route_class: RouteClass,
) -> Response<Body> {
    state.metrics.requests.fetch_add(1, Ordering::Relaxed);
    #[cfg(feature = "replay-benchmark")]
    let pending = state
        .benchmark_requests
        .as_ref()
        .map(|telemetry| telemetry.begin(route_class, request.method()));
    #[cfg(not(feature = "replay-benchmark"))]
    let _ = route_class;
    if !valid_method(request.method()) {
        #[cfg(feature = "replay-benchmark")]
        finish_immediate(
            pending,
            StatusCode::METHOD_NOT_ALLOWED,
            None,
            0,
            0,
            false,
            "error",
        );
        return empty_response(StatusCode::METHOD_NOT_ALLOWED, content_type);
    }
    let total_length = bytes.len() as u64;
    let Some((status, start, end)) = response_range(&state, &request, total_length) else {
        #[cfg(feature = "replay-benchmark")]
        finish_immediate(
            pending,
            StatusCode::RANGE_NOT_SATISFIABLE,
            None,
            0,
            0,
            false,
            "error",
        );
        return range_not_satisfiable(total_length, content_type);
    };
    let response_length = end - start + 1;
    let body = if request.method() == Method::HEAD {
        Body::empty()
    } else {
        state
            .metrics
            .response_bytes
            .fetch_add(response_length, Ordering::Relaxed);
        Body::from(Bytes::from_static(bytes).slice(start as usize..=end as usize))
    };
    #[cfg(feature = "replay-benchmark")]
    let delivered = if request.method() == Method::HEAD {
        0
    } else {
        response_length
    };
    #[cfg(feature = "replay-benchmark")]
    finish_immediate(
        pending,
        status,
        Some((start, end)),
        response_length,
        delivered,
        delivered > 0,
        "completed",
    );
    build_response(body, status, start, end, total_length, content_type)
}

async fn serve_file(
    state: PlaybackState,
    request: Request<Body>,
    path: &Path,
    scope: FileScope<'_>,
    content_type: &'static str,
    route_class: RouteClass,
    indexed: Option<Arc<IndexedRecording>>,
) -> Response<Body> {
    state.metrics.requests.fetch_add(1, Ordering::Relaxed);
    #[cfg(feature = "replay-benchmark")]
    let pending = state
        .benchmark_requests
        .as_ref()
        .map(|telemetry| telemetry.begin(route_class, request.method()));
    #[cfg(not(feature = "replay-benchmark"))]
    let _ = route_class;
    if !valid_method(request.method()) {
        #[cfg(feature = "replay-benchmark")]
        finish_immediate(
            pending,
            StatusCode::METHOD_NOT_ALLOWED,
            None,
            0,
            0,
            false,
            "error",
        );
        return empty_response(StatusCode::METHOD_NOT_ALLOWED, content_type);
    }

    let connection = request.extensions().get::<Arc<ConnectionGuard>>().cloned();
    let path = path.to_path_buf();
    let opened = match scope {
        FileScope::Root(root) => {
            let root = root.clone();
            let expected = indexed.as_ref().map(|recording| recording.facts.clone());
            open_file_blocking(connection, move || {
                let file = playback_file::open_file(&path, FileScope::Root(&root))?;
                if let Some(expected) = expected {
                    anyhow::ensure!(
                        playback_file::file_facts(&file)? == expected,
                        "indexed recording changed"
                    );
                }
                Ok(file)
            })
            .await
        }
        FileScope::Exact(expected) => {
            let expected = expected.to_path_buf();
            open_file_blocking(connection, move || {
                playback_file::open_file(&path, FileScope::Exact(&expected))
            })
            .await
        }
        FileScope::Clip(root, facts) => {
            let root = root.clone();
            let facts = facts.clone();
            open_file_blocking(connection, move || {
                playback_file::open_file(&path, FileScope::Clip(&root, &facts))
            })
            .await
        }
    };
    let (mut file, source_length) = match opened {
        Ok(opened) => opened,
        Err(status) => {
            #[cfg(feature = "replay-benchmark")]
            finish_immediate(pending, status, None, 0, 0, false, "error");
            return empty_response(status, content_type);
        }
    };
    let total_length = indexed
        .as_ref()
        .map_or(source_length, |entry| entry.index.length);
    if total_length == 0 {
        if request.headers().contains_key(RANGE) {
            state.metrics.range_requests.fetch_add(1, Ordering::Relaxed);
            #[cfg(feature = "replay-benchmark")]
            finish_immediate(
                pending,
                StatusCode::RANGE_NOT_SATISFIABLE,
                None,
                0,
                0,
                false,
                "error",
            );
            return range_not_satisfiable(0, content_type);
        }
        #[cfg(feature = "replay-benchmark")]
        finish_immediate(pending, StatusCode::OK, None, 0, 0, false, "completed");
        return build_empty_file_response(content_type);
    }
    let Some((status, start, end)) = response_range(&state, &request, total_length) else {
        #[cfg(feature = "replay-benchmark")]
        finish_immediate(
            pending,
            StatusCode::RANGE_NOT_SATISFIABLE,
            None,
            0,
            0,
            false,
            "error",
        );
        return range_not_satisfiable(total_length, content_type);
    };
    let response_length = end - start + 1;
    let (prefix, file_start) = indexed.as_ref().map_or_else(
        || (Bytes::new(), start),
        |entry| {
            let index = &entry.index;
            let prefix_length = index.prefix.len() as u64;
            let prefix = index
                .prefix
                .slice(start.min(prefix_length) as usize..(end + 1).min(prefix_length) as usize);
            (
                prefix,
                index.source_start + start.saturating_sub(prefix_length),
            )
        },
    );
    let file_length = response_length - prefix.len() as u64;

    if request.method() != Method::HEAD
        && file_length > 0
        && file_start > 0
        && file.seek(SeekFrom::Start(file_start)).await.is_err()
    {
        #[cfg(feature = "replay-benchmark")]
        finish_immediate(
            pending,
            StatusCode::INTERNAL_SERVER_ERROR,
            Some((start, end)),
            response_length,
            0,
            false,
            "error",
        );
        return empty_response(StatusCode::INTERNAL_SERVER_ERROR, content_type);
    }

    let body = if request.method() == Method::HEAD {
        #[cfg(feature = "replay-benchmark")]
        finish_immediate(
            pending,
            status,
            Some((start, end)),
            response_length,
            0,
            false,
            "completed",
        );
        Body::empty()
    } else {
        let stream = std::io::Cursor::new(prefix).chain(file.take(file_length));
        #[cfg(feature = "replay-benchmark")]
        let request = pending.map(|pending| pending.stream(status, (start, end), response_length));
        #[cfg(feature = "replay-benchmark")]
        let reader =
            CountingReader::new(stream, Arc::clone(&state.metrics), response_length, request);
        #[cfg(not(feature = "replay-benchmark"))]
        let reader = CountingReader::new(stream, Arc::clone(&state.metrics), response_length);
        Body::from_stream(ReaderStream::new(reader))
    };
    build_response(body, status, start, end, total_length, content_type)
}

async fn open_file_blocking(
    connection: Option<Arc<ConnectionGuard>>,
    open: impl FnOnce() -> Result<std::fs::File> + Send + 'static,
) -> Result<(File, u64), StatusCode> {
    let (file, length) = tokio::task::spawn_blocking(move || {
        // A started blocking job cannot be aborted. Retain the connection's existing
        // slot until it finishes, even if the HTTP request disconnects in the meantime.
        let _connection = connection;
        let file = open().map_err(|_| StatusCode::NOT_FOUND)?;
        let length = file
            .metadata()
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
            .len();
        Ok::<_, StatusCode>((file, length))
    })
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)??;
    // Transfer the opened and validated handle; never reopen its pathname.
    Ok((File::from_std(file), length))
}

#[cfg(feature = "replay-benchmark")]
fn finish_immediate(
    pending: Option<PendingRequest>,
    status: StatusCode,
    range: Option<(u64, u64)>,
    declared_bytes: u64,
    delivered_bytes: u64,
    first_byte: bool,
    outcome: &str,
) {
    if let Some(pending) = pending {
        pending.finish(
            status,
            range,
            declared_bytes,
            delivered_bytes,
            first_byte,
            outcome,
        );
    }
}

fn response_range(
    state: &PlaybackState,
    request: &Request<Body>,
    total_length: u64,
) -> Option<(StatusCode, u64, u64)> {
    match request.headers().get(RANGE) {
        Some(value) => {
            state.metrics.range_requests.fetch_add(1, Ordering::Relaxed);
            if request.headers().get_all(RANGE).iter().count() != 1 {
                return None;
            }
            let (start, end) = value
                .to_str()
                .ok()
                .and_then(|value| parse_range(value, total_length))?;
            Some((StatusCode::PARTIAL_CONTENT, start, end))
        }
        None => Some((StatusCode::OK, 0, total_length - 1)),
    }
}

fn build_response(
    body: Body,
    status: StatusCode,
    start: u64,
    end: u64,
    total_length: u64,
    content_type: &'static str,
) -> Response<Body> {
    let mut response = Response::new(body);
    *response.status_mut() = status;
    let headers = response.headers_mut();
    insert_common_headers(headers, content_type);
    insert_u64_header(headers, CONTENT_LENGTH, end - start + 1);
    if status == StatusCode::PARTIAL_CONTENT
        && let Ok(value) = HeaderValue::from_str(&format!("bytes {start}-{end}/{total_length}"))
    {
        headers.insert(CONTENT_RANGE, value);
    }
    response
}

fn build_empty_file_response(content_type: &'static str) -> Response<Body> {
    let mut response = Response::new(Body::empty());
    insert_common_headers(response.headers_mut(), content_type);
    insert_u64_header(response.headers_mut(), CONTENT_LENGTH, 0);
    response
}

fn parse_range(value: &str, total_length: u64) -> Option<(u64, u64)> {
    if total_length == 0 || value.contains(',') {
        return None;
    }
    let value = value.strip_prefix("bytes=")?;
    let (start, end) = value.split_once('-')?;
    if start.is_empty() {
        let suffix_length = end.parse::<u64>().ok()?.min(total_length);
        if suffix_length == 0 {
            return None;
        }
        return Some((total_length - suffix_length, total_length - 1));
    }

    let start = start.parse::<u64>().ok()?;
    if start >= total_length {
        return None;
    }
    let end = if end.is_empty() {
        total_length - 1
    } else {
        end.parse::<u64>().ok()?.min(total_length - 1)
    };
    (start <= end).then_some((start, end))
}

fn valid_method(method: &Method) -> bool {
    matches!(*method, Method::GET | Method::HEAD)
}

fn insert_common_headers(headers: &mut HeaderMap, content_type: &'static str) {
    headers.insert(ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    headers.insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
}

fn insert_u64_header(headers: &mut HeaderMap, name: axum::http::header::HeaderName, value: u64) {
    if let Ok(value) = HeaderValue::from_str(&value.to_string()) {
        headers.insert(name, value);
    }
}

fn empty_response(status: StatusCode, content_type: &'static str) -> Response<Body> {
    let mut response = Response::new(Body::empty());
    *response.status_mut() = status;
    insert_common_headers(response.headers_mut(), content_type);
    response
}

fn range_not_satisfiable(total_length: u64, content_type: &'static str) -> Response<Body> {
    let mut response = empty_response(StatusCode::RANGE_NOT_SATISFIABLE, content_type);
    if let Ok(value) = HeaderValue::from_str(&format!("bytes */{total_length}")) {
        response.headers_mut().insert(CONTENT_RANGE, value);
    }
    response
}

#[cfg(test)]
#[path = "playback_server_tests.rs"]
mod wire_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_browser_byte_ranges() {
        assert_eq!(parse_range("bytes=0-99", 1_000), Some((0, 99)));
        assert_eq!(parse_range("bytes=900-", 1_000), Some((900, 999)));
        assert_eq!(parse_range("bytes=-100", 1_000), Some((900, 999)));
        assert_eq!(parse_range("bytes=900-2000", 1_000), Some((900, 999)));
    }

    #[test]
    fn rejects_invalid_or_multi_ranges() {
        assert_eq!(parse_range("items=0-10", 1_000), None);
        assert_eq!(parse_range("bytes=1000-", 1_000), None);
        assert_eq!(parse_range("bytes=100-10", 1_000), None);
        assert_eq!(parse_range("bytes=0-1,4-5", 1_000), None);
        assert_eq!(parse_range("bytes=-0", 1_000), None);
    }

    #[test]
    #[cfg(windows)]
    fn output_directory_preserves_logical_path_and_publishes_validated_pair() {
        let fixture = tempfile::tempdir().unwrap();
        let first = fixture.path().join("FirstLibrary");
        let second = fixture.path().join("SecondLibrary");
        std::fs::create_dir(&first).unwrap();
        std::fs::create_dir(&second).unwrap();
        let roots = MediaRoots::new(first.clone()).unwrap();
        let previous = roots.output_root();
        assert_eq!(roots.output_directory(), first);
        assert_eq!(previous.path(), first.canonicalize().unwrap());
        assert_ne!(roots.output_directory(), previous.path());

        let next = OutputDirectory::new(second.clone()).unwrap();
        // Preparation/validation does not publish anything before settings save.
        assert_eq!(roots.output_directory(), first);
        assert_eq!(roots.output_root().path(), previous.path());
        roots.set_output_directory(next);
        assert_eq!(roots.output_directory(), second);
        assert_eq!(roots.output_root().path(), second.canonicalize().unwrap());
        assert_eq!(previous.path(), first.canonicalize().unwrap());
    }

    #[test]
    #[cfg(windows)]
    fn invalid_output_directory_leaves_both_current_paths_unchanged() {
        let fixture = tempfile::tempdir().unwrap();
        let path = fixture.path().to_path_buf();
        let roots = MediaRoots::new(path.clone()).unwrap();
        let approved = roots.output_root();
        let file = path.join("file");
        std::fs::write(&file, b"not a directory").unwrap();
        for invalid in [path.join("missing"), file] {
            let update = OutputDirectory::new(invalid)
                .map(|directory| roots.set_output_directory(directory));
            assert!(update.is_err());
            assert_eq!(roots.output_directory(), path);
            assert_eq!(roots.output_root().path(), approved.path());
        }
    }

    #[test]
    fn newest_imported_music_preview_invalidates_the_previous_token() {
        let directory = tempfile::tempdir().unwrap();
        let first = directory.path().join("first.mp3");
        let second = directory.path().join("second.wav");
        std::fs::write(&first, b"first").unwrap();
        std::fs::write(&second, b"second").unwrap();
        let roots = MediaRoots::new(directory.path().to_path_buf()).unwrap();

        let first_token = roots
            .register_imported_music_preview(first.clone())
            .unwrap();
        assert_eq!(
            roots.imported_music_preview(&first_token),
            Some(first.canonicalize().unwrap())
        );

        let second_token = roots
            .register_imported_music_preview(second.clone())
            .unwrap();
        assert_ne!(first_token, second_token);
        assert_eq!(roots.imported_music_preview(&first_token), None);
        assert_eq!(
            roots.imported_music_preview(&second_token),
            Some(second.canonicalize().unwrap())
        );
        roots.release_imported_music_preview(&first_token);
        assert!(roots.imported_music_preview(&second_token).is_some());
        roots.release_imported_music_preview(&second_token);
        assert!(roots.imported_music_preview(&second_token).is_none());
    }

    #[tokio::test]
    async fn serves_collision_suffixed_game_ids_without_relaxing_path_validation() {
        let directory = tempfile::tempdir().unwrap();
        let game_directory = directory.path().join("games").join("1786000000-1");
        std::fs::create_dir_all(&game_directory).unwrap();
        std::fs::write(game_directory.join("video.mp4"), b"video").unwrap();
        let state = PlaybackState {
            roots: Arc::new(MediaRoots::new(directory.path().to_path_buf()).unwrap()),
            metrics: Arc::new(PlaybackMetrics::default()),
            #[cfg(feature = "replay-benchmark")]
            benchmark_requests: None,
            ddragon_cache: directory.path().join("ddragon"),
            champion_lookups: Arc::default(),
            ddragon_root: ApprovedRoot::new(directory.path()).unwrap(),
            ddragon_client: reqwest::Client::new(),
            allow_ddragon_network: true,
        };
        let request = || Request::builder().body(Body::empty()).unwrap();

        let response = game_video(
            State(state.clone()),
            AxumPath("1786000000-1".to_owned()),
            request(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);

        for token in ["first-session", "second-session"] {
            let response = game_video(
                State(state.clone()),
                AxumPath("1786000000-1".to_owned()),
                Request::builder()
                    .uri(format!(
                        "/games/1786000000-1/video.mp4?qb_playback_session={token}"
                    ))
                    .header(RANGE, "bytes=1-3")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
            assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
            assert_eq!(response.headers()[CONTENT_RANGE], "bytes 1-3/5");
            assert_eq!(response.headers()[CONTENT_LENGTH], "3");
            assert_eq!(
                axum::body::to_bytes(response.into_body(), 5)
                    .await
                    .unwrap()
                    .as_ref(),
                b"ide"
            );
        }

        let response = game_video(
            State(state),
            AxumPath("../1786000000-1".to_owned()),
            request(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    #[cfg(feature = "replay-benchmark")]
    #[tokio::test]
    async fn head_request_declares_the_file_without_claiming_body_delivery() {
        let directory = tempfile::tempdir().unwrap();
        let game_directory = directory.path().join("games").join("1786000000-1");
        std::fs::create_dir_all(&game_directory).unwrap();
        std::fs::write(game_directory.join("video.mp4"), b"video").unwrap();
        let telemetry = Arc::new(BenchmarkRequestTelemetry::new(
            "run-1".to_owned(),
            "cold-open".to_owned(),
            "trial-1".to_owned(),
            0.0,
        ));
        let state = PlaybackState {
            roots: Arc::new(MediaRoots::new(directory.path().to_path_buf()).unwrap()),
            metrics: Arc::new(PlaybackMetrics::default()),
            benchmark_requests: Some(Arc::clone(&telemetry)),
            ddragon_cache: directory.path().join("ddragon"),
            champion_lookups: Arc::default(),
            ddragon_root: ApprovedRoot::new(directory.path()).unwrap(),
            ddragon_client: reqwest::Client::new(),
            allow_ddragon_network: true,
        };
        let request = Request::builder()
            .method(Method::HEAD)
            .body(Body::empty())
            .unwrap();

        let response = game_video(State(state), AxumPath("1786000000-1".to_owned()), request).await;

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[CONTENT_LENGTH], "5");
        let snapshot = telemetry.take(1);
        assert_eq!(snapshot.active_streams, 0);
        assert_eq!(snapshot.requests.len(), 1);
        let request = &snapshot.requests[0];
        assert_eq!(request.method, "HEAD");
        assert_eq!(request.declared_bytes, 5);
        assert_eq!(request.delivered_bytes, 0);
        assert_eq!(request.outcome, "completed");
        assert!(request.first_byte_ms.is_none());
    }

    #[tokio::test]
    async fn counts_only_bytes_consumed_from_a_response() {
        let metrics = Arc::new(PlaybackMetrics::default());
        let source = tokio::io::repeat(7).take(16);
        #[cfg(not(feature = "replay-benchmark"))]
        let mut reader = CountingReader::new(source, Arc::clone(&metrics), 16);
        #[cfg(feature = "replay-benchmark")]
        let mut reader = CountingReader::new(source, Arc::clone(&metrics), 16, None);
        let mut consumed = [0_u8; 6];

        reader.read_exact(&mut consumed).await.unwrap();

        assert_eq!(metrics.snapshot().response_bytes, 6);
        drop(reader);
        assert_eq!(metrics.snapshot().cancelled_streams, 1);
    }

    #[tokio::test]
    async fn counts_completed_streams() {
        let metrics = Arc::new(PlaybackMetrics::default());
        let source = tokio::io::repeat(7).take(8);
        #[cfg(not(feature = "replay-benchmark"))]
        let mut reader = CountingReader::new(source, Arc::clone(&metrics), 8);
        #[cfg(feature = "replay-benchmark")]
        let mut reader = CountingReader::new(source, Arc::clone(&metrics), 8, None);
        let mut consumed = [0_u8; 8];

        reader.read_exact(&mut consumed).await.unwrap();

        assert_eq!(metrics.snapshot().completed_streams, 1);
        assert_eq!(metrics.snapshot().cancelled_streams, 0);
    }

    #[cfg(feature = "replay-benchmark")]
    #[tokio::test]
    async fn benchmark_request_telemetry_reconciles_a_completed_stream() {
        let telemetry = Arc::new(BenchmarkRequestTelemetry::new(
            "run-1".to_owned(),
            "seek".to_owned(),
            "trial-1".to_owned(),
            25.0,
        ));
        let pending = telemetry.begin(RouteClass::GameVideo, &Method::GET);
        let tracker = pending.stream(StatusCode::PARTIAL_CONTENT, (10, 13), 4);
        let metrics = Arc::new(PlaybackMetrics::default());
        let source = tokio::io::repeat(7).take(4);
        let mut reader = CountingReader::new(source, metrics, 4, Some(tracker));
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).await.unwrap();
        drop(reader);

        let snapshot = telemetry.take(128);
        assert_eq!(snapshot.active_streams, 0);
        assert_eq!(snapshot.peak_active_streams, 1);
        assert_eq!(snapshot.overwritten_records, 0);
        assert_eq!(snapshot.requests.len(), 1);
        let request = &snapshot.requests[0];
        assert_eq!(request.run_id, "run-1");
        assert_eq!(request.scenario_id, "seek");
        assert_eq!(request.trial_id, "trial-1");
        assert_eq!(request.route_class, RouteClass::GameVideo);
        assert_eq!(request.delivered_bytes, 4);
        assert_eq!(request.outcome, "completed");
        assert!(request.first_byte_ms.is_some());
        assert!(request.completed_ms >= request.started_ms);
    }

    #[cfg(feature = "replay-benchmark")]
    #[test]
    fn benchmark_request_cancelled_before_response_is_not_reported_as_an_error() {
        let telemetry = Arc::new(BenchmarkRequestTelemetry::new(
            "run-1".to_owned(),
            "seek".to_owned(),
            "trial-1".to_owned(),
            0.0,
        ));

        drop(telemetry.begin(RouteClass::GameVideo, &Method::GET));

        let snapshot = telemetry.take(1);
        assert_eq!(snapshot.active_streams, 0);
        assert_eq!(snapshot.requests.len(), 1);
        assert_eq!(snapshot.requests[0].status, 499);
        assert_eq!(snapshot.requests[0].outcome, "cancelled");
    }
}
