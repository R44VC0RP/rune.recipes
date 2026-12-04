// An app's own page (/<slug>/): the app's build (app.js beside the page) on #app, full window, or
// with ?embed in place of its still on the home page. The page's head marks it `live` where the
// browser has WebGPU; the app draws over its still and takes the keyboard once its first frame is
// up. Without WebGPU, or if the app fails, the plain page (or the still) stays.

const version = new URL(import.meta.url).searchParams.get('v') ?? '';
const root = document.documentElement;
const canvas = document.getElementById('app');

function plain(error) {
  if (error) console.error('rune.recipes:', error);
  root.classList.remove('live', 'ready');
  canvas?.remove();
}

// A panic ends the app's instance and leaves its last frame on screen: back to the plain page.
function failed(error) {
  const stack = String(error?.stack ?? '');
  if (error instanceof WebAssembly.RuntimeError || (error instanceof RangeError && stack.includes('wasm'))) plain(error);
}

if (root.classList.contains('live') && canvas) {
  addEventListener('error', (e) => failed(e.error));
  addEventListener('unhandledrejection', (e) => failed(e.reason));
  canvas.addEventListener('runepresent', () => {
    root.classList.add('ready');
    canvas.focus({ preventScroll: true });
  }, { once: true });
  canvas.addEventListener('runegpufallback', (e) => plain(e.detail?.reason ?? 'no GPU for the app'), { once: true });
  const here = (file) => new URL(`${file}?v=${version}`, document.baseURI).href;
  import(here('app.js')).then((app) => app.default({ module_or_path: here('app_bg.wasm') })).catch(plain);
}