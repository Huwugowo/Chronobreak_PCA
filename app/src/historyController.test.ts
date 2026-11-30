import { afterEach, expect, it, vi } from "vitest";
import { HistoryController, type HistoryQueryObservation } from "./historyController";
import { LibraryController, type LibraryOrigin } from "./libraryController";
import type { LibrarySnapshot } from "./types";
import type { CatalogPage, HistoryPage, ImportProgress } from "./leagueIndex";
import { parseMediaId } from "./replayTime";
import type { GameSummary } from "./types";
const origin = (root: string, rootEpoch: number): LibraryOrigin => ({ root, rootEpoch, request: rootEpoch, token: `scan-${rootEpoch}`, navigation: rootEpoch });
const game = { timestamp: "100", media_id: "9c82b929-7c85-4c27-a6d0-4f4e1d8e3311", match_group: "a".repeat(64) } as GameSummary;
const page = (): HistoryPage => ({ rows: [], next: null, indexed_recordings: 0, catalog_recordings: 1, unknown_recordings: 1 });
const catalog = (token: string): CatalogPage => ({ snapshot_token: token, items: [], next: null, catalog_recordings: 1 });
const deferred = <T>() => { let resolve!: (value: T) => void; let reject!: (error: Error) => void; const promise = new Promise<T>((r, fail) => { resolve = r; reject = fail; }); return { promise, resolve, reject }; };
const flush = async () => { for (let n = 0; n < 8; n++) await Promise.resolve(); };
afterEach(() => vi.useRealTimers());

it("keeps a Favorites group while any split is saved, and removes it locally on the last page", async () => {
  vi.useFakeTimers();
  const o = origin("A", 1);
  const first = { ...game, saved: true, recorded_at: "2026-08-05T10:00:00Z" };
  const split = { ...first, timestamp: "101", recorded_at: "2026-08-06T10:00:00Z",
    media_id: parseMediaId("9c82b929-7c85-4c27-a6d0-000000000101") };
  const accepted = { ...page(), rows: [{ game: split, media_id: split.media_id, stats: {} as never, index_status: "ready" }] };
  const api = { current: () => true, catalog: vi.fn(async (token: string) => catalog(token)), recording: vi.fn(),
    history: vi.fn(async () => accepted) };
  const controller = new HistoryController(api);
  try {
    controller.setContext(o, [first, split]);
    controller.setQuery({ limit: 50, saved_only: true });
    await vi.advanceTimersByTimeAsync(4);
    const unsavedSplit = { ...split, saved: false };
    controller.setContext(o, [first, unsavedSplit]);
    expect(controller.value.page?.rows[0].game.saved).toBe(false);
    expect(api.history).toHaveBeenCalledOnce();
    controller.setContext(o, [{ ...first, saved: false }, unsavedSplit]);
    expect(controller.value.page?.rows).toEqual([]);
    expect(api.history).toHaveBeenCalledOnce();
    expect(api.catalog).toHaveBeenCalledOnce();
  } finally { controller.close(); }
});

it("supersedes an in-flight Favorites result when a saved group can enter its page", async () => {
  vi.useFakeTimers();
  const o = origin("A", 1);
  const unsaved = { ...game, saved: false, recorded_at: "2026-08-05T10:00:00Z" };
  const saved = { ...unsaved, saved: true };
  const held = deferred<HistoryPage>();
  const admitted = { ...page(), rows: [{ game: saved, media_id: saved.media_id!, stats: {} as never, index_status: "ready" }] };
  const api = { current: () => true, catalog: vi.fn(async (token: string) => catalog(token)), recording: vi.fn(),
    history: vi.fn().mockReturnValueOnce(held.promise).mockResolvedValueOnce(admitted), observeQuery: vi.fn() };
  const controller = new HistoryController(api);
  try {
    controller.setContext(o, [unsaved]);
    controller.setQuery({ limit: 50, saved_only: true });
    await vi.advanceTimersByTimeAsync(4);
    controller.setContext(o, [saved]);
    held.resolve(page());
    await flush();
    expect(controller.value.page).toBe(admitted);
    expect(api.history).toHaveBeenCalledTimes(2);
    expect(api.catalog).toHaveBeenCalledOnce();
    expect(api.observeQuery).toHaveBeenCalledWith(expect.objectContaining({ kind: "history_query_superseded" }));
  } finally { controller.close(); }
});

it("refreshes LP only for a displayed match group, including a different recording part", async () => {
  vi.useFakeTimers();
  const sameMatch = { ...game, timestamp: "101", media_id: parseMediaId("9c82b929-7c85-4c27-a6d0-000000000101") };
  const anotherMatch = { ...game, timestamp: "102", media_id: parseMediaId("9c82b929-7c85-4c27-a6d0-000000000102"), match_group: "b".repeat(64) };
  const row = { game, media_id: game.media_id!, stats: {} as never, index_status: "ready" };
  const api = { current: () => true,
    catalog: async (token: string) => catalog(token), recording: vi.fn(),
    history: vi.fn(async () => ({ ...page(), rows: [row] })) };
  const controller = new HistoryController(api);
  try {
    controller.setContext(origin("A", 1), [game, sameMatch, anotherMatch]);
    controller.setQuery({ limit: 50, saved_only: true });
    await vi.advanceTimersByTimeAsync(4);
    expect(api.history).toHaveBeenCalledOnce();
    controller.rankedLpPrepared([anotherMatch.media_id]);
    await flush();
    expect(api.history).toHaveBeenCalledOnce();
    controller.rankedLpPrepared([sameMatch.media_id]);
    await flush();
    expect(api.history).toHaveBeenCalledTimes(2);
  } finally { controller.close(); }
});

