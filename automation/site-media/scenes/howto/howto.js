// A how-to clip from the timeline howto.py wrote: ?plan=FOLDER has plan.js and the app's pictures. seek(t) draws the moment t.
const FOLDER = new URLSearchParams(location.search).get("plan");
const $ = id => document.getElementById(id);
const clamp = (v, a = 0, b = 1) => Math.min(b, Math.max(a, v));
const io5 = t => t * t * t * (t * (6 * t - 15) + 10), out3 = t => 1 - Math.pow(1 - t, 3);
const ramp = (t, a, b, e = io5) => e(clamp((t - a) / (b - a)));
const vis = (el, o) => { el.style.opacity = (+o).toFixed(4); el.style.visibility = o <= 0.0005 ? "hidden" : "visible"; };
const file = name => `file://${FOLDER}/${name}`;
let P, screens = {};
const MELT = 0.55;  // the end turns into the beginning over this long

async function show(img, src) {
  if (img.dataset.src === src) return;
  img.dataset.src = src;
  img.src = file(src);
  await img.decode();
}

function layout() {
  const [w, h] = P.shape === "vertical" ? [1080, 1920] : [1920, 1080], [x, y, sw, sh] = P.stage;
  document.documentElement.lang = P.lang;
  document.body.className = `${P.shape} ${P.look === "light" ? "light" : "dark"}`;
  Object.assign($("clip").style, { width: `${w}px`, height: `${h}px` });
  Object.assign($("stage").style, { left: `${x}px`, top: `${y}px`, width: `${sw}px`, height: `${sh}px` });
  $("foot").style.height = `${h - y - sh}px`;
  $("fade").style.top = `${y + sh - $("fade").offsetHeight + 1}px`;
  Object.assign($("main").style, { width: `${P.size[0]}px`, height: `${P.size[1]}px` });
  for (const c of P.captions) {
    const el = document.createElement("div");
    el.className = "cap";
    // names of controls come between two invisible marks
    for (const part of c.text.split(/(\u2068[^\u2069]*\u2069)/)) {
      const named = part.startsWith("\u2068"), piece = document.createElement(named ? "b" : "span");
      piece.textContent = named ? part.slice(1, -1) : part;
      el.append(piece);
    }
    $("caps").append(el);
    el.style.top = `${y + sh + (h - y - sh) * (P.shape === "vertical" ? 0.36 : 0.42) - el.offsetHeight / 2}px`;
    c.el = el;
  }
}

async function phone(t) {
  const el = $("phone"), steps = (P.phone || []).filter(s => s.at <= t + 1e-6);
  if (!steps.length) { vis(el, 0); return; }
  let pose = null, screen = null, touch = null;
  for (const s of steps) {
    if (s.do === "pose") { const from = pose ? pose(s.at) : s.from; pose = ((from, s) => u => from.map((v, i) => v + (s.to[i] - v) * ramp(u, s.at, s.at + s.takes)))(from, s); }
    else if (s.do === "screen") screen = { was: screen, now: s };
    else if (s.do === "touch") touch = s;
  }
  const [x, y, turn, size] = pose(t);
  // a hand holding it is never quite still
  const sway = [Math.sin(t * 2.1) * 2.4 + Math.sin(t * 1.3 + 1) * 1.6, Math.cos(t * 1.7) * 2.2, Math.sin(t * 1.5 + 0.5) * 0.25];
  vis(el, 1);
  el.style.transform = `translate(${(x - 203.5 + sway[0]).toFixed(2)}px, ${(y - 429 + sway[1]).toFixed(2)}px) rotate(${(turn + sway[2]).toFixed(3)}deg) scale(${size.toFixed(4)})`;
  const now = screen && screen.now.more, was = screen && screen.was && screen.was.now.more;
  const k = screen ? ramp(t, screen.now.at, screen.now.at + 0.22, out3) : 1;
  for (const [name, img] of Object.entries(screens)) vis(img, name === now ? (was ? k : 1) : name === was ? 1 : 0);
  if (screens[now]) $("screens").append(screens[now]);
  const tk = touch ? clamp((t - touch.at) / 0.42) : 1;
  if (touch) Object.assign($("touch").style, { left: `${touch.to[0] * 369}px`, top: `${touch.to[1] * 820}px`, transform: `scale(${(0.6 + 0.4 * out3(tk)).toFixed(3)})` });
  vis($("touch"), tk > 0 && tk < 1 ? Math.sin(Math.PI * tk) ** 0.7 : 0);
}

