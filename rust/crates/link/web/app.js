// Telescope's Browser camera page: sends this device's camera and mic to the computer that served it over WebRTC.
// A WebSocket to the computer carries the offer and answer, the settings and stats. The token after # in the address is the computer's permission.
"use strict";

const HINT_SECONDS = 4;  // how long the black screen's hint stays, and how long a first tap waits for the second
const WAKE_GUARD_MS = 500;  // buttons ignore taps this soon after a double tap wakes the screen (a third tap)
const PLAYER_STALL_SECONDS = 3;  // iPhone: a camera preview frozen this long behind the black video player closes the player
const LOCK_RETRY_SECONDS = 5;  // a wake lock dropped sooner than this isn't asked for again until the page is shown again
const ICE_WAIT_MS = 2500;  // the offer goes with every address found by then; on a home network that's well under a second
const STATS_SECONDS = 2;
const DISCONNECTED_SECONDS = 5;  // a connection that says disconnected this long is set up again
const ANSWER_SECONDS = 8;  // a connect or an offer with no answer this long is given up: the computer's address may have changed
const ADAPT_RESET_SECONDS = 3;  // Firefox: how often its encoder's step-downs are cleared again (see resetAdaptation)
// A raw mic, like a USB one: the app on the computer does its own echo cancellation, noise suppression and levels
const MIC = { channelCount: 1, echoCancellation: false, noiseSuppression: false, autoGainControl: false };

const token = /^#[\w-]+$/.test(location.hash) ? location.hash.slice(1) : "";
const video = document.getElementById("video");
const statusEl = document.getElementById("status");
const noteEl = document.getElementById("note");
const LONG_NOTE = noteEl.textContent;
const rateEl = document.getElementById("rate");
const startBtn = document.getElementById("start");
const flipBtn = document.getElementById("flip");
const resumeBtn = document.getElementById("resume");
const stopBtn = document.getElementById("stop");
const darkBtn = document.getElementById("dark");
const lightBtn = document.getElementById("light");
const zoomRow = document.getElementById("zoom-row");
const zoomSlider = document.getElementById("zoom");
const zoomText = document.getElementById("zoom-text");
const screenLight = document.getElementById("screen-light");
const black = document.getElementById("black");
const wakeHint = document.getElementById("wake-hint");
const blackStatus = document.getElementById("black-status");

let config = { width: 1280, height: 720, fps: 30, audio: false, max_kbps: 4000, camera: "", stopped: false };
let facing = "user";
let camera = null;  // the video track
let cameraProblem = "";  // why the camera didn't open again, until one does
let mic = null;  // the audio track, kept apart from the camera's so a Flip or a restart never cuts it
let wantMic = false;  // the mic was allowed, so it's opened again after the browser takes it away
let torchOn = false;
let askZoom = true;  // Chrome only offers a camera's zoom to a page that asked for it as it opened the camera
let zoomAt = null;  // the zoom picked here, in the camera's own numbers, null until there is one
let zooming = false;  // the camera is still taking the last one
let mediaGen = 0;  // bumped by each open and by Stop, so a camera that opens late knows it's no longer wanted
let micError = "";
let ws = null;
let running = false;
let startTapped = false;  // Start was tapped and the computer hasn't heard: only that takes a camera live again that was stopped there
let retries = 0;
let retryTimer = null;
let openTimer = null;  // gives up a connect that hangs
let answerTimer = null;  // and an offer the computer never answers
let pc = null;
let answeredKbps = 0;  // the bitrate cap the computer's answer used, 0 until it comes
let videoSender = null;
let micSender = null;
let downTimer = null;  // a disconnected peer connection gets this long to come back
let statsTimer = null;
let adaptTimer = null;
let wakeLock = null;
let hintTimer = null;
let tapped = false;  // one tap on the black screen, waiting for the second
let wokeAt = -Infinity;
let blackVideo = null;  // iPhone: a black video shown in the system player, since pages there can't go full screen
let blackPlayed = false;  // the black video has played at least once, so it works here
let playerOff = false;  // the player stalled the camera here once, so this page load sticks to the plain black page
let leavingPlayer = false;  // the page closed the player itself and stays black
let playerTimer = null;

// The browser paused the camera (iPhone Safari does when the page isn't in front or the phone locks): nothing goes out until it resumes
function capturePaused() {
  return !!camera && camera.readyState === "live" && camera.muted === true;
}

