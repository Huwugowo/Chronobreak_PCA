// From the repo root in a regular Windows user session with Node 24:
// node tools/library_benchmark/history_presentation.mjs <baseline-exe> <candidate-exe> <previous-ddragon-cache> <new-patch-manifest-directory> [pairs]
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { cp, link, mkdir, mkdtemp, readFile, readdir, rm, stat, writeFile } from 'node:fs/promises';
import { once } from 'node:events';
import { createServer } from 'node:net';
import path from 'node:path';
import { setTimeout as pause } from 'node:timers/promises';

const [baseline, candidate, seed, manifestDir, pairs = '1'] = process.argv.slice(2);
assert(baseline && candidate && seed && manifestDir && Number.isInteger(+pairs) && +pairs > 0);
const patch = path.basename(path.resolve(manifestDir));
assert.match(patch, /^\d+(\.\d+)+$/);
const cases = ['empty', 'missing', 'rollover'];
const matches = 80;
const runDeadline = Date.now() + 70_000 * +pairs;
const evidence = await mkdtemp(path.resolve('build/history-presentation-'));
console.log(`Evidence: ${evidence}`);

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
    const source = sources[i % 6 === 1 ? 1 : 0];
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

function observePresentation() {
  if (window.historyPaint) return;
  const now = () => performance.timeOrigin + performance.now();
  const buttons = () => [...document.querySelectorAll('[aria-label="Recorded matches"] article button[aria-label^="Open "]')];
  const visible = button => button.checkVisibility({ checkOpacity: true, checkVisibilityCSS: true });
  const paint = window.historyPaint = { attached: now(), late: buttons().some(visible), incompleteFrames: 0, maxFrameGap: 0 };
  const decoded = new WeakMap();
  let previous;
  function frame() {
    const stamp = now();
    const cards = buttons().filter(button => {
      const box = button.getBoundingClientRect();
      return box.width > 0 && box.height > 0 && box.bottom > 0 && box.top < innerHeight;
    });
    if (cards.length) {
      if (previous !== undefined) paint.maxFrameGap = Math.max(paint.maxFrameGap, stamp - previous);
      previous = stamp;
      const states = cards.map(button => {
        const isVisible = visible(button);
        const images = [...button.querySelectorAll('img')];
        const facts = !!button.querySelector('[aria-label="Final creep score"]') &&
          !!button.querySelector('[aria-label="Team rosters"]') && !!button.querySelector('[class*="itemSlot"] img');
        const art = facts && images.length > 0 && images.every(image => {
          if (image.hidden) return image.complete && !image.naturalWidth;
          if (!image.complete || !image.naturalWidth) return false;
          const source = image.currentSrc || image.src;
          if (decoded.get(image)?.source !== source) {
            const state = { source, ready: false };
            decoded.set(image, state);
            void image.decode().then(() => { state.ready = true; }, () => {
              if (decoded.get(image) === state) decoded.delete(image);
            });
          }
          return decoded.get(image).ready;
        });
        const version = images[0]?.src.match(/\/ddragon\/([\d.]+)\//)?.[1];
        const missingAkali = images.some(image => image.hidden && /\/champion\/akali$/i.test(image.src));
        return { visible: isVisible, facts, complete: facts && art, images: images.length, version, missingAkali,
          loadingImages: images.filter(image => !image.complete).length,
          placeholders: images.filter(image => image.hidden).length };
      });
      if (states.some(state => state.visible)) paint.firstVisible ??= stamp;
      if (states.some(state => state.visible && !state.complete)) paint.incompleteFrames++;
      if (cards.length > 1 && states.every(state => state.visible && state.complete)) {
        paint.complete = stamp;
        paint.cards = states;
        window.retainedHistoryCards = cards;
        return;
      }
      paint.lastObserved = states;
    }
    requestAnimationFrame(frame);
  }
  requestAnimationFrame(frame);
}

async function measure(exe, fixture, scenario, mode, variant) {
  const server = createServer().listen(0, '127.0.0.1');
  await once(server, 'listening');
  const { port } = server.address();
  server.close();
  await once(server, 'close');
  const env = { ...process.env, CHRONOBREAK_DISABLE_RECORDER_SUPERVISION: '1', LEAGUE_REPLAY_CONFIG: fixture.config,
    LEAGUE_REPLAY_OUTPUT_PATH: fixture.library, LEAGUE_REPLAY_APP_DATA_DIR: fixture.appData,
    WEBVIEW2_USER_DATA_FOLDER: fixture.profile, WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}` };
  if (scenario === 'missing') {
    env.HTTPS_PROXY = 'http://127.0.0.1:1';
    env.NO_PROXY = '127.0.0.1,localhost';
  }
  const processStart = Date.now();
  const launchDeadline = Math.min(runDeadline, processStart + 14_000);
  const app = spawn(path.resolve(exe), [], { windowsHide: true, env });
  let cdp, stderr = '', spawnError, sample;
  app.on('error', error => { spawnError = error; });
  app.stderr.on('data', data => { stderr = (stderr + data).slice(-4096); });
  async function waitFor(label, probe) {
    while (Date.now() < launchDeadline) {
      if (spawnError) throw spawnError;
      assert.equal(app.exitCode, null, `Desktop exited before ${label}: ${stderr.trim()}`);
      const result = await probe();
      if (result) return result;
      await pause(15);
    }
    throw new Error(`Launch deadline reached while waiting for ${label}`);
  }
  try {
    const target = await waitFor('production WebView', async () => {
      const targets = await fetch(`http://127.0.0.1:${port}/json/list`, { signal: AbortSignal.timeout(500) })
        .then(response => response.json()).catch(() => []);
      return targets.find(tab => tab.url.startsWith('http://tauri.localhost'));
    });
    cdp = new WebSocket(target.webSocketDebuggerUrl);
    await once(cdp, 'open', { signal: AbortSignal.timeout(Math.max(1, Math.min(2000, launchDeadline - Date.now()))) });
    let id = 0;
    const pending = new Map();
    cdp.addEventListener('message', ({ data }) => {
      const message = JSON.parse(data);
      pending.get(message.id)?.(message);
    });
    async function command(method, params) {
      const request = ++id;
      const message = await new Promise((resolve, reject) => {
        const timeout = Math.min(5000, launchDeadline - Date.now());
        if (timeout <= 0) return reject(new Error(`Launch deadline reached before ${method}`));
        const timer = setTimeout(() => reject(new Error(`No response for ${method}`)), timeout);
        pending.set(request, value => { clearTimeout(timer); resolve(value); });
        cdp.send(JSON.stringify({ id: request, method, params }));
      }).finally(() => pending.delete(request));
      assert(!message.error && !message.result.exceptionDetails, `CDP ${method} failed`);
      return message.result;
    }
    async function evaluate(fn, ...args) {
      const expression = `(${fn})(${args.map(arg => JSON.stringify(arg)).join(',')})`;
      const result = await command('Runtime.evaluate', { expression, returnByValue: true, awaitPromise: true });
      return result.result.value;
    }
    await command('Page.addScriptToEvaluateOnNewDocument', { source: `(${observePresentation})()` });
    await waitFor('observer attachment', async () => {
      try {
        await evaluate(observePresentation);
        return await evaluate(() => !!window.__TAURI_INTERNALS__ && !!window.historyPaint);
      } catch { return false; }
    });
    const paint = await waitFor('complete presentation', async () => {
      const state = await evaluate(() => ({ paint: window.historyPaint?.complete && window.historyPaint,
        failed: document.querySelector('[aria-label="Match History summary"]')?.textContent.includes('Match data unavailable.') }));
      assert(!state.failed, 'History settled without an admitted page');
      return state.paint;
    }).catch(async error => {
      const diagnostic = await evaluate(() => ({ paint: window.historyPaint, visibility: document.visibilityState,
        focused: document.hasFocus(), summary: document.querySelector('[aria-label="Match History summary"]')?.textContent,
        cardsInDom: document.querySelectorAll('[aria-label="Recorded matches"] article').length })).catch(() => null);
      await writeFile(path.join(fixture.run, `${mode}-diagnostic.json`), JSON.stringify(diagnostic, null, 2));
      throw error;
    });
    assert(!paint.late, 'The observer attached after the first visible card');
    assert(paint.maxFrameGap < 120, `Frame sampling gap: ${paint.maxFrameGap} ms`);
    const placeholders = paint.cards.reduce((sum, card) => sum + card.placeholders, 0);
    if (scenario === 'missing') assert(paint.cards.some(card => card.missingAkali), 'The intended missing-artwork case did not occur');
    sample = { viewportCards: paint.cards.length, images: paint.cards.reduce((sum, card) => sum + card.images, 0),
      placeholders, firstVisibleMs: Math.round(paint.firstVisible - processStart),
      completeMs: Math.round(paint.complete - processStart), incompleteFrames: paint.incompleteFrames,
      maxFrameGapMs: Math.round(paint.maxFrameGap) };
    await waitFor('History page with a next page', () => evaluate(() =>
      [...document.querySelectorAll('[aria-label="Match History summary"] > span')]
        .some(span => /^\d+ matches shown$/.test(span.textContent.trim()))));
    if (scenario === 'rollover') {
      assert(paint.cards.every(card => card.version === patch), 'Rollover arms must display the same requested patch');
      const exact = path.join(fixture.artwork, patch, 'icons/champion/akali.png');
      if (variant === 'candidate') await waitFor('exact patch Akali artwork', () => stat(exact).catch(() => null));
      sample.exactRolloverArtwork = !!await stat(exact).catch(() => null);
    }
    if (mode === 'warm') {
      await evaluate(() => window.retainedHistoryCards[0].click());
      await waitFor('replay playback', () => evaluate(() => document.querySelector('[data-testid="replay-panel"] video')?.readyState >= 2));
      await evaluate(() => document.querySelector('[aria-label="Back to Match History"]').click());
      await waitFor('same complete cards on return', () => evaluate(() => window.retainedHistoryCards.every(button =>
        button.isConnected && button.checkVisibility({ checkOpacity: true, checkVisibilityCSS: true }) &&
        [...button.querySelectorAll('img')].every(image => image.complete))));
      sample.replayRoundTrip = true;
    }
    return sample;
  } catch (error) {
    if (!sample) throw error;
    return { ...sample, error: error.message };
  } finally {
    cdp?.close();
    if (app.exitCode === null && app.signalCode === null && !spawnError) {
      const exited = once(app, 'exit');
      app.kill();
      await Promise.race([exited, pause(1000)]);
    }
    await pause(250);
  }
}

