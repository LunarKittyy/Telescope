"use strict";
// Runs the headset page's script against stand-ins for the browser and checks that a picture still being decoded never comes back after black.
const assert = require("assert");
const fs = require("fs");
const vm = require("vm");

const pending = [];
const sockets = [];
let closed = 0;
const element = () => ({ getContext: () => ({ drawImage() {}, fillRect() {} }), addEventListener() {}, textContent: "", width: 0, height: 0, disabled: false });
const acks = [];
class FakeSocket {
  constructor() {
    sockets.push(this);
    this.readyState = 1;
  }
  send(text) {
    acks.push(text);
  }
}
const context = vm.createContext({
  location: { hash: "#token", host: "host" },
  document: { getElementById: element, createElement: element },
  WebSocket: FakeSocket,
  createImageBitmap: () => new Promise((resolve) => pending.push(resolve)),
  requestAnimationFrame() {},
  setTimeout() {},
  navigator: {},
  encodeURIComponent,
});
vm.runInContext(fs.readFileSync(process.argv[2], "utf8"), context);
const bitmap = () => vm.runInContext("bitmap", context);
const picture = () => ({ close() { closed++; }, width: 1, height: 1 });
const tick = () => new Promise((resolve) => setImmediate(resolve));

(async () => {
  const socket = sockets[0];
  // a picture decoded without anything in between is shown
  const first = picture();
  socket.onmessage({ data: {} });
  pending.shift()(first);
  await tick();
  assert.strictEqual(bitmap(), null, "a picture isn't shown before Telescope says so");
  socket.onmessage({ data: "show" });
  assert.strictEqual(bitmap(), first);
  assert.deepStrictEqual(acks, ["ack"], "a decoded picture is acknowledged, so the next one can be sent");

  // black arrives while a picture is decoding: the picture is dropped and closed, not shown
  socket.onmessage({ data: {} });
  socket.onmessage({ data: "blank" });
  assert.strictEqual(bitmap(), null);
  const late = picture();
  pending.shift()(late);
  await tick();
  socket.onmessage({ data: "show" });
  assert.strictEqual(bitmap(), null, "black stays");
  assert.strictEqual(closed, 2, "the shown picture and the late one were closed");

  // and black drops one that is decoded and waits to be shown
  const unshown = picture();
  socket.onmessage({ data: {} });
  pending.shift()(unshown);
  await tick();
  socket.onmessage({ data: "blank" });
  socket.onmessage({ data: "show" });
  assert.strictEqual(bitmap(), null, "black stays");
  assert.strictEqual(closed, 3);

  // the same when the socket closes, and a picture waiting behind the one decoding is dropped too
  socket.onmessage({ data: {} });
  socket.onmessage({ data: {} });
  socket.onclose();
  const lateAgain = picture();
  pending.shift()(lateAgain);
  await tick();
  assert.strictEqual(bitmap(), null);
  assert.strictEqual(pending.length, 0, "nothing decodes after the close");

  // and the next picture after black is shown as usual
  const next = picture();
  socket.onmessage({ data: {} });
  pending.shift()(next);
  await tick();
  socket.onmessage({ data: "show" });
  assert.strictEqual(bitmap(), next);

  // a picture that can't be decoded is acknowledged too, or the headset would wait for ever
  const before = acks.length;
  socket.onmessage({ data: {} });
  pending.shift()(Promise.reject(new Error("damaged")));
  await tick();
  assert.strictEqual(acks.length, before + 1, "a damaged picture is acknowledged");

  // a decoded picture that was never allowed on screen isn't shown in place of a damaged one after it
  const heldBack = picture();
  socket.onmessage({ data: {} });
  pending.shift()(heldBack);
  await tick();
  socket.onmessage({ data: {} });
  pending.shift()(Promise.reject(new Error("damaged")));
  await tick();
  socket.onmessage({ data: "show" });
  assert.strictEqual(bitmap(), next);
})().then(() => process.exit(0), (e) => {
  console.error(e);
  process.exit(1);
});
