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

// Live apps (src/bridge.rs): the Rune page asks for one in place of its still. It runs in an iframe of
// its own page (?embed) laid over the still's box (the image in the app's article, `key`), which the
// mirror keeps at the still's place, so
// the app's wasm, GPU device and keys stay apart from this page's, and closing it frees them all.
let live = null;
globalThis.runeRecipes = {
  open(path, key, title) {
    this.close();
    const frame = document.createElement('iframe');
    frame.className = 'live-app';
    frame.title = title;
    frame.src = `${path}?embed`;
    let queued = 0;
    const place = () => {
      queued = 0;
      const box = document.getElementById(key)?.querySelector('[role=img], img')?.getBoundingClientRect();
      if (!box) return;
      const at = { left: `${box.left + scrollX}px`, top: `${box.top + scrollY}px`, width: `${box.width}px`, height: `${box.height}px` };
      for (const [k, v] of Object.entries(at)) if (frame.style[k] !== v) frame.style[k] = v;
    };
    const moved = (records) => {
      if (records?.every?.((r) => r.target === frame)) return;
      if (!queued) queued = requestAnimationFrame(place);
    };
    const mirror = new MutationObserver(moved);
    mirror.observe(document.body, { subtree: true, childList: true, attributes: true, attributeFilter: ['style'] });
    const resized = new ResizeObserver(() => moved());
    resized.observe(document.documentElement);
    addEventListener('resize', moved);
    frame.addEventListener('load', () => frame.focus(), { once: true });
    place();
    document.body.append(frame);
    live = {
      stop() {
        mirror.disconnect();
        resized.disconnect();
        removeEventListener('resize', moved);
        cancelAnimationFrame(queued);
        frame.remove();
      },
    };
  },
  close() {
    live?.stop();
    live = null;
  },
};

if ('gpu' in navigator && !plainOnly()) afterFirstPaint(start);