// The search dialog. The index is written when the site is built and loaded the first time somebody opens the search.
(() => {
  const $ = (s, r = document) => r.querySelector(s);
  const kinds = { guides: "Guide", troubleshooting: "Troubleshooting", reference: "Reference", compare: "Comparison" };
  const filler = new Set("the my in on as is to your an it for or and of with what does do how can why".split(" "));
  // Words people type that the pages spell or call something else
  const same = {
    gray: "grey", grayed: "greyed", color: "colour", colors: "colour", colorgrading: "colour", blurry: "blur", mic: "microphone",
    ios: "iphone", mac: "macos", choppy: "lag", stutter: "lag", stuttering: "lag", laggy: "lag",
    flashlight: "torch", rotated: "sideways", hot: "heat", overheating: "heat",
  };
  // The page a word is about when its title and description don't have that word
  const about = {
    adb: "/guides/usb-debugging/", scrcpy: "/reference/sources/", rtmp: "/reference/sources/", srt: "/reference/sources/", rtsp: "/reference/sources/",
    port: "/reference/connection/", wifi: "/reference/connection/", delay: "/troubleshooting/lag-and-low-fps/", fps: "/troubleshooting/lag-and-low-fps/",
    qr: "/troubleshooting/pairing-fails/", cable: "/reference/connection/", vhs: "/reference/effects/", headset: "/reference/layouts/",
    heat: "/troubleshooting/power-and-heat/", log: "/troubleshooting/report-a-bug/", unitycapture: "/reference/windows/", crash: "/troubleshooting/start-and-update/", zoom: "/reference/camera/",
  };
  const split = s => s.toLowerCase().replace(/wi.fi/g, "wifi").replace(/(\d)\s?fps/g, "$1 fps").replace(/[‘’]/g, "'").split(/[^a-z0-9']+/).filter(Boolean);
  const stem = w => w.replace(/^(...+?)(ing|ed|es|s)$/, "$1");
  const words = s => [...new Set(split(s).filter(w => w.length > 1 && !filler.has(w)).map(w => stem(same[w] || w)))];
  const flat = s => s.replace(/\s+/g, " ").trim();

  const count = list => list.reduce((m, w) => m.set(w, (m.get(w) || 0) + 1), new Map());

  let pages;
  const prepare = p => {
    const path = new URL(p.url).pathname, title = p.title.replace(/: Telescope$/, ""), about = p.description || "", body = flat(p.body);
    return { path, title, about, body, kind: kinds[path.split("/")[1]] || "", inTitle: split(title), inAbout: split(about), inBody: count(split(body)) };
  };
  const load = () => pages ??= fetch("/search_index.en.json")
    .then(r => r.ok ? r.json() : Promise.reject(new Error(r.status)))
    .then(all => all.map(prepare).filter(p => p.path !== "/"));

  // 2 for the whole word, 1 for its start
  const has = (list, w) => list.some(x => stem(x) === w) ? 2 : list.some(x => x.startsWith(w)) ? 1 : 0;
  // How much of the page is about the word: a page that keeps using it beats one that mentions it
  const uses = (p, w) => {
    let n = 0;
    for (const [x, times] of p.inBody) if (x.startsWith(w)) n += times;
    return n && Math.min(4, 1 + Math.log2(n) * 600 / (600 + p.body.length / 12));
  };
  const find = (all, typed) => {
    const q = words(typed), phrase = flat(typed).toLowerCase().replace(/^["']|["']$/g, "");
    const rarity = q.map(w => Math.log(1 + all.length / (1 + all.filter(p => has(p.inTitle, w) || has(p.inAbout, w) || uses(p, w)).length)));
    const quoted = p => phrase.length > 7 ? p.body.toLowerCase().indexOf(phrase) : -1;
    const inAbout = p => phrase.length > 7 && p.about.toLowerCase().includes(phrase);
    const quoting = all.filter(p => quoted(p) > -1 || inAbout(p)).length;
    return all.map(p => {
      let score = 0, matched = 0;
      q.forEach((w, i) => {
        const n = has(p.inTitle, w) * 3 + has(p.inAbout, w) * 1.5 + uses(p, w) + (about[w] === p.path ? 8 : 0);
        if (n) { matched++; score += n * rarity[i]; }
      });
      score *= (matched / q.length) ** 2;
      if (!p.kind || p.kind === kinds.compare) score /= 2;
      const at = quoted(p);
      // An error message is on one or two pages, a common phrase on many
      if (at > -1 || inAbout(p)) score += 30 / quoting;
      return { score, p, at, phrase };
    }).filter(h => h.score > 0.5).sort((a, b) => b.score - a.score).slice(0, 7);
  };

  const dlg = document.createElement("dialog");
  dlg.className = "search";
  dlg.setAttribute("aria-label", "Search");
  dlg.innerHTML = `<form method="dialog" class="search-field"><svg class="icon" viewBox="0 0 24 24" aria-hidden="true"><circle cx="11" cy="11" r="6.5"/><path d="m16 16 4.5 4.5"/></svg><input type="search" placeholder="Search, or paste an error message" aria-label="Search the guides, troubleshooting and reference" autocomplete="off" spellcheck="false"><button>Close</button></form><ul class="hits"></ul>`;
  document.body.append(dlg);
  const input = $("input", dlg), hits = $(".hits", dlg);

  const item = ({ p, at = -1, phrase = "" }) => {
    // A pasted message opens the page at the place that explains it, folds and tabs included
    const exact = at > -1 ? p.body.slice(at, at + phrase.length) : "";
    const a = document.createElement("a"), li = document.createElement("li");
    a.href = p.path + (exact ? "#:~:text=" + encodeURIComponent(exact).replace(/-/g, "%2D") : "");
    const add = (name, text) => a.append(Object.assign(document.createElement("span"), { className: name, textContent: text }));
    add("", p.title);
    add("kind", p.kind);
    add("why", exact ? p.body.slice(Math.max(0, at - 20), at + 140).replace(/^\S*\s/, "").replace(/\s\S*$/, "…") : p.about);
    li.append(a);
    return li;
  };
  const note = html => { hits.innerHTML = `<li class="none">${html}</li>`; };
  const common = /^\/troubleshooting\/(not-in|pairing|install|stream|lag)/;
  const draw = async () => {
    const typed = input.value;
    let all;
    try { all = await load(); } catch {
      pages = undefined;
      note(`The search didn't load. Try again, or look through <a href="/troubleshooting/">Troubleshooting</a>.`);
      return;
    }
    if (typed !== input.value) return; // something else was typed while the index loaded
    const show = words(typed).length ? find(all, typed) : all.filter(p => common.test(p.path)).map(p => ({ p }));
    if (show.length) hits.replaceChildren(...show.map(item));
    else note(`No page matches that. <a href="https://github.com/LunarKittyy/Telescope/discussions/categories/q-a">Ask in Q&amp;A</a> and paste the message you see.`);
  };

  input.addEventListener("input", draw);
  $("form", dlg).addEventListener("submit", e => { if (document.activeElement === input) { e.preventDefault(); $("a", hits)?.click(); } });
  dlg.addEventListener("keydown", e => {
    // Chrome only empties a search field on the first Escape
    if (e.key === "Escape") { e.preventDefault(); return dlg.close(); }
    const d = { ArrowDown: 1, ArrowUp: -1 }[e.key];
    if (!d) return;
    const all = [input, ...hits.querySelectorAll("a")], i = all.indexOf(document.activeElement) + d;
    all[Math.max(0, Math.min(all.length - 1, i))].focus();
    e.preventDefault();
  });
  // Following a link inside the page you're on has to close the dialog too
  dlg.addEventListener("click", e => { if (e.target === dlg || e.target.closest("a")) dlg.close(); });
  const open = () => { input.value = ""; draw(); dlg.showModal(); input.focus(); };
  document.querySelectorAll(".search-btn, .search-open").forEach(b => b.addEventListener("click", open));
  addEventListener("keydown", e => { if (e.key === "/" && !dlg.open && !/input|textarea/i.test(e.target.tagName)) { e.preventDefault(); open(); } });
})();
