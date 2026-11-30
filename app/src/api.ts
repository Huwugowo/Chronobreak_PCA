import { Channel, invoke, isTauri } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import { decodeLeagueResultSummary } from "./leagueResult";
import mockItemNames from "./dev/mockItemNames.json";
import type {
  AppSettings,
  RecorderStatus,
  RecordingPreferences,
  RecordingPreferencesUpdate,
  EffectiveRecordingSettings,
  AutostartStatus,
  AutoDeleteResult,
  BuiltInMusicTrack,
  ClipExportProgress,
  ClipExportRequest,
  ClipExportResult,
  ClipSummary,
  ClipDurations,
  LibrarySnapshot,
  DdragonStatus,
  GameSummary,
  HevcProbeStatus,
  LeagueMatch,
  ReplayDescriptor,
  ReplayParticipant,
  SavedRecording,
  ServerMetrics,
  SettingsUpdate,
  StorageUsage,
} from "./types";
import {
  createClipRange,
  frameBoundaryToReplayTick,
  parseFrameBoundary,
  parseMediaId,
  parseReplayTick,
  parseSignedReplayTick,
  validateMediaTimeline,
  type ReplayTick,
} from "./replayTime";

const mockReplayUrl = () => new URL("/mock-replay.mp4", window.location.href).href;

const MOCK_MEDIA_TIMELINE = validateMediaTimeline({
  schema_version: 2,
  replay_ticks_per_second: "48000000",
  media_id: "f22d7d5e-0ce1-4e0f-8318-cbb0b6decb19",
  video: {
    codec: "h264",
    profile: "Constrained Baseline",
    time_base: { numerator: "1", denominator: "15360" },
    first_pts: "0",
    frame_rate: { numerator: "60", denominator: "1" },
    frame_count: "108000",
    one_past_last_pts: "27648000",
    replay_end: "86400000000",
    exact_cfr: true,
  },
  audio: {
    present: false,
    codec: null,
    sample_rate: null,
    time_base: null,
    first_pts: null,
    replay_start: null,
    replay_end: null,
  },
  container: {
    start_seconds: { numerator: "0", denominator: "1" },
    duration_seconds: { numerator: "1800", denominator: "1" },
  },
  producer: {
    backend: "mock",
    expected_frame_rate: { numerator: "60", denominator: "1" },
    expected_frame_count: "108000",
    media_runtime_id: "mock-runtime-v2",
  },
});

const mockParticipants = (): ReplayParticipant[] => [
  { summoner_name: "SUPERSTAR#VOID", champion: "Syndra", relation: "ally" },
  { summoner_name: "Ally Top#EUW", champion: "Ornn", relation: "ally" },
  { summoner_name: "Ally Jungler#EUW", champion: "Lee Sin", relation: "ally" },
  { summoner_name: "Ally Carry#EUW", champion: "Ezreal", relation: "ally" },
  { summoner_name: "Ally Support#EUW", champion: "Nami", relation: "ally" },
  { summoner_name: "Enemy Top#EUW", champion: "Fiora", relation: "enemy" },
  { summoner_name: "Enemy Jungler#EUW", champion: "Vi", relation: "enemy" },
  { summoner_name: "Enemy Mid#EUW", champion: "Viktor", relation: "enemy" },
  { summoner_name: "Enemy Carry#EUW", champion: "Jinx", relation: "enemy" },
  { summoner_name: "Enemy Support#EUW", champion: "Thresh", relation: "enemy" },
];

