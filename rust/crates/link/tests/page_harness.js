// Runs the Browser camera page (crates/link/web/app.js) against stand-ins for the browser, with promise timing under the test's control.
// Usage: node page_harness.js --list | node page_harness.js <scenario>
"use strict";
const fs = require("fs");
const path = require("path");
const vm = require("vm");
const assert = require("assert");

const APP = process.env.TELESCOPE_PAGE_SCRIPT || path.join(__dirname, "..", "web", "app.js");

function deferred() {
  const d = {};
  d.promise = new Promise((resolve, reject) => { d.resolve = resolve; d.reject = reject; });
  return d;
}

const flush = async () => { for (let i = 0; i < 5; i++) await new Promise((r) => setImmediate(r)); };

function makePage() {
  const world = { sockets: [], peers: [], gum: [], timers: [], timerId: 0, audio: true, locks: [], fullscreen: null,
                  fullscreenAsks: 0, now: 1000, videos: [], videoPlays: true, iceComplete: true,
                  cameraSettings: { width: 1280, height: 720, frameRate: 30, facingMode: "user" },
                  devices: [{ kind: "videoinput" }, { kind: "videoinput" }, { kind: "audioinput" }] };
  const elements = {};
  const element = (id) => elements[id] || (elements[id] = {
    id, hidden: false, disabled: false, textContent: "", className: "", srcObject: null, videoWidth: 0, videoHeight: 0,
    listeners: {}, classes: new Set(), play: async () => {},
    get classList() { const c = this.classes; return { toggle: (name, on) => (on ?? !c.has(name)) ? c.add(name) : c.delete(name) }; },
    addEventListener(type, fn) { this.listeners[type] = fn; }, setAttribute() {},
  });
  element("screen-light").hidden = true;  // hidden in index.html
  const track = (kind, settings) => ({
    kind, readyState: "live", muted: false, stopped: false, listeners: {}, settings: { ...settings },
    setMuted(on) { this.muted = on; for (const fn of this.listeners[on ? "mute" : "unmute"] || []) fn(); },
    stop() { this.stopped = true; this.readyState = "ended"; },
    end() { this.readyState = "ended"; for (const fn of this.listeners.ended || []) fn(); },
    addEventListener(type, fn) { (this.listeners[type] = this.listeners[type] || []).push(fn); },
    applyConstraints: async (c) => { world.applied = c; },
    getSettings() { return this.settings; },
    getCapabilities() { return kind === "video" ? world.capabilities || {} : {}; },
  });
  const getUserMedia = async (constraints) => {
    world.gum.push(constraints);
    if (world.gumFails) throw Object.assign(new Error("no"), { name: world.gumFails });
    const tracks = [];
    if (constraints.video) tracks.push(track("video", world.cameraSettings));
    if (constraints.audio && world.audio) tracks.push(track("audio", {}));
    if (world.onOpen) world.onOpen(tracks);
    return { getTracks: () => tracks, getAudioTracks: () => tracks.filter((t) => t.kind === "audio"),
             getVideoTracks: () => tracks.filter((t) => t.kind === "video") };
  };

  class FakeSocket {
    constructor(url, protocols) { this.url = url; this.protocols = protocols; this.readyState = 0; this.sent = []; world.sockets.push(this); }
    send(data) { this.sent.push(JSON.parse(data)); }
    close() { this.readyState = 3; }
    open() { this.readyState = 1; this.onopen(); }
    message(obj) { this.onmessage({ data: JSON.stringify(obj) }); }
    closed(code) { this.readyState = 3; this.onclose({ code }); }
    of(type) { return this.sent.filter((m) => m.type === type); }
  }
  FakeSocket.OPEN = 1;
  class FakeSender {
    constructor(peer, track) { this.peer = peer; this.track = track; this.replaced = []; this.set = null; this.enc = {}; }
    async replaceTrack(t) { this.track = t; this.replaced.push(t); }
    getParameters() { return { encodings: this.peer.remoteDescription ? [this.enc] : [] }; }
    async setParameters(p) { this.set = p; }
    async getStats() { return new Map(Object.entries(world.stats || {})); }
  }
  class FakePeer {
    constructor(cfg) {
      this.cfg = cfg; this.connectionState = "new"; this.iceGatheringState = world.iceComplete ? "complete" : "gathering";
      this.transceivers = []; this.listeners = {}; this.closed = false; this.remoteDescription = null;
      world.peers.push(this);
    }
    addTransceiver(what, init) {
      const t = { kind: typeof what === "string" ? what : what.kind, init,
                  sender: new FakeSender(this, typeof what === "string" ? null : what),
                  setCodecPreferences(list) { this.prefs = list; } };
      this.transceivers.push(t);
      return t;
    }
    async createOffer() { return { type: "offer", sdp: `offer ${world.peers.indexOf(this)}` }; }
    async setLocalDescription(d) { this.localDescription = d; }
    async setRemoteDescription(d) { this.remoteDescription = d; }
    addEventListener(type, fn) { this.listeners[type] = fn; }
    gathered() { this.iceGatheringState = "complete"; this.listeners.icegatheringstatechange(); }
    state(s) { this.connectionState = s; if (this.onconnectionstatechange) this.onconnectionstatechange(); }
    close() { this.closed = true; this.connectionState = "closed"; }
  }
  const FakeRtpSender = { getCapabilities: () => ({ codecs: [
    { mimeType: "video/VP9" }, { mimeType: "video/H264", sdpFmtpLine: "packetization-mode=1;profile-level-id=640c1f" },
    { mimeType: "video/rtx" }, { mimeType: "video/VP8" },
    { mimeType: "video/H264", sdpFmtpLine: "packetization-mode=0;profile-level-id=42e01f" },
    { mimeType: "video/H264", sdpFmtpLine: "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f" },
  ] }) };
  class FakeLock {
    constructor() { this.released = false; this.listeners = {}; world.locks.push(this); }
    addEventListener(type, fn) { this.listeners[type] = fn; }
    async release() { this.drop(); }
    drop() { if (this.released) return; this.released = true; if (this.listeners.release) this.listeners.release(); }
  }
  // A video that can only go full screen in the system player, the way iPhone Safari does it
  const fakeVideo = () => {
    const v = { listeners: {}, paused: true, plays: 0, readyState: 4, webkitDisplayingFullscreen: false, setAttribute() {},
                addEventListener(type, fn) { this.listeners[type] = fn; },
                play: async () => {
                  v.plays += 1;
                  if (!world.videoPlays || !v.paused) return;
                  v.paused = false;
                  if (v.listeners.playing) v.listeners.playing();
                },
                pause() { if (this.paused) return; this.paused = true; if (this.listeners.pause) this.listeners.pause(); },
                webkitEnterFullscreen() { this.webkitDisplayingFullscreen = true; },
                webkitExitFullscreen() { this.close(); },
                userPause() { this.pause(); },
                close() { if (!this.webkitDisplayingFullscreen) return; this.webkitDisplayingFullscreen = false; this.listeners.webkitendfullscreen(); } };
    world.videos.push(v);
    return v;
  };
  const root = { requestFullscreen: async () => { world.fullscreenAsks += 1; world.fullscreen = root; } };
  const timer = (fn) => { world.timers.push({ id: ++world.timerId, fn }); return world.timerId; };
  const clear = (id) => { world.timers = world.timers.filter((t) => t.id !== id); };

  const sandbox = {
    console, performance: { now: () => world.now },
    location: { hash: "#token", host: "computer:7481" },
    navigator: { userAgent: "Mozilla/5.0 (X11; Linux x86_64) Chrome/120", mediaDevices: {
      getUserMedia, enumerateDevices: async () => world.devices },
      wakeLock: { request: async () => new FakeLock() } },
    crypto: require("crypto").webcrypto,
    localStorage: { getItem: () => null, setItem() {} },
    sessionStorage: { getItem: () => null, setItem() {} },
    document: {
      visibilityState: "visible", listeners: {},
      addEventListener(type, fn) { this.listeners[type] = fn; }, getElementById: element,
      documentElement: root, fullscreenEnabled: true,
      get fullscreenElement() { return world.fullscreen; },
      exitFullscreen: async () => { world.fullscreen = null; },
      createElement: (tag) => tag === "video" ? fakeVideo() : ({ width: 0, height: 0, captureStream: () => ({}),
                                                                getContext: () => ({ fillRect() {} }) }),
      body: { appendChild() {} },
    },
    fetch: async (url, options) => {
      world.fetched = { url, headers: options.headers };
      if (world.fetchFails) throw new TypeError("Load failed");
      return { status: world.fetchStatus || 400 };
    },
    WebSocket: FakeSocket, RTCPeerConnection: FakePeer, RTCRtpSender: FakeRtpSender,
    MediaStream: class { constructor(tracks) { this.tracks = tracks; } }, AbortController,
    setTimeout: timer, clearTimeout: clear, setInterval: timer, clearInterval: clear,
  };
  sandbox.window = sandbox;
  sandbox.isSecureContext = true;
  const context = vm.createContext(sandbox);
  vm.runInContext(fs.readFileSync(APP, "utf8"), context, { filename: "app.js" });
  return {
    world, element,
    value: (expr) => vm.runInContext(expr, context),
    click: (id) => element(id).listeners.click(),
    runTimer(id) { const t = world.timers.find((x) => x.id === id); world.timers = world.timers.filter((x) => x !== t); t.fn(); },
    runTimers() { const due = world.timers; world.timers = []; for (const t of due) t.fn(); },
    flush,
    socket: () => world.sockets[world.sockets.length - 1],
    peer: () => world.peers[world.peers.length - 1],
  };
}

