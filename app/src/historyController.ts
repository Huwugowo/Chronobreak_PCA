import type { LibraryOrigin } from "./libraryController";
import { libraryError } from "./libraryController";
import type { CatalogPage, HistoryCursor, HistoryPage, HistoryQuery, ImportProgress } from "./leagueIndex";
import type { GameSummary } from "./types";

// Per-recording limitations permit continued imports; a failed operation ends
// initialization until a fresh accepted context. Keep its diagnostic private.
export type HistoryIndexIssue = { kind: "limited" } | { kind: "failed"; message: string };
export type HistoryState = { page: HistoryPage | null; loading: boolean; indexing: boolean; initializing: boolean; error: string | null; indexIssue: HistoryIndexIssue | null; laterPage: boolean };
export type HistoryQueryObservation = {
  kind: "history_query_scheduled" | "history_query_replaced" | "history_query_dispatched" |
    "history_query_completed" | "history_query_superseded" | "history_query_admitted" | "history_query_error";
  generation: number;
  actionId?: string;
  rowCount?: number;
};
type Context = {
  origin: LibraryOrigin;
  games: GameSummary[];
  acceptedGames: ReadonlyMap<string, GameSummary>;
  revision: number;
  queriedRevision: number;
  catalogCatchUp: boolean;
};
type Dependencies = {
  current: (origin: LibraryOrigin) => boolean;
  catalog: (token: string, after: string | null, origin: LibraryOrigin) => Promise<CatalogPage>;
  recording: (token: string, game: string, origin: LibraryOrigin) => Promise<ImportProgress>;
  history: (token: string, query: HistoryQuery) => Promise<HistoryPage>;
  observeQuery?: (event: HistoryQueryObservation) => void;
};
const needsPreparation = (progress: ImportProgress) =>
  progress.status === "pending" || (progress.status === "ready" && progress.history_ready === false);
const afterCursor = (part: HistoryCursor, cursor: HistoryCursor) => part.recorded_at < cursor.recorded_at ||
  (part.recorded_at === cursor.recorded_at && part.media_id > cursor.media_id);
const usesPreparedMembership = ({ queue, queue_id, outcome, champion, mode, search, participant_riot_id, player_riot_id,
  tags, event_kind, stolen, minimum_kill_streak, role }: HistoryQuery) =>
  queue != null || queue_id != null || outcome != null || champion != null || mode != null ||
  search != null || participant_riot_id != null || player_riot_id != null || !!tags?.length || event_kind != null ||
  stolen != null || minimum_kill_streak != null || role != null;