let mockGames: GameSummary[] = [
  {
    timestamp: "1786005616",
    media_id: parseMediaId("9c82b929-7c85-4c27-a6d0-001786005616"),
    match_group: "1".repeat(64),
    champion: "Syndra",
    game_mode: "CLASSIC",
    duration_ms: 1_788_316,
    recorded_at: "2026-08-06T08:40:16Z",
    kills: 8,
    deaths: 4,
    assists: 11,
    summoner_spells: ["SummonerFlash", "SummonerTeleport"],
    keystone_id: 8214,
    items: [
      { item_id: 6657, slot: 0 },
      { item_id: 3020, slot: 1 },
      { item_id: 3089, slot: 2 },
      { item_id: 3135, slot: 3 },
      { item_id: 3157, slot: 4 },
      { item_id: 3102, slot: 5 },
      { item_id: 3363, slot: 6 },
    ],
    participants: mockParticipants(),
    saved: true,
    incomplete: false,
    video_size_bytes: 4_446_112_713,
    video_available: true,
    league_result: null,
  },
  {
    timestamp: "1786004189",
    media_id: parseMediaId("9c82b929-7c85-4c27-a6d0-001786004189"),
    match_group: "2".repeat(64),
    champion: "Viktor",
    game_mode: "CLASSIC",
    duration_ms: 2_142_000,
    recorded_at: "2026-08-05T19:18:00Z",
    kills: 5,
    deaths: 7,
    assists: 14,
    summoner_spells: ["SummonerFlash", "SummonerTeleport"],
    keystone_id: 8369,
    items: [
      { item_id: 6653, slot: 0 },
      { item_id: 3020, slot: 1 },
      { item_id: 3118, slot: 2 },
      { item_id: 3089, slot: 3 },
      { item_id: 3135, slot: 4 },
      { item_id: 3157, slot: 5 },
      { item_id: 3340, slot: 6 },
    ],
    participants: mockParticipants(),
    saved: false,
    incomplete: false,
    video_size_bytes: 2_866_000_000,
    video_available: true,
    league_result: null,
  },
  {
    timestamp: "1785999000",
    media_id: parseMediaId("9c82b929-7c85-4c27-a6d0-001785999000"),
    match_group: "3".repeat(64),
    champion: "Jinx",
    game_mode: "ARAM",
    duration_ms: 1_327_000,
    recorded_at: "2026-08-04T21:52:00Z",
    kills: 13,
    deaths: 9,
    assists: 22,
    summoner_spells: ["SummonerFlash", "SummonerBarrier"],
    keystone_id: 8005,
    items: [
      { item_id: 3031, slot: 0 },
      { item_id: 3006, slot: 1 },
      { item_id: 3094, slot: 2 },
      { item_id: 3085, slot: 3 },
      { item_id: 3036, slot: 4 },
      { item_id: 6676, slot: 5 },
      { item_id: 3363, slot: 6 },
    ],
    participants: mockParticipants(),
    saved: false,
    incomplete: false,
    video_size_bytes: 1_790_000_000,
    video_available: true,
    league_result: null,
  },
  {
    timestamp: "1785900000",
    media_id: parseMediaId("9c82b929-7c85-4c27-a6d0-001785900000"),
    match_group: "4".repeat(64),
    champion: "Orianna",
    game_mode: "CLASSIC",
    duration_ms: 1_954_000,
    recorded_at: "2026-08-03T16:14:00Z",
    kills: 4,
    deaths: 3,
    assists: 16,
    summoner_spells: ["SummonerFlash", "SummonerTeleport"],
    keystone_id: 8214,
    items: [
      { item_id: 6657, slot: 0 },
      { item_id: 3020, slot: 1 },
      { item_id: 3089, slot: 2 },
      { item_id: 3135, slot: 3 },
      { item_id: 3157, slot: 4 },
      { item_id: 3102, slot: 5 },
      { item_id: 3340, slot: 6 },
    ],
    participants: mockParticipants(),
    saved: false,
    incomplete: false,
    video_size_bytes: 2_440_000_000,
    video_available: true,
    league_result: null,
  },
  {
    timestamp: "1785800000",
    media_id: parseMediaId("9c82b929-7c85-4c27-a6d0-001785800000"),
    match_group: "5".repeat(64),
    champion: "Ahri",
    game_mode: "CLASSIC",
    duration_ms: 2_342_000,
    recorded_at: "2026-08-02T12:03:00Z",
    kills: 10,
    deaths: 6,
    assists: 8,
    summoner_spells: ["SummonerFlash", "SummonerDot"],
    keystone_id: 8112,
    items: [
      { item_id: 6657, slot: 0 },
      { item_id: 3020, slot: 1 },
      { item_id: 3100, slot: 2 },
      { item_id: 3089, slot: 3 },
      { item_id: 3135, slot: 4 },
      { item_id: 3157, slot: 5 },
      { item_id: 3364, slot: 6 },
    ],
    participants: mockParticipants(),
    saved: false,
    incomplete: false,
    video_size_bytes: 3_120_000_000,
    video_available: true,
    league_result: null,
  },
];

let mockClips: ClipSummary[] = [
  {
    filename: "1786005616_1786005900",
    game_timestamp: "1786005616",
    clip_timestamp: "1786005900",
    duration_ms: 31_000,
    file_size_bytes: 74_000_000,
    thumbnail_path: null,
    thumbnail_url: null,
    video_url: "",
    source_champion: "Syndra",
    source_date: "2026-08-06T08:40:16Z",
  },
  {
    filename: "1785999000_1785999500",
    game_timestamp: "1785999000",
    clip_timestamp: "1785999500",
    duration_ms: 18_000,
    file_size_bytes: 41_000_000,
    thumbnail_path: null,
    thumbnail_url: null,
    video_url: "",
    source_champion: "Jinx",
    source_date: "2026-08-04T21:52:00Z",
  },
];

let mockSettings: AppSettings = {
  output_path: "~/LeagueReplays",
  auto_delete_days: 30,
  hevc_playback_supported: true,
};
let mockRecordingPreferences: RecordingPreferences = { profile: "auto", codec: "auto" };

