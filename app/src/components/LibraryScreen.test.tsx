// @vitest-environment jsdom
import { afterEach, expect, it, vi } from "vitest";
import { createSignal } from "solid-js";
import { render } from "solid-js/web";
import LibraryScreen from "./LibraryScreen";
import managedClipStyles from "./ManagedClips.module.css";
import type { DdragonStatus, GameSummary } from "../types";
import type { HistoryState } from "../historyController";
import { readClipPage, tagChoices } from "../managedClips";
import { assigned, customTag, pentakill } from "../tagFixtures";
import type { ClipCard, ClipCursor } from "../managedClips";

vi.mock("../managedClips", async original => ({ ...await original<typeof import("../managedClips")>(),
  readClipPage: vi.fn(), tagChoices: vi.fn(),
}));

afterEach(() => { document.body.replaceChildren(); vi.useRealTimers(); });

it("reveals each nearby card with its checked facts and decoded artwork, with a bounded partial card", async () => {
  vi.useFakeTimers();
  const host = document.createElement("div");
  document.body.append(host);
  const games = ["Ahri", "Lux"].map((champion, index): GameSummary => ({
    timestamp: String(100 + index), media_id: `9c82b929-7c85-4c27-a6d0-00000000010${index}` as GameSummary["media_id"],
    match_group: String(index).repeat(64), champion, game_mode: "Ranked Solo", recorded_at: "2026-11-22T12:00:00Z",
    duration_ms: 180_000, kills: 7, deaths: 3, assists: 2, summoner_spells: [], keystone_id: null,
    items: [], participants: [], saved: false, incomplete: false, video_size_bytes: 1, video_available: true, league_result: null,
  }));
  const stats = { source: "final_eog" as const, kills: 7, deaths: 3, assists: 2, items: [1001],
    summoner_spells: null, keystone_id: null, secondary_style: null, creep_score: 136, duration_seconds: 180,
    evidence: null, final_evidence: null, game_tick: null };
  const rows = games.map((game, index) => ({ game, media_id: game.media_id!,
    stats: index ? { ...stats, source: "unavailable" as const } : stats, index_status: "pending", history_ready: true }));
  const [history, setHistory] = createSignal<HistoryState>({ page: null, loading: true, indexing: true,
    initializing: true, error: null, indexIssue: null, laterPage: false });
  let releaseAhri!: () => void;
  const ahri = new Promise<void>(resolve => { releaseAhri = resolve; });
  const decode = vi.fn(function (this: HTMLImageElement) {
    return this.src.includes("/champion/Lux") ? new Promise<void>(() => {}) : this.src.includes("/champion/Ahri") ? ahri : Promise.resolve();
  });
  const originalDecode = Object.getOwnPropertyDescriptor(HTMLImageElement.prototype, "decode");
  Object.defineProperty(HTMLImageElement.prototype, "decode", { configurable: true, value: decode });
  vi.stubGlobal("IntersectionObserver", class {
    constructor(private callback: (entries: { target: Element; isIntersecting: boolean }[]) => void) {}
    observe(target: Element) { this.callback([{ target, isIntersecting: true }]); }
    unobserve() {}
    disconnect() {}
  });
  const dispose = render(() => <LibraryScreen tab="games" games={games} clips={[]} history={history()}
    ddragon={{ state: "ready", version: "16.22.1", asset_base_url: "http://assets.test", item_count: 1,
      champion_count: 2, cache_directory: "", error: null }} actionable={true} snapshotOrigin={null}
    busyId={null} onOpenGame={() => {}} onToggleSaved={() => {}} onDeleteGame={() => {}}
    onOpenClip={() => {}} onDeleteClip={() => {}} onOpenClipsFolder={() => {}} />, host);
  try {
    const cardFor = (champion: string) => host.querySelector(`[aria-label^="Open ${champion}"]`)!.closest("article")!;
    const ahriCard = cardFor("Ahri"), luxCard = cardFor("Lux");
    expect(ahriCard.hasAttribute("data-preparing")).toBe(true);
    expect(ahriCard.querySelector("img")?.getAttribute("loading")).toBe("eager");
    await vi.advanceTimersByTimeAsync(100);
    setHistory({ ...history(), loading: false, initializing: false,
      page: { rows, next: null, indexed_recordings: 2, catalog_recordings: 2, unknown_recordings: 0 } });
    await vi.advanceTimersByTimeAsync(0);
    expect(ahriCard.hasAttribute("data-preparing")).toBe(true);
    expect(luxCard.hasAttribute("data-preparing")).toBe(true);
    expect(decode.mock.instances.some(image => image.src.endsWith("/champion/Lux"))).toBe(true);
    releaseAhri();
    await vi.advanceTimersByTimeAsync(0);
    expect(ahriCard.hasAttribute("data-preparing")).toBe(false);
    expect(ahriCard.textContent).toContain("CS 136");
    expect(luxCard.hasAttribute("data-preparing")).toBe(true);
    await vi.advanceTimersByTimeAsync(300);
    expect(luxCard.hasAttribute("data-preparing")).toBe(false);
    expect(cardFor("Ahri")).toBe(ahriCard);
  } finally {
    dispose();
    vi.unstubAllGlobals();
    if (originalDecode) Object.defineProperty(HTMLImageElement.prototype, "decode", originalDecode);
    else Reflect.deleteProperty(HTMLImageElement.prototype, "decode");
  }
});