function syncCapture() {
  resumeBtn.hidden = !running || !(capturePaused() || cameraProblem);
  if (!running) return;
  if (capturePaused()) show("Capture paused by the browser. Tap Resume with this page in front.", "warn");
  else if (pc && pc.connectionState === "connected") showConnected();
}

function showConnected() {
  if (capturePaused()) {
    show("Capture paused by the browser. Tap Resume with this page in front.", "warn");
    return;
  }
  if (cameraProblem) {
    show(cameraProblem, "err");
    return;
  }
  if (config.stopped) {
    show("Connected, but stopped on the computer. Start this camera there to go live again.");
    return;
  }
  show(config.camera ? `Streaming as ${config.camera}` : "Connected to your computer", "ok");
}

function show(text, kind) {
  statusEl.textContent = text;
  statusEl.className = kind === "err" ? "err" : kind === "warn" ? "warn" : "";
  if (kind !== "ok") rateEl.textContent = "";
  noteEl.textContent = kind === "ok" ? "Keep this page open." : LONG_NOTE;
}

// Which browser and system this is, for the name the computer gives this camera
function whoami() {
  const ua = navigator.userAgent;
  const touchMac = /Macintosh/.test(ua) && navigator.maxTouchPoints > 1;  // an iPad asks for desktop pages
  const system = /iPhone/.test(ua) ? "iPhone" : /iPad/.test(ua) || touchMac ? "iPad" : /Android/.test(ua) ? "Android"
    : /CrOS/.test(ua) ? "ChromeOS" : /Mac/.test(ua) ? "Mac" : /Windows/.test(ua) ? "Windows" : /Linux/.test(ua) ? "Linux" : "";
  const browser = /Edg(A|iOS)?\//.test(ua) ? "Edge" : /SamsungBrowser/.test(ua) ? "Samsung Internet" : /OPR\/|OPT\/|OPiOS/.test(ua) ? "Opera"
    : /Vivaldi/.test(ua) ? "Vivaldi" : /DuckDuckGo|Ddg\//.test(ua) ? "DuckDuckGo" : navigator.brave ? "Brave" : /Firefox|FxiOS/.test(ua) ? "Firefox"
    : /Chrome|CriOS/.test(ua) ? "Chrome" : /Safari/.test(ua) ? "Safari" : "";
  return { browser, system, model };
}

// Chrome and its relatives say which phone this is when asked. It's here long before Start is tapped
let model = "";
if (navigator.userAgentData && navigator.userAgentData.getHighEntropyValues) {
  navigator.userAgentData.getHighEntropyValues(["model"]).then((told) => { model = told.model || ""; }, () => {});
}

// ── Camera and mic ─────────────────────────────────────────────────────────

function videoConstraints() {
  return { facingMode: { ideal: facing }, width: { ideal: config.width }, height: { ideal: config.height },
           frameRate: { ideal: config.fps }, resizeMode: "crop-and-scale" };
}

// Asking for the zoom can make the browser prefer the other camera or refuse, so it's left out when it did
function openConstraints() {
  return askZoom ? Object.assign(videoConstraints(), { zoom: true }) : videoConstraints();
}

async function zoomAllowed() {
  try {
    return (await navigator.permissions.query({ name: "camera", panTiltZoom: true })).state !== "denied";
  } catch (_) {
    return false;
  }
}

function wrongSide(track) {
  const side = track.getSettings ? track.getSettings().facingMode : "";
  return askZoom && (side === "user" || side === "environment") && side !== facing;
}

// The first open: camera and mic in one go, so the browser asks once. Returns false when Stop or a newer open took over.
async function openMedia() {
  stopMedia();
  const gen = ++mediaGen;
  let got;
  try {
    got = await navigator.mediaDevices.getUserMedia({ video: openConstraints(), audio: MIC });
    micError = "";
  } catch (err) {
    if (gen !== mediaGen) return false;
    if (err.name === "NotAllowedError" || err.name === "NotFoundError" || err.name === "NotReadableError") {
      // Maybe it's only the mic or the zoom that's refused or missing: the camera alone still works.
      askZoom = askZoom && await zoomAllowed();
      got = await navigator.mediaDevices.getUserMedia({ video: openConstraints(), audio: false });
      micError = "The browser didn't allow the microphone.";
    } else {
      throw err;
    }
  }
  if (gen !== mediaGen) {
    for (const track of got.getTracks()) track.stop();
    return false;
  }
  const audio = got.getAudioTracks()[0];
  wantMic = !!audio;
  if (audio) useMic(audio);
  if (wrongSide(got.getVideoTracks()[0])) {
    got.getVideoTracks()[0].stop();
    askZoom = false;
    return openCamera();
  }
  useCamera(got.getVideoTracks()[0]);
  return true;
}

