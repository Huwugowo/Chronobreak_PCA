export type GameSummary = {
  media_id: import("./replayTime").MediaId | null;
  match_group: string | null;
  timestamp: string;
  champion: string;
  game_mode: string;
  duration_ms: number;
  recorded_at: string;
  kills: number;
  deaths: number;
  assists: number;
  summoner_spells: string[];
  keystone_id: number | null;
  items: GameItemSummary[];
  participants: ReplayParticipant[];
  saved: boolean;
  incomplete: boolean;
  video_size_bytes: number;
  video_available: boolean;
  league_result: import("./leagueResult").LeagueResultSummary | null;
};

export type GameItemSummary = {
  item_id: number;
  slot: number;
};

export type ClipSummary = {
  filename: string;
  game_timestamp: string;
  clip_timestamp: string;
  duration_ms: number | null;
  file_size_bytes: number;
  thumbnail_path: string | null;
  thumbnail_url: string | null;
  video_url: string;
  source_champion: string | null;
  source_date: string | null;
};

export type LibrarySnapshot = {
  token: string;
  games: GameSummary[];
  clips: ClipSummary[];
  managed_clip_count?: number;
  usage: StorageUsage;
  archive_error?: string | null;
};

export type SavedRecording = { snapshot_token: string; game_timestamp: string; media_id: MediaId; saved: boolean };

export type ClipDuration =
  | { state: "available"; duration_ms: number }
  | { state: "unavailable" };
export type ClipDurations = {
  snapshot_token: string;
  clips: Array<{ clip_id: string; duration: ClipDuration }>;
};

import type { FrameBoundary, MediaId, ReplayTick } from "./replayTime";

/** A source-frame interval is the only replay/export address carried between screens. */
export type ClipDraft = {
  gameTimestamp: string;
  mediaId: MediaId;
  startFrame: FrameBoundary;
  endFrameExclusive: FrameBoundary;
};

export type ClipRange = {
  mediaId: MediaId;
  startFrame: FrameBoundary;
  endFrameExclusive: FrameBoundary;
};

export type ClipExportPreset = "discord" | "horizontal" | "vertical";

export type ClipMusicSource =
  | { kind: "none" }
  | { kind: "builtin"; filename: string }
  | { kind: "file"; path: string };

export type ClipExportRequest = {
  game_timestamp: string;
  media_id: string;
  start_frame: string;
  end_frame_exclusive: string;
  presets: ClipExportPreset[];
  vertical_focus: number;
  vertical_position: number;
  music: ClipMusicSource;
  game_audio_volume: number;
  music_volume: number;
  metadata?: { draft_token: string | null; title: string | null; tags: import("./managedClips").Tag[] };
};

export type ClipExportProgress = {
  stage: "encoding" | "validating" | "thumbnail" | "complete";
  percent: number;
  preset: ClipExportPreset | null;
  completed_outputs: number;
  total_outputs: number;
};

export type ClipExportOutput = {
  preset: ClipExportPreset;
  filename: string;
  output_path: string;
  thumbnail_path: string;
  file_size_bytes: number;
  strategy: "full_reencode";
  encoder_used: string;
  encode_elapsed_ms: number;
  validation_elapsed_ms: number;
  validated_frame_count: string;
  validated_video_replay_end: string;
  validated_audio_replay_start: string;
  validated_audio_replay_end: string;
  thumbnail_elapsed_ms: number;
  retry_count: number;
  attempts: Array<{
    encoder: string;
    elapsed_ms: number;
    successful: boolean;
    error: string | null;
  }>;
};

export type ClipExportResult = {
  event_availability?: import("./managedClips").Availability;
  outputs: ClipExportOutput[];
  elapsed_ms: number;
  setup_elapsed_ms: number;
  source_probe_elapsed_ms: number;
  source_probe_strategy: "recording_metadata";
  finalize_elapsed_ms: number;
  total_file_size_bytes: number;
};

export type BuiltInMusicTrack = {
  filename: string;
  display_name: string;
  mood: string;
  duration_s: number;
  preview_url: string;
};