it("shows signed ranked LP beside the outcome without replacing a mounted card or its images", () => {
  const host = document.createElement("div");
  document.body.append(host);
  const group = "c".repeat(64);
  const game: GameSummary = {
    timestamp: "100", media_id: "9c82b929-7c85-4c27-a6d0-000000000100" as GameSummary["media_id"],
    match_group: group, champion: "Ahri", game_mode: "Ranked Solo",
    recorded_at: "2026-11-22T12:00:00Z", duration_ms: 1_800_000,
    kills: 7, deaths: 3, assists: 4, summoner_spells: [], keystone_id: null, items: [],
    participants: [{ summoner_name: "Teammate#EUW", champion: "Lux", relation: "ally" }],
    saved: false, incomplete: false, video_size_bytes: 1, video_available: true,
    league_result: { outcome: "win", ended_early: false, partial: false },
  };
  const other = { ...game, timestamp: "101", media_id: "9c82b929-7c85-4c27-a6d0-000000000101" as GameSummary["media_id"] };
  const [history, setHistory] = createSignal<HistoryState>({
    loading: false, indexing: false, initializing: false, error: null, indexIssue: null, laterPage: false,
    page: { rows: [], next: null, indexed_recordings: 1, catalog_recordings: 1, unknown_recordings: 0 },
  });
  const fixtures = [game, other];
  const update = (part: GameSummary, delta?: number) => setHistory(previous => ({
    ...previous,
    page: { ...previous.page!, rows: [{
      game: structuredClone(part), media_id: part.media_id!, index_status: "ready", ranked_lp_delta: delta,
      stats: { source: "final_eog", kills: 7, deaths: 3, assists: 4, items: [1001], summoner_spells: ["4", "6"],
        keystone_id: 9923, secondary_style: 8000, creep_score: 136, duration_seconds: 1800,
        evidence: null, final_evidence: null, game_tick: null },
    }] },
  }));
  update(game);
  const dispose = render(() => <LibraryScreen tab="games" games={fixtures} clips={[]} history={history()}
    ddragon={{ state: "ready", version: "16.20.1", asset_base_url: "http://assets.test",
      item_count: 1, champion_count: 2, cache_directory: "", error: null }}
    actionable={true} snapshotOrigin={{ root: "A", rootEpoch: 1, request: 1, token: "scan", navigation: 1 }}
    busyId={null} onOpenGame={() => {}} onToggleSaved={() => {}} onDeleteGame={() => {}}
    onOpenClip={() => {}} onDeleteClip={() => {}} onOpenClipsFolder={() => {}} />, host);
  try {
    const card = host.querySelector("article")!;
    const button = card.querySelector("button")!;
    const images = [...card.querySelectorAll("img")];
    expect(images.length).toBeGreaterThan(4);
    button.focus();
    const observer = new MutationObserver(() => {});
    observer.observe(card, { subtree: true, attributes: true, attributeFilter: ["src"] });
    expect(card.querySelector("[data-sign]")).toBeNull();

    update(game, 24);
    const lp = card.querySelector("[data-sign]")!;
    expect(lp.textContent).toBe("+ 24 LP");
    expect(lp.previousElementSibling?.textContent).toBe("Victory");
    expect(lp.getAttribute("data-sign")).toBe("1");
    expect(host.querySelector("article")).toBe(card);
    expect(document.activeElement).toBe(button);
    expect([...card.querySelectorAll("img")].every((image, index) => image === images[index])).toBe(true);
    expect(observer.takeRecords()).toEqual([]);
    observer.disconnect();

    update(other, 24);
    expect(card.querySelector("[data-sign]")).toBe(lp);
    update({ ...other, league_result: { outcome: "loss", ended_early: false, partial: false } }, -19);
    expect(card.querySelector("[data-sign]")?.textContent).toBe("- 19 LP");
    expect(card.querySelector("[data-sign]")?.previousElementSibling?.textContent).toBe("Defeat");
    update(other, 0);
    expect(card.querySelector("[data-sign]")?.textContent).toBe("0 LP");
    update(other);
    expect(card.querySelector("[data-sign]")).toBeNull();
  } finally {
    dispose();
  }
});