// Flip, a size the camera ignored, or the camera coming back: the camera alone, the mic carries on.
async function openCamera() {
  stopCamera();
  const gen = ++mediaGen;
  const got = await navigator.mediaDevices.getUserMedia({ video: openConstraints(), audio: false });
  if (gen !== mediaGen) {
    for (const track of got.getTracks()) track.stop();
    return false;
  }
  if (wrongSide(got.getVideoTracks()[0])) {
    got.getVideoTracks()[0].stop();
    askZoom = false;
    return openCamera();
  }
  useCamera(got.getVideoTracks()[0]);
  return true;
}

async function openMic() {
  const gen = mediaGen;
  try {
    const got = await navigator.mediaDevices.getUserMedia({ audio: MIC, video: false });
    if (gen !== mediaGen || !running) {
      for (const track of got.getTracks()) track.stop();
      return;
    }
    useMic(got.getAudioTracks()[0]);
    micError = "";
    sendHello();  // the computer retries its microphone once the browser's recording works again
  } catch (_) {
    if (gen !== mediaGen || !running) return;  // an old reopen failing says nothing about the new mic
    micError = "The browser couldn't record the microphone.";
    sendHello();
  }
}

function useCamera(track) {
  camera = track;
  cameraProblem = "";
  try { track.contentHint = "motion"; } catch (_) { /* older browsers */ }
  const s = track.getSettings ? track.getSettings() : {};
  if (s.facingMode === "user" || s.facingMode === "environment") facing = s.facingMode;
  video.srcObject = new MediaStream([track]);
  // A camera that doesn't say which way it faces is a laptop's or a tablet's front one
  video.classList.toggle("mirror", s.facingMode !== "environment");
  video.play().catch(() => {});
  track.addEventListener("ended", onCameraEnded);
  track.addEventListener("mute", () => { if (camera === track) syncCapture(); });
  track.addEventListener("unmute", () => { if (camera === track) syncCapture(); });
  torchOn = false;  // a camera opened again starts with its flash off
  if (!frontCamera()) screenLight.hidden = true;
  showLight();
  showZoom();
  if (zoomAt !== null) applyZoom();
  if (videoSender) videoSender.replaceTrack(track).then(applyLimits, () => {});
  syncCapture();
}

function useMic(track) {
  if (mic && mic !== track) mic.stop();
  mic = track;
  track.addEventListener("ended", () => {
    if (mic === track && running && document.visibilityState === "visible") openMic();
  });
  updateMicSender();
}

function stopCamera() {
  if (camera) camera.stop();
  camera = null;
}

function stopMedia() {
  stopCamera();
  if (mic) mic.stop();
  mic = null;
}

// The camera's own flash where it has one; a front camera without one gets the screen as its light
function hasTorch() {
  try {
    return !!(camera && camera.getCapabilities && camera.getCapabilities().torch);
  } catch (_) {
    return false;
  }
}

function frontCamera() {
  const s = camera && camera.getSettings ? camera.getSettings() : {};
  return s.facingMode !== "environment";
}

// What the camera is asked for, flash included: applyConstraints replaces everything asked before, but leaving the flash out doesn't turn it off
function cameraConstraints() {
  const extra = {};
  if (hasTorch()) extra.torch = torchOn;
  if (zoomAt !== null && zoomRange()) extra.zoom = zoomAt;
  return Object.keys(extra).length ? Object.assign(videoConstraints(), { advanced: [extra] }) : videoConstraints();
}

function zoomRange() {
  try {
    const z = camera && camera.getCapabilities && camera.getCapabilities().zoom;
    return z && z.min > 0 && z.max > z.min ? z : null;
  } catch (_) {
    return null;
  }
}

// The slider goes in even steps of magnification, 0 to 100
function showZoom() {
  const range = running && zoomRange();
  zoomRow.hidden = !range;
  if (!range) return;
  const now = Math.min(range.max, Math.max(range.min, zoomAt ?? (camera.getSettings().zoom || range.min)));
  zoomSlider.value = Math.round(100 * Math.log(now / range.min) / Math.log(range.max / range.min));
  // A phone counts from 1×, a webcam from a number like 100
  zoomText.textContent = `${(range.min >= 10 ? now / range.min : now).toFixed(1)}×`;
  zoomSlider.setAttribute("aria-valuetext", zoomText.textContent);
}

