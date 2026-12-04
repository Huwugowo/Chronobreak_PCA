// From the repo root in a regular Windows user session with Node 24:
// node tools/library_benchmark/history_presentation.mjs <baseline-exe> <candidate-exe> <ddragon-cache> <patch-manifest-directory> <scenario> [baseline-first|candidate-first]
import assert from 'node:assert/strict';
import { execFile, spawn } from 'node:child_process';
import { createHash, randomUUID } from 'node:crypto';
import { cp, link, mkdir, mkdtemp, readFile, readdir, rm, stat, writeFile } from 'node:fs/promises';
import { once } from 'node:events';
import { createServer } from 'node:net';
import path from 'node:path';
import { setTimeout as pause } from 'node:timers/promises';
import { promisify } from 'node:util';

const started = Date.now();
const runDeadline = started + 55_000;
const runMeasurementDeadline = runDeadline - 15_000;
const [baseline, candidate, seed, manifestDir, scenario, order = 'baseline-first'] = process.argv.slice(2);
assert(baseline && candidate && seed && manifestDir, 'Expected two executables, a cache and a manifest directory');
const patch = path.basename(path.resolve(manifestDir));
assert.match(patch, /^\d+(\.\d+)+$/);
assert(['cached', 'empty', 'missing', 'rollover'].includes(scenario), 'Expected cached, empty, missing or rollover');
assert(['baseline-first', 'candidate-first'].includes(order), 'Expected baseline-first or candidate-first');
const matches = 80;
const powershell = promisify(execFile);
const runtime = path.resolve('build/media-runtime/windows-x86_64');
const evidence = await mkdtemp(path.resolve('build/history-presentation-'));
console.log(`Evidence: ${evidence}`);

const cardsByFixture = [
  {
    champion: 'Akali', mode: 'PRACTICETOOL', outcome: 'Unknown', duration: '21m 30s',
    kda: '0 / 0 / 0', ratio: 'PERFECT KDA', cs: 'CS 0', rate: '0.0 / min',
    items: [4645, 3146, 3175, 3152, 0, 0, 3340], spells: [4, 12], runes: [8112, 8400],
    roster: [['ally', 'SUPERSTAR#VOID', 'Akali', true]],
  },
  {
    champion: 'Master Yi', mode: 'SWIFTPLAY', outcome: 'Victory', duration: '16m 25s',
    kda: '30 / 3 / 1', ratio: '10.33:1 KDA', cs: 'CS 136', rate: '8.3 / min',
    items: [6672, 3006, 3124, 3153, 6333, 3073, 3340], spells: [4, 6], runes: [9923, 8000],
    roster: [
      ['ally', 'Quasnof#8162', 'Darius', false],
      ['ally', 'Underdog2302#EUW', 'Maokai', false],
      ['ally', 'MrWhite#998', 'Ziggs', false],
      ['ally', 'DAngeloRussell#9510', 'Jinx', false],
      ['ally', 'SUPERSTAR#VOID', 'Master Yi', true],
      ['enemy', 'Ezreal bot#BOT', 'Ezreal', false],
      ['enemy', 'Maokai bot#BOT', 'Maokai', false],
      ['enemy', 'Galio bot#BOT', 'Galio', false],
      ['enemy', 'Irelia bot#BOT', 'Irelia', false],
      ['enemy', 'Zyra bot#BOT', 'Zyra', false],
    ],
  },
];
const templateFor = index => index % 6 === 1 ? 1 : 0;
const fixtureOrder = [0, 1, ...Array.from({ length: matches - 2 }, (_, index) => templateFor(index))]
  .map(index => cardsByFixture[index]);

async function prepareLibrary(library) {
  const templates = path.resolve('fixtures/preprod-library/library/games');
  const originals = ['1792432630', '1792431584'];
  const games = path.join(library, 'games');
  await cp(templates, games, { recursive: true });
  const sources = await Promise.all(originals.map(async id => {
    const directory = path.join(games, id);
    const names = ['metadata.json', 'league_match.json', 'league_result.json'];
    const files = await Promise.all(names.map(name => readFile(path.join(directory, name), 'utf8')));
    return { directory, names, files, metadata: JSON.parse(files[0]), match: JSON.parse(files[1]) };
  }));
  for (let i = 0; i < matches - originals.length; i++) {
    // Keep the comparison within the legacy reader's page budget. A native
    // regression separately exercises continuation across that byte boundary.
    const source = sources[templateFor(i)];
    const timestamp = Number(originals[1]) - (i + 1) * 2700;
    const directory = path.join(games, String(timestamp));
    const mediaId = randomUUID();
    await mkdir(directory);
    // The linked videos belong to this copied fixture, and the probe only reads them.
    await link(path.join(source.directory, 'video.mp4'), path.join(directory, 'video.mp4'));
    await Promise.all(source.names.map((name, index) => writeFile(path.join(directory, name), source.files[index]
      .replaceAll(source.metadata.media_id, mediaId)
      .replaceAll(`"${source.match.game_id}"`, `"${9_000_000_000 + i}"`)
      .replaceAll(source.metadata.recorded_at, new Date(timestamp * 1000).toISOString()))));
  }
}