const samples = [];
const report = path.join(evidence, 'report.json');
const arms = [{ variant: 'baseline', exe: baseline }, { variant: 'candidate', exe: candidate }];
for (const scenario of cases) {
  for (let pair = 0; pair < +pairs; pair++) {
    for (const { variant, exe } of pair % 2 ? [...arms].reverse() : arms) {
      const run = path.join(evidence, `${scenario}-${pair}-${variant}`);
      const fixture = await prepareProfile(run, scenario);
      for (const mode of ['cold', 'warm']) {
        assert(Date.now() < runDeadline, `Benchmark deadline reached. Partial results are in ${report}`);
        console.log(`Pair ${pair + 1}/${pairs} · ${scenario} · ${variant} · ${mode}`);
        try {
          samples.push({ scenario, pair, variant, mode, ...await measure(exe, fixture, scenario, mode, variant) });
        } catch (error) {
          samples.push({ scenario, pair, variant, mode, error: error.message });
          if (error.message.includes('user profile unavailable')) {
            await writeFile(report, JSON.stringify({ matches, patch, baseline, candidate, samples }, null, 2));
            throw error;
          }
        }
        console.log(JSON.stringify(samples[samples.length - 1]));
        await writeFile(report, JSON.stringify({ matches, patch, baseline, candidate, samples }, null, 2));
      }
    }
  }
}
assert(!samples.some(sample => sample.error), 'Some production observations failed. See report.json.');
