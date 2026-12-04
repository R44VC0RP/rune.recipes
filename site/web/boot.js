// The page is already here as plain HTML. Where the browser has WebGPU, this starts the Rune app,
// which draws the same page from the same catalog and hides the HTML copy once its first frame is
// up. Without WebGPU, or if the app fails to start, the HTML page stays.

const version = new URL(import.meta.url).searchParams.get('v') ?? '';
const PLAIN = 'rune.recipes.plain';

function plainOnly() {
  try { return sessionStorage.getItem(PLAIN) === '1'; } catch { return true; }
}

// A panic ends the module's instance and leaves its last frame on screen: the page loads again,
// as plain HTML for the rest of the visit.
function failed(error) {
  const stack = String(error?.stack ?? '');
  const trap = error instanceof WebAssembly.RuntimeError || (error instanceof RangeError && stack.includes('wasm'));
  if (!trap || plainOnly()) return;
  console.error('rune.recipes: the Rune page stopped', error);
  try { sessionStorage.setItem(PLAIN, '1'); } catch { return; }
  location.reload();
}

function start() {
  addEventListener('error', (e) => failed(e.error));
  addEventListener('unhandledrejection', (e) => failed(e.reason));
  import(`./app.js?v=${version}`)
    .then((app) => app.default({ module_or_path: `app_bg.wasm?v=${version}` }))
    .catch((error) => { failed(error); console.error(error); });
}

// Once the HTML has painted its largest text, so the app's download never competes with it.
function afterFirstPaint(then) {
  const type = PerformanceObserver.supportedEntryTypes?.includes('largest-contentful-paint') ? 'largest-contentful-paint' : 'paint';
  let done = false;
  const go = () => {
    if (done) return;
    done = true;
    observer.disconnect();
    setTimeout(then, 0);
  };
  const observer = new PerformanceObserver(go);
  observer.observe({ type, buffered: true });
  // A background tab paints nothing until it's shown.
  setTimeout(go, 3000);
}

if ('gpu' in navigator && !plainOnly()) afterFirstPaint(start);