it("opens one chooser for all parts and loads the scoped clip strip only when expanded", async () => {
  const host = document.createElement("div"); document.body.append(host);
  const origin = { root: "A", rootEpoch: 1, request: 1, token: "scan", navigation: 1 };
  const group = "a".repeat(64);
  const part = (timestamp: string, minute: string, match_group: string | null, champion: string, saved = false): GameSummary => ({
    timestamp, match_group, champion, saved,
    media_id: `9c82b929-7c85-4c27-a6d0-${timestamp.padStart(12, "0")}` as GameSummary["media_id"],
    game_mode: "CLASSIC", recorded_at: `2026-01-01T10:${minute}:00Z`, duration_ms: 15_000,
    kills: 0, deaths: 0, assists: 0, summoner_spells: [], keystone_id: null, items: [], participants: [],
    incomplete: false, video_size_bytes: 1, video_available: true, league_result: null,
  });
  const earliest = part("100", "01", group, "Ahri", true);
  const middle = part("101", "02", group, "Ahri");
  const newest = part("102", "03", group, "Ahri");
  const single = part("103", "04", "b".repeat(64), "Lux");
  const unmatched = part("104", "05", null, "Syndra");
  const open = vi.fn(), toggle = vi.fn(), remove = vi.fn();
  const history: HistoryState = { loading: false, indexing: false, initializing: false, error: null, indexIssue: null, laterPage: false,
    page: { rows: [single, newest].map(game => ({ media_id: game.media_id!, game, index_status: "ready",
      clip_count: game === newest ? 2 : 0,
      stats: { source: "unavailable", kills: null, deaths: null, assists: null, items: null, summoner_spells: null,
        keystone_id: null, secondary_style: null, creep_score: null, duration_seconds: null, evidence: null, final_evidence: null, game_tick: null },
    })), next: null, indexed_recordings: 2, catalog_recordings: 2, unknown_recordings: 0 } };
  const fixtureClip: ClipCard = {
    title: "Last fight", video_url: "http://fixture/clip.mp4", thumbnail_url: "http://fixture/thumb.jpg",
    game_clock: "1122000000",
    header: { version: 3, id: "clip", source_timestamp: newest.timestamp, preset: "horizontal", exported_at: 0,
      range: { media_id: newest.media_id!, start_frame: "0", end_frame_exclusive: "300" },
      game: { match_group: group, champion: "Ahri", played_at: null, part_recorded_at: null, account: null,
        queue_id: null, mode: null, outcome: null, final_kda: null },
      duration: "240000000", events: "unavailable", tags: [] },
  };
  const play = vi.fn();
  const playSingle = vi.fn();
  const [clipHistory, setClipHistory] = createSignal(history);
  const nextClip = { ...fixtureClip, title: "Earlier fight", header: { ...fixtureClip.header, id: "earlier" } };
  const clipCursor: ClipCursor = [0, 0, fixtureClip.header.id];
  vi.mocked(readClipPage)
    .mockResolvedValueOnce({ groups: [{ key: group, clips: [fixtureClip], next: clipCursor }], next: null })
    .mockResolvedValueOnce({ groups: [{ key: group, clips: [nextClip], next: null }], next: null });
    const [libraryState, setLibraryState] = createSignal({ actionable: true });
    const dispose = render(() => <LibraryScreen tab="games" games={[middle, single, newest, unmatched, earliest]} clips={[]}
    ddragon={{ state: "offline", version: null, asset_base_url: null, item_count: 0, champion_count: 0, cache_directory: "", error: null }}
      actionable={libraryState().actionable} snapshotOrigin={origin} busyId={null} onOpenGame={open} onToggleSaved={toggle} onDeleteGame={remove}
      history={clipHistory()} onOpenManagedClip={play} onPlaySingleClip={playSingle}
    onOpenClip={() => {}} onDeleteClip={() => {}} onOpenClipsFolder={() => {}} />, host);
  try {
    expect(host.querySelectorAll("article")).toHaveLength(2);
    expect(host.textContent).toContain("2 matches");
    expect(host.textContent).toContain("3 recordings");
    expect(host.textContent).not.toContain("Syndra");
    const clipButtons = [...host.querySelectorAll("button")].filter(button => button.textContent?.trim() === "2 clips");
    expect(clipButtons).toHaveLength(1);
    const region = host.querySelector<HTMLElement>('[aria-label="Clips from this match"]')!;
    expect(region.parentElement).toBe(clipButtons[0].closest("article"));
    expect(region.hidden).toBe(true);
    expect(host.querySelector('button[aria-busy]')).toBeNull();
    expect(readClipPage).not.toHaveBeenCalled();
    clipButtons[0].click();
    expect(clipButtons[0].getAttribute("aria-expanded")).toBe("true");
    await vi.waitFor(() => expect(readClipPage).toHaveBeenCalledExactlyOnceWith(origin.token, expect.objectContaining({
      match_group: group, include_game_clock: true,
    })));
    await vi.waitFor(() => expect(region.textContent).toContain("Game ≈18:42"));
    const thumbnail = region.querySelector<HTMLButtonElement>('[aria-label="Play Last fight"]')!;
      setLibraryState({ actionable: true });
      expect(region.querySelector('[aria-label="Play Last fight"]')).toBe(thumbnail);
      expect(readClipPage).toHaveBeenCalledOnce();
    expect(thumbnail.textContent).toContain("No thumbnail");
    thumbnail.querySelector("img")!.dispatchEvent(new Event("error"));
    expect(thumbnail.querySelector("img")).toBeNull();
    expect(thumbnail.textContent).toContain("No thumbnail");
    thumbnail.click();
    expect(play).toHaveBeenCalledExactlyOnceWith(fixtureClip, thumbnail);
    const clipViewport = () => region.querySelector<HTMLDivElement>(`.${managedClipStyles.stripViewport}`)!;
    const viewport = clipViewport();
    viewport.scrollLeft = 40;
    const moreClips = [...region.querySelectorAll("button")].find(button => button.textContent === "More clips from this game")!;
    await vi.waitFor(() => expect(moreClips.disabled).toBe(false));
    moreClips.click();
    await vi.waitFor(() => expect(region.querySelector('[aria-label="Play Earlier fight"]')).not.toBeNull());
    expect(readClipPage).toHaveBeenLastCalledWith(origin.token, expect.objectContaining({ group_key: group, clip_after: clipCursor }));
    expect(clipViewport()).toBe(viewport);
    expect(viewport.scrollLeft).toBe(40);
    expect(region.querySelector('[aria-label="Play Last fight"]')).toBe(thumbnail);
    clipButtons[0].click();
    expect(clipButtons[0].getAttribute("aria-expanded")).toBe("false");
    expect(region.hidden).toBe(true);
    host.querySelector<HTMLButtonElement>('[aria-label^="Open Lux"]')!.click();
    expect(open).toHaveBeenCalledExactlyOnceWith(single.timestamp, origin);

    const chooser = host.querySelector<HTMLButtonElement>('[aria-label^="Choose a recording for Ahri"]')!;
    chooser.click();
    expect(chooser.getAttribute("aria-expanded")).toBe("true");
    expect(open).toHaveBeenCalledTimes(1);
    const parts = [...host.querySelectorAll<HTMLLIElement>('[aria-label="Match recordings"] li')];
    expect(parts.map(row => row.querySelector("time")!.dateTime)).toEqual([earliest.recorded_at, middle.recorded_at, newest.recorded_at]);
    const action = (index: number, label: string) => [...parts[index].querySelectorAll("button")].find(button => button.textContent === label);
    parts.forEach((_, index) => action(index, "Play")!.click());
    expect(open.mock.calls.slice(1)).toEqual([earliest, middle, newest].map(game => [game.timestamp, origin]));
    expect(parts[0].querySelector("details")).toBeNull();
    parts[0].querySelector<HTMLButtonElement>('[aria-label="Unsave part 1"]')!.click();
    parts[1].querySelector<HTMLButtonElement>('[aria-label="Save part 2"]')!.click();
    const menu = parts[2].querySelector<HTMLDetailsElement>("details")!;
    expect(menu.open).toBe(false);
    expect(menu.querySelector("summary")?.getAttribute("aria-label")).toBe("More actions for part 3");
    menu.open = true;
    action(2, "Delete recording")!.click();
    expect(menu.open).toBe(false);
    expect(toggle.mock.calls).toEqual([[earliest, origin], [middle, origin]]);
    expect(remove).toHaveBeenCalledExactlyOnceWith(newest, origin);
    setClipHistory({ ...history, page: { ...history.page!, rows: history.page!.rows.map(row =>
      row.game === single ? { ...row, clip_count: 1 } : row) } });
    const direct = [...host.querySelectorAll("button")].find(button => button.textContent?.trim() === "Play clip")!;
    expect(direct.hasAttribute("aria-expanded")).toBe(false);
    direct.click();
    expect(playSingle).toHaveBeenCalledExactlyOnceWith(single.match_group, origin, direct);
  } finally { dispose(); }
});