async function prepareProfile(run, scenario) {
  const library = path.join(run, 'library');
  const appData = path.join(run, 'app-data');
  const artwork = path.join(appData, 'ddragon');
  const config = path.join(run, 'recorder.toml');
  await mkdir(library, { recursive: true });
  await writeFile(path.join(run, 'fixture-sentinel'), 'Chronobreak History presentation fixture\n');
  await prepareLibrary(library);
  if (scenario !== 'empty') await cp(path.resolve(seed), artwork, { recursive: true });
  if (scenario === 'missing') {
    for (const version of await readdir(artwork)) {
      await rm(path.join(artwork, version, 'icons/champion/akali.png'), { force: true });
    }
  }
  if (scenario === 'rollover') {
    const current = path.join(artwork, patch);
    await mkdir(current);
    for (const manifest of ['champion.json', 'item.json', 'runesReforged.json', 'summoner.json']) {
      await cp(path.join(manifestDir, manifest), path.join(current, manifest));
    }
  }
  await writeFile(config, `[storage]\noutput_path = ${JSON.stringify(library.replaceAll('\\', '/'))}\nauto_delete_days = 0\n[app]\nautostart = false\nhevc_playback_supported = false\n`);
  return { run, appData, artwork, library, config, profile: path.join(run, 'webview') };
}