function onZoom() {
  const range = zoomRange();
  if (!range) return;
  zoomAt = range.min * Math.pow(range.max / range.min, zoomSlider.value / 100);
  showZoom();
  applyZoom();
}

// One at a time: a drag asks for far more than a camera takes, and only the newest counts
async function applyZoom() {
  if (zooming) return;
  zooming = true;
  try {
    for (let sent = null; zoomAt !== null && camera && sent !== zoomAt;) {
      sent = zoomAt;
      await camera.applyConstraints(cameraConstraints());
    }
  } catch (_) {
    zoomAt = null;  // refused: the slider goes back to where the camera is
    showZoom();
  }
  zooming = false;
}

function showLight() {
  lightBtn.hidden = !running || !camera || !(hasTorch() || frontCamera());
  lightBtn.classList.toggle("on", torchOn || !screenLight.hidden);
}

async function toggleLight() {
  if (hasTorch()) {
    torchOn = !torchOn;
    try {
      await camera.applyConstraints(cameraConstraints());
    } catch (_) {
      torchOn = !torchOn;  // refused: it stays as it was
    }
  } else {
    screenLight.hidden = !screenLight.hidden;
  }
  showLight();
}

function onCameraEnded() {
  // The camera was taken away (another app, or the page went to the background on iOS); get it back when visible.
  if (running && document.visibilityState === "visible") restartCamera();
}

async function restartCamera() {
  try {
    await openCamera();
  } catch (err) {
    if (!running || camera) return;  // stopped, or a newer open worked
    cameraProblem = cameraError(err);
    show(cameraProblem, "err");
    syncCapture();
  }
}

function cameraError(err) {
  if (err && err.name === "NotAllowedError") return "The browser didn't allow the camera. Allow it in the browser's settings, then reload.";
  if (err && err.name === "NotFoundError") return "No camera found on this device.";
  if (!window.isSecureContext || !navigator.mediaDevices) return "This page needs HTTPS to use the camera.";
  return `Couldn't open the camera (${err && err.name || "unknown error"}).`;
}

// Flip only where there's another camera to flip to
async function showFlip() {
  let cameras = 2;
  try {
    cameras = (await navigator.mediaDevices.enumerateDevices()).filter((d) => d.kind === "videoinput").length;
  } catch (_) { /* can't tell: offer it */ }
  flipBtn.hidden = !running || cameras < 2;
}

// ── Connecting ─────────────────────────────────────────────────────────────

function connect() {
  clearTimeout(retryTimer);
  // The secret goes as a subprotocol: a browser prints a failed socket's whole address in its console
  const socket = new WebSocket(`wss://${location.host}/ws`, ["telescope", token]);
  ws = socket;
  clearTimeout(openTimer);
  openTimer = setTimeout(() => abandon(socket), ANSWER_SECONDS * 1000);
  socket.onopen = () => {
    clearTimeout(openTimer);
    retries = 0;
    sendHello();
    show("Connecting the video…");
    negotiate();
  };
  socket.onmessage = (e) => {
    if (typeof e.data !== "string") return;
    let msg;
    try { msg = JSON.parse(e.data); } catch (_) { return; }
    if (msg.type === "config") applyConfig(msg);
    else if (msg.type === "answer") onAnswer(msg);
    else if (msg.type === "rtc_error") {
      clearTimeout(answerTimer);
      show(msg.message || "The computer couldn't set up the video connection.", "err");
    }
  };
  socket.onclose = (e) => closed(socket, e.code);
}

// A socket whose other end may be gone for good: closing it would wait for an answer too
function abandon(socket) {
  if (!socket) return;
  socket.onclose = null;
  socket.close();
  closed(socket, 1006);
}

function closed(socket, code) {
  if (ws !== socket) return;
  ws = null;
  clearTimeout(openTimer);
  closePeer();
  if (!running) return;
  const why = { 4000: "This camera was opened in another tab or on another device.",
                4001: "Nine cameras are streaming to your computer already. Stop one there, then tap Start.",
                4002: "This link was replaced on the computer. Copy or scan the new one to stream again." }[code];
  if (why) {
    stop();
    show(why, "warn");
    startBtn.hidden = code === 4002;  // this code can't start anything again
    return;
  }
  retries += 1;
  if (retries <= 3) show("Reconnecting…", "warn");
  if (retries > 3) explainOffline(retries);
  retryTimer = setTimeout(connect, Math.min(5000, 500 * retries));
}