it("shows a safe operational warning without semantic filters and clears it after refresh", () => {
  const host = document.createElement("div"); document.body.append(host);
  const origin = { root: "A", rootEpoch: 1, request: 1, token: "scan", navigation: 1 };
  const game: GameSummary = { timestamp: "100", media_id: "9c82b929-7c85-4c27-a6d0-4f4e1d8e3311" as GameSummary["media_id"],
    champion: "Ahri", game_mode: "CLASSIC", recorded_at: "2026-01-01", duration_ms: 120_000,
    kills: 2, deaths: 1, assists: 3, summoner_spells: [], keystone_id: null, items: [], participants: [],
    saved: false, incomplete: false, video_size_bytes: 1, video_available: true, league_result: null, match_group: "a".repeat(64) };
  const opened = vi.fn();
  const [history, setHistory] = createSignal<HistoryState>({ page: null, loading: false, indexing: false,
    initializing: false, error: null, indexIssue: { kind: "failed", message: "private database path" }, laterPage: false });
  const dispose = render(() => <LibraryScreen tab="games" games={[game]} clips={[]} history={history()}
    ddragon={{ state: "offline", version: null, asset_base_url: null, item_count: 0, champion_count: 0, cache_directory: "", error: null }}
    actionable snapshotOrigin={origin} busyId={null} onOpenGame={opened} onToggleSaved={() => {}} onDeleteGame={() => {}}
    onOpenClip={() => {}} onDeleteClip={() => {}} onOpenClipsFolder={() => {}} />, host);
  const status = () => host.querySelector('[aria-label="Match History summary"] [role="status"]')?.textContent?.trim();
  try {
    expect(status()).toBe("Could not load match data. Recordings remain playable.");
    expect(host.textContent).not.toContain("private database path");
    const open = host.querySelector<HTMLButtonElement>('[aria-label^="Open Ahri"]')!;
    expect(open.disabled).toBe(false); open.click();
    expect(opened).toHaveBeenCalledExactlyOnceWith(game.timestamp, origin);
    setHistory({ ...history(), initializing: true, loading: true, indexIssue: null });
    expect(status()).toBe("Loading match data...");
    setHistory({ ...history(), initializing: false, loading: false,
      page: { rows: [], next: null, indexed_recordings: 1, catalog_recordings: 2, unknown_recordings: 1 } });
    expect(status()).toBe("");
    setHistory({ ...history(), indexIssue: { kind: "limited" } });
    expect(status()).toBe("");
    [...host.querySelectorAll<HTMLButtonElement>("nav button")].find(button => button.textContent === "Arena")!.click();
    expect(status()).toBe("Some match data is unavailable. Results may be incomplete.");
  } finally { dispose(); }
});