it("settles card loading before replay preparation and ignores unchanged background polls", async () => {
  vi.useFakeTimers();
  let progress = { media_id: game.media_id!, status: "pending", batches: 0, position: null, tail_bytes: 0, history_ready: false };
  const api = { current: () => true,
    catalog: vi.fn(async (token: string) => ({ ...catalog(token), items: [{ game_timestamp: game.timestamp, media_id: game.media_id!, progress, error: null }] })),
    recording: vi.fn(async () => ({ ...progress })), history: vi.fn(async () => page()) };
  const controller = new HistoryController(api);
  try {
    controller.setContext(origin("A", 1), [game]);
    await vi.advanceTimersByTimeAsync(504);
    expect(controller.value.initializing).toBe(true);
    const queries = api.history.mock.calls.length;
    await vi.advanceTimersByTimeAsync(2_000);
    expect(api.history).toHaveBeenCalledTimes(queries);
    progress = { ...progress, history_ready: true };
    await vi.advanceTimersByTimeAsync(500);
    expect(controller.value).toMatchObject({ initializing: false, loading: false, indexing: true });
    expect(api.history).toHaveBeenCalledTimes(queries + 1);
    await vi.advanceTimersByTimeAsync(5_000);
    expect(api.history).toHaveBeenCalledTimes(queries + 1);
    progress = { ...progress, status: "ready" };
    await vi.advanceTimersByTimeAsync(500);
    expect(controller.value).toMatchObject({ initializing: false, loading: false, indexing: false });
    expect(api.history).toHaveBeenCalledTimes(queries + 2);
    expect(vi.getTimerCount()).toBe(0);
  } finally { controller.close(); }
});

it("loads card facts on the first History visit when replay telemetry is already ready", async () => {
  vi.useFakeTimers();
  const progress = { media_id: game.media_id!, status: "ready", batches: 0, position: null, tail_bytes: 0, history_ready: false };
  const enrichedPage = { ...page(), rows: [{ media_id: game.media_id!, game, stats: { kills: 7 } as never, index_status: "ready" }] };
  const api = {
    current: () => true,
    catalog: vi.fn(async (token: string) => ({ ...catalog(token), items: [{ game_timestamp: game.timestamp,
      media_id: game.media_id!, progress, error: null }] })),
    recording: vi.fn(async () => ({ ...progress })),
    history: vi.fn(async () => progress.history_ready ? enrichedPage : page()),
  };
  const controller = new HistoryController(api);
  try {
    controller.setContext(origin("A", 1), [game]);
    await vi.advanceTimersByTimeAsync(1_004);
    expect(controller.value).toMatchObject({ page: page(), initializing: true, indexing: true });
    expect(api.history).toHaveBeenCalledOnce();
    progress.history_ready = true;
    await vi.advanceTimersByTimeAsync(500);
    expect(controller.value).toMatchObject({ page: enrichedPage, initializing: false, indexing: false });
    expect(api.catalog).toHaveBeenCalledOnce();
    expect(api.history).toHaveBeenCalledTimes(2);
    expect(vi.getTimerCount()).toBe(0);
  } finally { controller.close(); }
});

it.each(["incomplete", "coverage-gaps", "item-error", "catalog-unavailable", "recording-unavailable"] as const)("settles successful initialization with limited source data (%s)", async source => {
  vi.useFakeTimers();
  const ready = { media_id: game.media_id!, status: "ready", batches: 0 } as ImportProgress;
  const limited = source === "item-error" || source.endsWith("unavailable");
  const item: CatalogPage["items"][number] = { game_timestamp: game.timestamp, media_id: source === "incomplete" ? null : game.media_id!,
    error: source === "item-error" ? "private recording source error" : null,
    progress: source === "incomplete" || source === "item-error" ? null : { ...ready,
      status: source === "catalog-unavailable" ? "unavailable" : source === "recording-unavailable" ? "pending" : "ready" } };
  const api = { current: () => true,
    catalog: vi.fn(async (token: string): Promise<CatalogPage> => ({ ...catalog(token), items: [item] })),
    recording: vi.fn(async (): Promise<ImportProgress> => ({ ...ready, status: "unavailable" })),
    history: vi.fn(async () => page()) };
  const controller = new HistoryController(api);
  try {
    controller.setContext(origin("A", 1), [game]);
    await vi.advanceTimersByTimeAsync(30_000);
    expect(controller.value).toMatchObject({ initializing: false, loading: false, indexing: false, error: null,
      indexIssue: limited ? { kind: "limited" } : null });
    expect(controller.value.page?.unknown_recordings).toBe(1);
    expect(api.catalog).toHaveBeenCalledOnce();
    expect(api.recording).toHaveBeenCalledTimes(source === "recording-unavailable" ? 1 : 0);
    expect(vi.getTimerCount()).toBe(0);
  } finally { controller.close(); }
});