// A plain request tells three failures apart: one that doesn't get through at all (Telescope isn't running, or the computer's
// address or certificate changed with its network), a link that stopped working, and one that works.
async function explainOffline(attempt) {
  let status = 0;
  const giveUp = new AbortController();
  const timer = setTimeout(() => giveUp.abort(), ANSWER_SECONDS * 1000);  // longer than a wrong link is held up for
  try {
    const headers = { Authorization: `Bearer ${token}` };  // not in the address either
    status = (await fetch("/ws", { headers, cache: "no-store", signal: giveUp.signal })).status;
  } catch (_) { /* nothing answers */ }
  clearTimeout(timer);
  if (!running) return;
  if (status !== 403 && (ws || retries !== attempt)) return;
  if (status === 403) {
    stop();  // it won't come back: New link or the camera's removal ended it
    startBtn.hidden = true;
    show("This link doesn't work any more. Copy or scan the new one from Telescope on the computer.", "err");
  } else if (status) {
    show("The computer answers but the video link keeps failing. Stop and start the camera on the computer, then reload this page.", "err");
  } else {
    show("Waiting for Telescope on the computer. This page connects by itself once it runs. If it's running already, reload this page: its address or security certificate may have changed.", "warn");
  }
}

function sendHello() {
  send({ type: "hello", ...whoami(), mic_error: micError, tapped: startTapped });
}

function send(msg) {
  if (ws && ws.readyState === WebSocket.OPEN) ws.send(JSON.stringify(msg));
}

function applyConfig(msg) {
  const changed = msg.width !== config.width || msg.height !== config.height || msg.fps !== config.fps;
  const named = (msg.camera || "") !== (config.camera || "") || !!msg.stopped !== config.stopped;
  config = { width: msg.width | 0 || 1280, height: msg.height | 0 || 720, fps: msg.fps | 0 || 30, audio: !!msg.audio,
             max_kbps: msg.max_kbps | 0 || 4000, camera: typeof msg.camera === "string" ? msg.camera : "", stopped: !!msg.stopped };
  if (named && pc && pc.connectionState === "connected") showConnected();
  updateMicSender();
  if (changed && camera) resize();
  else applyLimits();
  // The cap went into the answer and the computer's feedback, so a new one takes a new offer
  if (pc && answeredKbps && answeredKbps !== config.max_kbps) negotiate();
}

// A new size or rate: the camera is asked for it, and opened again where the browser ignores that (Safari often does).
async function resize() {
  const track = camera;
  try {
    await track.applyConstraints(cameraConstraints());
  } catch (_) { /* reopened below */ }
  const s = track.getSettings ? track.getSettings() : {};
  const near = (a, b, within) => !a || Math.abs(a - b) < within;
  const fits = near(Math.max(s.width, s.height), Math.max(config.width, config.height), 64) && near(s.frameRate, config.fps, 5);
  if (track === camera && !fits && running) await restartCamera();
  applyLimits();
}

// ── WebRTC ─────────────────────────────────────────────────────────────────

async function negotiate() {
  closePeer();
  const socket = ws;
  const peer = new RTCPeerConnection({ iceServers: [], bundlePolicy: "max-bundle" });  // the local network only
  pc = peer;
  const vt = peer.addTransceiver(camera || "video", { direction: "sendonly" });
  videoSender = vt.sender;
  preferCodecs(vt);
  micSender = peer.addTransceiver("audio", { direction: "sendonly" }).sender;
  updateMicSender();
  peer.onconnectionstatechange = () => onPeerState(peer);
  try {
    await peer.setLocalDescription(await peer.createOffer());
    await iceGathered(peer);
  } catch (err) {
    if (pc === peer) show(`This browser couldn't set up the video connection (${err.name || err}).`, "err");
    return;
  }
  if (pc !== peer || ws !== socket) return;  // superseded while the addresses were gathered
  send({ type: "offer", sdp: peer.localDescription.sdp });
  clearTimeout(answerTimer);
  answerTimer = setTimeout(() => abandon(socket), ANSWER_SECONDS * 1000);
}

function iceGathered(peer) {
  if (peer.iceGatheringState === "complete") return Promise.resolve();
  return new Promise((resolve) => {
    const timer = setTimeout(resolve, ICE_WAIT_MS);
    peer.addEventListener("icegatheringstatechange", () => {
      if (peer.iceGatheringState !== "complete") return;
      clearTimeout(timer);
      resolve();
    });
  });
}