const pausePreview = () => new Promise((resolve) => window.setTimeout(resolve, 60));

export const useMockApi = (): boolean =>
  import.meta.env.DEV && (!isTauri() || import.meta.env.VITE_UI_MOCKS === "1");
export const loadGames = async (): Promise<GameSummary[]> => {
  if (useMockApi()) return structuredClone(mockGames);
  return invoke<GameSummary[]>("list_games");
};

export const loadClips = async (): Promise<ClipSummary[]> => {
  if (useMockApi()) return structuredClone(mockClips);
  return invoke<ClipSummary[]>("list_clips");
};
let mockSnapshotSequence = 0;

export const decodeLibrarySnapshot = (value: unknown): LibrarySnapshot => {
  const keys = ["token", "games", "clips", "usage", "archive_error"];
  if (value && typeof value === "object" && Object.prototype.hasOwnProperty.call(value, "managed_clip_count")) keys.push("managed_clip_count");
  const wire = exactRecord(value, keys, "library_snapshot");
  if (typeof wire.token !== "string" || wire.token.length === 0) throw new Error("library_snapshot.token is invalid");
  if (!Array.isArray(wire.games) || !Array.isArray(wire.clips)) throw new Error("library_snapshot arrays are invalid");
  const clipKeys = ["filename", "game_timestamp", "clip_timestamp", "duration_ms", "file_size_bytes", "thumbnail_path", "thumbnail_url", "video_url", "source_champion", "source_date"];
  const games = wire.games.map((game, index) => decodeGameSummary(game, `library_snapshot.games[${index}]`));
  wire.clips.forEach((clip, index) => {
    const record = exactRecord(clip, clipKeys, `library_snapshot.clips[${index}]`);
    if (record.duration_ms !== null &&
      (typeof record.duration_ms !== "number" || !Number.isSafeInteger(record.duration_ms) || record.duration_ms < 0)) {
      throw new Error(`library_snapshot.clips[${index}].duration_ms is invalid`);
    }
  });
  const usage = wire.usage as Record<string, unknown>;
  if (!usage || typeof usage !== "object") throw new Error("library_snapshot.usage is invalid");
  for (const key of ["games_bytes", "clips_bytes", "game_count", "clip_count"]) {
    if (typeof usage[key] !== "number" || !Number.isSafeInteger(usage[key])) throw new Error(`library_snapshot.usage.${key} is invalid`);
  }
  if (wire.archive_error !== null && typeof wire.archive_error !== "string") throw new Error("library_snapshot.archive_error is invalid");
  const count = wire.managed_clip_count;
  if (count !== undefined && (typeof count !== "number" || !Number.isSafeInteger(count) || count < 0)) {
    throw new Error("library_snapshot.managed_clip_count is invalid");
  }
  return { token: wire.token, games, clips: wire.clips as ClipSummary[], usage: usage as unknown as StorageUsage, archive_error: wire.archive_error,
    ...(count === undefined ? {} : { managed_clip_count: count }) };
};

export const refreshLibrary = async (): Promise<LibrarySnapshot> => {
  if (useMockApi()) return {
    token: `mock-${Date.now()}-${++mockSnapshotSequence}`,
    games: structuredClone(mockGames), clips: structuredClone(mockClips), usage: mockStorageUsage(),
  };
  return decodeLibrarySnapshot(await invoke<unknown>("refresh_library"));
};

export const resolveClipDurations = async (snapshotToken: string, clipIds: string[], retryUnavailable = false): Promise<ClipDurations> => {
  if (useMockApi()) return { snapshot_token: snapshotToken, clips: clipIds.slice(0, 8).map(clip_id => ({ clip_id, duration: { state: "available", duration_ms: mockClips.find(c => c.filename === clip_id)?.duration_ms ?? 0 } })) };
  return decodeClipDurations(await invoke<unknown>("resolve_clip_durations", { snapshotToken, clipIds, retryUnavailable }));
};