function observePresentation(expected, scenario, patch, allowLegacyEmptyImages) {
  if (window.historyPaint) return;
  const now = () => performance.timeOrigin + performance.now();
  const buttons = () => [...document.querySelectorAll('[aria-label="Recorded matches"] article button[aria-label^="Open "]')];
  const visible = button => button.checkVisibility({ checkOpacity: true, checkVisibilityCSS: true });
  const paint = window.historyPaint = {
    attached: now(), late: buttons().some(visible), incompleteFrames: 0, partialViewportFrames: 0, maxFrameGap: 0,
  };
  const decoded = new WeakMap();
  performance.setResourceTimingBufferSize(1000);
  const classPart = part => '[class*="' + part + '"]';
  const text = element => element?.textContent.replace(/\s+/g, ' ').trim();
  const failed = image => image.hidden && image.complete && image.naturalWidth === 0;

  function inspect(button, card) {
    const mismatches = [];
    const waiting = [];
    let decodedImages = 0;
    let missingAkali = 0;
    let emptySlotImages = 0;
    const versions = new Set();
    const require = (correct, label) => { if (!correct) mismatches.push(label); };
    function artwork(image, kind, id) {
      const source = image?.currentSrc || image?.src;
      const url = source && new URL(source);
      const match = url?.hostname === '127.0.0.1' && url.pathname.match(/\/ddragon\/([\d.]+)\/([^/]+)\/([^/]+)$/);
      const label = kind + '/' + id;
      if (!match || match[2] !== kind || decodeURIComponent(match[3]) !== String(id)) {
        mismatches.push(label + ' URL');
        return;
      }
      versions.add(match[1]);
      require((scenario !== 'cached' && scenario !== 'rollover') || match[1] === patch, label + ' patch');
      if (scenario === 'missing' && kind === 'champion' && id === 'Akali') {
        if (failed(image)) missingAkali++;
        else waiting.push(label + ' fallback');
        return;
      }
      if (image.hidden || !image.complete || !image.naturalWidth) {
        waiting.push(label + ' bitmap');
        return;
      }
      if (decoded.get(image)?.source !== source) {
        const state = { source, ready: false };
        decoded.set(image, state);
        void image.decode().then(() => { state.ready = true; }, () => {
          if (decoded.get(image) === state) decoded.delete(image);
        });
      }
      if (decoded.get(image).ready) decodedImages++;
      else waiting.push(label + ' decode');
    }
    if (!card) return { visible: visible(button), complete: false, mismatches: ['unexpected fixture row'] };
    require(button.getAttribute('aria-label').startsWith('Open ' + card.champion + ' recording from '), 'recording identity');
    require(text(button.querySelector(classPart('queueLabel'))) === card.mode, 'queue');
    require(text(button.querySelector('strong[data-outcome]')) === card.outcome, 'outcome');
    require(text(button.querySelector(classPart('contextDuration'))) === card.duration, 'duration');
    require(text(button.querySelector(classPart('kda') + ' > strong')) === card.kda, 'KDA');
    require(text(button.querySelector(classPart('kdaDetails') + ' > em')) === card.ratio, 'KDA ratio');
    const cs = button.querySelector('[aria-label="Final creep score"]');
    require(text(cs?.querySelector('strong')) === card.cs, 'CS');
    require(text(cs?.querySelector('small')) === card.rate, 'CS per minute');

    const roster = button.querySelector('[aria-label="Team rosters"]');
    const players = [...roster?.querySelectorAll(classPart('rosterPlayer')) ?? []];
    require(players.length === card.roster.length, 'participant count');
    card.roster.forEach(([team, riotId, champion, isLocal], index) => {
      const player = players[index];
      const name = player?.querySelector(classPart('rosterName'));
      require(player?.closest('[data-team]')?.dataset.team === team, 'participant team ' + riotId);
      require(name?.title === riotId && text(name) === riotId.split('#')[0], 'participant name ' + riotId);
      require(!!name?.matches(classPart('recordingPlayer')) === isLocal, 'local marker ' + riotId);
      artwork(player?.querySelector('img'), 'champion', champion);
    });

    artwork(button.querySelector(classPart('championSlot') + ' img'), 'champion', card.champion);
    for (const [kind, ids, container] of [['spell', card.spells, 'spells'], ['rune', card.runes, 'runes']]) {
      const images = [...button.querySelectorAll(classPart(container) + ' img')];
      require(images.length === ids.length, kind + ' count');
      ids.forEach((id, index) => artwork(images[index], kind, id));
    }
    const slots = [...button.querySelectorAll(classPart('itemSlot'))];
    require(slots.length === 7, 'item slot count');
    card.items.forEach((id, index) => {
      const images = [...slots[index]?.querySelectorAll('img') ?? []];
      if (id) {
        require(images.length === 1, 'item slot ' + index);
        artwork(images[0], 'item', id);
      } else if (images.length) {
        // Older builds request item 0. The slot is visually empty only after that image fails.
        emptySlotImages += images.length;
        require(allowLegacyEmptyImages && images.length === 1 && /\/item\/0$/.test(images[0].src),
          'empty item slot ' + index);
        if (!failed(images[0])) waiting.push('empty item slot ' + index);
      }
    });
    const imageCount = button.querySelectorAll('img').length;
    if (!waiting.length) require(imageCount === decodedImages + missingAkali + emptySlotImages, 'unexpected image');

    return {
      visible: visible(button), facts: mismatches.length === 0, complete: !mismatches.length && !waiting.length,
      mismatches, waiting, decodedImages, missingAkali, emptySlotImages, versions: [...versions],
    };
  }

  let previous;
  function frame() {
    const stamp = now();
    const viewport = buttons().map((button, index) => ({ button, index })).filter(({ button }) => {
      const box = button.getBoundingClientRect();
      return box.width > 0 && box.height > 0 && box.bottom > 0 && box.top < innerHeight;
    });
    if (viewport.length) {
      paint.firstCardLayout ??= stamp;
      if (previous !== undefined) paint.maxFrameGap = Math.max(paint.maxFrameGap, stamp - previous);
      previous = stamp;
      const states = viewport.map(({ button, index }) => inspect(button, expected[index]));
      if (states.some(state => state.visible)) {
        paint.firstVisible ??= stamp;
        if (states.some(state => state.visible && !state.complete)) paint.incompleteFrames++;
        if (states.some(state => !state.visible)) paint.partialViewportFrames++;
      }
      if (states.every(state => state.facts)) paint.factsReady ??= stamp;
      if (states.some(state => state.visible && state.complete)) paint.firstComplete ??= stamp;
      if (states.length > 1 && states.every(state => state.visible && state.complete)) {
        paint.complete = stamp;
        paint.cards = states;
        delete paint.lastObserved;
        window.retainedHistoryCards = viewport.map(({ button }) => button);
        window.checkRetainedHistoryCards = () => viewport.every(({ button, index }) => {
          if (!button.isConnected) return false;
          const state = inspect(button, expected[index]);
          return state.visible && state.complete;
        });
        return;
      }
      paint.lastObserved = states;
    }
    requestAnimationFrame(frame);
  }
  requestAnimationFrame(frame);
}