// H.264 first (the device's hardware encoder; the computer decodes Constrained Baseline and Baseline), then VP8
function preferCodecs(transceiver) {
  if (typeof transceiver.setCodecPreferences !== "function" || !RTCRtpSender.getCapabilities) return;
  const rank = (c) => {
    const type = c.mimeType.toLowerCase(), fmtp = c.sdpFmtpLine || "";
    if (type === "video/h264" && /packetization-mode=1/.test(fmtp)) {
      if (/profile-level-id=42e0/i.test(fmtp)) return 0;
      if (/profile-level-id=4200/i.test(fmtp)) return 1;
    }
    if (type === "video/vp8") return 2;
    return 3;  // rtx, red, ulpfec, other H.264 profiles and codecs the computer doesn't decode
  };
  try {
    const codecs = RTCRtpSender.getCapabilities("video").codecs;
    transceiver.setCodecPreferences([...codecs].sort((a, b) => rank(a) - rank(b)));
  } catch (_) { /* the browser's own order */ }
}

async function onAnswer(msg) {
  clearTimeout(answerTimer);
  startTapped = false;
  const peer = pc;
  if (!peer || typeof msg.sdp !== "string") return;
  try {
    await peer.setRemoteDescription({ type: "answer", sdp: msg.sdp });
  } catch (err) {
    if (pc === peer) show(`The video connection didn't start (${err.name || err}).`, "err");
    return;
  }
  if (pc === peer) answeredKbps = msg.max_kbps | 0;
  applyLimits();
}

function onPeerState(peer) {
  if (pc !== peer) return;
  clearTimeout(downTimer);
  const state = peer.connectionState;
  if (state === "connected") {
    showConnected();
    clearInterval(statsTimer);
    statsTimer = setInterval(sendStats, STATS_SECONDS * 1000);
  } else if (state === "failed") {
    show("Reconnecting…", "warn");
    negotiate();
  } else if (state === "disconnected") {
    show("Reconnecting…", "warn");
    downTimer = setTimeout(() => { if (pc === peer && peer.connectionState !== "connected") negotiate(); },
                           DISCONNECTED_SECONDS * 1000);
  }
}

function closePeer() {
  clearTimeout(downTimer);
  clearTimeout(answerTimer);
  clearInterval(statsTimer);
  clearInterval(adaptTimer);
  adaptTimer = null;
  const peer = pc;
  pc = videoSender = micSender = null;
  answeredKbps = 0;
  if (peer) {
    peer.onconnectionstatechange = null;
    try { peer.close(); } catch (_) { /* already closed */ }
  }
}

function updateMicSender() {
  if (!micSender) return;
  const track = config.audio && mic && mic.readyState === "live" ? mic : null;
  if (micSender.track !== track) micSender.replaceTrack(track).catch(() => {});
}

// The computer's limits for the encoder; a camera that delivers more than asked is scaled down here, not on the computer
async function applyLimits() {
  const sender = videoSender;
  if (!sender || !camera) return;
  try {
    const params = sender.getParameters();
    if (!params.encodings || !params.encodings.length) return;  // before the answer: applied again after it
    const s = camera.getSettings ? camera.getSettings() : {};
    const long = Math.max(s.width || 0, s.height || 0);
    const enc = params.encodings[0];
    enc.maxBitrate = config.max_kbps * 1000;
    enc.maxFramerate = config.fps;
    enc.scaleResolutionDownBy = long > 0 ? Math.max(1, long / Math.max(config.width, config.height)) : 1;
    // Firefox has no contentHint and steps a camera's size down by itself. Chrome goes by the hint
    const noHint = typeof MediaStreamTrack === "undefined" || !("contentHint" in MediaStreamTrack.prototype);
    if (noHint) params.degradationPreference = "maintain-resolution";
    await sender.setParameters(params);
    if (noHint && sender === videoSender && !adaptTimer) adaptTimer = setInterval(resetAdaptation, ADAPT_RESET_SECONDS * 1000);
    console.log("Encoder limits set:", JSON.stringify(sender.getParameters()));
  } catch (err) {
    console.warn("The browser refused the encoder limits:", err);  // its defaults are fine
  }
}

// Firefox reads its encoder's one frame of delay as overload and steps the rate down for good; a switch to balanced and back clears that
async function resetAdaptation() {
  const sender = videoSender;
  if (!sender) return;
  try {
    for (const preference of ["balanced", "maintain-resolution"]) {
      const params = sender.getParameters();
      params.degradationPreference = preference;
      await sender.setParameters(params);
    }
  } catch (_) { /* a limit being set at the same moment: the next round does it */ }
}