export const decodeClipDurations = (value: unknown): ClipDurations => {
  const wire = exactRecord(value, ["snapshot_token", "clips"], "clip_durations");
  if (typeof wire.snapshot_token !== "string" || wire.snapshot_token.length === 0 || !Array.isArray(wire.clips) || wire.clips.length > 8) throw new Error("clip_durations payload is invalid");
  const ids = new Set<string>();
  const clips = wire.clips.map((entry, index) => {
    const item = exactRecord(entry, ["clip_id", "duration"], `clip_durations.clips[${index}]`);
    if (typeof item.clip_id !== "string") throw new Error(`clip_durations.clips[${index}].clip_id is invalid`);
    if (ids.has(item.clip_id)) throw new Error(`clip_durations.clips[${index}].clip_id is duplicated`);
    ids.add(item.clip_id);
    const duration = item.duration as Record<string, unknown>;
    if (!duration || typeof duration !== "object") throw new Error(`clip_durations.clips[${index}].duration is invalid`);
    if (duration.state === "available") {
      exactRecord(duration, ["state", "duration_ms"], `clip_durations.clips[${index}].duration`);
      if (typeof duration.duration_ms !== "number" || !Number.isSafeInteger(duration.duration_ms) || duration.duration_ms < 0) throw new Error("duration_ms is invalid");
      return { clip_id: item.clip_id, duration: { state: "available" as const, duration_ms: duration.duration_ms } };
    }
    exactRecord(duration, ["state"], `clip_durations.clips[${index}].duration`);
    if (duration.state !== "unavailable") throw new Error("duration state is invalid");
    return { clip_id: item.clip_id, duration: { state: "unavailable" as const } };
  });
  return { snapshot_token: wire.snapshot_token, clips };
};
const exactRecord = (
  value: unknown,
  expectedKeys: readonly string[],
  label: string,
): Record<string, unknown> => {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    throw new Error(`${label} must be an object`);
  }
  const record = value as Record<string, unknown>;
  const actualKeys = Object.keys(record).sort();
  const canonicalKeys = [...expectedKeys].sort();
  if (
    actualKeys.length !== canonicalKeys.length ||
    actualKeys.some((key, index) => key !== canonicalKeys[index])
  ) {
    throw new Error(`${label} has an invalid schema`);
  }
  return record;
};

const recordArray = (value: unknown, label: string): Record<string, unknown>[] => {
  if (!Array.isArray(value)) throw new Error(`${label} must be an array`);
  return value.map((entry, index) => exactRecord(entry, Object.keys(entry ?? {}), `${label}[${index}]`));
};

export const decodeMappedReplayTick = (value: unknown, label: string): ReplayTick | undefined => {
  const mapping = value as Record<string, unknown> | null;
  const status = mapping?.status;
  switch (status) {
    case "inside_media": {
      const inside = exactRecord(value, ["status", "replay_tick"], label);
      return parseReplayTick(inside.replay_tick, `${label}.replay_tick`);
    }
    case "before_media":
    case "after_media": {
      const outside = exactRecord(value, ["status", "replay_tick"], label);
      parseSignedReplayTick(outside.replay_tick, `${label}.replay_tick`);
      return undefined;
    }
    case "unavailable": {
      const unavailable = exactRecord(value, ["status", "reason"], label);
      if (
        unavailable.reason !== "calibration_unavailable" &&
        unavailable.reason !== "calibration_invalidated"
      ) {
        throw new Error(`${label}.reason is invalid`);
      }
      return undefined;
    }
    default:
      throw new Error(`${label}.status is invalid`);
  }
};

const gameKeys = ["media_id", "match_group", "timestamp", "champion", "game_mode", "duration_ms", "recorded_at", "kills", "deaths", "assists", "summoner_spells", "keystone_id", "items", "participants", "saved", "incomplete", "video_size_bytes", "video_available", "league_result"];

const decodeParticipants = (value: unknown, label: string): ReplayParticipant[] => {
  if (!Array.isArray(value)) throw new Error(label + " must be an array");
  return value.map((entry, index) => {
    const keys = ["summoner_name", "champion", "relation"];
    const hasLocal = entry != null && Object.prototype.hasOwnProperty.call(entry, "is_local");
    if (hasLocal) keys.push("is_local");
    const participant = exactRecord(entry, keys, label + "[" + index + "]");
    if (typeof participant.summoner_name !== "string" || typeof participant.champion !== "string" ||
        (hasLocal && typeof participant.is_local !== "boolean") ||
        !["ally", "enemy", "neutral"].includes(participant.relation as string))
      throw new Error(label + "[" + index + "] is invalid");
    return participant as unknown as ReplayParticipant;
  });
};

export const decodeGameSummary = (value: unknown, label: string): GameSummary => {
  const game = exactRecord(value, gameKeys, label);
  const mediaId = game.media_id === null && game.incomplete === true ? null : parseMediaId(game.media_id);
  if (game.match_group !== null && (!mediaId || typeof game.match_group !== "string" || !/^[0-9a-f]{64}$/.test(game.match_group))) {
    throw new Error(label + ".match_group is invalid");
  }
  const items = recordArray(game.items, label + ".items");
  for (const [index, item] of items.entries()) exactRecord(item, ["item_id", "slot"], label + ".items[" + index + "]");
  return { ...game, media_id: mediaId, league_result: decodeLeagueResultSummary(game.league_result), participants: decodeParticipants(game.participants, label + ".participants") } as GameSummary;
};

