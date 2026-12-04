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

// The covers load and decode, off screen ones too; the Rune page starts once those in view are
// ready to draw (at most 3 s), so its first frame has them.
function start() {
  const ready = COVERS.map((c) => {
    document.body.append(c.wrap);
    const r = c.box();
    const decoded = c.img.decode?.().catch(() => {}) ?? Promise.resolve();
    return r && r.bottom > 0 && r.top < innerHeight ? decoded : null;
  }).filter(Boolean);
  Promise.race([Promise.all(ready), new Promise((done) => setTimeout(done, 3000))]).then(launch);
}

function launch() {
  document.addEventListener('runepresent', follow, { once: true });
  addEventListener('error', (e) => failed(e.error));
  addEventListener('unhandledrejection', (e) => failed(e.reason));
  import(`./app.js?v=${version}`)
    .then((app) => app.default({ module_or_path: `app_bg.wasm?v=${version}` }).then(() => followFocus(app)))
    .catch((error) => { failed(error); console.error(error); });
}

// The browser moves keyboard focus through the Rune page's mirror, which the app doesn't see: tell
// it which app's entry (an article, its id the app's slug) holds focus, so its icon plays as it
// does under the pointer.
function followFocus(app) {
  if (typeof app.focusEntry !== 'function') return;
  let last = '';
  const update = () => {
    let slug = '';
    const focused = document.activeElement;
    if (focused?.matches?.(':focus-visible')) slug = focused.closest('article[id],[role=article][id]')?.id ?? '';
    if (slug !== last) app.focusEntry((last = slug));
  };
  document.addEventListener('focusin', update);
  document.addEventListener('focusout', () => setTimeout(update, 0));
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

// Live apps (README, "Giving an app a live instance"). On a wide page each live app runs by itself
// in place of its still: its own page (?embed) in an iframe laid over the still's box in the Rune
// page's mirror (the image in the app's article, which the mirror keeps where the still is), so the
// app's wasm, GPU device and keys stay apart from this page's and removing the iframe frees them
// all. An app starts once its box is within NEAR viewport heights of the viewport and is released
// beyond FAR, and at most MAX run at once, the nearest first. The still is under each until its app
// draws, and stays where none runs: a page narrower than 768 (the still opens the app's page) and a
// browser asking for less data (pressing the still runs it, runeRecipes.open).
const NEAR = 0.75;
const FAR = 2;
const MAX = 3;
const WIDE = 768;
// The page's HTML copy, before and after the Rune page swaps it out.
const COPY = '[data-rune-static],[data-rune-static-hidden]';
// The live apps, from the page's HTML copy (the Rune page hides it, with the same ids).
const LIVE = [...document.querySelectorAll('[data-rune-static] article.app[id]')].flatMap((article) => {
  const shot = article.querySelector('a.shot');
  const name = article.querySelector('h2')?.textContent ?? article.id;
  return shot ? [{ slug: article.id, path: shot.getAttribute('href'), title: `${name} running in the page` }] : [];
});
const thrifty = () => navigator.connection?.saveData === true || matchMedia('(prefers-reduced-data: reduce)').matches;
const running = new Map();
const broken = new Set();

// The page's pictures as its HTML copy shows them (each app's still or screenshot, and his picture),
// laid over the Rune page's boxes from its first frame on. The browser has them already, while the
// Rune page draws a placeholder until its own copies decode: so no box ever flashes one. They load
// and decode with the app, off screen ones included, and a live app's iframe covers its still once
// the app has drawn.
// Each goes over its box in the mirror, or, before the mirror has one, over the HTML copy's own
// while that is still laid out as the page (the Rune page drops its styles when it swaps it out);
// with neither, it stays where it was.
const shown = (el) => { const r = el?.getBoundingClientRect(); return r?.width ? r : null; };
const copied = (el) => (document.querySelector('style[data-rune-static]') ? shown(el) : null);
const COVERS = [...document.querySelectorAll('[data-rune-static] article.app[id]')].flatMap((article) => {
  const media = article.querySelector('.media picture, .media > img');
  const img = media?.tagName === 'IMG' ? media : media?.querySelector('img');
  return media ? [cover(media, 'rune-still', () => shown(still(article.id)) ?? copied(img))] : [];
});
const me = document.querySelector('[data-rune-static] .me');
if (me) COVERS.push(cover(me, 'rune-me', () => portrait() ?? copied(me)));

function cover(media, className, box) {
  const wrap = document.createElement('div');
  wrap.className = className;
  wrap.hidden = true;
  const copy = media.cloneNode(true);
  const img = copy.tagName === 'IMG' ? copy : copy.querySelector('img');
  img.removeAttribute('loading');
  img.alt = '';
  wrap.append(copy);
  return { wrap, img, box };
}

// His picture in the Rune page: the mirror has no box for it (it's decorative), so beside the
// site's name, as the page lays it out (src/view.rs: 28 points, then a gap of 10).
function portrait() {
  const name = [...document.querySelectorAll('h1')].find((h) => !h.closest(COPY));
  const r = name?.getBoundingClientRect();
  return r && { left: r.left - 38, top: r.top + (r.height - 28) / 2, width: 28, height: 28 };
}

function placeCovers() {
  for (const c of COVERS) {
    const r = c.box();
    if (!r) continue;
    const at = { left: `${r.left + scrollX}px`, top: `${r.top + scrollY}px`, width: `${r.width}px`, height: `${r.height}px` };
    for (const [k, v] of Object.entries(at)) if (c.wrap.style[k] !== v) c.wrap.style[k] = v;
    c.wrap.hidden = false;
  }
}

function still(slug) {
  for (const article of document.querySelectorAll(`[id="${slug}"]`)) {
    if (article.closest(COPY)) continue;
    const box = article.querySelector('[role=img]');
    if (box) return box;
  }
  return null;
}

// The app starts unseen (the iframe is transparent and its page shows the still) and the iframe
// shows once the app has drawn its first frame, which is its still: live.js says so.
function run(app) {
  const frame = document.createElement('iframe');
  frame.className = 'live-app';
  frame.title = app.title;
  frame.src = `${app.path}?embed`;
  frame.addEventListener('load', () => { delete frame.dataset.away; schedule(); });
  running.set(app.slug, frame);
  place(app.slug);
  document.body.append(frame);
}

function release(slug) {
  running.get(slug)?.remove();
  running.delete(slug);
}

function place(slug) {
  const frame = running.get(slug);
  const box = frame && still(slug)?.getBoundingClientRect();
  if (!box) return;
  const at = { left: `${box.left + scrollX}px`, top: `${box.top + scrollY}px`, width: `${box.width}px`, height: `${box.height}px` };
  for (const [k, v] of Object.entries(at)) if (frame.style[k] !== v) frame.style[k] = v;
}

// How far off the viewport a box is, in viewport heights (0: in it).
function away(box) {
  const h = innerHeight;
  return box.bottom < 0 ? -box.bottom / h : box.top > h ? (box.top - h) / h : 0;
}

addEventListener('message', (event) => {
  if (event.origin !== location.origin) return;
  for (const [slug, frame] of running) {
    if (frame.contentWindow !== event.source) continue;
    if (event.data === 'rune-recipes:ready') frame.classList.add('ready');
    // It can't run here: its still stays, and it isn't tried again on this visit.
    if (event.data === 'rune-recipes:failed') { broken.add(slug); release(slug); }
  }
});

function update() {
  placeCovers();
  const wide = innerWidth >= WIDE;
  const boxes = LIVE.map((app) => ({ app, d: away(still(app.slug)?.getBoundingClientRect() ?? { top: Infinity, bottom: Infinity }) }));
  for (const { app, d } of boxes) if (running.has(app.slug) && (!wide || d > FAR)) release(app.slug);
  for (const slug of running.keys()) place(slug);
  // Wholly out of view, an app is told so (live.js) and draws nothing until it's back.
  for (const { app, d } of boxes) {
    const frame = running.get(app.slug);
    const away = String(d > 0);
    if (frame?.contentWindow && frame.dataset.away !== away) {
      frame.dataset.away = away;
      frame.contentWindow.postMessage(d > 0 ? 'rune-recipes:away' : 'rune-recipes:back', location.origin);
    }
  }
  if (!wide || thrifty()) return;
  for (const { app, d } of boxes.filter((b) => b.d <= NEAR).sort((a, b) => a.d - b.d)) {
    if (running.has(app.slug) || broken.has(app.slug)) continue;
    if (running.size >= MAX) {
      // Room for it by releasing the farthest one running, if that one is farther off.
      const far = boxes.filter((b) => running.has(b.app.slug)).sort((a, b) => b.d - a.d)[0];
      if (!far || far.d <= d) break;
      release(far.app.slug);
    }
    run(app);
  }
}

let queued = 0;
const schedule = () => { if (!queued) queued = requestAnimationFrame(() => { queued = 0; update(); }); };

// From the Rune page's first frame: the covers go over its boxes in the same frame, and the boxes
// move as it lays out (a resize, a picture arriving).
function follow() {
  update();
  addEventListener('scroll', schedule, { passive: true });
  addEventListener('resize', schedule);
  new ResizeObserver(schedule).observe(document.documentElement);
  const ours = (node) => node.classList?.contains('live-app') || node.classList?.contains('rune-still') || node.classList?.contains('rune-me');
  new MutationObserver((records) => { if (!records.every((r) => ours(r.target))) schedule(); })
    .observe(document.body, { subtree: true, childList: true, attributes: true, attributeFilter: ['style'] });
}

globalThis.runeRecipes = {
  // The Rune page: the visitor pressed this app's still.
  open(path, key, title) {
    if (!running.has(key)) run(LIVE.find((app) => app.slug === key) ?? { slug: key, path, title });
  },
};

// After the HTML page's entrance (web/index.html), so the Rune page never takes over mid-way.
function settled(then) {
  const entering = document.getAnimations().filter((a) => a.animationName === 'enter');
  Promise.all(entering.map((a) => a.finished)).then(then, then);
}

if ('gpu' in navigator && !plainOnly()) afterFirstPaint(() => settled(start));