async function sendStats() {
  const sender = videoSender;
  if (!sender) return;
  let out = null;
  try {
    (await sender.getStats()).forEach((r) => {
      if (r.type === "outbound-rtp" && r.kind !== "audio" && r.frameWidth) out = r;
    });
  } catch (_) { return; }
  if (!out || sender !== videoSender) return;
  const fps = Math.round(out.framesPerSecond || 0);
  const limit = out.qualityLimitationReason === "cpu" || out.qualityLimitationReason === "bandwidth" ? out.qualityLimitationReason : "";
  rateEl.textContent = config.stopped ? "" : `${out.frameWidth}×${out.frameHeight}` + (fps ? ` at ${fps} fps` : "");
  send({ type: "stats", width: out.frameWidth, height: out.frameHeight, fps, limit });
}

// ── Screen ─────────────────────────────────────────────────────────────────

async function keepAwake() {
  try {
    if ("wakeLock" in navigator && document.visibilityState === "visible") {
      const lock = await navigator.wakeLock.request("screen");
      const since = performance.now();
      lock.addEventListener("release", () => {
        if (wakeLock !== lock) return;
        wakeLock = null;
        const lasted = performance.now() - since > LOCK_RETRY_SECONDS * 1000;  // else a browser taking it straight back would loop
        if (running && lasted && document.visibilityState === "visible") keepAwake();  // the browser let go of it (battery saver)
      });
      if (running) wakeLock = lock;
      else lock.release().catch(() => {});  // Stop came while it was being granted
    }
  } catch (_) {
    wakeLock = null;  // not offered here (low battery, older browser); the note asks to keep the screen on
  }
}

document.addEventListener("visibilitychange", () => {
  if (!running || document.visibilityState !== "visible") return;
  keepAwake();
  if (!camera || camera.readyState === "ended") restartCamera();
  else syncCapture();
  if (wantMic && (!mic || mic.readyState === "ended")) openMic();
  if (!ws) connect();
  else if (pc && pc.connectionState === "failed") negotiate();
});

// Black screen: everything off but the camera, with the phone's bars hidden too where the browser allows it.
function pageFullscreen() {
  return !!(document.fullscreenEnabled || document.webkitFullscreenEnabled);
}

// Played (muted, tiny, invisible) from Start on to be ready within the Black screen tap; anything unexpected leaves it off.
function prepareBlackVideo() {
  if (pageFullscreen() || typeof video.webkitEnterFullscreen !== "function") return;
  if (blackVideo) {
    blackVideo.play().catch(() => {});
    return;
  }
  let v = null;
  try {
    const frame = document.createElement("canvas");
    if (typeof frame.captureStream !== "function") return;
    frame.width = frame.height = 16;
    const stream = frame.captureStream(1);
    const g = frame.getContext("2d");
    g.fillStyle = "#000";
    g.fillRect(0, 0, 16, 16);
    v = document.createElement("video");
    if (typeof v.webkitEnterFullscreen !== "function") return;
    v.muted = true;
    v.playsInline = true;
    v.setAttribute("playsinline", "");
    v.className = "black-video";
    v.srcObject = stream;
    v.addEventListener("webkitendfullscreen", onPlayerClosed);
    v.addEventListener("playing", () => { blackPlayed = true; });
    v.addEventListener("pause", () => { if (v.webkitDisplayingFullscreen) v.play().catch(() => {}); });  // paused, the player keeps its controls up
    document.body.appendChild(v);
    v.play().catch(() => {});
    blackVideo = v;
  } catch (_) {
    if (v && v.parentNode) v.parentNode.removeChild(v);
  }
}

function playerReady() {
  return !!blackVideo && !playerOff && blackPlayed && blackVideo.readyState >= 2;
}

function onPlayerClosed() {
  clearTimeout(playerTimer);
  if (leavingPlayer) {
    leavingPlayer = false;
    if (!black.hidden) showHint();
    return;
  }
  if (!black.hidden) wake();  // closing the player is the double tap here
}

// While the player is up, the camera preview has to keep moving; if it stalls, the player goes and doesn't come back.
function watchPlayer(last, still) {
  playerTimer = setTimeout(() => {
    if (!blackVideo || !blackVideo.webkitDisplayingFullscreen) return;
    const now = video.currentTime;
    if (now !== last) {
      watchPlayer(now, 0);
      return;
    }
    if (still + 1 < PLAYER_STALL_SECONDS) {
      watchPlayer(last, still + 1);
      return;
    }
    playerOff = true;
    leavingPlayer = true;
    try { blackVideo.webkitExitFullscreen(); } catch (_) { leavingPlayer = false; }
  }, 1000);
}