it.each(["catalog", "recording"] as const)("retains a terminal %s failure through final-query settlement and clears it after refresh", async phase => {
  vi.useFakeTimers();
  const finalQuery = deferred<HistoryPage>();
  const ready = { media_id: game.media_id!, status: "ready", batches: 0 } as ImportProgress;
  const healthyCatalog = (token: string) => ({ ...catalog(token), items: [{ game_timestamp: game.timestamp,
    media_id: game.media_id!, error: null, progress: ready }] });
  const api = { current: () => true,
    catalog: vi.fn(async (token: string) => healthyCatalog(token)),
    recording: vi.fn(async () => ready), history: vi.fn(() => finalQuery.promise) };
  if (phase === "catalog") api.catalog.mockRejectedValueOnce(new Error("private operational failure"));
  else {
    api.catalog.mockResolvedValueOnce({ ...healthyCatalog("scan-1"), items: [{ game_timestamp: game.timestamp,
      media_id: game.media_id!, error: null, progress: { ...ready, status: "pending" } }] });
    api.recording.mockRejectedValueOnce(new Error("private operational failure"));
  }
  const controller = new HistoryController(api);
  try {
    controller.setContext(origin("A", 1), [game]); await vi.advanceTimersByTimeAsync(504);
    expect(controller.value).toMatchObject({ initializing: true, indexing: false,
      indexIssue: { kind: "failed", message: "private operational failure" } });
    finalQuery.resolve(page()); await flush(); await flush();
    expect(controller.value).toMatchObject({ initializing: false, loading: false, indexing: false,
      indexIssue: { kind: "failed", message: "private operational failure" } });
    await vi.advanceTimersByTimeAsync(30_000);
    expect(api.catalog).toHaveBeenCalledOnce();
    expect(api.recording).toHaveBeenCalledTimes(phase === "recording" ? 1 : 0);
    controller.setContext(origin("A", 2), [game]);
    expect(controller.value).toMatchObject({ initializing: true, indexIssue: null });
    await vi.advanceTimersByTimeAsync(30_000);
    expect(controller.value).toMatchObject({ initializing: false, loading: false, indexing: false, error: null, indexIssue: null });
    expect(api.catalog).toHaveBeenCalledTimes(2);
    expect(vi.getTimerCount()).toBe(0);
  } finally { controller.close(); }
});

it.each([false, true])("keeps one initialization through productive imports and final query settlement (query fails: %s)", async failure => {
  vi.useFakeTimers();
  const importResult = deferred<ImportProgress>(), finalQuery = deferred<HistoryPage>();
  const ready = { media_id: game.media_id!, status: "ready", batches: 0 } as ImportProgress;
  const history = vi.fn().mockResolvedValueOnce(page()).mockReturnValue(finalQuery.promise);
  const controller = new HistoryController({ current: () => true,
    catalog: async token => ({ ...catalog(token), items: [{ game_timestamp: game.timestamp, media_id: game.media_id!, error: null,
      progress: { ...ready, status: "pending" } }] }), recording: () => importResult.promise, history });
  const sessions: boolean[] = [];
  controller.subscribe(state => sessions.push(state.initializing));
  try {
    controller.setContext(origin("A", 1), [game]); await vi.advanceTimersByTimeAsync(504);
    expect(controller.value).toMatchObject({ initializing: true, loading: false, indexing: true });
    importResult.resolve(ready); await flush(); await flush();
    expect(controller.value).toMatchObject({ initializing: true, indexing: false, loading: false });
    expect(sessions.every(Boolean)).toBe(true);
    if (failure) finalQuery.reject(new Error("final query failed")); else finalQuery.resolve(page());
    await flush(); await flush();
    expect(controller.value).toMatchObject({ initializing: false, loading: false, indexing: false });
    expect(controller.value.error).toBe(failure ? "final query failed" : null);
    expect(history).toHaveBeenCalledTimes(2);
  } finally { controller.close(); }
});

it("settles permanent synchronous import/query failures without retry or endless loading", async () => {
  vi.useFakeTimers();
  const catalog = vi.fn(() => { throw new Error("bad source"); });
  const query = vi.fn(() => { throw new Error("query unavailable"); });
  const controller = new HistoryController({ current: () => true, catalog, recording: vi.fn(), history: query });
  try {
    controller.setContext(origin("A", 1)); await vi.advanceTimersByTimeAsync(30_000);
    expect(controller.value).toMatchObject({ initializing: false, loading: false, indexing: false,
      indexIssue: { kind: "failed", message: "bad source" }, error: "query unavailable" });
    expect(catalog).toHaveBeenCalledOnce(); expect(query).toHaveBeenCalledOnce(); expect(vi.getTimerCount()).toBe(0);
  } finally { controller.close(); }
});