export type ViewerEvent = {
  source?: import("./leagueSource").SourceEpoch;
  source_id?: number;
  actors?: import("./leagueSource").EventActors;
  local_participant?: number | null;
  evidence?: import("./leagueSource").Evidence;
  event_type: string;
  game_tick: string;
  /** Undefined means game calibration did not map this observation into video. */
  replay_tick?: ReplayTick;
  killer: string | null;
  victim: string | null;
  assisters: string[];
  dragon_type: string | null;
  stolen: boolean | null;
  recipient: string | null;
  kill_streak: number | null;
  acer: string | null;
  acing_team: string | null;
  turret: string | null;
  inhibitor: string | null;
  result: string | null;
  relation: "ally" | "enemy" | "neutral";
};

export type ReplayParticipant = {
  identity?: import("./leagueSource").ParticipantReference | null;
  is_local?: boolean;
  team?: string | null;
  summoner_name: string;
  champion: string;
  relation: "ally" | "enemy" | "neutral";
};

/** Media-only authority for the current selected recording. */
export type ReplayDescriptor = {
  snapshot_token: string;
  game_timestamp: string;
  video_url: string;
  media_timeline: import("./replayTime").MediaTimelineV2;
};

export type LeagueMatch = {
  media_id: import("./replayTime").MediaId;
  status: "provisional" | "confirmed";
  game_id: string;
  queue_id: number;
  local_riot_id: string;
  map_id: number;
  game_mode: string;
};

export type StorageUsage = {
  games_bytes: number;
  clips_bytes: number;
  game_count: number;
  clip_count: number;
};

export type AppSettings = {
  output_path: string;
  auto_delete_days: number;
  hevc_playback_supported: boolean;
};

export type SettingsUpdate = Pick<AppSettings, "output_path" | "auto_delete_days">;

export type RecordingPreferences = { profile: string; codec: string };
export type RecordingPreferencesUpdate = { profile: "auto" | "high"; codec: "auto" | "h264" };
export type EffectiveRecordingSettings = {
  effective: {
    output_path: string;
    preferences: RecordingPreferences;
    profile: "high";
    codec: "h264";
  } | null;
  apply_state: "idle" | "waiting" | "invalid_configuration" | "destination_unavailable" | "library_recovery_unavailable";
};

export type RecorderStatus = {
  state: "disabled_for_test" | "starting" | "available" | "recording" | "capture_problem" | "stopping" | "unavailable" | "service_failed" | "owner_in_other_session";
  recording_capable_here: boolean;
  can_retry: boolean;
  message: string;
};

export type AutostartStatus = {
  desired_autostart: boolean;
  actual_registration: "matching" | "absent" | "foreign" | "unavailable";
  effective_startup: "unknown";
  error: string | null;
  disabled_for_test: boolean;
};

export type AutoDeleteResult = {
  deleted_count: number;
};

export type HevcProbeStatus = {
  tested: boolean;
  supported: boolean;
  probe_url: string;
};

export type DdragonStatus = {
  state: "loading" | "ready" | "offline";
  version: string | null;
  asset_base_url: string | null;
  item_count: number;
  champion_count: number;
  cache_directory: string;
  error: string | null;
};

export type ServerMetrics = {
  requests: number;
  range_requests: number;
  response_bytes: number;
  completed_streams: number;
  cancelled_streams: number;
  active_connections: number;
  peak_connections: number;
  rejected_connections: number;
  rejected_requests: number;
  active_streams: number;
  peak_streams: number;
};

export type LibraryTab = "games" | "clips";

export type ReturnNavigationState =
  | { screen: "library"; tab: LibraryTab }
  | { screen: "viewer"; gameTimestamp: string; clipDraft?: ClipDraft }
  | { screen: "clip-export"; draft: ClipDraft; snapshotOrigin?: import("./libraryController").LibraryOrigin };

export type NavigationState =
  | ReturnNavigationState
  | { screen: "settings"; returnTo: ReturnNavigationState };
