// An app's own page (/<slug>/): the app's build (app.js beside the page) on #app, full window, or
// with ?embed in place of its still on the home page. The page's head marks it `live` where the
// browser has WebGPU; the app draws over its still once its first frame is up, and full window it
// takes the keyboard then. Without WebGPU, or if the app fails, the plain page (or the still) stays.

const version = new URL(import.meta.url).searchParams.get('v') ?? '';
const root = document.documentElement;
const canvas = document.getElementById('app');

// In place of its still, the home page shows the app once it has drawn (`ready`) and drops it
// if it can't run (`failed`).
const tell = (what) => { if (root.classList.contains('embed') && parent !== window) parent.postMessage(`rune-recipes:${what}`, location.origin); };

function plain(error) {
  if (error) console.error('rune.recipes:', error);
  root.classList.remove('live', 'ready');
  canvas?.remove();
  tell('failed');
}

// A panic ends the app's instance and leaves its last frame on screen: back to the plain page.
function failed(error) {
  const stack = String(error?.stack ?? '');
  if (error instanceof WebAssembly.RuntimeError || (error instanceof RangeError && stack.includes('wasm'))) plain(error);
}

// In place of its still (?embed) the app is part of the home page. It never takes focus by itself,
// and the page keeps the wheel, as over a picture, until the visitor engages the app by pressing
// in it. Then the app has the wheel while it uses it: when a wheel moves nothing (the app draws no
// frame after it), the wheel that way scrolls the page until it turns back or the visitor presses
// in the app again. Leaving the box, Escape, or focus going elsewhere lets go. Rune takes every wheel over its canvas and doesn't say which it used,
// hence counting the frames it draws (each takes the canvas's next texture).
const embed = root.classList.contains('embed');
if (embed) {
  let engaged = false;
  let passing = false;
  let toward = 0;
  let drawnAt = -Infinity;
  const gpu = globalThis.GPUCanvasContext?.prototype;
  const next = gpu?.getCurrentTexture;
  if (next) gpu.getCurrentTexture = function () { drawnAt = performance.now(); return next.call(this); };
  const letGo = () => { engaged = false; };
  addEventListener('pointerdown', () => { engaged = true; passing = false; }, { capture: true });
  addEventListener('keydown', (e) => { if (e.key === 'Escape') letGo(); }, { capture: true });
  addEventListener('blur', letGo);
  root.addEventListener('mouseleave', letGo);
  addEventListener('wheel', (e) => {
    // A pinch (Ctrl and the wheel) stays with Rune, which hands it to the browser when unused.
    if (e.ctrlKey) return;
    const way = Math.sign(e.deltaY || e.deltaX);
    if (way !== toward) passing = false;
    toward = way;
    if (!engaged || passing) return e.stopImmediatePropagation();
    // A busy machine can take a while to draw: only 150 ms without a frame counts as nothing moved.
    const at = e.timeStamp;
    if (next) setTimeout(() => { if (drawnAt < at) passing = true; }, 150);
  }, { capture: true });
}

// Scrolled out of view on the home page (it says so), the app is told the page is hidden, as a
// background tab is: Rune then draws nothing until it's back, so one that animates by itself costs
// nothing off screen.
if (embed) {
  let away = false;
  const hidden = Object.getOwnPropertyDescriptor(Document.prototype, 'hidden');
  const state = Object.getOwnPropertyDescriptor(Document.prototype, 'visibilityState');
  Object.defineProperty(document, 'hidden', { configurable: true, get() { return away || hidden.get.call(this); } });
  Object.defineProperty(document, 'visibilityState', { configurable: true, get() { return away ? 'hidden' : state.get.call(this); } });
  addEventListener('message', (e) => {
    if (e.origin !== location.origin || e.source !== parent) return;
    const now = e.data === 'rune-recipes:away' ? true : e.data === 'rune-recipes:back' ? false : away;
    if (now === away) return;
    away = now;
    document.dispatchEvent(new Event('visibilitychange'));
  });
}

if (root.classList.contains('live') && canvas) {
  addEventListener('error', (e) => failed(e.error));
  addEventListener('unhandledrejection', (e) => failed(e.reason));
  canvas.addEventListener('runepresent', () => {
    root.classList.add('ready');
    if (embed) tell('ready');
    else canvas.focus({ preventScroll: true });
  }, { once: true });
  canvas.addEventListener('runegpufallback', (e) => plain(e.detail?.reason ?? 'no GPU for the app'), { once: true });
  const here = (file) => new URL(`${file}?v=${version}`, document.baseURI).href;
  import(here('app.js')).then((app) => app.default({ module_or_path: here('app_bg.wasm') })).catch(plain);
}