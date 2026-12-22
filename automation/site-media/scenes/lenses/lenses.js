// The lenses loop: main, then ultra-wide, then tele, then main again, then exposure to Manual and back to Auto, clicked on the real Camera card
const DURATION = 16;
const clamp = (v, a = 0, b = 1) => Math.min(b, Math.max(a, v));
const lerp = (a, b, t) => a + (b - a) * t;
const E = {
  out3: t => 1 - Math.pow(1 - t, 3),
  io3: t => t < 0.5 ? 4 * t * t * t : 1 - Math.pow(-2 * t + 2, 3) / 2,
  io5: t => t * t * t * (t * (6 * t - 15) + 10),
};
const ramp = (t, a, b, e = E.io3) => e(clamp((t - a) / (b - a)));
const $ = id => document.getElementById(id);
const vis = (el, o) => { el.style.opacity = (+o).toFixed(4); el.style.visibility = o <= 0.0005 ? "hidden" : "visible"; };

// the part of the window shown, in window coordinates, and how big it is drawn
const CROP = { x: 430, y: 74, w: 866, h: 487 }, S = 2.08;
const crop = $("crop");
crop.style.width = CROP.w * S + "px"; crop.style.height = CROP.h * S + "px";
crop.style.left = (1920 - CROP.w * S) / 2 + "px"; crop.style.top = (1080 - CROP.h * S) / 2 + "px";
$("world").style.transform = `translate(${-CROP.x * S}px, ${-CROP.y * S}px) scale(${S})`;

// each lens has its own photo, taken from the same spot
const feeds = {};
for (const [k, photo] of [["ultra", "wide"], ["main", "main"], ["tele", "tele"]]) $("feedbox").appendChild(feeds[k] = makePhoto(photo));

// [click time, lens it switches to, button centre]
const BTN = { ultra: [980, 156], main: [1097, 156], tele: [1214, 156], manual: [1182, 206], auto: [1008, 206] };
const SWITCHES = [[2.5, "ultra"], [6.2, "tele"], [9.8, "main"]];
// exposure goes to Manual and back to Auto
const MANUAL_ON = 11.3, MANUAL_OFF = 14.0;
const CLICKS = [...SWITCHES.map(s => s[0]), MANUAL_ON, MANUAL_OFF];
const REST = [1104, 216];
const PATH = [
  [1.55, 2.4, REST, BTN.ultra, 26],
  [5.15, 6.1, BTN.ultra, BTN.tele, -30],
  [8.9, 9.7, BTN.tele, BTN.main, 18],
  [10.3, 11.25, BTN.main, BTN.manual, 14],
  [12.7, 13.9, BTN.manual, BTN.auto, -16],
  [14.5, 15.5, BTN.auto, REST, -14],
];
function cursorAt(t) {
  let p = REST;
  for (const [t0, t1, a, b, bend] of PATH) {
    if (t < t0) break;
    const k = E.io5(clamp((t - t0) / (t1 - t0)));
    const nx = -(b[1] - a[1]), ny = b[0] - a[0], l = Math.hypot(nx, ny) || 1, off = Math.sin(Math.PI * k) * bend;
    p = [lerp(a[0], b[0], k) + nx / l * off, lerp(a[1], b[1], k) + ny / l * off];
  }
  return p;
}

// stars, as on the site
const stars = (() => {
  let s = 5; const r = () => (s = (s * 16807) % 2147483647) / 2147483647;
  return Array.from({ length: 170 }, () => ({ x: r() * 1920, y: r() * 1080, z: r(), a: 0.1 + r() * 0.35, k: 1 + Math.floor(r() * 3), p: r() * 6.283 }));
})();
const sctx = $("stars").getContext("2d");
function drawStars(t) {
  sctx.clearRect(0, 0, 1920, 1080);
  sctx.fillStyle = "#dfe2ff";
  for (const st of stars) {
    sctx.globalAlpha = st.a * (0.65 + 0.35 * Math.sin(2 * Math.PI * st.k * t / DURATION + st.p));
    sctx.beginPath(); sctx.arc(st.x, st.y, 0.6 + st.z * 0.9, 0, 6.283); sctx.fill();
  }
  sctx.globalAlpha = 1;
}

function seek(t) {
  t = ((t % DURATION) + DURATION) % DURATION;
  drawStars(t);
  // which lens is on, and how far into the switch to the next one
  let from = "main", to = "main", k = 1, at = -9;
  for (const [c, lens] of SWITCHES) if (t >= c) { from = to; to = lens; at = c; }
  k = clamp((t - at - 0.06) / 0.34);
  // the card's highlight moves straight away, as the app does
  const btn = clamp((t - at) / 0.12);
  for (const [id, lens] of [["lultra", "ultra"], ["ltele", "tele"]]) {
    const on = lens === to ? btn : lens === from && btn < 1 ? 1 - btn : 0;
    vis($(id), on);
    vis($("m" + id.slice(1)), on);
  }
  // exposure Manual: the card's second set of pictures fades in over the first at the click
  vis($("manual"), t >= MANUAL_OFF ? 1 - clamp((t - MANUAL_OFF) / 0.12) : t >= MANUAL_ON ? clamp((t - MANUAL_ON) / 0.12) : 0);
  // the picture: the old lens pushes on a little and fades, the new one settles in from a touch larger
  const fade = E.io3(k);
  for (const lens of Object.keys(feeds)) {
    const f = feeds[lens];
    let o = 0, push = 1;
    if (lens === to) { o = from === to ? 1 : fade; push = lerp(0.96, 1, E.out3(k)); }
    else if (lens === from) { o = 1; push = lerp(1, 0.965, E.io3(k)); }
    f.style.zIndex = lens === to ? 2 : 1;
    // a lens hop is a cut softened by a moment of defocus, never a zoom between the two
    const soft = from === to ? 0 : Math.sin(Math.PI * k) * 0.0055;
    f.show({ t, loop: DURATION, view: [(1 - push) / 2, (1 - push) / 2, push], blur: soft });
    vis(f, o);
  }

  const [px, py] = cursorAt(t);
  const press = Math.max(...CLICKS.map(c => Math.max(0, 1 - Math.abs(t - c) / 0.09)));
  $("cursor").style.transform = `translate(${(px - 2).toFixed(2)}px, ${(py - 2).toFixed(2)}px) scale(${(1 - 0.12 * press).toFixed(3)})`;
  const c0 = CLICKS.find(c => t > c && t < c + 0.45), cl = $("click");
  if (c0 !== undefined) {
    const ck = (t - c0) / 0.45, [qx, qy] = cursorAt(c0);
    cl.style.left = qx + "px"; cl.style.top = qy + "px";
    cl.style.transform = `scale(${(0.5 + 0.9 * E.out3(ck)).toFixed(3)})`;
    vis(cl, 0.9 * (1 - ck));
  } else vis(cl, 0);
}

window.DURATION = DURATION;
window.seek = seek;
window.READY = (async () => {
  await document.fonts.ready;
  await Promise.all([...document.images].map(i => i.decode().catch(() => {})));
  seek(0);
  return true;
})();