it("renders Games from the core snapshot when Data Dragon enrichment fails", async () => {
  const game: GameSummary = {
    media_id: "9c82b929-7c85-4c27-a6d0-4f4e1d8e3311" as GameSummary["media_id"],
    timestamp: "100",
    champion: "Ahri",
    game_mode: "CLASSIC",
    duration_ms: 120_000,
    recorded_at: "2026-01-01T00:00:00Z",
    kills: 2,
    deaths: 1,
    assists: 3,
    summoner_spells: [],
    keystone_id: null,
    items: [], participants: [{ summoner_name: "Ally", champion: "Lux", relation: "ally" },
      { summoner_name: "Enemy", champion: "Garen", relation: "enemy" },
      { summoner_name: "Unknown team", champion: "Unknown", relation: "neutral" }],
    saved: false,
    incomplete: false,
    video_size_bytes: 1,
    video_available: true,
    league_result: { outcome: "unknown", ended_early: true, partial: true }, match_group: "a".repeat(64),
  };
  const ddragon: DdragonStatus = {
    state: "offline",
    version: null,
    asset_base_url: null,
    item_count: 0,
    champion_count: 0,
    cache_directory: "",
    error: "Data Dragon unavailable",
  };
  const host = document.createElement("div");
  document.body.append(host);
  const origin = { root: "A", rootEpoch: 1, request: 1, token: "token-a", navigation: 1 };
  const [actionable, setActionable] = createSignal(true);
  const [assets, setAssets] = createSignal(ddragon);
  const [games, setGames] = createSignal([game]);
  const [history,setHistory]=createSignal<HistoryState>({page:null,loading:false,indexing:false,initializing:false,error:null,indexIssue:null,laterPage:false});
  const opened = vi.fn(), saved = vi.fn(), deleted = vi.fn();
  const dispose = render(() => <LibraryScreen
    tab="games"
    games={games()}
    history={history()}
    clips={[]}
    ddragon={assets()}
    actionable={actionable()}
    busyId={null}
    snapshotOrigin={origin}
    tagToken={origin.token}
    onOpenGame={opened}
    onToggleSaved={saved}
    onDeleteGame={deleted}
    onOpenClip={() => {}}
    onDeleteClip={() => {}}
    onOpenClipsFolder={() => {}}
  />, host);
  const search = host.querySelector<HTMLInputElement>('[aria-label="Search played champions"]')!;
  search.value = "A";
  search.dispatchEvent(new Event("input", { bubbles: true }));
  expect(host.querySelector('[role="option"]')?.textContent).toBe("Ahri");
  expect(host.querySelector('[role="option"] img')).toBeNull();
  expect(host.textContent).toContain("Unknown");
  expect(host.querySelector('[aria-label="Recorded matches"]')?.textContent).not.toContain("Defeat");
  expect(host.textContent).not.toContain("Remake");
  expect(host.querySelector('[aria-label="Match History"]')).not.toBeNull();
  expect(host.textContent).not.toContain("PERFECT KDA");
  const settled = history();
  setHistory({ ...settled, initializing: true, loading: true, indexing: true,
    page: { rows: [], next: null, indexed_recordings: 0, catalog_recordings: 9, unknown_recordings: 9 } });
  const status = () => host.querySelector('[aria-label="Match History summary"] [role="status"]')?.textContent?.trim();
  expect(status()).toBe("Loading match data...");
  setHistory({ ...history(), loading: false, page: { ...history().page!, indexed_recordings: 4, unknown_recordings: 5 } });
  expect(status()).toBe("Loading match data...");
  setHistory({ ...history(), initializing: false, indexing: false });
  expect(status()).toBe("");
  const queues = [...host.querySelectorAll<HTMLButtonElement>("nav button")];
  queues.find(button => button.textContent === "Arena")!.click();
  expect(status()).toBe("Some recordings have limited match data. Results may be incomplete.");
  setHistory({ ...history(), indexIssue: { kind: "limited" } });
  expect(status()).toBe("Some match data is unavailable. Results may be incomplete.");
  queues.find(button => button.textContent === "All")!.click();
  setHistory(settled);
  const stats={source:"final_eog" as const,kills:6,deaths:2,assists:9,items:[0,null,6672],keystone_id:9923,secondary_style:8000,summoner_spells:["4","6"],creep_score:136,duration_seconds:985,evidence:null,final_evidence:null,game_tick:null};
  const eventTag = assigned(pentakill, "detected");
  setHistory({...history(),page:{rows:[{media_id:game.media_id!,game,stats,event_tag:eventTag,index_status:"ready"}],next:null,indexed_recordings:1,catalog_recordings:1,unknown_recordings:0}});
  const badge = host.querySelector('[class*="detectedBadge"]')!;
  expect(badge.textContent).toBe("Pentakill");
  const details = badge.parentElement!.parentElement!;
  expect(details.querySelector("em")?.textContent).toBe("7.50:1 KDA");
  expect(details.previousElementSibling?.textContent).toBe("6 / 2 / 9");
  expect(host.querySelectorAll('[class*="detectedBadge"]')).toHaveLength(1);
  expect([...host.querySelectorAll("button")].map(button => button.textContent)).not.toContain("Edit tags");
  expect(host.textContent).not.toContain("Final EOG"); expect(host.textContent).not.toContain("PERFECT KDA");
  expect(host.querySelector('[aria-label="Final creep score"]')?.textContent).toBe("CS 1368.3 / min");
  setAssets({...ddragon,state:"ready",asset_base_url:"http://assets.test/ddragon/16.20.1"});
  expect([...host.querySelectorAll('[class*="itemSlot"]')].map(slot => slot.querySelector("img")?.getAttribute("src") ?? null))
    .toEqual([null, null, "http://assets.test/ddragon/16.20.1/item/6672", null, null, null, null]);
  expect([...host.querySelectorAll("[class*=spells] img")].map(img=>img.getAttribute("src"))).toEqual(["http://assets.test/ddragon/16.20.1/spell/4","http://assets.test/ddragon/16.20.1/spell/6"]);
  const primary = host.querySelector('[title="Keystone rune"] img')!;
  const secondary = host.querySelector('[title="Secondary rune tree"] img')!;
  expect(primary.getAttribute("src")).toContain("/rune/9923");
  expect(secondary.getAttribute("src")).toContain("/rune/8000");
  expect(primary.parentElement!.parentElement).toBe(secondary.parentElement!.parentElement);
  expect(primary.parentElement!.nextElementSibling).toBe(secondary.parentElement);
  secondary.dispatchEvent(new Event("error"));
  expect((secondary as HTMLImageElement).hidden).toBe(true);
  expect(secondary.parentElement!.isConnected).toBe(true);
  setHistory({...history(),page:{...history().page!,rows:[{media_id:game.media_id!,game,stats:{...stats,deaths:0},index_status:"ready"}]}});
  expect(details.textContent).toBe("PERFECT KDA");
  const roster = host.querySelector('[aria-label="Team rosters"]')!;
  const rosterName = (team: "ally" | "enemy") => roster.querySelector(`[data-team="${team}"] [class*="rosterName"]`);
  const highlightedNames = () => [...roster.querySelectorAll('[class*="recordingPlayer"]')].map(name => name.getAttribute("title"));
  expect(rosterName("ally")?.textContent).toBe("Ally");
  expect(rosterName("ally")?.getAttribute("title")).toBe("Ally");
  expect(roster.querySelector('[data-team="enemy"]')?.textContent).toContain("Enemy");
  expect(roster.textContent).not.toContain("Unknown team");
  expect(highlightedNames()).toEqual([]);
  // The core snapshot is deliberately empty after the index migration. The
  // checked history row must remain the roster's source, independent of it.
  const indexedGame = {
    ...game,
    participants: [
      { summoner_name: "Indexed ally#EUW", champion: "Lux", relation: "ally" as const, is_local: true },
      { summoner_name: "Indexed ally#NA1", champion: "Lux", relation: "ally" as const, is_local: false },
      { summoner_name: "Indexed enemy with a long game name#NA1", champion: "86", relation: "enemy" as const },
    ],
  };
  setHistory({...history(),page:{...history().page!,rows:[{media_id:game.media_id!,game:indexedGame,stats:{...stats,creep_score:0},index_status:"ready"}]}});
  expect(rosterName("ally")?.textContent).toBe("Indexed ally");
  expect(rosterName("ally")?.getAttribute("title")).toBe("Indexed ally#EUW");
  expect(rosterName("enemy")?.textContent).toBe("Indexed enemy with a long game name");
  expect(rosterName("enemy")?.getAttribute("title")).toBe("Indexed enemy with a long game name#NA1");
  const portraits = () => [...roster.querySelectorAll("img")];
  expect(portraits().map(img => img.getAttribute("src"))).toEqual([
    "http://assets.test/ddragon/16.20.1/champion/Lux", "http://assets.test/ddragon/16.20.1/champion/Lux",
    "http://assets.test/ddragon/16.20.1/champion/86",
  ]);
  portraits()[2].dispatchEvent(new Event("error"));
  expect(portraits().map(img => img.hidden)).toEqual([false, false, true]);
  setAssets({ ...ddragon, state: "ready", asset_base_url: "http://assets.test/ddragon/16.21.1" });
  expect(portraits()[2].hidden).toBe(false);
  expect(highlightedNames()).toEqual(["Indexed ally#EUW"]);
  const rosterNodes = [...roster.querySelectorAll("[class*=rosterPlayer]")];
  setHistory(JSON.parse(JSON.stringify(history())));
  expect([...roster.querySelectorAll("[class*=rosterPlayer]")]).toEqual(rosterNodes);
  expect(roster.querySelector("[class*=rosterPlayer]")).toBe(rosterNodes[0]);
  const indexedRow = history().page!.rows[0];
  const unmarkedGame = { ...indexedGame, participants: indexedGame.participants.map(player => ({ ...player, is_local: false })) };
  setHistory({ ...history(), page: { ...history().page!, rows: [{ ...indexedRow, game: unmarkedGame }] } });
  expect(highlightedNames()).toEqual([]);
  setHistory({ ...history(), loading: true, indexing: true });
  expect(roster.textContent).toContain("Indexed ally");
  expect(host.querySelector('[aria-label="Final creep score"]')?.textContent).toBe("CS 00.0 / min");
  setHistory({ ...history(), loading: false, page: { ...history().page!, rows: [{ media_id: game.media_id!,
    game: { ...indexedGame, participants: [] }, stats: { ...stats, source: "unavailable", kills: null, deaths: null,
      assists: null, creep_score: null, items: null, keystone_id: null, secondary_style: null, summoner_spells: null,
      duration_seconds: null }, index_status: "pending" }] } });
  expect(roster.textContent).not.toContain("Indexed ally");
  expect(host.querySelector('[aria-label="Final creep score"]')?.textContent).toBe("CS —— / min");
  expect(host.querySelector('[title="Keystone rune"] img')).toBeNull();
  for (const missing of [{creep_score:null}, {duration_seconds:null}, {duration_seconds:0}]) {
    setHistory({...history(),page:{...history().page!,rows:[{media_id:game.media_id!,game:indexedGame,stats:{...stats,...missing},index_status:"ready"}]}});
    expect(host.querySelector('[aria-label="Final creep score"]')?.textContent).toContain("— / min");
  }
  setHistory({...history(),page:{...history().page!,rows:[{media_id:game.media_id!,game:indexedGame,stats:{...stats,source:"recorded_snapshot"},index_status:"ready"}]}});
  expect(host.querySelector('[aria-label="Final creep score"]')?.textContent).toBe("CS —— / min");
  const open = host.querySelector<HTMLButtonElement>('[aria-label^="Open Ahri"]')!;
  const save = host.querySelector<HTMLButtonElement>('[aria-label="Save Ahri recording"]')!;
  const remove = [...host.querySelectorAll("button")].find(button => button.textContent?.includes("Delete recording"))!;
  open.click(); save.click(); remove.click();
  expect(opened).toHaveBeenCalledWith("100", origin);
  expect(saved).toHaveBeenCalledWith(game, origin);
  expect(deleted).toHaveBeenCalledWith(game, origin);
  setActionable(false);
  for (const button of [open, save]) {
    expect(button.disabled).toBe(false);
    expect(button.getAttribute("aria-disabled")).toBe("true");
    button.click();
  }
  expect(remove.disabled).toBe(true);
  remove.click();
  expect(opened).toHaveBeenCalledTimes(1);
  expect(saved).toHaveBeenCalledTimes(1);
  expect(deleted).toHaveBeenCalledTimes(1);
  // History must not add recording attempts outside the eligible SQL page.
  const complete = Array.from({length:50}, (_,i)=>({...game,match_group:i.toString(16).padStart(64,"0"),timestamp:String(1000+i),media_id:`9c82b929-7c85-4c27-a6d0-${String(i).padStart(12,"0")}` as GameSummary["media_id"]}));
  setGames([...complete,{...game,timestamp:"incomplete",incomplete:true}]);
  setHistory({...history(),laterPage:false,page:{...history().page!,rows:complete.map(game=>({game,media_id:game.media_id!,stats,index_status:"ready"})),next:{recorded_at:game.recorded_at,media_id:complete[49].media_id!}}});
  expect(host.querySelectorAll("article")).toHaveLength(50);
  expect(host.textContent).not.toContain("INCOMPLETE");
  setHistory({...history(),laterPage:true});
  expect(host.querySelectorAll("article")).toHaveLength(50);
  dispose();
});