async function measure(exe, fixture, scenario, mode, variant) {
  assert(Date.now() < runMeasurementDeadline, 'Benchmark budget exhausted before launch');
  const server = createServer().listen(0, '127.0.0.1');
  await once(server, 'listening');
  const { port } = server.address();
  server.close();
  await once(server, 'close');
  const env = { ...process.env, CHRONOBREAK_DISABLE_RECORDER_SUPERVISION: '1', LEAGUE_REPLAY_CONFIG: fixture.config,
    LEAGUE_REPLAY_OUTPUT_PATH: fixture.library, LEAGUE_REPLAY_APP_DATA_DIR: fixture.appData,
    QUEUEBACK_MEDIA_RUNTIME_DIR: runtime,
    WEBVIEW2_USER_DATA_FOLDER: fixture.profile, WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}` };
  if (scenario === 'missing') {
    env.HTTPS_PROXY = 'http://127.0.0.1:1';
    env.NO_PROXY = '127.0.0.1,localhost';
  }
  const processStart = Date.now();
  let deadline = Math.min(processStart + 12_000, runMeasurementDeadline);
  const app = spawn(path.resolve(exe), [], { windowsHide: true, env });
  const diagnostics = { pid: app.pid, port, stdout: '', stderr: '', portProbes: 0 };
  let cdp, spawnError, sample;
  app.on('error', error => { spawnError = error; });
  for (const stream of ['stdout', 'stderr']) {
    app[stream].on('data', data => { diagnostics[stream] = (diagnostics[stream] + data).slice(-8192); });
  }
  async function waitFor(label, probe) {
    while (Date.now() < deadline) {
      if (spawnError) throw spawnError;
      assert(app.exitCode === null && app.signalCode === null, `Desktop exited before ${label}: ${diagnostics.stderr.trim()}`);
      const result = await probe();
      if (result) return result;
      await pause(15);
    }
    throw new Error(`Deadline reached while waiting for ${label}`);
  }
  const endpoints = `http://127.0.0.1:${port}/json`;
  const getJson = async leaf => {
    const response = await fetch(`${endpoints}/${leaf}`, { signal: AbortSignal.timeout(500) });
    assert(response.ok, `DevTools ${leaf} returned ${response.status}`);
    return response.json();
  };
  const observerArgs = [fixtureOrder, scenario, patch, variant === 'baseline'];
  try {
    const target = await waitFor('production WebView', async () => {
      diagnostics.portProbes++;
      try {
        const targets = await getJson('list');
        diagnostics.targetUrls = targets.map(tab => tab.url);
        diagnostics.portError = null;
        return targets.find(tab => /^https?:\/\/tauri\.localhost/.test(tab.url));
      } catch (error) {
        diagnostics.portError = error.cause?.code ?? error.message;
        return null;
      }
    });
    cdp = new WebSocket(target.webSocketDebuggerUrl);
    await once(cdp, 'open', { signal: AbortSignal.timeout(Math.max(1, Math.min(2000, deadline - Date.now()))) });
    diagnostics.attachedMs = Date.now() - processStart;
    let id = 0;
    const pending = new Map();
    cdp.addEventListener('message', ({ data }) => {
      const message = JSON.parse(data);
      pending.get(message.id)?.(message);
    });
    async function command(method, params) {
      const request = ++id;
      const message = await new Promise((resolve, reject) => {
        const timeout = Math.min(5000, deadline - Date.now());
        if (timeout <= 0) return reject(new Error(`Deadline reached before ${method}`));
        const timer = setTimeout(() => reject(new Error(`No response for ${method}`)), timeout);
        pending.set(request, value => { clearTimeout(timer); resolve(value); });
        cdp.send(JSON.stringify({ id: request, method, params }));
      }).finally(() => pending.delete(request));
      assert(!message.error && !message.result.exceptionDetails, `CDP ${method} failed`);
      return message.result;
    }
    const call = (fn, args) => `(${fn})(${args.map(arg => JSON.stringify(arg)).join(',')})`;
    async function evaluate(fn, ...args) {
      const result = await command('Runtime.evaluate', { expression: call(fn, args), returnByValue: true, awaitPromise: true });
      return result.result.value;
    }
    await command('Page.addScriptToEvaluateOnNewDocument', { source: call(observePresentation, observerArgs) });
    await waitFor('observer attachment', async () => {
      try {
        await evaluate(observePresentation, ...observerArgs);
        return await evaluate(() => !!window.__TAURI_INTERNALS__ && !!window.historyPaint);
      } catch { return false; }
    });
    const paint = await waitFor('complete presentation', async () => {
      const state = await evaluate(() => ({ paint: window.historyPaint?.complete && window.historyPaint,
        failed: document.querySelector('[aria-label="Match History summary"]')?.textContent.includes('Match data unavailable.') }));
      assert(!state.failed, 'History settled without an admitted page');
      return state.paint;
    }).catch(async error => {
      deadline = Math.min(Date.now() + 1000, runMeasurementDeadline);
      diagnostics.presentation = await evaluate(() => ({ paint: window.historyPaint, visibility: document.visibilityState,
        focused: document.hasFocus(), summary: document.querySelector('[aria-label="Match History summary"]')?.textContent,
        cardsInDom: document.querySelectorAll('[aria-label="Recorded matches"] article').length })).catch(() => null);
      throw error;
    });
    assert(!paint.late, 'The observer attached after the first visible card');
    assert(paint.maxFrameGap < 120, `Frame sampling gap: ${paint.maxFrameGap} ms`);
    const sum = key => paint.cards.reduce((total, card) => total + card[key], 0);
    const placeholders = sum('missingAkali');
    if (scenario === 'missing') assert(placeholders > 0, 'The intended missing artwork was outside the viewport');
    sample = { viewportCards: paint.cards.length, decodedImages: sum('decodedImages'), placeholders,
      emptySlotImages: sum('emptySlotImages'), artworkVersions: [...new Set(paint.cards.flatMap(card => card.versions))],
      attachedMs: diagnostics.attachedMs, firstVisibleMs: Math.round(paint.firstVisible - processStart),
      firstCardLayoutMs: Math.round(paint.firstCardLayout - processStart),
      factsReadyMs: Math.round(paint.factsReady - processStart), firstCompleteMs: Math.round(paint.firstComplete - processStart),
      completeMs: Math.round(paint.complete - processStart), incompleteFrames: paint.incompleteFrames,
      partialViewportFrames: paint.partialViewportFrames,
      maxFrameGapMs: Math.round(paint.maxFrameGap) };
    sample.startupIpc = await evaluate(start => {
      const names = new Set(['refresh_library', 'index_league_catalog', 'query_league_history', 'get_ddragon_status']);
      return performance.getEntriesByType('resource').flatMap(entry => {
        const url = new URL(entry.name);
        const name = url.pathname.slice(1);
        if (!((url.hostname === 'ipc.localhost' || url.protocol === 'ipc:') && names.has(name))) return [];
        return [{ name, startMs: Math.round(performance.timeOrigin + entry.startTime - start),
          endMs: Math.round(performance.timeOrigin + entry.responseEnd - start) }];
      });
    }, processStart);
    if (scenario === 'missing') {
      sample.missingAkaliRequests = await evaluate(start => performance.getEntriesByType('resource')
        .filter(entry => entry.initiatorType === 'img' && /\/ddragon\/[\d.]+\/champion\/Akali$/.test(new URL(entry.name).pathname))
        .map(entry => ({
          startMs: Math.round(performance.timeOrigin + entry.startTime - start),
          durationMs: Math.round(entry.duration),
        })), processStart);
    }
    await waitFor('History page with a next page', () => evaluate(() =>
      [...document.querySelectorAll('[aria-label="Match History summary"] > span')]
        .some(span => /^\d+ matches shown$/.test(span.textContent.trim()))));
    if (scenario === 'rollover') {
      assert.deepEqual(sample.artworkVersions, [patch], 'Rollover arms must display the same requested patch');
      const exact = path.join(fixture.artwork, patch, 'icons/champion/akali.png');
      if (variant === 'candidate') await waitFor('exact patch Akali artwork', () => stat(exact).catch(() => null));
      sample.exactRolloverArtwork = !!await stat(exact).catch(() => null);
    }
    if (mode === 'warm') {
      await evaluate(() => window.retainedHistoryCards[0].click());
      await waitFor('replay playback', () => evaluate(() => document.querySelector('[data-testid="replay-panel"] video')?.readyState >= 2));
      await evaluate(() => document.querySelector('[aria-label="Back to Match History"]').click());
      await waitFor('same complete cards on return', () => evaluate(() => window.checkRetainedHistoryCards()));
      sample.replayRoundTrip = true;
    }
  } catch (error) {
    sample = { ...sample, error: error.message };
    diagnostics.appStateAtFailure = { exitCode: app.exitCode, signal: app.signalCode };
    diagnostics.devTools = await getJson('version').catch(error => error.cause?.code ?? error.message);
  } finally {
    cdp?.close();
    const exited = app.pid && app.exitCode === null && app.signalCode === null ? once(app, 'exit') : null;
    diagnostics.gracefulClose = await closeApp(app, exited);
    diagnostics.profileProcesses = await waitForProfileRelease(fixture.profile).catch(error => error.message);
    if (!Array.isArray(diagnostics.profileProcesses) || diagnostics.profileProcesses.length) {
      sample.teardownError = 'WebView profile release could not be verified';
    }
    diagnostics.exitCode = app.exitCode;
    diagnostics.signal = app.signalCode;
    await writeFile(path.join(fixture.run, `${mode}-diagnostic.json`), JSON.stringify(diagnostics, null, 2));
  }
  return sample;
}