it("lets the newest foreground query satisfy the final initialization barrier", async () => {
  vi.useFakeTimers();
  const first = deferred<HistoryPage>(), foreground = deferred<HistoryPage>();
  const api = { current: () => true, catalog: async (token: string) => catalog(token), recording: vi.fn(),
    history: vi.fn().mockReturnValueOnce(first.promise).mockReturnValueOnce(foreground.promise) };
  const controller = new HistoryController(api);
  try {
    controller.setContext(origin("A", 1)); await vi.advanceTimersByTimeAsync(500);
    controller.setQuery({ limit: 50, search: "latest" });
    first.resolve(page()); await flush(); await flush();
    expect(controller.value.initializing).toBe(true);
    expect(api.history).toHaveBeenLastCalledWith("scan-1", expect.objectContaining({ search: "latest" }));
    foreground.resolve(page()); await flush(); await flush();
    expect(controller.value.initializing).toBe(false); expect(api.history).toHaveBeenCalledTimes(2);
  } finally { controller.close(); }
});

it.each(["history", "replay"] as const)("waits for the %s writer when navigating to the other consumer", async first => {
  vi.useFakeTimers();
  const held = deferred<ImportProgress>();
  const ready = { media_id: game.media_id!, status: "ready", batches: 0 } as ImportProgress;
  let active = false, busy = 0;
  const write = async (hold: boolean) => {
    if (active) { busy++; throw new Error("Busy"); }
    active = true;
    try { return hold ? await held.promise : ready; } finally { active = false; }
  };
  const library = new LibraryController({ refresh: async () => ({ token: "scan", games: [game], clips: [],
    usage: { games_bytes: 1, clips_bytes: 0, game_count: 1, clip_count: 0 } } as LibrarySnapshot),
    durations: async () => ({ snapshot_token: "scan", clips: [] }) });
  library.setRoot("A"); await flush();
  const history = new HistoryController({ current: o => library.mayPublish(o),
    catalog: (token, _after, o) => library.writeIndex(o, "history", async () => ({ ...catalog(token), items: [{ game_timestamp: game.timestamp, media_id: game.media_id!, error: null,
      progress: await write(first === "history") }] })),
    recording: async () => ready, history: async () => page() });
  const old = library.origin()!;
  let replay: Promise<ImportProgress>;
  if (first === "history") {
    history.setContext(old, [game]); await vi.advanceTimersByTimeAsync(500);
    history.setContext(null); library.navigate(false);
    replay = library.readReplay(library.origin()!, game.timestamp, () => library.writeIndex(library.origin()!, "replay", () => write(false)));
  } else {
    replay = library.readReplay(old, game.timestamp, () => library.writeIndex(old, "replay", () => write(true)));
    library.navigate(false); history.setContext(library.origin(), [game]);
    await vi.advanceTimersByTimeAsync(500);
  }
  const replaySettled = replay.catch(error => error);
  try {
    expect(busy).toBe(0);
  } finally {
    held.resolve(ready); await replaySettled; await vi.advanceTimersByTimeAsync(20);
    history.close(); library.dispose();
  }
});

it.each([false, true])("settles positive tail coverage without retries (catalog ready: %s)", async catalogReady => {
  vi.useFakeTimers();
  const progress: ImportProgress = { media_id: game.media_id!, status: "ready", batches: 0,
    position: { end_offset: 100, last_sequence: 7, checksum: Array(32).fill(1) }, tail_bytes: 512 };
  const api = { current: () => true,
    catalog: vi.fn(async (token: string): Promise<CatalogPage> => ({ ...catalog(token), items: [{
      game_timestamp: game.timestamp, media_id: game.media_id!, error: null,
      progress: catalogReady ? progress : { ...progress, status: "pending", batches: 4, tail_bytes: 0 },
    }] })),
    recording: vi.fn(async () => progress), history: vi.fn(async () => page()) };
  const controller = new HistoryController(api);
  try {
    controller.setContext(origin("A", 1), [game]);
    await vi.advanceTimersByTimeAsync(30_000);
    expect(api.catalog).toHaveBeenCalledTimes(1);
    expect(api.recording).toHaveBeenCalledTimes(catalogReady ? 0 : 1);
    expect(controller.value).toMatchObject({ indexing: false, loading: false, indexIssue: null });
    expect(vi.getTimerCount()).toBe(0);
    // New accepted source observations remain the wake mechanism.
    controller.setContext(origin("A", 2), [game]);
    await vi.advanceTimersByTimeAsync(30_000);
    expect(api.catalog).toHaveBeenCalledTimes(2);
    expect(api.recording).toHaveBeenCalledTimes(catalogReady ? 0 : 2);
  } finally { controller.close(); }
});