// The shadow the app has under its dialogs, which its offscreen renderer leaves out. It comes and goes with the dialog.
function shade(i, box) {
  if (!box) { vis($("shade"), 0); return; }
  const near = 9;
  let k = 1;
  for (let d = 1; d <= near; d++) if (!(P.frames[i - d] || {}).dialog || !(P.frames[i + d] || {}).dialog) { k = d / (near + 1); break; }
  const [x, y, w, h] = box, m = 80;
  Object.assign($("shade").style, { left: `${x}px`, top: `${y}px`, width: `${w}px`, height: `${h}px`,
    clipPath: `path(evenodd, "M${-m} ${-m}H${w + m}V${h + m}H${-m}Z M6 0H${w - 6}Q${w} 0 ${w} 6V${h - 6}Q${w} ${h} ${w - 6} ${h}H6Q0 ${h} 0 ${h - 6}V6Q0 0 6 0Z")` });
  vis($("shade"), k);
}

async function seek(t) {
  const f = P.frames[clamp(Math.round(t * P.fps), 0, P.frames.length - 1)], [cx, cy, zoom] = f.view, [, , sw, sh] = P.stage;
  await show($("a"), `app/${f.app}`);
  const melt = ramp(t, P.duration - MELT, P.duration - 1 / P.fps);
  if (melt > 0) await show($("z"), `app/${P.frames[0].app}`);
  vis($("z"), melt);
  shade(Math.round(t * P.fps), f.dialog);
  vis($("over"), f.over ? 1 : 0);
  if (f.over) {
    const [src, w, h] = f.over;
    Object.assign($("over").style, { width: `${w}px`, height: `${h}px`, left: `${(P.size[0] - w) / 2}px`, top: `${(P.size[1] - h) / 2}px` });
    await show($("o"), `app/${src}`);
  }
  $("world").style.transform = `translate(${(sw / 2 - cx * zoom).toFixed(3)}px, ${(sh / 2 - cy * zoom).toFixed(3)}px) scale(${zoom.toFixed(5)})`;

  // the pointer keeps nearly the same size on the picture however close the view is
  const own = P.shape === "vertical" ? 1.6 : 1.55, size = own / Math.pow(zoom, 0.8), pressed = Math.max(0, ...P.clicks.map(c => 1 - Math.abs(t - c - 0.05) / 0.11));
  $("cursor").style.transform = `translate(${(f.at[0] - 2).toFixed(2)}px, ${(f.at[1] - 2).toFixed(2)}px) scale(${(size * (1 - 0.13 * pressed)).toFixed(4)})`;
  const last = P.clicks.filter(c => c <= t).pop(), k = last === undefined ? 1 : clamp((t - last) / 0.5);
  if (k < 1) {
    const at = P.frames[Math.round(last * P.fps)].at;
    Object.assign($("click").style, { left: `${at[0]}px`, top: `${at[1]}px`, transform: `scale(${(size * (0.45 + 0.95 * out3(k))).toFixed(4)})` });
  }
  vis($("click"), k < 1 ? 0.95 * (1 - k) : 0);

  for (const c of P.captions) {
    // one is gone before the next comes, so two are never on top of each other
    const come = ramp(t, c.from, c.from + 0.34, out3), go = ramp(t, c.to - 0.16, c.to);
    vis(c.el, come * (1 - go));
    c.el.style.transform = `translateY(${(10 * (1 - come)).toFixed(2)}px)`;
  }
  await phone(t);
}

window.seek = seek;
window.READY = (async () => {
  await new Promise((done, fail) => { const s = document.createElement("script"); s.src = file("plan.js"); s.onload = done; s.onerror = fail; document.head.append(s); });
  P = window.PLAN;
  window.DURATION = P.duration;
  await document.fonts.load('500 50px "Instrument Sans"'); await document.fonts.load('600 50px "Instrument Sans"');
  layout();
  for (const name of new Set((P.phone || []).filter(s => s.do === "screen").map(s => s.more))) {
    const img = new Image();
    img.src = `file://${P.phonePictures[name]}`;
    await img.decode();
    $("screens").append(img);
    screens[name] = img;
  }
  await seek(0);
  return true;
})();