async function closeApp(app, exited) {
  if (!exited) return null;
  const result = await powershell('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command',
    `$p = Get-Process -Id ${app.pid} -ErrorAction SilentlyContinue; if ($p) { $p.CloseMainWindow() }`],
  { windowsHide: true, timeout: 2500 }).catch(error => ({ stdout: error.message }));
  const closed = await Promise.race([exited.then(() => true), pause(2500, false)]);
  if (!closed && app.exitCode === null && app.signalCode === null) {
    app.kill();
    await Promise.race([exited, pause(1500)]);
  }
  return { requested: result.stdout.trim(), exited: closed };
}

async function waitForProfileRelease(profile) {
  // Ask Windows about this run's user-data directory only. Other WebViews can
  // stay alive, including unrelated applications using the same runtime.
  const quoted = "'" + profile.replaceAll("'", "''") + "'";
  const query = `$profilePath = ${quoted}
    Get-CimInstance Win32_Process -Filter "Name = 'msedgewebview2.exe'" -ErrorAction Stop |
      Where-Object { $_.CommandLine -and $_.CommandLine.IndexOf($profilePath, [StringComparison]::OrdinalIgnoreCase) -ge 0 } |
      Select-Object -ExpandProperty ProcessId`;
  const until = Date.now() + 4000;
  let pids;
  do {
    const { stdout } = await powershell('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', query],
      { windowsHide: true, timeout: 3000 });
    pids = stdout.trim().split(/\s+/).filter(Boolean).map(Number);
    if (!pids.length) return [];
    await pause(100);
  } while (Date.now() < until);
  return pids;
}