async function overlappingImports() {
  vi.useFakeTimers();
  const o = origin("A", 1), events: HistoryQueryObservation[] = [];
  const pending = { media_id: game.media_id!, status: "pending", batches: 4 } as ImportProgress;
  const imports: ReturnType<typeof deferred<ImportProgress>>[] = [];
  const queries: ReturnType<typeof deferred<HistoryPage>>[] = [];
  let activeImports = 0, activeQueries = 0, maximumImports = 0, maximumQueries = 0;
  const api = {
    current: () => true,
    catalog: vi.fn(async (token: string) => ({ ...catalog(token), items: [{ game_timestamp: game.timestamp, media_id: game.media_id!, progress: pending }] } as CatalogPage)),
    recording: vi.fn(() => {
      maximumImports = Math.max(maximumImports, ++activeImports);
      const result = deferred<ImportProgress>(); imports.push(result);
      return result.promise.finally(() => activeImports--);
    }),
    history: vi.fn((_token: string, _query: unknown): Promise<HistoryPage> => {
      maximumQueries = Math.max(maximumQueries, ++activeQueries);
      if (api.history.mock.calls.length === 1) return Promise.resolve(page()).finally(() => activeQueries--);
      const result = deferred<HistoryPage>(); queries.push(result);
      return result.promise.finally(() => activeQueries--);
    }),
    observeQuery: (event: HistoryQueryObservation) => events.push(event),
  };
  const controller = new HistoryController(api);
  controller.setContext(o, [game]);
  await vi.advanceTimersByTimeAsync(504);
  controller.setQuery({ limit: 50, search: "foreground" }, "foreground");
  return { controller, api, events, pending, imports, queries,
    bounds: () => ({ maximumImports, maximumQueries }),
    finish: async () => {
      controller.close();
      for (const result of imports) result.resolve(pending);
      for (const result of queries) result.resolve(page());
      await flush();
      expect(vi.getTimerCount()).toBe(0);
    },
  };
}

it("admits the held foreground query despite preparation updates and coalesces later refreshes", async () => {
  const fixture = await overlappingImports();
  const { controller, api, imports, queries, pending, events } = fixture;
  try {
    for (let n = 0; n < 3; n++) {
      imports[n].resolve(pending); await flush();
      controller.prepared();
      await vi.advanceTimersByTimeAsync(500);
    }
    expect(api.history).toHaveBeenCalledTimes(2);
    queries[0].resolve({ ...page(), indexed_recordings: 7 }); await flush();
    expect(events.filter(event => event.actionId === "foreground").map(event => event.kind))
      .toEqual(["history_query_scheduled", "history_query_dispatched", "history_query_completed", "history_query_admitted"]);
    expect(controller.value.page?.indexed_recordings).toBe(7);
    expect(api.history).toHaveBeenCalledTimes(3); // One refresh for all three imports.
    imports[3].resolve(pending); await flush();
    controller.prepared();
    expect(api.history).toHaveBeenCalledTimes(3);
    queries[1].resolve(page()); await flush();
    expect(api.history).toHaveBeenCalledTimes(4); // Import during refresh was retained.
    expect(fixture.bounds()).toEqual({ maximumImports: 1, maximumQueries: 1 });
  } finally { await fixture.finish(); }
});

it("keeps foreground priority when an import completes after the foreground result", async () => {
  const fixture = await overlappingImports();
  try {
    fixture.queries[0].resolve(page()); await flush();
    expect(fixture.events.filter(event => event.actionId === "foreground" && event.kind === "history_query_admitted")).toHaveLength(1);
    expect(fixture.api.history).toHaveBeenCalledTimes(2);
    fixture.imports[0].resolve(fixture.pending); await flush();
    fixture.controller.prepared();
    expect(fixture.api.history).toHaveBeenCalledTimes(3);
  } finally { await fixture.finish(); }
});

it("prioritizes newer user input over dirty refresh and consumes commits before dispatch", async () => {
  const fixture = await overlappingImports();
  try {
    fixture.imports[0].resolve(fixture.pending); await flush();
    fixture.controller.setQuery({ search: "latest", limit: 50 }, "latest");
    fixture.queries[0].resolve(page()); await flush();
    expect(fixture.api.history).toHaveBeenCalledTimes(3);
    expect(fixture.api.history).toHaveBeenLastCalledWith("scan-1", expect.objectContaining({ search: "latest" }));
    fixture.queries[1].resolve(page()); await flush();
    expect(fixture.api.history).toHaveBeenCalledTimes(3);
    expect(fixture.events.filter(event => event.actionId === "latest" && event.kind === "history_query_admitted")).toHaveLength(1);
  } finally { await fixture.finish(); }
});

it("releases a stale context query into current-context work and discards its dirty bit", async () => {
  for (const nextOrigin of [origin("B", 2), origin("A", 3)]) {
    const fixture = await overlappingImports();
    try {
      fixture.imports[0].resolve(fixture.pending); await flush();
      fixture.controller.setContext(null);
      fixture.controller.setContext(nextOrigin, [game]);
      fixture.controller.setQuery({ search: "new context", limit: 50 }, "new-context");
      await vi.advanceTimersByTimeAsync(500);
      fixture.queries[0].resolve(page()); await flush();
      expect(fixture.api.history).toHaveBeenLastCalledWith(nextOrigin.token, expect.objectContaining({ search: "new context" }));
      fixture.queries[1].resolve(page()); await flush();
      expect(fixture.api.history).toHaveBeenCalledTimes(3);
      expect(fixture.events.filter(event => event.actionId === "foreground" && event.kind === "history_query_admitted")).toHaveLength(0);
      expect(fixture.events.filter(event => event.actionId === "new-context" && event.kind === "history_query_admitted")).toHaveLength(1);
    } finally { await fixture.finish(); }
  }
});