function goDark() {
  black.hidden = false;
  tapped = false;
  showHint();
  const root = document.documentElement;
  const enter = root.requestFullscreen || root.webkitRequestFullscreen;
  if (enter && pageFullscreen()) {
    Promise.resolve(enter.call(root)).catch(() => {});
  } else if (playerReady()) {
    try {
      blackVideo.play().catch(() => {});  // iOS pauses a video when its player closes
      blackVideo.webkitEnterFullscreen();
      watchPlayer(video.currentTime, 0);
    } catch (_) { /* refused: the black page still works */ }
  }
}

function wake() {
  black.hidden = true;
  tapped = false;
  clearTimeout(hintTimer);
  clearTimeout(playerTimer);
  if (blackVideo && blackVideo.webkitDisplayingFullscreen) {
    try { blackVideo.webkitExitFullscreen(); } catch (_) { /* already closing */ }
  }
  const leave = document.exitFullscreen || document.webkitExitFullscreen;
  if (leave && (document.fullscreenElement || document.webkitFullscreenElement)) {
    Promise.resolve(leave.call(document)).catch(() => {});
  }
}

function showHint() {
  blackStatus.textContent = statusEl.textContent;
  wakeHint.classList.toggle("faded", false);
  clearTimeout(hintTimer);
  hintTimer = setTimeout(() => {
    tapped = false;
    wakeHint.classList.toggle("faded", true);
  }, HINT_SECONDS * 1000);
}

const justWoke = () => performance.now() - wokeAt < WAKE_GUARD_MS;

black.addEventListener("click", () => {
  if (tapped) {
    wokeAt = performance.now();
    wake();
    return;
  }
  tapped = true;
  showHint();
});

// ── Buttons ────────────────────────────────────────────────────────────────

async function start() {
  if (!token) {
    show("This address is missing its code. Scan the code on the computer again.", "err");
    return;
  }
  if (!window.isSecureContext || !navigator.mediaDevices) {
    show(cameraError(null), "err");
    return;
  }
  if (typeof RTCPeerConnection !== "function") {
    show("This browser can't send video. Try another browser, or update this one.", "err");
    return;
  }
  startBtn.disabled = true;
  show("Opening the camera…");
  try {
    if (!await openMedia()) return;
  } catch (err) {
    stopMedia();  // the mic can be open already
    startBtn.disabled = false;
    show(cameraError(err), "err");
    return;
  }
  running = startTapped = true;
  prepareBlackVideo();
  startBtn.hidden = true;
  stopBtn.hidden = darkBtn.hidden = false;
  showFlip();
  showLight();
  showZoom();
  keepAwake();
  show("Connecting…");
  connect();
}

function stop() {
  running = false;
  cameraProblem = "";
  mediaGen++;
  clearTimeout(retryTimer);
  const socket = ws;
  ws = null;
  closePeer();
  if (socket) socket.close(1000);
  stopMedia();
  wantMic = false;
  if (wakeLock) wakeLock.release().catch(() => {});
  wakeLock = null;
  video.srcObject = null;
  startBtn.hidden = false;
  startBtn.disabled = false;
  flipBtn.hidden = stopBtn.hidden = darkBtn.hidden = resumeBtn.hidden = true;
  torchOn = false;
  screenLight.hidden = true;
  zoomAt = null;
  showLight();
  showZoom();
  wake();
  if (blackVideo) blackVideo.pause();
  show("Stopped. Tap Start to use this camera again.");
}

startBtn.addEventListener("click", start);
lightBtn.addEventListener("click", () => { if (!justWoke()) toggleLight(); });
zoomSlider.addEventListener("input", onZoom);
screenLight.addEventListener("click", () => {
  screenLight.hidden = true;
  showLight();
});
stopBtn.addEventListener("click", () => { if (!justWoke()) stop(); });
resumeBtn.addEventListener("click", async () => {
  if (justWoke()) return;
  resumeBtn.disabled = true;
  await restartCamera();
  resumeBtn.disabled = false;
});
darkBtn.addEventListener("click", () => { if (!justWoke()) goDark(); });
flipBtn.addEventListener("click", async () => {
  if (justWoke()) return;
  facing = facing === "user" ? "environment" : "user";
  zoomAt = null;  // the other camera has a zoom of its own
  flipBtn.disabled = true;
  await restartCamera();
  flipBtn.disabled = false;
});

if (!token) show("This address is missing its code. Scan the code on the computer again.", "err");