it("suggests played champions locally and applies only explicit choices", async () => {
  vi.useFakeTimers();
  const host = document.createElement("div"); document.body.append(host);
  const onQuery = vi.fn();
  const [origin, setOrigin] = createSignal({ root: "A", rootEpoch: 1, request: 1, token: "a", navigation: 1 });
  const games = ["Ahri", "Ashe", "Janna", "Aatrox", "Akali", "Akshan", "Alistar", "Amumu", "Bard", "Kai'Sa"].map((champion, i): GameSummary => ({
    timestamp: String(i), media_id: null, match_group: String(i).padStart(64, "0"), champion,
    game_mode: "CLASSIC", recorded_at: "2026-01-01", duration_ms: 2_000, kills: 0, deaths: 0, assists: 0,
    summoner_spells: [], keystone_id: null, items: [], participants: [],
    saved: false, incomplete: false, video_size_bytes: 1, video_available: true, league_result: null,
  }));
  const dispose = render(() => <LibraryScreen tab="games" games={games} clips={[]} tagToken={origin().token}
    ddragon={{ state: "offline", version: null, asset_base_url: "http://assets.test", item_count: 0, champion_count: 0, cache_directory: "", error: null }}
    actionable snapshotOrigin={{ ...origin() }} busyId={null} onHistoryQuery={onQuery}
    onOpenGame={() => {}} onToggleSaved={() => {}} onDeleteGame={() => {}}
    onOpenClip={() => {}} onDeleteClip={() => {}} onOpenClipsFolder={() => {}} />, host);
  const search = host.querySelector<HTMLInputElement>('[aria-label="Search played champions"]')!;
  const type = (text: string) => { search.value = text; search.dispatchEvent(new Event("input", { bubbles: true })); };
  const key = (key: string, target: HTMLElement = search) => target.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true }));
  const button = (label: string) => [...host.querySelectorAll<HTMLButtonElement>("button")].find(el => el.textContent?.trim() === label)!;
  const options = () => [...host.querySelectorAll<HTMLButtonElement>('[role="option"]')];
  search.focus();
  onQuery.mockClear();
  expect(search.getAttribute("aria-expanded")).toBe("true");
  expect(options().map(el => el.textContent)).toEqual(["Aatrox", "Ahri", "Akali", "Akshan", "Alistar", "Amumu"]);
  key("Escape");
  expect(search.getAttribute("aria-expanded")).toBe("false");
  search.click();
  expect(search.getAttribute("aria-expanded")).toBe("true");
  expect(onQuery).not.toHaveBeenCalled();
  type("A");
  expect(options().map(el => el.textContent)).toEqual(["Aatrox", "Ahri", "Akali", "Akshan", "Alistar", "Amumu"]);
  expect(options()[1].querySelector("img")?.src).toBe("http://assets.test/champion/Ahri");
  for (const text of ["Ah", "Ahr", "Ahri"]) { type(text); await vi.advanceTimersByTimeAsync(100); }
  expect(onQuery).not.toHaveBeenCalled();
  key("ArrowDown");
  expect(search.getAttribute("aria-activedescendant")).toBe(options()[0].id);
  key("Enter");
  expect(onQuery).toHaveBeenCalledExactlyOnceWith({ limit: 50, played_champions: ["Ahri"] });
  type("kaisa");
  options()[0].click();
  expect(onQuery).toHaveBeenLastCalledWith({ limit: 50, played_champions: ["Ahri", "Kai'Sa"] });
  expect(search.value).toBe("");
  expect(search.getAttribute("aria-expanded")).toBe("false");
  search.click();
  expect(options().map(el => el.textContent)).toEqual(["Aatrox", "Akali", "Akshan", "Alistar", "Amumu", "Ashe"]);

  const ranked = button("Ranked");
  const enter = new Event("pointerenter");
  Object.defineProperty(enter, "pointerType", { value: "mouse" });
  ranked.parentElement!.dispatchEvent(enter);
  expect(ranked.getAttribute("aria-expanded")).toBe("true");
  expect(search.getAttribute("aria-expanded")).toBe("false");
  expect(onQuery).toHaveBeenCalledTimes(2);
  key("Escape", ranked);
  expect(ranked.getAttribute("aria-expanded")).toBe("false");
  key("ArrowDown", ranked);
  expect(document.activeElement).toBe(button("Ranked Solo/Duo"));
  button("Ranked 5s").click();
  expect(document.activeElement).toBe(ranked);
  expect(onQuery).toHaveBeenLastCalledWith(expect.objectContaining({ queue: "ranked_5s" }));

  vi.mocked(tagChoices).mockResolvedValue([pentakill, customTag("Montage")]);
  expect(host.querySelectorAll('[role="combobox"]')).toHaveLength(1);
  expect([...host.querySelectorAll("button")].map(button => button.textContent)).not.toContain("My events");
  button("Tags").click();
  await vi.advanceTimersByTimeAsync(1);
  expect(tagChoices).toHaveBeenLastCalledWith("a", "");
  const tagSearch = host.querySelector<HTMLInputElement>('[aria-label="Find tags"]')!;
  const tagOptions = () => [...host.querySelectorAll<HTMLButtonElement>('[aria-label="Tag options"] [role="option"]')];
  expect(tagOptions().map(tag => tag.textContent)).toEqual(["Pentakill"]);
  key("ArrowDown", tagSearch);
  expect(tagSearch.getAttribute("aria-activedescendant")).toBe(tagOptions()[0].id);
  key("Enter", tagSearch);
  expect(tagOptions()[0].getAttribute("aria-selected")).toBe("true");
  expect(onQuery).toHaveBeenLastCalledWith(expect.objectContaining({ tags: [pentakill.id] }));
  button("Filters").click();
  const form = host.querySelector("form")!;
  const player = form.querySelector<HTMLInputElement>('input[placeholder="Name#TAG"]')!;
  const editPlayer = (value: string) => { player.value = value; player.dispatchEvent(new Event("input", { bubbles: true })); };
  const apply = () => form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
  onQuery.mockClear();
  editPlayer("Name"); apply();
  expect(form.querySelector('[role="alert"]')?.textContent).toContain("full Riot ID");
  expect(onQuery).not.toHaveBeenCalled();
  editPlayer("Name#TAG");
  form.querySelectorAll("select").forEach((el, i) => {
    el.value = i === 0 ? "yesterday" : "win";
    el.dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect(onQuery).not.toHaveBeenCalled();
  apply();
  expect(onQuery).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
    player_riot_id: "Name#TAG", outcome: "win", recorded_from: expect.any(Number), recorded_before: expect.any(Number),
  }));
  button("Filters").click();
  const recorded = form.querySelector("select")!;
  recorded.value = "custom";
  recorded.dispatchEvent(new Event("change", { bubbles: true }));
  const days = form.querySelectorAll<HTMLInputElement>('input[type="date"]');
  days.forEach((day, index) => {
    day.value = index === 0 ? "2026-07-02" : "2026-07-05";
    day.dispatchEvent(new Event("input", { bubbles: true }));
  });
  apply();
  expect(onQuery).toHaveBeenLastCalledWith(expect.objectContaining({
    recorded_from: new Date(2026, 6, 2).getTime() / 1000,
    recorded_before: new Date(2026, 6, 6).getTime() / 1000,
  }));
  const favorites = host.querySelector<HTMLButtonElement>('[aria-label="Favorites only"]')!;
  expect(favorites.getAttribute("aria-pressed")).toBe("false");
  favorites.click();
  expect(favorites.getAttribute("aria-pressed")).toBe("true");
  expect(onQuery).toHaveBeenLastCalledWith(expect.objectContaining({ saved_only: true, outcome: "win" }));
  host.querySelector<HTMLButtonElement>('[aria-label="Remove Ahri"]')!.click();
  expect(onQuery).toHaveBeenLastCalledWith(expect.objectContaining({ played_champions: ["Kai'Sa"] }));
  onQuery.mockClear(); type("no current selection");
  setOrigin({ root: "B", rootEpoch: 2, request: 2, token: "b", navigation: 2 });
  expect(onQuery).not.toHaveBeenCalled();
  button("Clear all").click();
  expect(onQuery).toHaveBeenLastCalledWith({ limit: 50 });
  expect(favorites.getAttribute("aria-pressed")).toBe("false");
  expect(host.querySelector('[aria-label="Active filters"]')).toBeNull();
  expect(search.value).toBe("");
  dispose();
});