it("coalesces dirty error recovery once and close prevents any new refresh", async () => {
  const fixture = await overlappingImports();
  try {
    fixture.imports[0].resolve(fixture.pending); await flush();
    fixture.controller.prepared();
    fixture.queries[0].reject(new Error("query failed")); await flush();
    expect(fixture.api.history).toHaveBeenCalledTimes(3);
    expect(fixture.controller.value).toMatchObject({ error: null, loading: false });
    await vi.advanceTimersByTimeAsync(500);
    fixture.imports[1].resolve(fixture.pending); await flush();
    fixture.controller.close();
    fixture.queries[1].resolve(page()); await flush();
    expect(fixture.api.history).toHaveBeenCalledTimes(3);
  } finally { await fixture.finish(); }
});

it("distinguishes queued replacements from completed superseded work without cancelling IPC", async () => {
  vi.useFakeTimers();
  const events: HistoryQueryObservation[] = [];
  const active = deferred<HistoryPage>();
  const api = { current: () => true, catalog: async (token: string) => catalog(token), recording: vi.fn(),
    history: vi.fn().mockReturnValueOnce(active.promise).mockResolvedValue(page()), observeQuery: (event: HistoryQueryObservation) => events.push(event) };
  const controller = new HistoryController(api);
  controller.setContext(origin("A", 1), [game]);
  controller.setQuery({ limit: 50, search: "first" }, "search-1");
  await vi.advanceTimersByTimeAsync(500);
  controller.setQuery({ limit: 50, search: "replaced" }, "search-2");
  controller.setQuery({ limit: 50, search: "latest" }, "search-3");
  expect(api.history).toHaveBeenCalledTimes(1);
  active.resolve(page()); await flush();
  expect(api.history).toHaveBeenCalledTimes(2);
  expect(events.filter(event => event.actionId === "search-1").map(event => event.kind))
    .toEqual(["history_query_scheduled", "history_query_dispatched", "history_query_completed", "history_query_superseded"]);
  expect(events.filter(event => event.actionId === "search-2").map(event => event.kind))
    .toEqual(["history_query_scheduled", "history_query_replaced"]);
  expect(events.filter(event => event.actionId === "search-3").map(event => event.kind))
    .toEqual(["history_query_scheduled", "history_query_dispatched", "history_query_completed", "history_query_admitted"]);
  controller.close();
});

it("admits prepared cards and foreground input while an unrelated catalog page is held", async () => {
  vi.useFakeTimers();
  const held = deferred<CatalogPage>();
  const events: HistoryQueryObservation[] = [];
  const o = origin("A", 1);
  const accepted = { ...page(), indexed_recordings: 1, unknown_recordings: 0,
    rows: [{ game, media_id: game.media_id!, stats: {} as never, index_status: "ready", history_ready: true }] };
  const api = { current: () => true,
    catalog: vi.fn().mockResolvedValueOnce({ ...catalog(o.token), next: "100" }).mockReturnValueOnce(held.promise),
    recording: vi.fn(), history: vi.fn(async () => accepted), observeQuery: (event: HistoryQueryObservation) => events.push(event) };
  const controller = new HistoryController(api);
  try {
    controller.setContext(o, [game]);
    await flush();
    expect(api.catalog).not.toHaveBeenCalled();
    expect(controller.value.page).toBe(accepted);
    await vi.advanceTimersByTimeAsync(20);
    expect(api.catalog).toHaveBeenLastCalledWith(o.token, "100", o);
    controller.setQuery({ search: "latest", limit: 50 }, "latest-input");
    await flush();
    expect(api.history).toHaveBeenLastCalledWith(o.token, expect.objectContaining({ search: "latest" }));
    expect(events.filter(event => event.actionId === "latest-input").map(event => event.kind))
      .toEqual(["history_query_scheduled", "history_query_dispatched", "history_query_completed", "history_query_admitted"]);
    expect(controller.value).toMatchObject({ indexing: true, loading: false, error: null });
    held.resolve(catalog(o.token));
    await flush();
    expect(api.history).toHaveBeenCalledTimes(2);
    expect(controller.value.indexing).toBe(false);
  } finally { controller.close(); }
});

it.each([false, true])("catches up once when early History data is already newer at status discovery (read fails: %s)", async fails => {
  vi.useFakeTimers();
  const o = origin("A", 1);
  const held = deferred<CatalogPage>();
  const row = { game, media_id: game.media_id!, stats: {} as never, index_status: "ready", history_ready: true };
  const complete = { ...page(), rows: [row] };
  const history = vi.fn().mockResolvedValue(complete);
  if (fails) history.mockRejectedValueOnce(new Error("Catalog changed"));
  else history.mockResolvedValueOnce({ ...page(), rows: [{ ...row, history_ready: false }] });
  const controller = new HistoryController({ current: () => true, catalog: () => held.promise, recording: vi.fn(), history });
  try {
    controller.setContext(o, [game]);
    await vi.advanceTimersByTimeAsync(4);
    expect(history).toHaveBeenCalledOnce();
    held.resolve(catalog(o.token));
    await flush();
    expect(history).toHaveBeenCalledTimes(2);
    expect(controller.value).toMatchObject({ page: complete, error: null, initializing: false });
  } finally { controller.close(); }
});