/** Read-only preparation status and short queries; the backend owns all imports. */
export class HistoryController {
  private context: Context | null = null;
  private suspended = false;
  private state: HistoryState = { page: null, loading: false, indexing: false, initializing: false, error: null, indexIssue: null, laterPage: false };
  private listeners = new Set<(state: HistoryState) => void>();
  private query: HistoryQuery = { limit: 50 };
  private queryGeneration = 0;
  private queryActionId: string | undefined;
  private queryPending = false;
  private queryActive = false;
  private queryDirty = false;
  private importActive = false;
  private catalogPending = false;
  private catalogAfter: string | null = null;
  private pending = new Map<string, { mediaId: string; status: string; historyReady: boolean }>();
  private timer: ReturnType<typeof setTimeout> | undefined;
  private closed = false;
  constructor(private readonly api: Dependencies) {}
  get value() { return this.state; }
  subscribe(listener: (state: HistoryState) => void) { this.listeners.add(listener); return () => this.listeners.delete(listener); }
  private publish(patch: Partial<HistoryState>) {
    if (this.closed) return;
    this.state = { ...this.state, ...patch };
    for (const listener of this.listeners) listener(this.state);
  }
  private current(context: Context) {
    return !this.closed && !this.suspended && this.context === context && this.api.current(context.origin);
  }
  isQueryCurrent(generation: number) {
    return !!this.context && this.current(this.context) && generation === this.queryGeneration;
  }
  private observeQuery(kind: HistoryQueryObservation["kind"], generation: number,
    actionId: string | undefined, rowCount?: number) {
    this.api.observeQuery?.({ kind, generation, actionId, rowCount });
  }
  setContext(origin: LibraryOrigin | null, games: GameSummary[] = [], suspended = false) {
    if (this.closed) return;
    const previous = this.context?.origin;
    const sameRoot = origin && previous && origin.root === previous.root && origin.rootEpoch === previous.rootEpoch;
    if (suspended && sameRoot) {
      // Keep displaying the accepted page while mutations and scans gate new work.
      this.suspended = true;
      clearTimeout(this.timer);
      return;
    }
    const retainedPage = sameRoot ? this.state.page : null;
    const wasSuspended = this.suspended;
    this.suspended = false;
    if (suspended) origin = null;
    if (!wasSuspended && sameRoot && origin && origin.request === previous.request && origin.token === previous.token) {
      const context = this.context!;
      if (games !== context.games) this.reconcileSaved(context, games);
      return;
    }
    if (!origin && !this.context) return;
    if (this.queryPending) this.observeQuery("history_query_replaced", this.queryGeneration, this.queryActionId);
    this.context = origin ? {
      origin,
      games,
      acceptedGames: new Map(games.map(game => [game.timestamp, game])),
      revision: 0,
      queriedRevision: -1,
      catalogCatchUp: false,
    } : null;
    clearTimeout(this.timer);
    this.pending.clear(); this.catalogAfter = null; this.catalogPending = origin !== null;
    if (!retainedPage) this.query = { ...this.query, after: null };
    this.queryGeneration++; this.queryPending = false; this.queryActionId = undefined; this.queryDirty = false;
    this.publish({ page: retainedPage, loading: origin !== null, indexing: origin !== null,
      initializing: origin !== null && !retainedPage, error: null, indexIssue: null,
      laterPage: !!retainedPage && this.state.laterPage });
    const context = this.context, generation = this.queryGeneration;
    // Let an initial filter published in the same turn supply the first query.
    if (context) queueMicrotask(() => {
      if (this.current(context) && generation === this.queryGeneration) this.requestQuery(undefined, true);
    });
    this.schedule();
  }

