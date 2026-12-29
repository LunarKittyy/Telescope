// Shared by every page. All of it adds to pages that already read fine without it.
(() => {
  const $ = (s, r = document) => r.querySelector(s);
  const $$ = (s, r = document) => [...r.querySelectorAll(s)];
  const still = matchMedia("(prefers-reduced-motion: reduce)").matches;
  const remember = { get: k => { try { return localStorage.getItem(k); } catch { return null; } }, set: (k, v) => { try { localStorage.setItem(k, v); } catch {} } };
  const tocLinks = $$(".toc a"), targets = tocLinks.map(a => document.getElementById(a.hash.slice(1)));
  const onScroll = () => {
    document.body.classList.toggle("scrolled", scrollY > 20);
    let now = 0;
    targets.forEach((t, i) => { if (t && t.getBoundingClientRect().top < 160) now = i; });
    tocLinks.forEach((a, i) => a.classList.toggle("now", i === now));
  };
  addEventListener("scroll", onScroll, { passive: true });
  addEventListener("resize", onScroll);

  // The menu on a small screen closes on Escape and on a click next to it
  const menu = $("header .menu");
  addEventListener("keydown", e => { if (e.key === "Escape" && menu?.open) { menu.open = false; $("summary", menu).focus(); } });
  addEventListener("click", e => { if (menu?.open && !menu.contains(e.target)) menu.open = false; });

  // Side list and contents: always open on a wide screen, folded on a small one
  const wide = matchMedia("(min-width: 1101px)");
  const fold = () => $$(".side > details, .toc > details").forEach(d => d.open = wide.matches);
  wide.addEventListener("change", fold);
  fold();
  // The list can be longer than the screen: bring the page you're on into view
  const current = $(".side a[aria-current]"), list = current?.closest("details");
  if (wide.matches && list && current.offsetTop + current.offsetHeight > list.clientHeight) list.scrollTop = current.offsetTop - list.clientHeight / 2;

  // Code blocks get a copy button. Lines break between the words of a command or after the slashes of a long address
  $$(".body pre > code").forEach(code => {
    const text = code.textContent.trimEnd(), box = Object.assign(document.createElement("div"), { className: "cmd" });
    const part = w => w.trim() && w.length < 30 ? Object.assign(document.createElement("span"), { className: "nw", textContent: w }) : w;
    code.replaceChildren(...text.split(/(\s+)/).flatMap(w => w.length < 30 ? part(w) : w.replace(/(\w\/)(?=\w)/g, "$1\0").split("\0").flatMap(p => [part(p), document.createElement("wbr")])));
    code.parentNode.replaceWith(box);
    box.append(code, Object.assign(document.createElement("button"), { type: "button", className: "copy-btn", textContent: "Copy" }));
  });

  // On a phone each table row becomes a block. With three columns or more, each value gets its column's name in front
  $$(".body table").forEach(t => {
    const heads = $$("thead th", t).map(h => h.textContent);
    t.style.setProperty("--label", Math.min(14, Math.max(...heads.slice(1).map(h => h.length)) + 2) + "ch");
    $$("tbody tr", t).forEach(tr => [...tr.cells].forEach((td, i) => {
      if (!i) { td.setAttribute("role", "rowheader"); return; }
      if (heads.length < 3) return;
      const value = document.createElement("span"); // holds text and links together next to the label
      value.append(...td.childNodes);
      td.append(value);
      td.dataset.label = heads[i];
    }));
  });

  // Copying a command or the Discord name
  const toast = Object.assign(document.createElement("div"), { className: "toast", hidden: true });
  toast.setAttribute("role", "status");
  document.body.append(toast);
  let timer;
  const say = text => { toast.textContent = text; toast.hidden = false; clearTimeout(timer); timer = setTimeout(() => toast.hidden = true, 3200); };
  document.addEventListener("click", async e => {
    const command = e.target.closest(".copy-btn"), name = e.target.closest(".copy-name");
    if (!command && !name) return;
    try {
      await navigator.clipboard.writeText(name ? name.dataset.copy : command.previousElementSibling.textContent);
    } catch {
      say(name ? `Couldn't copy. The username is ${name.dataset.copy}.` : "Couldn't copy. Select the command and copy it by hand.");
      return;
    }
    if (name) { say(`Copied ${name.dataset.copy}`); return; }
    command.textContent = "Copied"; command.classList.add("done");
    setTimeout(() => { command.textContent = "Copy"; command.classList.remove("done"); }, 1600);
  });

  // Downloads: the visitor's platform is the big button, and clicking one shows what comes next
  const ua = navigator.userAgent;
  const os = /Android/i.test(ua) ? "android" : /Windows/i.test(ua) ? "windows" : /Linux|X11|CrOS/i.test(ua) ? "linux" : "other";
  const row = $(".dl-row");
  if (row) {
    const pick = $(`[data-os="${os}"]`, row);
    if (pick) {
      pick.classList.add("primary"); pick.textContent = pick.dataset.primary; row.prepend(pick);
      const others = $$(".dl:not(.primary)", row);
      others.forEach(a => a.classList.add("other"));
      others[0].before(Object.assign(document.createElement("span"), { className: "dl-or", textContent: "or" }));
    }
    const next = $(".dl-next");
    $$(".dl[data-os]", row).forEach(a => a.addEventListener("click", () => {
      next.innerHTML = $(`template[data-for="${a.dataset.os}"]`).innerHTML;
      next.hidden = false;
    }));
  }

  // Tabs out of plain sections. hidden="until-found" lets the browser's own Find open a closed tab
  const arrows = (list, buttons, go) => list.addEventListener("keydown", e => {
    const d = { ArrowRight: 1, ArrowLeft: -1 }[e.key];
    if (!d) return;
    const i = (buttons.indexOf(document.activeElement) + d + buttons.length) % buttons.length;
    go(i); buttons[i].focus(); e.preventDefault();
  });
  const sameGroup = {}; // picking a distro once picks it everywhere on the page
  $$(".tabs").forEach((box, n) => {
    const panels = $$(":scope > section", box), group = box.dataset.group;
    const list = document.createElement("div");
    list.className = "tablist"; list.setAttribute("role", "tablist"); list.setAttribute("aria-label", box.dataset.label);
    const buttons = panels.map((p, i) => {
      const b = Object.assign(document.createElement("button"), { type: "button", id: `t${n}-${i}`, textContent: $(".tab-name", p).textContent });
      b.setAttribute("role", "tab"); p.id ||= `p${n}-${i}`; b.setAttribute("aria-controls", p.id);
      p.setAttribute("role", "tabpanel"); p.setAttribute("aria-labelledby", b.id);
      return b;
    });
    const go = (i, save = true) => {
      panels.forEach((p, j) => { if (j === i) p.removeAttribute("hidden"); else p.setAttribute("hidden", "until-found"); });
      buttons.forEach((b, j) => { b.setAttribute("aria-selected", j === i); b.tabIndex = j === i ? 0 : -1; });
      if (save) remember.set("tab-" + group, panels[i].dataset.key);
      onScroll();
    };
    const pick = i => { go(i); sameGroup[group].forEach(other => other(panels[i].dataset.key)); };
    (sameGroup[group] ||= []).push(key => { const i = panels.findIndex(p => p.dataset.key === key); if (i > -1) go(i, false); });
    buttons.forEach((b, i) => b.addEventListener("click", () => pick(i)));
    panels.forEach((p, i) => p.addEventListener("beforematch", () => go(i)));
    arrows(list, buttons, pick);
    list.append(...buttons); box.prepend(list); box.classList.add("ready");
    const want = remember.get("tab-" + group) || (group === "os" ? os : "");
    const linked = location.hash && document.getElementById(location.hash.slice(1)), inHash = linked ? panels.findIndex(p => p.contains(linked)) : -1;
    go(inHash > -1 ? inHash : Math.max(0, panels.findIndex(p => p.dataset.key === want)), false);
  });
  // Not every browser opens a closed tab for a link into it
  document.addEventListener("click", e => {
    const hash = e.target.closest('a[href^="#"]')?.hash, panel = hash && document.getElementById(hash.slice(1))?.closest(".tabs > section[hidden]");
    if (panel) document.getElementById(panel.getAttribute("aria-labelledby")).click();
  });
  if (location.hash) document.getElementById(location.hash.slice(1))?.scrollIntoView();

  // The stage on the home page
  const stage = $(".stage .tablist");
  if (stage) {
    const buttons = $$("button", stage), video = $(".stage video"), texts = $$(".stage-text > div");
    const go = i => {
      const b = buttons[i];
      buttons.forEach((x, j) => { x.setAttribute("aria-selected", j === i); x.tabIndex = j === i ? 0 : -1; });
      texts.forEach((t, j) => t.hidden = j !== i);
      const name = b.dataset.clip;
      if (video.dataset.name !== name) {
        video.dataset.name = name; video.poster = `/media/${name}-poster.webp`; video.src = `/media/${name}.mp4`;
        video.setAttribute("aria-label", b.dataset.alt);
        if (!still) video.play().catch(() => {});
      }
    };
    buttons.forEach((b, i) => b.addEventListener("click", () => go(i)));
    arrows(stage, buttons, go);
    go(0);
  }

  // The hero: pressing a lens swaps the picture everywhere it's shown and changes the light behind the window
  const card = $(".camera-card");
  if (card) {
    const file = lens => `/media/pictures/lens-${lens}.webp`, ready = {};
    const load = lens => ready[lens] ??= Object.assign(new Image(), { src: file(lens) }).decode();
    $$("button", card).forEach(b => {
      const lens = b.dataset.lens;
      b.addEventListener("pointerenter", () => load(lens), { once: true });
      b.addEventListener("click", async () => {
        if (card.dataset.on === lens) return;
        card.dataset.on = lens;
        $$("button", card).forEach(x => x.setAttribute("aria-pressed", x === b));
        await load(lens);
        if (card.dataset.on !== lens) return; // another lens was pressed while this one loaded
        $$("img.live").forEach(i => i.src = file(lens));
        const light = $(".glow > div"), next = Object.assign(new Image(), { src: file(lens), alt: "", className: "in" });
        await next.decode();
        light.append(next);
        next.getBoundingClientRect(); // lets the browser see the start of the fade
        next.classList.remove("in");
        setTimeout(() => { while (next.isConnected && light.firstChild !== next) light.firstChild.remove(); }, 950);
      });
    });
  }

  // Clips play while they're on screen
  const seen = new IntersectionObserver(es => es.forEach(e => e.isIntersecting && !still ? e.target.play().catch(() => {}) : e.isIntersecting || e.target.pause()), { threshold: 0.25 });
  $$("video").forEach(v => { if (still) v.controls = true; seen.observe(v); });
  // How-to clips load when they come into view. People who asked for less motion keep the poster
  if (!still) $$(".howto").forEach(box => {
    let video, held = false, shown = false;
    const sync = () => { if (shown && !held) video.play().catch(() => {}); else video.pause(); };
    const load = () => {
      const img = $("img", box), tall = matchMedia("(max-width: 600px)").matches;
      video = Object.assign(document.createElement("video"), { muted: true, loop: true, playsInline: true, poster: tall ? $("source", box).srcset : img.src, width: tall ? 720 : 1440, height: tall ? 1280 : 810 });
      video.setAttribute("aria-label", img.alt);
      const source = (src, type) => Object.assign(document.createElement("source"), { src, type });
      video.append(source(box.dataset[tall ? "tallAv1" : "wideAv1"], 'video/mp4; codecs="av01.0.08M.08"'), source(box.dataset[tall ? "tall" : "wide"], "video/mp4"));
      const button = Object.assign(document.createElement("button"), { type: "button" });
      const label = () => { button.className = video.paused ? "paused" : ""; button.setAttribute("aria-label", video.paused ? "Play clip" : "Pause clip"); };
      video.addEventListener("play", label);
      video.addEventListener("pause", label);
      button.onclick = video.onclick = () => { held = !video.paused; sync(); };
      label();
      box.replaceChildren(video, button);
    };
    new IntersectionObserver(([e]) => { shown = e.isIntersecting; if (shown && !video) load(); if (video) sync(); }, { threshold: 0.25 }).observe(box);
  });
  const chap = $("video[data-steps]");
  if (chap) {
    const li = $$(".chapters li"), at = li.map(l => l.dataset.at.split(" ").map(Number));
    const show = () => { let on = 0, last = -1; at.forEach((l, i) => l.forEach(t => { if (t <= chap.currentTime && t > last) { last = t; on = i; } })); li.forEach((l, i) => l.classList.toggle("now", i === on)); };
    chap.addEventListener("timeupdate", show); show();
  }

  // Stars, drawn once behind the page. They come in loose groups with gaps between them. None land near text or a window.
  const clear = ".bar *, h1, h2, h3, main p, main li, main a, summary, .tablist, .dl-next, .app, .call, .clip, .photo, .flow > div, .foot *";
  const drawStars = () => {
    const w = document.documentElement.clientWidth, h = document.body.offsetHeight, top = document.body.getBoundingClientRect().top;
    let seed = 4021;
    const rand = () => (seed = (seed * 16807) % 2147483647) / 2147483647;
    const bell = () => (rand() + rand() + rand() + rand()) / 2 - 1;
    const boxes = $$(clear).map(e => e.getBoundingClientRect()).filter(r => r.width).map(r => [r.left - 22, r.top - top - 18, r.right + 22, r.bottom - top + 18]);
    const free = (x, y) => x > 2 && x < w - 2 && y > 4 && y < h - 4 && !boxes.some(b => x > b[0] && x < b[2] && y > b[1] && y < b[3]);
    let out = "";
    const star = (x, y) => {
      const m = rand() ** 5, warm = rand(), alpha = (0.22 + 0.16 * rand() + m * 0.55).toFixed(2), r = (0.45 + m * 0.95).toFixed(2);
      const colour = warm > 0.86 ? "#f0cdb0" : warm > 0.6 ? "#e9e6ee" : "#b9c6ea";
      if (free(x, y)) out += `<circle cx="${x.toFixed(1)}" cy="${y.toFixed(1)}" r="${r}" fill="${colour}" fill-opacity="${alpha}"/>`;
    };
    // the pattern belongs to a sky 2000 px wide and doesn't reshuffle when the window changes width
    const left = w / 2 - 1000;
    for (let i = 0; i < h / 6; i++) star(left + rand() * 2000, rand() * h);
    for (let y = -200; y < h; y += 200 + rand() * 520) {
      const cx = left + rand() * 2000, sx = 120 + rand() * 420, sy = 70 + rand() * 260, lean = rand() * 1.6 - 0.8, n = 24 + rand() * 130;
      for (let i = 0; i < n; i++) { const a = bell(), b = bell(); star(cx + a * sx - b * sy * lean, y + b * sy + a * sx * lean * 0.6); }
    }
    let svg = $(".stars");
    if (!svg) {
      svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
      svg.setAttribute("class", "stars");
      svg.setAttribute("aria-hidden", "true");
      $(".sky").after(svg);
    }
    svg.setAttribute("width", w);
    svg.setAttribute("height", h);
    svg.innerHTML = out;
  };
  if (document.body.classList.contains("home")) {
    let wait;
    new ResizeObserver(() => { clearTimeout(wait); wait = setTimeout(drawStars, 120); }).observe($("main"));
  }

  onScroll();
})();