// A started page connected to the computer, its offer answered: what the next WebRTC scenarios start from
async function connectedPage(setUp) {
  const page = makePage();
  if (setUp) setUp(page.world);
  await page.click("start");
  const socket = page.socket();
  socket.open();
  await page.flush();
  socket.message({ type: "config", width: 1280, height: 720, fps: 30, audio: false, max_kbps: 4000 });
  socket.message({ type: "answer", sdp: "answer" });
  await page.flush();
  page.peer().state("connected");
  return page;
}

const videoSender = (peer) => peer.transceivers.find((t) => t.kind === "video").sender;
const micSender = (peer) => peer.transceivers.find((t) => t.kind === "audio").sender;

// A started page that has gone to the black screen
async function darkPage(fullscreen = true) {
  const page = makePage();
  page.world.audio = false;
  page.value("document").fullscreenEnabled = fullscreen;
  await page.click("start");
  page.click("dark");
  return page;
}

// The same on an iPhone: no page full screen, but videos can go full screen in the system player
async function iphoneDarkPage() {
  const page = makePage();
  page.world.audio = false;
  page.value("document").fullscreenEnabled = false;
  page.element("video").webkitEnterFullscreen = () => {};
  await page.click("start");
  page.click("dark");
  return page;
}

const tap = (page) => page.element("black").listeners.click();
const faded = (page) => page.element("wake-hint").classes.has("faded");