it("yields between bounded imports while queries run independently and close cancels continuation", async () => {
  vi.useFakeTimers();
  const o = origin("A", 1), first = deferred<ImportProgress>(), second = deferred<ImportProgress>();
  const pending = { media_id: game.media_id!, status: "pending", batches: 4 } as ImportProgress;
  const api = {
    current: () => true,
    catalog: vi.fn(async () => ({ ...catalog(o.token), items: [{ game_timestamp: game.timestamp, media_id: game.media_id!, progress: pending }] } as CatalogPage)),
    recording: vi.fn().mockReturnValueOnce(first.promise).mockReturnValueOnce(second.promise),
    history: vi.fn(async () => page()),
  };
  const controller = new HistoryController(api); controller.setContext(o, [game]);
  await flush(); expect(api.catalog).not.toHaveBeenCalled();
  await vi.advanceTimersByTimeAsync(500);
  expect(api.catalog).toHaveBeenCalledTimes(1); expect(api.recording).not.toHaveBeenCalled();
  await vi.advanceTimersByTimeAsync(500);
  expect(api.recording).toHaveBeenCalledTimes(1);
  await vi.advanceTimersByTimeAsync(500);
  expect(api.recording).toHaveBeenCalledTimes(1);
  controller.setQuery({ search: "Lux", limit: 50 }); await flush();
  expect(api.history).toHaveBeenLastCalledWith(o.token, expect.objectContaining({ search: "Lux" }));
  expect(controller.value.loading).toBe(false);
  first.resolve(pending); await flush();
  expect(api.recording).toHaveBeenCalledTimes(1);
  await vi.advanceTimersByTimeAsync(500);
  expect(api.recording).toHaveBeenCalledTimes(2);
  controller.close(); second.resolve(pending); await flush();
  await vi.advanceTimersByTimeAsync(500);
  expect(api.recording).toHaveBeenCalledTimes(2);
});

it("yields between catalog pages and pauses when navigation leaves Games", async () => {
  vi.useFakeTimers(); const first = deferred<CatalogPage>(); const o = origin("A", 1);
  const api = { current: () => true, catalog: vi.fn(() => first.promise), recording: vi.fn(), history: vi.fn(async () => page()) };
  const controller = new HistoryController(api); controller.setContext(o, [game]);
  expect(api.catalog).not.toHaveBeenCalled(); await vi.advanceTimersByTimeAsync(100);
  expect(api.catalog).toHaveBeenCalledTimes(1);
  controller.setContext(null); first.resolve({ ...catalog(o.token), next: "100" }); await flush();
  await vi.advanceTimersByTimeAsync(1000);
  expect(api.catalog).toHaveBeenCalledTimes(1); expect(api.history).toHaveBeenCalledOnce(); controller.close();
});

it("reuses the settled page when returning to the same accepted snapshot", async () => {
  vi.useFakeTimers();
  const initial = origin("A", 1);
  const accepted = page();
  const api = { current: () => true, catalog: async (token: string) => catalog(token), recording: vi.fn(),
    history: vi.fn(async () => accepted) };
  const controller = new HistoryController(api);
  controller.setContext(initial, [game]);
  await vi.advanceTimersByTimeAsync(500);
  expect(api.history).toHaveBeenCalledOnce();
  controller.setContext({ ...initial, navigation: initial.navigation + 1 }, [game]);
  await vi.advanceTimersByTimeAsync(500);
  expect(controller.value.page).toBe(accepted);
  expect(api.history).toHaveBeenCalledOnce();
  controller.prepared();
  await flush();
  expect(api.history).toHaveBeenCalledTimes(2);
  controller.close();
});

it("drops A/B/A results and keeps one latest history query", async () => {
  vi.useFakeTimers(); const a1 = origin("A", 1), a2 = origin("A", 3);
  const held = deferred<HistoryPage>();
  const api = { current: () => true, catalog: vi.fn(async (token: string) => catalog(token)), recording: vi.fn(), history: vi.fn().mockReturnValueOnce(held.promise).mockResolvedValue(page()) };
  const controller = new HistoryController(api); controller.setContext(a1, [game]); await vi.advanceTimersByTimeAsync(100);
  expect(api.history).toHaveBeenCalledTimes(1);
  controller.setContext(origin("B", 2), [game]); controller.setContext(a2, [game]); await vi.advanceTimersByTimeAsync(100);
  controller.setQuery({ limit: 50, champion: "Ahri" }); controller.setQuery({ limit: 50, champion: "Lux" });
  expect(api.history).toHaveBeenCalledTimes(1);
  held.resolve({ ...page(), unknown_recordings: 0 }); await flush();
  expect(api.history).toHaveBeenCalledTimes(2); expect(api.history).toHaveBeenLastCalledWith(a2.token, expect.objectContaining({ champion: "Lux" }));
  expect(controller.value.page?.unknown_recordings).toBe(1); controller.close();
});

it("rejects cached media outside the accepted snapshot without hiding core cards", async () => {
  vi.useFakeTimers(); const o = origin("A", 1);
  const controller = new HistoryController({ current: () => true, catalog: async token => catalog(token), recording: vi.fn(), history: async () => ({ ...page(), rows: [{ media_id: game.media_id!, game: { ...game, timestamp: "unaccepted" }, stats: {} as never, index_status: "ready" }] }) });
  controller.setContext(o, [game]); await vi.advanceTimersByTimeAsync(100); await flush();
  expect(controller.value.page).toBeNull(); expect(controller.value.error).toContain("changed since the scan"); controller.close();
});