it("identifies retained cards during loading and failure, then clears the notice on success", () => {
  const host = document.createElement("div"); document.body.append(host);
  const game: GameSummary = { timestamp: "100", media_id: "9c82b929-7c85-4c27-a6d0-4f4e1d8e3311" as GameSummary["media_id"],
    champion: "Ahri", game_mode: "CLASSIC", recorded_at: "2026-01-01", duration_ms: 120_000,
    kills: 2, deaths: 1, assists: 3, summoner_spells: [], keystone_id: null, items: [], participants: [],
    saved: false, incomplete: false, video_size_bytes: 1, video_available: true, league_result: null, match_group: "a".repeat(64) };
  const [history, setHistory] = createSignal<HistoryState>({ loading: false, indexing: false, initializing: false, error: null, indexIssue: null, laterPage: false,
    page: { rows: [{ media_id: game.media_id!, game, index_status: "ready", stats: { source: "final_eog", kills: 9, deaths: 1, assists: 2,
      items: null, summoner_spells: null, keystone_id: null, secondary_style: null, creep_score: null, duration_seconds: null,
      evidence: null, final_evidence: null, game_tick: null } }], next: { recorded_at: game.recorded_at, media_id: game.media_id! },
      indexed_recordings: 1, catalog_recordings: 1, unknown_recordings: 0 } });
  const dispose = render(() => <LibraryScreen tab="games" games={[game]} clips={[]} history={history()}
    ddragon={{ state: "offline", version: null, asset_base_url: null, item_count: 0, champion_count: 0, cache_directory: "", error: null }}
    actionable snapshotOrigin={null} busyId={null} onHistoryQuery={() => setHistory(state => ({ ...state, loading: true }))}
    onOpenGame={() => {}} onToggleSaved={() => {}} onDeleteGame={() => {}}
    onOpenClip={() => {}} onDeleteClip={() => {}} onOpenClipsFolder={() => {}} />, host);
  setHistory(state => ({ ...state, loading: false }));
  const card = host.querySelector("article");
  const search = host.querySelector<HTMLInputElement>('[aria-label="Search played champions"]')!;
  search.value = "Jinx"; search.dispatchEvent(new Event("input", { bubbles: true }));
  expect(history().loading).toBe(false);
  expect(host.textContent).not.toContain("Showing previous results.");
  expect(host.querySelector("article")).toBe(card);
  host.querySelector<HTMLButtonElement>('[aria-label="Favorites only"]')!.click();
  expect(history().loading).toBe(true);
  expect(host.querySelector("article")).toBe(card);
  expect(card?.textContent).toContain("11.00:1 KDA");
  expect(host.textContent).toContain("Showing previous results.");
  expect(host.querySelector('[aria-label="Recorded matches"]')?.getAttribute("aria-busy")).toBe("true");
  expect([...host.querySelectorAll("button")].find(button => button.textContent === "Next 50 matches")?.disabled).toBe(true);
  setHistory(state => ({ ...state, loading: false, error: "Search failed" }));
  expect(host.textContent).toContain("Could not update matches.");
  expect(host.textContent).toContain("Showing previous results.");
  expect(host.querySelector("article")).toBe(card);
  expect([...host.querySelectorAll("button")].find(button => button.textContent === "Next 50 matches")?.disabled).toBe(true);
  setHistory(state => ({ ...state, loading: false, error: null, page: { ...state.page!, rows: [], next: null } }));
  expect(host.querySelector("article")).toBeNull();
  expect(host.textContent).not.toContain("Updating matches.");
  expect(host.textContent).not.toContain("Showing previous results.");
  expect(host.textContent).toContain("No matches for these filters.");
  dispose();
});