  private reconcileSaved(context: Context, games: GameSummary[]) {
    const oldGames = context.games;
    const changed = games.filter(game => game.saved !== context.acceptedGames.get(game.timestamp)?.saved);
    context.games = games;
    context.acceptedGames = new Map(games.map(game => [game.timestamp, game]));
    if (!changed.length) return;

    const page = this.state.page;
    const removed = new Set<string>();
    let needsQuery = false;
    if (this.query.saved_only && !this.queryPending) {
      for (const group of new Set(changed.map(part => part.match_group))) {
        if (!group) continue;
        const parts = games.filter(part => part.match_group === group);
        const qualifies = parts.some(part => part.saved);
        if (qualifies === oldGames.some(part => part.match_group === group && part.saved)) continue;
        const head = parts.reduce<HistoryCursor | null>((newest, part) => {
          if (!part.media_id) return newest;
          const key = { media_id: part.media_id, recorded_at: part.recorded_at };
          return !newest || afterCursor(newest, key) ? key : newest;
        }, null);
        if (head && this.query.after && !afterCursor(head, this.query.after)) continue;
        if (this.queryActive || !page || this.state.error) {
          needsQuery = true;
          break;
        }
        const visible = page.rows.some(row => row.game.match_group === group);
        if (qualifies) needsQuery ||= !head || !page.next || !afterCursor(head, page.next);
        else if (page.next) needsQuery ||= visible || !head || afterCursor(head, page.next);
        else if (visible) removed.add(group);
      }
    }

    if (page) {
      const rows = page.rows.filter(row => !removed.has(row.game.match_group!)).map(row => {
        const saved = context.acceptedGames.get(row.game.timestamp)?.saved;
        return saved === undefined || saved === row.game.saved ? row : { ...row, game: { ...row.game, saved } };
      });
      if (rows.length !== page.rows.length || rows.some((row, index) => row !== page.rows[index]))
        this.publish({ page: { ...page, rows } });
    }
    // A query dispatched before the receipt must never publish older Favorites membership.
    if (needsQuery) this.requestQuery(this.queryActionId, true);
  }
  prepared(media?: readonly string[]) {
    if (!this.context || !this.current(this.context)) return;
    if (media) {
      const changed = new Set(media);
      const matches = this.context.games.filter(game => game.media_id && changed.has(game.media_id));
      if (!matches.length) return;
      if (!usesPreparedMembership(this.query) && !this.groupsOnCurrentPage(matches)) return;
    }
    this.context.revision++;
    this.refreshQuery();
  }
  rankedLpPrepared(media: readonly string[]) {
    const matches = this.context?.games.filter(game => game.media_id && media.includes(game.media_id)) ?? [];
    if (!this.groupsOnCurrentPage(matches)) return;
    this.prepared(media);
  }
  private groupsOnCurrentPage(matches: readonly GameSummary[]) {
    const page = this.state.page;
    if (!page || this.queryActive || this.queryPending) return true;
    const groups = new Set(page.rows.map(row => row.game.match_group));
    return matches.some(game => groups.has(game.match_group));
  }
  setQuery(query: HistoryQuery, actionId?: string) {
    this.query = { ...query, after: null, limit: 50 };
    this.requestQuery(actionId);
  }
  nextPage() {
    if (this.suspended || !this.state.page?.next || this.state.loading || this.state.error) return;
    this.query = { ...this.query, after: this.state.page.next };
    this.requestQuery();
  }
  firstPage() {
    if (this.suspended || this.state.loading || this.state.error) return;
    this.query = { ...this.query, after: null }; this.requestQuery();
  }
  private requestQuery(actionId?: string, background = false) {
    if (this.queryPending) this.observeQuery("history_query_replaced", this.queryGeneration, this.queryActionId);
    this.queryActionId = actionId;
    this.queryGeneration++; this.queryPending = true;
    this.observeQuery("history_query_scheduled", this.queryGeneration, this.queryActionId);
    this.publish({ loading: background ? this.state.loading : true, error: null }); this.pumpQuery();
  }
  private refreshQuery() {
    if (!this.context || !this.current(this.context)) return;
    // Imports invalidate the data, not an outstanding foreground intent. One
    // coalesced refresh follows settlement; pending user input takes priority.
    if (this.queryActive) { this.queryDirty = true; return; }
    if (this.queryPending) this.pumpQuery();
    else this.requestQuery(undefined, true);
  }
  private pumpQuery() {
    const context = this.context;
    if (!context || !this.current(context) || this.queryActive || !this.queryPending) return;
    this.queryPending = false; this.queryActive = true; this.queryDirty = false;
    context.catalogCatchUp = false;
    const generation = this.queryGeneration, query = this.query, actionId = this.queryActionId, revision = context.revision;
    const duringDiscovery = this.catalogPending;
    const catchUp = () => {
      if (!duringDiscovery) return;
      // A status page can first see a recording after its facts were published.
      // Revisit an incomplete early result once after successful discovery.
      if (this.catalogPending) context.catalogCatchUp = true;
      else if (this.state.indexIssue?.kind !== "failed") this.queryDirty = true;
    };
    this.observeQuery("history_query_dispatched", generation, actionId);
    let readSettled = false;
    void (async () => this.api.history(context.origin.token, query))().then(page => {
      readSettled = true;
      this.observeQuery("history_query_completed", generation, actionId, page.rows.length);
      if (!this.current(context) || generation !== this.queryGeneration) {
        this.observeQuery("history_query_superseded", generation, actionId);
        return;
      }
      // SQL results cannot admit new media or overwrite the accepted scan.
      const seen = new Set<string>();
      const rows = page.rows.map(row => {
        const game = context.acceptedGames.get(row.game.timestamp);
        const group = row.game.match_group;
        if (!group || seen.has(group) || game?.match_group !== group || game.media_id !== row.media_id)
          throw new Error("History recording changed since the scan");
        seen.add(group);
        return row.game.saved === game.saved ? row : { ...row, game: { ...row.game, saved: game.saved } };
      });
      context.queriedRevision = revision;
      const accepted = rows.some((row, index) => row !== page.rows[index]) ? { ...page, rows } : page;
      if (rows.some(row => row.history_ready === false) || (page.unknown_recordings > 0 && usesPreparedMembership(query))) catchUp();
      this.publish({ page: accepted, laterPage: !!query.after, loading: false, error: null });
      this.observeQuery("history_query_admitted", generation, actionId, page.rows.length);
    }).catch(error => {
      this.observeQuery("history_query_error", generation, actionId);
      if (this.current(context) && generation === this.queryGeneration) {
        context.queriedRevision = revision;
        if (!readSettled) catchUp();
        this.publish({ loading: false, error: libraryError(error) });
      }
    }).finally(() => {
      this.queryActive = false;
      if (this.queryPending) this.pumpQuery();
      else if (this.queryDirty) this.refreshQuery();
      this.finishInitialization(context);
    });
  }
  private finishInitialization(context: Context) {
    if (this.current(context) && this.state.initializing && !this.importActive && !this.catalogPending
      && ![...this.pending.values()].some(progress => !progress.historyReady)
      && !this.queryActive && !this.queryPending && context.queriedRevision === context.revision)
      this.publish({ initializing: false });
  }
  private schedule() {
    if (this.closed || this.suspended || this.importActive || !this.context || (!this.catalogPending && !this.pending.size)) return;
    clearTimeout(this.timer);
    // Catalog pages are cheap local reads. Recheck pending background work
    // at a human-scale cadence without delaying the first display.
    this.timer = setTimeout(() => this.pumpImport(), this.catalogPending ? 4 : 500);
  }
  private pumpImport() {
    const context = this.context;
    if (!context || !this.current(context) || this.importActive) return;
    this.importActive = true;
    const catalog = this.catalogPending;
    const next = this.pending.entries().next().value;
    if (!catalog && !next) { this.importActive = false; return; }
    // Include synchronous adapter failure in the same settlement path.
    void (async (): Promise<CatalogPage | ImportProgress> => catalog ? this.api.catalog(context.origin.token, this.catalogAfter, context.origin)
      : this.api.recording(context.origin.token, next![0], context.origin))().then(result => {
      if (!this.current(context)) return;
      let changed = false;
      if (catalog) {
        const page = result as CatalogPage;
        if (page.snapshot_token !== context.origin.token) throw new Error("Stale index page");
        this.catalogAfter = page.next; this.catalogPending = page.next !== null;
        changed = !this.catalogPending && context.catalogCatchUp;
        for (const item of page.items) {
          if (item.error || item.progress?.status === "unavailable") this.publish({ indexIssue: { kind: "limited" } });
          if (item.progress && item.media_id && needsPreparation(item.progress)) this.pending.set(item.game_timestamp,
            { mediaId: item.media_id, status: item.progress.status, historyReady: item.progress.history_ready === true });
        }
      } else if (next) {
        this.pending.delete(next[0]);
        const progress = result as ImportProgress;
        if (progress.media_id !== next[1].mediaId) throw new Error("Index recording identity changed");
        const historyReady = progress.history_ready ?? progress.status !== "pending";
        changed = progress.status !== next[1].status || historyReady !== next[1].historyReady;
        if (needsPreparation(progress)) this.pending.set(next[0], { mediaId: progress.media_id, status: progress.status, historyReady });
        if (progress.status === "unavailable") this.publish({ indexIssue: { kind: "limited" } });
      }
      this.publish({ indexing: this.catalogPending || this.pending.size > 0 });
      if (changed) { context.revision++; this.refreshQuery(); }
    }).catch(error => {
      if (this.current(context)) {
        // Retry requires a new accepted refresh, avoiding an idle failure loop.
        this.catalogPending = false; this.pending.clear();
        this.publish({ indexing: false, indexIssue: { kind: "failed", message: libraryError(error) } });
        if (!catalog) { context.revision++; this.refreshQuery(); }
      }
    }).finally(() => { this.importActive = false; this.finishInitialization(context); this.schedule(); });
  }
  close() {
    if (this.queryPending) this.observeQuery("history_query_replaced", this.queryGeneration, this.queryActionId);
    this.closed = true; this.context = null; this.queryDirty = false; clearTimeout(this.timer); this.pending.clear(); this.listeners.clear();
  }
}