it("replaces the admission lookup when a new snapshot reuses a recording timestamp", async () => {
  vi.useFakeTimers();
  const replacement = { ...game, media_id: parseMediaId("92eeaf00-1181-4127-a9e1-589eddd2b08c"), match_group: "b".repeat(64) };
  const result = (recording: GameSummary) => ({
    ...page(), rows: [{ media_id: recording.media_id!, game: recording, stats: {} as never, index_status: "ready" as const }],
  });
  const history = vi.fn()
    .mockResolvedValueOnce(result(game))
    .mockResolvedValueOnce(result(game))
    .mockResolvedValueOnce(result(replacement));
  const controller = new HistoryController({ current: () => true, catalog: async token => catalog(token), recording: vi.fn(), history });
  controller.setContext(origin("A", 1), [game]);
  await vi.advanceTimersByTimeAsync(100);
  const retained = controller.value.page;
  expect(retained?.rows[0].media_id).toBe(game.media_id);

  controller.setContext({ ...origin("A", 1), request: 2, token: "scan-2" }, [replacement]);
  await vi.advanceTimersByTimeAsync(100);
  expect(controller.value.page).toBe(retained);
  expect(controller.value.error).toContain("changed since the scan");
  controller.setQuery({ limit: 50, played_champions: ["Syndra"] });
  await flush();
  expect(controller.value.page?.rows[0].media_id).toBe(replacement.media_id);
  expect(controller.value.error).toBeNull();
  controller.close();
});

it("retains accepted pages and pagination until replacement succeeds, including query errors", async () => {
  vi.useFakeTimers();
  const first = { ...page(), next: { recorded_at: "2026-01-01", media_id: game.media_id! } };
  const second = { ...first, indexed_recordings: 2 };
  const next = deferred<HistoryPage>(), failed = deferred<HistoryPage>(), latest = deferred<HistoryPage>();
  const api = { current: () => true, catalog: async (token: string) => catalog(token), recording: vi.fn(),
    history: vi.fn().mockResolvedValueOnce(first).mockReturnValueOnce(next.promise)
      .mockReturnValueOnce(failed.promise).mockReturnValueOnce(latest.promise) };
  const controller = new HistoryController(api);
  controller.setContext(origin("A", 1), [game]);
  await vi.advanceTimersByTimeAsync(100);
  controller.nextPage();
  expect(controller.value).toMatchObject({ page: first, loading: true, laterPage: false });
  controller.nextPage();
  expect(api.history).toHaveBeenCalledTimes(2);
  next.resolve(second); await flush();
  expect(controller.value).toMatchObject({ page: second, loading: false, laterPage: true });
  controller.setQuery({ limit: 50, search: "Ahri" });
  expect(controller.value).toMatchObject({ page: second, loading: true, laterPage: true });
  failed.reject(new Error("Search failed")); await flush();
  expect(controller.value).toMatchObject({ page: second, loading: false, laterPage: true, error: "Search failed" });
  controller.nextPage(); controller.firstPage();
  expect(api.history).toHaveBeenCalledTimes(3);
  controller.setQuery({ limit: 50, search: "Lux" });
  expect(controller.value.error).toBeNull();
  latest.resolve(page()); await flush();
  expect(controller.value).toMatchObject({ page: page(), loading: false, laterPage: false });
  controller.setContext(origin("B", 2), [game]);
  expect(controller.value.page).toBeNull();
  controller.close();
});

it("rejects superseded same-context queries while retaining the previous page", async () => {
  vi.useFakeTimers();
  const accepted = page(), old = deferred<HistoryPage>(), latest = deferred<HistoryPage>();
  const api = { current: () => true, catalog: async (token: string) => catalog(token), recording: vi.fn(),
    history: vi.fn().mockResolvedValueOnce(accepted).mockReturnValueOnce(old.promise).mockReturnValueOnce(latest.promise) };
  const controller = new HistoryController(api); controller.setContext(origin("A", 1), [game]);
  await vi.advanceTimersByTimeAsync(100);
  controller.setQuery({ limit: 50, search: "old" }); controller.setQuery({ limit: 50, search: "latest" });
  old.resolve({ ...page(), indexed_recordings: 99 }); await flush();
  expect(controller.value).toMatchObject({ page: accepted, loading: true });
  latest.resolve({ ...page(), indexed_recordings: 3 }); await flush();
  expect(controller.value.page?.indexed_recordings).toBe(3);
  controller.close();
});

it("refreshes the current query when background preparation completes after initialization", async () => {
  vi.useFakeTimers();
  const api = { current: () => true, catalog: vi.fn(async (token: string) => catalog(token)), recording: vi.fn(), history: vi.fn(async () => page()) };
  const controller = new HistoryController(api);
  try {
    controller.setContext(origin("A",1),[game]);
    await vi.advanceTimersByTimeAsync(500);
    controller.setQuery({ limit:50, search:"Syndra" });await flush();
    const before=api.history.mock.calls.length;
    controller.prepared();await flush();
    expect(api.history).toHaveBeenCalledTimes(before+1);
    expect(api.history).toHaveBeenLastCalledWith("scan-1",expect.objectContaining({search:"Syndra"}));
    expect(api.recording).not.toHaveBeenCalled();
  } finally {controller.close();}
});