export const decodeLeagueMatch = (value: unknown, mediaId: LeagueMatch["media_id"]): LeagueMatch | null => {
  if (value === null) return null;
  try {
    const wire = exactRecord(value, ["media_id", "status", "game_id", "queue_id", "local_riot_id", "map_id", "game_mode"], "league_match");
    const identity = parseMediaId(wire.media_id);
    const bounded = (value: unknown): value is string => typeof value === "string" && value.length > 0
      && new TextEncoder().encode(value).length <= 256 && !/[\u0000-\u001f\u007f-\u009f]/u.test(value);
    if (identity !== mediaId || (wire.status !== "provisional" && wire.status !== "confirmed")
      || typeof wire.game_id !== "string" || !/^[1-9][0-9]{0,19}$/.test(wire.game_id)
      || BigInt(wire.game_id) > 18_446_744_073_709_551_615n
      || typeof wire.queue_id !== "number" || !Number.isInteger(wire.queue_id) || wire.queue_id < 0 || wire.queue_id > 0xffff_ffff
      || typeof wire.map_id !== "number" || !Number.isInteger(wire.map_id) || wire.map_id <= 0 || wire.map_id > 0xffff_ffff
      || !bounded(wire.local_riot_id) || !/^[^#]+#[^#]+$/.test(wire.local_riot_id)
      || !bounded(wire.game_mode)) return null;
    return { media_id: identity, status: wire.status, game_id: wire.game_id, queue_id: wire.queue_id,
      local_riot_id: wire.local_riot_id, map_id: wire.map_id, game_mode: wire.game_mode };
  } catch {
    return null;
  }
};

export const decodeReplayDescriptor = (value: unknown): ReplayDescriptor => {
  const wire = exactRecord(value,
    ["snapshot_token", "game_timestamp", "video_url", "media_timeline"], "replay_descriptor");
  for (const key of ["snapshot_token", "game_timestamp", "video_url"] as const) {
    if (typeof wire[key] !== "string" || wire[key].length === 0)
      throw new Error(`replay_descriptor.${key} is invalid`);
  }
  if (!/^[0-9]+(?:-[0-9]+)?$/.test(wire.game_timestamp as string))
    throw new Error("replay_descriptor.game_timestamp is invalid");
  return {
    snapshot_token: wire.snapshot_token as string,
    game_timestamp: wire.game_timestamp as string,
    video_url: wire.video_url as string,
    media_timeline: validateMediaTimeline(wire.media_timeline),
  };
};

export const loadReplayDescriptor = async (
  gameTimestamp: string, snapshotToken: string, preparePlayback = false,
): Promise<ReplayDescriptor> => {
  if (useMockApi()) {
    const game=mockGames.find(game => game.timestamp === gameTimestamp);
    if (!game?.media_id) throw new Error("Recording not found");
    return { snapshot_token: snapshotToken, game_timestamp: gameTimestamp, video_url: mockReplayUrl(), media_timeline: { ...MOCK_MEDIA_TIMELINE, mediaId: game.media_id } };
  }
  const reply = await invoke<unknown>("get_replay_descriptor", {
    gameTimestamp, snapshotToken, ...(preparePlayback ? { preparePlayback } : {}),
  });
  try {
    const descriptor = decodeReplayDescriptor(reply);
    if (descriptor.snapshot_token !== snapshotToken || descriptor.game_timestamp !== gameTimestamp)
      throw new Error("Replay descriptor selection mismatch");
    return descriptor;
  } catch (error) {
    // Native preparation can lease a layout before the response passes frontend validation.
    const url = (reply as { video_url?: unknown } | null)?.video_url;
    if (typeof url === "string" && URL.canParse(url)) {
      const token = new URL(url).searchParams.get("qb_index");
      if (token) releaseReplayIndex(token);
    }
    throw error;
  }
};

export const releaseReplayIndex = (token: string): void => {
  void invoke("release_replay_index", { token }).catch(() => {});
};

export const setGameSaved = async (gameTimestamp: string, saved: boolean, snapshotToken: string): Promise<SavedRecording> => {
  if (useMockApi()) {
    await pausePreview();
    const media = mockGames.find(game => game.timestamp === gameTimestamp)?.media_id;
    if (!media) throw new Error("Recording identity unavailable for save");
    mockGames = mockGames.map((game) =>
      game.timestamp === gameTimestamp ? { ...game, saved } : game,
    );
    return { snapshot_token: snapshotToken, game_timestamp: gameTimestamp, media_id: media, saved };
  }
  const receipt = exactRecord(await invoke<unknown>("save_game", { snapshotToken, gameTimestamp, saved }),
    ["snapshot_token", "game_timestamp", "media_id", "saved"], "saved_recording");
  if (receipt.snapshot_token !== snapshotToken || receipt.game_timestamp !== gameTimestamp || receipt.saved !== saved)
    throw new Error("The save response did not match the selected recording");
  return { snapshot_token: snapshotToken, game_timestamp: gameTimestamp, media_id: parseMediaId(receipt.media_id), saved };
};

export const removeGame = async (gameTimestamp: string, snapshotToken: string): Promise<void> => {
  if (useMockApi()) {
    await pausePreview();
    mockGames = mockGames.filter((game) => game.timestamp !== gameTimestamp);
    return;
  }
  await invoke("delete_game", { snapshotToken, gameTimestamp });
};

export const removeClip = async (clipFilename: string, snapshotToken: string): Promise<void> => {
  if (useMockApi()) {
    await pausePreview();
    mockClips = mockClips.filter((clip) => clip.filename !== clipFilename);
    return;
  }
  await invoke("delete_clip", { snapshotToken, clipFilename });
};

export const loadBuiltInMusic = async (): Promise<BuiltInMusicTrack[]> => {
  if (useMockApi()) {
    return [
      {
        filename: "momentum.mp3",
        display_name: "Momentum",
        mood: "electronic",
        duration_s: 12,
        preview_url: "",
      },
    ];
  }
  return invoke<BuiltInMusicTrack[]>("list_built_in_music");
};

export const chooseMusicFile = async (): Promise<string | null> => {
  if (useMockApi()) return "C:\\Music\\highlight.mp3";
  const selected = await open({
    multiple: false,
    filters: [{ name: "Audio", extensions: ["mp3", "wav"] }],
  });
  return typeof selected === "string" ? selected : null;
};

export type ImportedMusicPreview = { url: string; token: string };

export const prepareImportedMusicPreview = async (path: string): Promise<ImportedMusicPreview> => {
  if (useMockApi()) return { url: "", token: "" };
  return invoke<ImportedMusicPreview>("prepare_imported_music_preview", { path });
};

export const releaseImportedMusicPreview = async (token: string): Promise<void> => {
  if (!useMockApi()) await invoke<void>("release_imported_music_preview", { token });
};

export const exportClip = async (
  request: ClipExportRequest,
  onProgress: (progress: ClipExportProgress) => void,
  snapshotToken: string,
): Promise<ClipExportResult> => {
  if (useMockApi()) {
    const totalOutputs = request.presets.length;
    for (const [outputIndex, preset] of request.presets.entries()) {
      for (const localPercent of [8, 24, 46, 69, 88, 96, 99]) {
        await pausePreview();
        onProgress({
          stage: localPercent >= 99 ? "thumbnail" : localPercent >= 96 ? "validating" : "encoding",
          percent: Math.floor(((outputIndex * 100 + localPercent) / totalOutputs)),
          preset,
          completed_outputs: outputIndex,
          total_outputs: totalOutputs,
        });
      }
    }
    const range = createClipRange(
      MOCK_MEDIA_TIMELINE,
      parseFrameBoundary(request.start_frame, "start_frame"),
      parseFrameBoundary(request.end_frame_exclusive, "end_frame_exclusive"),
      parseMediaId(request.media_id),
    );
    const firstClipTimestamp = Math.floor(Date.now() / 1_000);
    const durationSeconds =
      Number(range.endFrameExclusive - range.startFrame) /
      Number(MOCK_MEDIA_TIMELINE.video.frameRate.numerator);
    const validatedReplayEnd =
      frameBoundaryToReplayTick(
        range.endFrameExclusive,
        MOCK_MEDIA_TIMELINE.video.frameRate,
      ) -
      frameBoundaryToReplayTick(
        range.startFrame,
        MOCK_MEDIA_TIMELINE.video.frameRate,
      );
    const outputs = request.presets.map((preset, index) => {
      const clipTimestamp = (firstClipTimestamp + index).toString();
      const filename = `${request.game_timestamp}_${clipTimestamp}`;
      return {
        preset,
        filename,
        output_path: `~/LeagueReplays/clips/${filename}.mp4`,
        thumbnail_path: `~/LeagueReplays/clips/${filename}.jpg`,
        file_size_bytes:
          preset === "discord" ? 9_200_000 : Math.round(durationSeconds * (24_192_000 / 8)),
        strategy: "full_reencode" as const,
        encoder_used: "mock-libx264",
        encode_elapsed_ms: 800,
        validation_elapsed_ms: 15,
        validated_frame_count: String(range.endFrameExclusive - range.startFrame),
        validated_video_replay_end: String(validatedReplayEnd),
        validated_audio_replay_start: "0",
        validated_audio_replay_end: String(validatedReplayEnd),
        thumbnail_elapsed_ms: 112,
        retry_count: 0,
        attempts: [
          {
            encoder: "mock-libx264",
            elapsed_ms: 800,
            successful: true,
            error: null,
          },
        ],
      };
    });
    const result: ClipExportResult = {
      outputs,
      elapsed_ms: 912,
      setup_elapsed_ms: 12,
      source_probe_elapsed_ms: 2,
      source_probe_strategy: "recording_metadata",
      finalize_elapsed_ms: 8,
      total_file_size_bytes: outputs.reduce((total, output) => total + output.file_size_bytes, 0),
    };
    mockClips = [
      ...outputs.map((output) => ({
        filename: output.filename,
        game_timestamp: request.game_timestamp,
        clip_timestamp: output.filename.slice(request.game_timestamp.length + 1),
        duration_ms: Math.round(durationSeconds * 1_000),
        file_size_bytes: output.file_size_bytes,
        thumbnail_path: null,
        thumbnail_url: null,
        video_url: "",
        source_champion:
          mockGames.find((game) => game.timestamp === request.game_timestamp)?.champion ?? null,
        source_date:
          mockGames.find((game) => game.timestamp === request.game_timestamp)?.recorded_at ?? null,
      })),
      ...mockClips,
    ];
    onProgress({
      stage: "complete",
      percent: 100,
      preset: null,
      completed_outputs: totalOutputs,
      total_outputs: totalOutputs,
    });
    return result;
  }
  const progress = new Channel<ClipExportProgress>();
  progress.onmessage = onProgress;
  return invoke<ClipExportResult>("export_clip", { snapshotToken, request, progress });
};

const mockStorageUsage = (): StorageUsage => ({
  games_bytes: mockGames.reduce((total, game) => total + game.video_size_bytes, 0),
  clips_bytes: mockClips.reduce((total, clip) => total + clip.file_size_bytes, 0),
  game_count: mockGames.length,
  clip_count: mockClips.length,
});

export const loadStorageUsage = async (snapshotToken: string): Promise<StorageUsage> => {
  if (useMockApi()) return mockStorageUsage();
  return invoke<StorageUsage>("get_storage_usage", { snapshotToken });
};

export const loadSettings = async (): Promise<AppSettings> => {
  if (useMockApi()) return structuredClone(mockSettings);
  return invoke<AppSettings>("get_settings");
};

export const loadRecorderStatus = async (): Promise<RecorderStatus> => {
  if (useMockApi()) return { state: "disabled_for_test", recording_capable_here: false, can_retry: false, message: "Recorder startup is disabled in this preview." };
  return invoke<RecorderStatus>("get_recorder_status");
};

export const loadRecordingPreferences = async (): Promise<RecordingPreferences> => {
  if (useMockApi()) return { ...mockRecordingPreferences };
  return invoke<RecordingPreferences>("get_recording_preferences");
};

export const saveRecordingPreferences = async (preferences: RecordingPreferencesUpdate): Promise<RecordingPreferences> => {
  if (useMockApi()) {
    mockRecordingPreferences = { ...preferences };
    return { ...mockRecordingPreferences };
  }
  return invoke<RecordingPreferences>("save_recording_preferences", { preferences });
};

export const loadEffectiveRecordingSettings = async (): Promise<EffectiveRecordingSettings | null> => {
  if (useMockApi()) return null;
  return invoke("get_effective_recording_settings");
};

export const applyRecordingSettings = async (): Promise<EffectiveRecordingSettings | null> => {
  if (useMockApi()) return null;
  return invoke("apply_recording_settings");
};

export const retryRecorder = async (): Promise<void> => {
  if (useMockApi()) return;
  return invoke<void>("retry_recorder");
};

export const loadAutostartStatus = async (): Promise<AutostartStatus> => {
  if (useMockApi()) return { desired_autostart: true, actual_registration: "unavailable", effective_startup: "unknown", error: null, disabled_for_test: true };
  return invoke<AutostartStatus>("get_autostart_status");
};

export const setAutostart = async (enabled: boolean): Promise<AutostartStatus> => {
  if (useMockApi()) return loadAutostartStatus();
  return invoke<AutostartStatus>("set_autostart", { enabled });
};

export const persistSettings = async (settings: SettingsUpdate, snapshotToken: string): Promise<AppSettings> => {
  if (useMockApi()) {
    await pausePreview();
    mockSettings = { ...mockSettings, ...settings };
    return structuredClone(mockSettings);
  }
  return invoke<AppSettings>("save_settings", { snapshotToken, settings });
};

export const chooseOutputFolder = async (currentPath: string): Promise<string | null> => {
  if (useMockApi()) return currentPath;
  const selected = await open({ directory: true, multiple: false, defaultPath: currentPath });
  return typeof selected === "string" ? selected : null;
};

export const cleanUpNow = async (snapshotToken: string): Promise<AutoDeleteResult> => {
  if (useMockApi()) return { deleted_count: 0 };
  return invoke<AutoDeleteResult>("run_auto_delete", { snapshotToken });
};

export const openOutputFolder = async (): Promise<void> => {
  if (useMockApi()) return;
  await invoke("open_output_folder");
};

export const openClipsFolder = async (): Promise<void> => {
  if (useMockApi()) return;
  await invoke("open_clips_folder");
};

export const openUnmatchedRecordingsFolder = async (): Promise<void> => {
  if (useMockApi()) return;
  await invoke("open_unmatched_recordings_folder");
};

export const loadDdragonStatus = async (): Promise<DdragonStatus> => {
  if (useMockApi()) {
    return {
      state: "ready",
      version: "16.18.1",
      asset_base_url: new URL("/mock-ddragon", window.location.href).href,
      item_count: 21,
      champion_count: 18,
      cache_directory: "bundled development preview",
      error: null,
    };
  }
  return invoke<DdragonStatus>("get_ddragon_status");
};

export const resolveItemName = async (itemId: string): Promise<string | null> => {
  if (useMockApi()) return (mockItemNames as Record<string, string>)[itemId] ?? null;
  return invoke<string | null>("resolve_item_name", { itemId });
};

export const ensureHevcCapability = async (): Promise<HevcProbeStatus> => {
  if (useMockApi()) return { tested: true, supported: true, probe_url: "" };
  const status = await invoke<HevcProbeStatus>("get_hevc_probe_status");
  if (status.tested) return status;
  let supported = false;
  try {
    supported = await probeHevcPlayback(status.probe_url);
  } catch {
    supported = false;
  }
  return invoke<HevcProbeStatus>("record_hevc_probe_result", { supported });
};

export const loadServerMetrics = async (): Promise<ServerMetrics> => {
  if (useMockApi()) {
    return {
      requests: 0,
      range_requests: 0,
      response_bytes: 0,
      completed_streams: 0,
      cancelled_streams: 0,
      active_connections: 0,
      peak_connections: 0,
      rejected_connections: 0,
      rejected_requests: 0,
      active_streams: 0,
      peak_streams: 0,
    };
  }
  return invoke<ServerMetrics>("get_playback_server_metrics");
};

const probeHevcPlayback = async (source: string): Promise<boolean> => {
  const video = document.createElement("video");
  video.muted = true;
  video.preload = "auto";
  video.playsInline = true;
  video.style.cssText =
    "position:fixed;width:2px;height:2px;left:-10px;top:-10px;opacity:0;pointer-events:none";
  document.body.append(video);
  try {
    await waitForMediaEvent(video, "loadedmetadata", source, 8_000);
    if (!Number.isFinite(video.duration) || video.duration < 1) return false;
    const seeked = waitForMediaEvent(video, "seeked", undefined, 5_000);
    video.currentTime = Math.min(video.duration - 0.2, Math.max(0.5, video.duration * 0.6));
    await seeked;
    const framePresented = await waitForPresentedFrame(video, 2_000);
    video.pause();
    return framePresented && video.readyState >= HTMLMediaElement.HAVE_CURRENT_DATA;
  } finally {
    video.pause();
    video.removeAttribute("src");
    video.load();
    video.remove();
  }
};

const waitForMediaEvent = (
  video: HTMLVideoElement,
  event: "loadedmetadata" | "seeked",
  source?: string,
  timeoutMs = 5_000,
): Promise<void> =>
  new Promise((resolve, reject) => {
    const timeout = window.setTimeout(() => finish(new Error(`HEVC ${event} timed out`)), timeoutMs);
    const finish = (error?: Error) => {
      window.clearTimeout(timeout);
      video.removeEventListener(event, onSuccess);
      video.removeEventListener("error", onError);
      error ? reject(error) : resolve();
    };
    const onSuccess = () => finish();
    const onError = () => finish(new Error("HEVC media decoding failed"));
    video.addEventListener(event, onSuccess, { once: true });
    video.addEventListener("error", onError, { once: true });
    if (source) {
      video.src = source;
      video.load();
    }
  });

const waitForPresentedFrame = (video: HTMLVideoElement, timeoutMs: number): Promise<boolean> =>
  new Promise((resolve) => {
    if (typeof video.requestVideoFrameCallback !== "function") {
      resolve(false);
      return;
    }
    let settled = false;
    let callbackId: number | undefined;
    const finish = (presented: boolean) => {
      if (settled) return;
      settled = true;
      window.clearTimeout(timeout);
      video.removeEventListener("error", onError);
      if (callbackId !== undefined) video.cancelVideoFrameCallback(callbackId);
      resolve(presented);
    };
    const onError = () => finish(false);
    const timeout = window.setTimeout(() => finish(false), timeoutMs);
    video.addEventListener("error", onError, { once: true });
    try {
      callbackId = video.requestVideoFrameCallback(() => finish(true));
      // Observe before starting playback, and bound even a play() promise that
      // never settles. Media-clock progress cannot establish presented video.
      void video.play().catch(() => finish(false));
    } catch {
      finish(false);
    }
  });

export const isDesktopRuntime = isTauri;