const samples = [];
const report = path.join(evidence, 'report.json');
const arms = [{ variant: 'baseline', exe: baseline }, { variant: 'candidate', exe: candidate }];
if (order === 'candidate-first') arms.reverse();
const executableSha256 = Object.fromEntries(await Promise.all(arms.map(async ({ variant, exe }) =>
  [variant, createHash('sha256').update(await readFile(exe)).digest('hex')])));
const saveReport = () => writeFile(report, JSON.stringify({ matches, patch, baseline, candidate, executableSha256,
  elapsedMs: Date.now() - started, samples }, null, 2));
for (const { variant, exe } of arms) {
  assert(Date.now() < runMeasurementDeadline, 'Benchmark budget exhausted before profile setup');
  const fixture = await prepareProfile(path.join(evidence, `${scenario}-${variant}`), scenario);
  let teardownError;
  for (const mode of ['cold', 'warm']) {
    console.log(`${scenario} ${variant} ${mode}`);
    const outcome = teardownError ? { error: teardownError } :
      await measure(exe, fixture, scenario, mode, variant).catch(error => ({ error: error.message }));
    teardownError = outcome.teardownError;
    const sample = { scenario, variant, mode, ...outcome };
    samples.push(sample);
    const { startupIpc, ...summary } = sample;
    console.log(JSON.stringify(summary));
    await saveReport();
  }
}
assert(!samples.some(sample => sample.error || sample.teardownError), 'Some production observations failed. See report.json.');