const scenarios = {
  // Connecting says hello, offers H.264 first with every address, and sets the computer's limits once answered
  async the_page_offers_and_applies_the_answer() {
    const page = await connectedPage();
    const socket = page.socket(), peer = page.peer();
    assert.deepStrictEqual(socket.sent.map((m) => m.type), ["hello", "offer"]);
    assert.strictEqual(socket.of("offer")[0].sdp, "offer 0");
    assert.strictEqual(peer.cfg.iceServers.length, 0, "a server outside the network was asked for addresses");
    const prefs = peer.transceivers[0].prefs.map((c) => `${c.mimeType} ${c.sdpFmtpLine || ""}`);
    assert.ok(prefs[0].includes("packetization-mode=1;profile-level-id=42e01f"), prefs[0]);
    assert.strictEqual(prefs[1], "video/VP8 ");
    assert.strictEqual(peer.remoteDescription.sdp, "answer");
    const enc = videoSender(peer).set.encodings[0];
    assert.strictEqual(enc.maxBitrate, 4_000_000);
    assert.strictEqual(enc.maxFramerate, 30);
    assert.strictEqual(enc.scaleResolutionDownBy, 1);
    assert.strictEqual(videoSender(peer).set.degradationPreference, "maintain-resolution", "Firefox steps the size down without it");
    assert.strictEqual(page.element("status").className, "");
    assert.ok(page.element("status").textContent.startsWith("Connected"));
  },

  // The computer names the camera by these, so each browser has to be told from the ones it pretends to be
  async the_page_says_which_browser_and_system_it_runs_on() {
    const page = makePage();
    const on = (userAgent, more = {}) => {
      Object.assign(page.value("navigator"), { userAgent, maxTouchPoints: 0, brave: undefined }, more);
      const { browser, system } = page.value("whoami()");
      return `${browser} on ${system}`;
    };
    const chrome = "(Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36";
    const mac = "(Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.1 Safari/605.1.15";
    const iphone = "(iPhone; CPU iPhone OS 18_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko)";
    assert.strictEqual(on("(Android 15; Mobile; rv:133.0) Gecko/133.0 Firefox/133.0"), "Firefox on Android");
    assert.strictEqual(on(chrome), "Chrome on Android");
    assert.strictEqual(on(chrome, { brave: {} }), "Brave on Android");
    assert.strictEqual(on(chrome.replace("Chrome", "SamsungBrowser/27.0 Chrome")), "Samsung Internet on Android");
    assert.strictEqual(on(`${chrome} EdgA/131.0`), "Edge on Android");
    assert.strictEqual(on("(Windows NT 10.0; Win64; x64) Chrome/131.0.0.0 Safari/537.36 OPR/116.0"), "Opera on Windows");
    assert.strictEqual(on("(X11; CrOS x86_64 14541.0.0) Chrome/131.0.0.0 Safari/537.36"), "Chrome on ChromeOS");
    assert.strictEqual(on(`${iphone} Version/18.1 Mobile/15E148 Safari/604.1`), "Safari on iPhone");
    assert.strictEqual(on(`${iphone} FxiOS/133.0 Mobile/15E148 Safari/605.1.15`), "Firefox on iPhone");
    assert.strictEqual(on(`${iphone} EdgiOS/131.0 Mobile/15E148 Safari/605.1.15`), "Edge on iPhone");
    assert.strictEqual(on(mac), "Safari on Mac");
    assert.strictEqual(on(mac, { maxTouchPoints: 5 }), "Safari on iPad");
  },

  // An offer whose addresses are still being gathered when a newer one starts is never sent
  async a_superseded_offer_is_not_sent() {
    const page = makePage();
    page.world.iceComplete = false;
    await page.click("start");
    const socket = page.socket();
    socket.open();
    await page.flush();
    const first = page.peer();
    first.state("failed");  // starts over before the first one's addresses are in
    await page.flush();
    first.gathered();
    await page.flush();
    assert.strictEqual(socket.of("offer").length, 0, "the old connection's offer went out");
    page.peer().gathered();
    await page.flush();
    assert.strictEqual(socket.of("offer").length, 1);
    assert.ok(first.closed);
  },

  // A connection that fails is set up again over the same socket; a disconnected one gets a moment first
  async a_failed_connection_offers_again() {
    const page = await connectedPage();
    const socket = page.socket();
    page.peer().state("failed");
    await page.flush();
    assert.strictEqual(page.world.peers.length, 2);
    assert.strictEqual(socket.of("offer").length, 2);
    page.peer().state("disconnected");
    await page.flush();
    assert.strictEqual(page.world.peers.length, 2, "a short disconnect started over at once");
    page.runTimer(page.value("downTimer"));
    await page.flush();
    assert.strictEqual(page.world.peers.length, 3);
  },

  // Flip opens the other camera alone: the mic keeps going and the new camera goes out on the same connection
  async flip_keeps_the_mic() {
    const page = await connectedPage();
    const mic = page.value("mic");
    assert.ok(mic && !mic.stopped);
    page.world.cameraSettings = { width: 1280, height: 720, frameRate: 30, facingMode: "environment" };
    await page.click("flip");
    await page.flush();
    const last = page.world.gum[page.world.gum.length - 1];
    assert.strictEqual(last.audio, false, "Flip asked for the mic again");
    assert.ok(!mic.stopped, "Flip stopped the mic");
    assert.strictEqual(page.value("mic"), mic);
    const sender = videoSender(page.peer());
    assert.strictEqual(sender.track, page.value("camera"));
    assert.strictEqual(page.world.peers.length, 1, "Flip set the connection up again");
    assert.ok(!page.element("video").classes.has("mirror"), "the back camera is mirrored");
  },

  // The preview is mirrored by the camera's own facing; one that doesn't say (a laptop's) counts as a front one
  async the_mirror_follows_the_camera_not_the_request() {
    const page = await connectedPage((w) => { w.cameraSettings = { width: 1280, height: 720 }; });
    assert.ok(page.element("video").classes.has("mirror"));
    page.world.cameraSettings = { width: 1280, height: 720 };
    await page.click("flip");  // asks for the back camera; this device only has the one
    await page.flush();
    assert.ok(page.element("video").classes.has("mirror"), "the same front camera lost its mirror");
  },

  // The mic only goes out while the computer asks for it
  async the_mic_follows_the_computer() {
    const page = await connectedPage();
    const sender = micSender(page.peer());
    assert.strictEqual(sender.track, null);
    page.socket().message({ type: "config", width: 1280, height: 720, fps: 30, audio: true, max_kbps: 4000 });
    assert.strictEqual(sender.track, page.value("mic"));
    page.socket().message({ type: "config", width: 1280, height: 720, fps: 30, audio: false, max_kbps: 4000 });
    assert.strictEqual(sender.track, null);
  },

  // A mic the browser took away is opened again on its own once the page is back
  async a_lost_mic_comes_back() {
    const page = await connectedPage();
    page.socket().message({ type: "config", width: 1280, height: 720, fps: 30, audio: true, max_kbps: 4000 });
    const mic = page.value("mic");
    mic.end();
    await page.flush();
    const again = page.value("mic");
    assert.notStrictEqual(again, mic);
    assert.strictEqual(micSender(page.peer()).track, again);
    assert.deepStrictEqual(page.world.gum[page.world.gum.length - 1].video, false);
  },

  async a_mic_that_recovers_clears_its_error_on_the_computer() {
    const page = await connectedPage();
    page.world.gumFails = "NotReadableError";
    page.value("mic").end();
    await page.flush();
    assert.ok(page.socket().of("hello").at(-1).mic_error);
    page.world.gumFails = null;
    page.value("document").listeners.visibilitychange();
    await page.flush();
    assert.strictEqual(page.value("mic").readyState, "live");
    assert.strictEqual(page.socket().of("hello").at(-1).mic_error, "");
  },

  async a_start_whose_camera_fails_after_the_mic_opened_leaves_no_mic_open() {
    const page = makePage();
    page.world.cameraSettings.facingMode = "environment";
    page.world.capabilities = { zoom: { min: 1, max: 5 } };
    const opened = [];
    page.world.onOpen = (tracks) => { opened.push(...tracks); page.world.gumFails = "NotReadableError"; };
    await page.click("start");
    await page.flush();
    assert.ok(opened.some((t) => t.kind === "audio"));
    assert.ok(opened.every((t) => t.stopped), "a track stayed open");
    assert.strictEqual(page.value("mic"), null);
  },

  // Without the mic the camera still starts, and the computer hears why
  async a_refused_mic_leaves_the_camera_working() {
    const page = makePage();
    const gum = page.value("navigator").mediaDevices.getUserMedia;
    page.value("navigator").mediaDevices.getUserMedia = async (c) => {
      if (c.audio) throw Object.assign(new Error("no"), { name: "NotAllowedError" });
      return gum(c);
    };
    await page.click("start");
    page.socket().open();
    await page.flush();
    assert.strictEqual(page.value("running"), true);
    assert.ok(page.socket().of("hello")[0].mic_error.includes("microphone"));
  },

  // A mic reopen that fails after Stop and Start must not mark the new, working mic as broken
  async an_old_mic_failure_does_not_blame_the_new_mic() {
    const page = await connectedPage();
    page.socket().message({ type: "config", width: 1280, height: 720, fps: 30, audio: true, max_kbps: 4000 });
    const nav = page.value("navigator").mediaDevices, gum = nav.getUserMedia;
    const old = deferred();
    nav.getUserMedia = (c) => (c.video === false && c.audio ? old.promise : gum(c));
    page.value("mic").end();
    await page.flush();
    await page.click("stop");
    await page.click("start");
    page.socket().open();
    await page.flush();
    assert.strictEqual(page.value("mic").readyState, "live");
    const hellos = page.socket().of("hello").length;
    old.reject(Object.assign(new Error("no"), { name: "NotReadableError" }));
    await page.flush();
    assert.strictEqual(page.value("micError"), "");
    assert.strictEqual(page.socket().of("hello").length, hellos, "the old failure told the computer the mic is broken");
  },

  // A new size the camera ignores (Safari) opens it again; a camera bigger than asked is scaled down when sending
  async a_size_the_camera_ignores_reopens_it() {
    const page = await connectedPage();
    const asked = page.world.gum.length;
    page.socket().message({ type: "config", width: 1920, height: 1080, fps: 30, audio: false, max_kbps: 9000 });
    await page.flush();
    assert.strictEqual(page.world.applied.width.ideal, 1920);
    assert.strictEqual(page.world.gum.length, asked + 1, "a camera stuck at 720p wasn't opened again");
    page.socket().message({ type: "config", width: 854, height: 480, fps: 15, audio: false, max_kbps: 1500 });
    page.world.cameraSettings = { width: 1280, height: 720, frameRate: 15, facingMode: "user" };
    await page.flush();
    const enc = videoSender(page.peer()).set.encodings[0];
    assert.strictEqual(enc.maxBitrate, 1_500_000);
    assert.strictEqual(enc.maxFramerate, 15);
  },

  // Going from 15 to 30 fps at the same size must reopen a camera that kept 15
  async a_frame_rate_the_camera_ignores_reopens_it() {
    const page = await connectedPage();
    page.socket().message({ type: "config", width: 1280, height: 720, fps: 15, audio: false, max_kbps: 4000 });
    page.world.cameraSettings = { width: 1280, height: 720, frameRate: 15, facingMode: "user" };
    await page.flush();
    page.socket().message({ type: "config", width: 1280, height: 720, fps: 30, audio: false, max_kbps: 4000 });
    const asked = page.world.gum.length;
    await page.flush();
    assert.strictEqual(page.world.applied.frameRate.ideal, 30);
    assert.strictEqual(page.world.gum.length, asked + 1, "a camera stuck at 15 fps wasn't opened again");
  },

  // A new bitrate cap only takes effect in a new answer, so the page offers again
  async a_new_bitrate_cap_offers_again() {
    const page = await connectedPage();
    page.socket().message({ type: "answer", sdp: "answer", max_kbps: 4000 });
    await page.flush();
    const offers = page.socket().of("offer").length;
    page.socket().message({ type: "config", width: 1280, height: 720, fps: 30, audio: false, max_kbps: 4000 });
    await page.flush();
    assert.strictEqual(page.socket().of("offer").length, offers, "the same cap offered again");
    page.socket().message({ type: "config", width: 1920, height: 1080, fps: 30, audio: false, max_kbps: 9000 });
    await page.flush();
    assert.strictEqual(page.socket().of("offer").length, offers + 1, "the old cap stayed in force");
  },

  // New link on the computer stops the page for good instead of retrying a dead code
  async a_new_link_stops_the_page() {
    const page = await connectedPage();
    page.socket().closed(4002);
    assert.strictEqual(page.value("running"), false);
    assert.ok(page.element("status").textContent.includes("replaced"));
    assert.strictEqual(page.element("start").hidden, true, "Start was offered for a code that no longer works");
    assert.strictEqual(page.world.timers.filter((t) => String(t.fn).includes("connect")).length, 0);
    assert.strictEqual(page.world.sockets.length, 1);
    assert.ok(page.peer().closed);
  },

  // Any other drop reconnects and offers again
  async a_connect_or_offer_that_hangs_is_given_up() {
    const page = makePage();
    await page.click("start");
    const hung = page.socket();  // the computer's address changed: this one never opens
    page.runTimers();
    assert.strictEqual(hung.readyState, 3);
    page.runTimers();
    assert.notStrictEqual(page.socket(), hung, "it connects again");

    const socket = page.socket();
    socket.open();
    await page.flush();
    assert.strictEqual(socket.of("offer").length, 1);
    page.runTimers();  // no answer comes
    assert.strictEqual(socket.readyState, 3);
    page.runTimers();
    assert.notStrictEqual(page.socket(), socket);

    const good = await connectedPage();
    good.runTimers();
    assert.strictEqual(good.socket().readyState, 1, "an answered one is left alone");
  },

  async a_slow_answer_that_the_link_is_gone_still_stops_the_page() {
    const page = await connectedPage();
    const answer = deferred();
    page.value("globalThis").fetch = () => answer.promise;
    for (let n = 0; n < 4; n++) {
      page.socket().closed(1006);
      page.runTimers();
    }
    page.socket().closed(1006);  // the next try has been and gone before the answer comes
    answer.resolve({ status: 403 });
    await page.flush();
    assert.match(page.element("status").textContent, /link doesn't work any more/);
    assert.strictEqual(page.element("start").hidden, true);
  },

  async a_dropped_socket_reconnects() {
    const page = await connectedPage();
    page.socket().closed(1006);
    assert.strictEqual(page.value("running"), true);
    assert.ok(page.peer().closed);
    page.runTimer(page.value("retryTimer"));
    page.socket().open();
    await page.flush();
    assert.strictEqual(page.world.sockets.length, 2);
    assert.strictEqual(page.socket().of("offer").length, 1);
  },

  // Stopped there, the page is connected without looking live, and only Start on the page asks the computer to go live again
  async a_camera_stopped_on_the_computer_says_so() {
    const page = await connectedPage();
    const config = { type: "config", width: 1280, height: 720, fps: 30, audio: false, max_kbps: 4000 };
    const status = () => page.element("status").textContent;
    assert.strictEqual(page.socket().of("hello")[0].tapped, true);
    page.socket().message({ ...config, camera: "Telescope" });
    assert.strictEqual(status(), "Streaming as Telescope");
    page.world.stats = { a: { type: "outbound-rtp", kind: "video", frameWidth: 1280, frameHeight: 720, framesPerSecond: 30 } };
    page.runTimer(page.value("statsTimer"));
    await page.flush();
    page.socket().message({ ...config, stopped: true });
    assert.ok(status().includes("stopped on the computer"), status());
    await page.value("sendStats()");
    await page.flush();
    assert.strictEqual(page.element("rate").textContent, "");

    page.socket().closed(1006);
    page.runTimer(page.value("retryTimer"));
    page.socket().open();
    await page.flush();
    assert.strictEqual(page.socket().of("hello")[0].tapped, false);
    page.socket().message({ ...config, stopped: true });
    page.socket().message({ type: "answer", sdp: "answer" });
    await page.flush();
    page.peer().state("connected");
    assert.ok(status().includes("stopped on the computer"), status());
    page.socket().message({ ...config, camera: "Telescope" });
    assert.strictEqual(status(), "Streaming as Telescope", "started on the computer");

    page.click("stop");
    await page.click("start");
    page.socket().open();
    assert.strictEqual(page.socket().of("hello")[0].tapped, true);
  },

  // The page shows and reports what really goes out
  async stats_report_what_is_sent() {
    const page = await connectedPage();
    page.world.stats = { a: { type: "outbound-rtp", kind: "video", frameWidth: 1280, frameHeight: 720,
                              framesPerSecond: 29.7, qualityLimitationReason: "cpu" } };
    page.runTimer(page.value("statsTimer"));
    await page.flush();
    assert.deepStrictEqual(page.socket().of("stats")[0], { type: "stats", width: 1280, height: 720, fps: 30, limit: "cpu" });
    assert.strictEqual(page.element("rate").textContent, "1280×720 at 30 fps");
  },

  // Flip only shows where there's another camera
  async one_camera_hides_flip() {
    const page = makePage();
    page.world.devices = [{ kind: "videoinput" }, { kind: "audioinput" }];
    await page.click("start");
    await page.flush();
    assert.strictEqual(page.element("flip").hidden, true);
    const two = makePage();
    await two.click("start");
    await two.flush();
    assert.strictEqual(two.element("flip").hidden, false);
  },

  // A front camera without a flash gets the screen as its light; a back one without a flash gets no Light at all
  async a_front_camera_lights_the_screen() {
    const page = await connectedPage();
    assert.strictEqual(page.element("light").hidden, false);
    await page.click("light");
    assert.strictEqual(page.element("screen-light").hidden, false);
    assert.ok(page.element("light").classes.has("on"));
    page.element("screen-light").listeners.click();
    assert.strictEqual(page.element("screen-light").hidden, true);
    assert.ok(!page.element("light").classes.has("on"));
    await page.click("light");
    page.world.cameraSettings = { width: 1280, height: 720, frameRate: 30, facingMode: "environment" };
    await page.click("flip");
    await page.flush();
    assert.strictEqual(page.element("screen-light").hidden, true, "the screen stayed white for the back camera");
    assert.strictEqual(page.element("light").hidden, true);
  },

  // The zoom shows where the camera has one, keeps the flash and survives a new size
  async a_camera_that_zooms_gets_a_slider() {
    const plain = await connectedPage();
    assert.strictEqual(plain.element("zoom-row").hidden, true);
    const page = await connectedPage((w) => {
      w.capabilities = { torch: true, zoom: { min: 1, max: 4, step: 0.1 } };
      w.cameraSettings = { width: 1280, height: 720, frameRate: 30, facingMode: "user", zoom: 1 };
    });
    assert.strictEqual(page.world.gum[0].video.zoom, true);
    assert.strictEqual(page.element("zoom-row").hidden, false);
    await page.click("light");
    page.element("zoom").value = 50;
    page.element("zoom").listeners.input();
    await page.flush();
    assert.deepStrictEqual({ ...page.world.applied.advanced[0] }, { torch: true, zoom: 2 });
    assert.strictEqual(page.element("zoom-text").textContent, "2.0×");
    page.socket().message({ type: "config", width: 854, height: 480, fps: 30, audio: false, max_kbps: 1800 });
    await page.flush();
    assert.strictEqual(page.world.applied.advanced[0].zoom, 2, "a new size lost the zoom");
    await page.click("flip");
    assert.strictEqual(page.value("zoomAt"), null, "the other camera got this one's zoom");
  },

  // Asking for the zoom made the browser take the other camera, or it said no: opened again without asking
  async asking_for_the_zoom_never_costs_the_camera() {
    const page = await connectedPage((w) => { w.cameraSettings = { ...w.cameraSettings, facingMode: "environment" }; });
    assert.deepStrictEqual(page.world.gum.map((c) => c.video.zoom), [true, undefined]);
    assert.strictEqual(page.value("camera.readyState"), "live");
    for (const [state, zoom] of [["denied", undefined], ["granted", true]]) {
      const refused = makePage();
      const media = refused.value("navigator.mediaDevices"), open = media.getUserMedia;
      refused.value("navigator").permissions = { query: async () => ({ state }) };
      media.getUserMedia = async (c) => {
        media.getUserMedia = open;
        throw Object.assign(new Error("no"), { name: "NotAllowedError" });
      };
      await refused.click("start");
      assert.strictEqual(refused.world.gum[0].video.zoom, zoom, `with the zoom ${state}`);
      assert.strictEqual(refused.value("running"), true);
    }
  },

  // A camera with a flash turns it on, keeping the size it was asked for, and keeps it on through a new size
  async a_flash_stays_on_through_a_new_size() {
    const page = await connectedPage((w) => {
      w.capabilities = { torch: true };
      w.cameraSettings = { width: 1280, height: 720, frameRate: 30, facingMode: "environment" };
    });
    await page.click("light");
    assert.strictEqual(page.world.applied.advanced[0].torch, true);
    assert.strictEqual(page.world.applied.width.ideal, 1280, "turning the flash on dropped the size");
    assert.strictEqual(page.element("screen-light").hidden, true);
    await page.click("light");
    assert.strictEqual(page.world.applied.advanced[0].torch, false, "the flash stayed on");
    await page.click("light");
    page.socket().message({ type: "config", width: 854, height: 480, fps: 30, audio: false, max_kbps: 1800 });
    await page.flush();
    assert.strictEqual(page.world.applied.width.ideal, 854);
    assert.strictEqual(page.world.applied.advanced[0].torch, true, "a new size turned the flash off");
    await page.click("stop");
    assert.strictEqual(page.value("torchOn"), false);
    assert.strictEqual(page.element("light").hidden, true);
  },

  // Stop while the camera is still opening leaves nothing running once it opens
  async stop_while_the_camera_opens() {
    const page = makePage();
    let release;
    const gum = page.value("navigator").mediaDevices.getUserMedia;
    page.value("navigator").mediaDevices.getUserMedia = (c) => new Promise((resolve) => { release = () => resolve(gum(c)); });
    const started = page.click("start");
    await page.flush();
    page.value("stop()");
    release();
    await started;
    await page.flush();
    assert.strictEqual(page.value("camera"), null);
    assert.strictEqual(page.world.sockets.length, 0);
  },

  // One tap shows the hint and waits; a second one in time wakes the screen and leaves full screen
  async a_double_tap_wakes_the_black_screen() {
    const page = await darkPage();
    assert.strictEqual(page.element("black").hidden, false);
    assert.strictEqual(page.world.fullscreenAsks, 1);
    page.runTimer(page.value("hintTimer"));
    assert.ok(faded(page), "the hint didn't fade");
    tap(page);
    assert.strictEqual(page.element("black").hidden, false, "one tap woke it");
    assert.ok(!faded(page), "a tap didn't bring the hint back");
    tap(page);
    assert.strictEqual(page.element("black").hidden, true);
    assert.strictEqual(page.world.fullscreen, null, "full screen was left on");
  },

  // A first tap whose second never comes fades out, so the next single tap doesn't wake it
  async a_lone_tap_times_out() {
    const page = await darkPage();
    tap(page);
    page.runTimer(page.value("hintTimer"));
    assert.ok(faded(page));
    tap(page);
    assert.strictEqual(page.element("black").hidden, false, "two taps far apart woke it");
  },

  // The tap that turned the screen black doesn't count as the first of two
  async the_button_tap_is_not_half_a_double_tap() {
    const page = await darkPage();
    tap(page);
    assert.strictEqual(page.element("black").hidden, false);
  },

  // Where a page can't go full screen (iPhone) the black screen still works
  async black_screen_without_full_screen() {
    const page = await darkPage(false);
    assert.strictEqual(page.world.fullscreenAsks, 0);
    assert.strictEqual(page.element("black").hidden, false);
    tap(page);
    tap(page);
    assert.strictEqual(page.element("black").hidden, true);
  },

  // On an iPhone the black screen shows a black video in the system player, and closing the player wakes the page
  async iphone_black_screen_uses_the_video_player() {
    const page = await iphoneDarkPage();
    assert.strictEqual(page.world.videos.length, 1);
    const v = page.world.videos[0];
    assert.ok(!v.paused, "the black video wasn't playing before the tap");
    assert.ok(v.webkitDisplayingFullscreen, "the black video didn't go full screen");
    assert.strictEqual(page.world.fullscreenAsks, 0);
    v.close();
    assert.strictEqual(page.element("black").hidden, true, "closing the player didn't wake the page");
    page.click("dark");
    assert.ok(v.webkitDisplayingFullscreen, "a second Black screen didn't use the player again");
    assert.strictEqual(page.world.videos.length, 1, "a second black video was made");
  },

  // A camera preview that stops moving behind the player closes it for good; the page stays black
  async a_stalled_camera_closes_the_iphone_player() {
    const page = await iphoneDarkPage();
    const v = page.world.videos[0];
    for (let i = 0; i < 3; i++) page.runTimer(page.value("playerTimer"));
    assert.strictEqual(v.webkitDisplayingFullscreen, false, "the player stayed up over a frozen camera");
    assert.strictEqual(page.element("black").hidden, false, "closing the player for a stall woke the page");
    tap(page);
    tap(page);
    page.world.now += 1000;
    page.click("dark");
    assert.strictEqual(v.webkitDisplayingFullscreen, false, "the player was used again after a stall");
    assert.strictEqual(page.element("black").hidden, false);
  },

  // A moving camera keeps the player up
  async a_moving_camera_keeps_the_iphone_player() {
    const page = await iphoneDarkPage();
    for (let i = 0; i < 5; i++) {
      page.element("video").currentTime = i + 1;
      page.runTimer(page.value("playerTimer"));
    }
    assert.ok(page.world.videos[0].webkitDisplayingFullscreen);
  },

  // A black video that never starts playing is left alone; the black page works as usual
  async a_black_video_that_does_not_play_is_not_used() {
    const page = makePage();
    page.world.audio = false;
    page.world.videoPlays = false;
    page.value("document").fullscreenEnabled = false;
    page.element("video").webkitEnterFullscreen = () => {};
    await page.click("start");
    page.click("dark");
    assert.strictEqual(page.world.videos[0].webkitDisplayingFullscreen, false);
    assert.strictEqual(page.element("black").hidden, false);
    tap(page);
    tap(page);
    assert.strictEqual(page.element("black").hidden, true);
  },

  // If making the black video throws, Start still works and Black screen falls back to the black page
  async a_failing_black_video_leaves_start_working() {
    const page = makePage();
    page.world.audio = false;
    page.value("document").fullscreenEnabled = false;
    page.element("video").webkitEnterFullscreen = () => {};
    page.value("document").createElement = () => { throw new Error("no"); };
    await page.click("start");
    assert.strictEqual(page.value("running"), true);
    assert.strictEqual(page.element("dark").hidden, false);
    page.click("dark");
    assert.strictEqual(page.element("black").hidden, false);
  },

  // iOS pauses the video when its player closes; the next Black screen plays it and uses the player again
  async the_player_works_again_after_ios_paused_the_video() {
    const page = await iphoneDarkPage();
    const v = page.world.videos[0];
    v.close();
    v.pause();
    page.world.now += 1000;
    page.click("dark");
    assert.ok(v.webkitDisplayingFullscreen, "a paused black video kept the player from being used again");
    await page.flush();
    assert.strictEqual(v.paused, false);
  },

  // Pausing with the player's own controls resumes, so the controls fade away again
  async pausing_in_the_player_resumes() {
    const page = await iphoneDarkPage();
    const v = page.world.videos[0];
    const before = v.plays;
    v.userPause();
    await page.flush();
    assert.strictEqual(v.plays, before + 1, "a pause in the player wasn't resumed");
    assert.strictEqual(v.paused, false);
  },

  // Stop while the player is up closes it
  async stop_closes_the_iphone_player() {
    const page = await iphoneDarkPage();
    await page.click("stop");
    assert.strictEqual(page.world.videos[0].webkitDisplayingFullscreen, false);
    assert.strictEqual(page.element("black").hidden, true);
  },

  // Where the page itself can go full screen there's no black video at all
  async no_black_video_where_the_page_can_go_full_screen() {
    const page = makePage();
    page.world.audio = false;
    page.element("video").webkitEnterFullscreen = () => {};
    await page.click("start");
    page.click("dark");
    assert.strictEqual(page.world.videos.length, 0);
    assert.strictEqual(page.world.fullscreenAsks, 1);
  },

  // Stop takes the black screen and the button away
  async stop_wakes_the_black_screen() {
    const page = await darkPage();
    await page.click("stop");
    assert.strictEqual(page.element("black").hidden, true);
    assert.strictEqual(page.element("dark").hidden, true);
    assert.strictEqual(page.world.fullscreen, null);
  },

  // A wake lock the browser drops while the page is showing is asked for again, but not after Stop
  async a_dropped_wake_lock_is_asked_for_again() {
    const page = makePage();
    page.world.audio = false;
    await page.click("start");
    await page.flush();
    assert.strictEqual(page.world.locks.length, 1);
    page.world.now += 6000;
    page.world.locks[0].drop();
    await page.flush();
    assert.strictEqual(page.world.locks.length, 2, "the lock wasn't asked for again");
    await page.click("stop");
    await page.flush();
    assert.ok(page.world.locks[1].released);
    assert.strictEqual(page.world.locks.length, 2, "Stop's own release asked for a new lock");
  },

  // A lock taken back right after it was granted isn't asked for again, or a browser doing that would get asked in a loop
  async a_lock_dropped_straight_away_is_not_asked_for_again() {
    const page = makePage();
    page.world.audio = false;
    await page.click("start");
    await page.flush();
    page.world.now += 100;
    page.world.locks[0].drop();
    await page.flush();
    assert.strictEqual(page.world.locks.length, 1);
  },

  // A third quick tap after the double tap lands on whatever button is under it, and is ignored for a moment
  async a_third_tap_after_waking_does_not_press_stop() {
    const page = await darkPage();
    tap(page);
    tap(page);
    page.world.now += 100;
    await page.click("stop");
    assert.strictEqual(page.value("running"), true, "the third tap stopped the stream");
    page.world.now += 1000;
    await page.click("stop");
    assert.strictEqual(page.value("running"), false);
  },

  // Firefox's encoder steps the frame rate down for good, so its step-downs are cleared by a switch to balanced and back until Stop
  async firefox_has_its_step_downs_cleared() {
    const page = await connectedPage();
    const sender = videoSender(page.peer()), seen = [], set = sender.setParameters.bind(sender);
    sender.setParameters = async (p) => { seen.push(p.degradationPreference); return set(p); };
    page.runTimers();
    await page.flush();
    assert.deepStrictEqual(seen, ["balanced", "maintain-resolution"]);
    assert.strictEqual(sender.set.degradationPreference, "maintain-resolution");
    await page.click("stop");
    page.runTimers();
    await page.flush();
    assert.strictEqual(seen.length, 2, "cleared again after Stop");
  },

  // Chrome goes by the track's content hint and is left alone
  async chrome_has_nothing_cleared() {
    const page = makePage();
    page.value("MediaStreamTrack = class { get contentHint() { return ''; } }");
    await page.click("start");
    const socket = page.socket();
    socket.open();
    await page.flush();
    socket.message({ type: "config", width: 1280, height: 720, fps: 30, audio: false, max_kbps: 4000 });
    socket.message({ type: "answer", sdp: "answer" });
    await page.flush();
    page.peer().state("connected");
    const sender = videoSender(page.peer()), seen = [], set = sender.setParameters.bind(sender);
    sender.setParameters = async (p) => { seen.push(p.degradationPreference); return set(p); };
    page.runTimers();
    await page.flush();
    assert.deepStrictEqual(seen, []);
    assert.strictEqual(sender.set.degradationPreference, undefined);
  },

  // Safari pauses a camera that isn't in front: the page says so and doesn't call that connected
  async a_paused_capture_is_not_called_connected() {
    const page = await connectedPage();
    const track = page.value("camera");
    assert.ok(page.element("status").textContent.startsWith("Connected"));
    assert.strictEqual(page.element("resume").hidden, true);
    track.setMuted(true);
    assert.ok(page.element("status").textContent.startsWith("Capture paused"), page.element("status").textContent);
    assert.strictEqual(page.element("status").className, "warn");
    assert.strictEqual(page.element("resume").hidden, false);
    // A connection event while paused doesn't turn it back into Connected
    page.peer().state("connected");
    assert.ok(page.element("status").textContent.startsWith("Capture paused"));
    track.setMuted(false);
    assert.ok(page.element("status").textContent.startsWith("Connected"));
    assert.strictEqual(page.element("resume").hidden, true);
  },

  // Resume opens the camera again on the same connection
  async resume_reopens_the_camera() {
    const page = await connectedPage();
    const old = page.value("camera");
    old.setMuted(true);
    const asked = page.world.gum.length;
    await page.click("resume");
    await page.flush();
    assert.strictEqual(page.world.gum.length, asked + 1);
    assert.ok(old.stopped);
    assert.notStrictEqual(page.value("camera"), old);
    assert.strictEqual(page.element("resume").hidden, true);
    assert.ok(page.element("status").textContent.startsWith("Connected"));
    // The old track's late events say nothing
    old.setMuted(false);
    assert.strictEqual(page.element("resume").hidden, true);
  },

  // A camera that didn't open again is named, also after a reconnect, until Resume or a new page view gets it back
  async a_camera_that_did_not_reopen_is_not_called_streaming() {
    const page = await connectedPage();
    page.world.gumFails = "NotReadableError";
    page.value("camera").end();
    await page.flush();
    const failed = () => {
      assert.match(page.element("status").textContent, /Couldn't open the camera \(NotReadableError\)/);
      assert.strictEqual(page.element("status").className, "err");
      assert.strictEqual(page.element("resume").hidden, false);
    };
    failed();
    page.socket().closed(1006);
    page.runTimer(page.value("retryTimer"));
    page.socket().open();
    await page.flush();
    page.socket().message({ type: "config", width: 1280, height: 720, fps: 30, audio: false, max_kbps: 4000, camera: "Desk" });
    page.socket().message({ type: "answer", sdp: "answer" });
    await page.flush();
    page.peer().state("connected");
    failed();
    page.world.gumFails = null;
    await page.click("resume");
    await page.flush();
    assert.strictEqual(page.element("status").textContent, "Streaming as Desk");
    assert.strictEqual(page.element("resume").hidden, true);
    assert.strictEqual(videoSender(page.peer()).track, page.value("camera"));
  },

  // A page that can't reach the computer says why: it waits for Telescope, its link ended, or the link works
  async the_page_tells_a_lost_certificate_from_an_old_code() {
    const cases = [
      [{ fetchFails: true }, /connects by itself.*security certificate/, "warn", true],
      [{ fetchStatus: 403 }, /link doesn't work any more/, "err", false],
      [{ fetchStatus: 400 }, /video link keeps failing/, "err", true],
    ];
    for (const [world, said, kind, goesOn] of cases) {
      const page = await connectedPage();
      Object.assign(page.world, world);
      for (let i = 0; i < 4; i++) {
        page.socket().closed(1006);
        if (i < 3) page.runTimer(page.value("retryTimer"));
      }
      await page.flush();
      // The secret is never in an address
      assert.strictEqual(page.socket().url, "wss://computer:7481/ws");
      assert.deepStrictEqual([...page.socket().protocols], ["telescope", "token"]);
      assert.strictEqual(page.world.fetched.url, "/ws");
      assert.strictEqual(page.world.fetched.headers.Authorization, "Bearer token");
      assert.match(page.element("status").textContent, said);
      assert.strictEqual(page.element("status").className, kind);
      assert.strictEqual(page.value("running"), goesOn, "it retries for as long as its link can come to work");
    }
  },
};

(async () => {
  const names = process.argv.slice(2);
  if (names[0] === "--list") {
    console.log(Object.keys(scenarios).join("\n"));
    return;
  }
  // Prints each one that ended, so one that never does is missed
  for (const name of names) {
    if (!scenarios[name]) throw new Error(`no scenario called ${name}`);
    await scenarios[name]().catch((err) => {
      console.error(`${name}: ${err && err.stack || err}`);
      process.exitCode = 1;
    }).then(() => console.log(`ended ${name}`));
  }
})().then(() => process.exit(), (err) => { console.error(err && err.stack || err); process.exit(1); });