it("shows predictable thumbnails for clips with missing, failed or loaded artwork", () => {
  const host = document.createElement("div");
  document.body.append(host);
  const dispose = render(() => <LibraryScreen tab="clips" games={[]}
    clips={[null, "/broken.jpg", "/loaded.jpg"].map((thumbnail_url, index) => ({
      filename: index + ".mp4", clip_timestamp: String(index), game_timestamp: "1",
      duration_ms: 15_000, file_size_bytes: 1, video_url: "/clip.mp4",
      source_champion: "Champion " + index, source_date: null, thumbnail_path: null, thumbnail_url,
    }))}
    ddragon={{ state: "offline", version: null, asset_base_url: null, item_count: 0, champion_count: 0, cache_directory: "", error: null }}
    actionable snapshotOrigin={null} busyId={null} onOpenGame={() => {}} onToggleSaved={() => {}} onDeleteGame={() => {}}
    onOpenClip={() => {}} onDeleteClip={() => {}} onOpenClipsFolder={() => {}} />, host);
  const artwork = (index: number) => host.querySelector('[aria-label="Play Champion ' + index + ' clip"]')!;
  try {
    expect(artwork(0).querySelector("img")).toBeNull();
    expect(artwork(0).textContent).toContain("No thumbnail");
    const broken = artwork(1).querySelector("img")!;
    expect(broken.style.visibility).toBe("hidden");
    broken.dispatchEvent(new Event("error"));
    expect(artwork(1).querySelector("img")).toBeNull();
    expect(artwork(1).textContent).toContain("No thumbnail");
    const loaded = artwork(2).querySelector("img")!;
    expect(artwork(2).textContent).toContain("No thumbnail");
    loaded.dispatchEvent(new Event("load"));
    expect(loaded.style.visibility).toBe("");
    expect(artwork(2).textContent).not.toContain("No thumbnail");
  } finally { dispose(); }
});
