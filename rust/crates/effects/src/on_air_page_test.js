// The sign's page with a stand-in browser whose clock runs fast: the computer goes to sleep while the page waits for the next change.
const fs = require("fs"), vm = require("vm"), assert = require("assert");

let now = 0;
let asked = 0;
const timers = new Map();
const elements = { sign: {}, note: {} };
const document = { body: {}, getElementById: (id) => elements[id], addEventListener() {}, visibilityState: "visible" };
function fetch(url, options) {
  asked += 1;
  if (asked === 1) return Promise.resolve({ ok: true, status: 200, json: async () => ({ on: true, text: "On air", note: "", seq: 1 }) });
  // No answer and no error either: nothing tells a browser that the other end fell asleep
  return new Promise((_, fail) => options.signal?.addEventListener("abort", () => fail(new Error("aborted"))));
}
const page = {
  document, fetch, AbortController, navigator: {}, location: { hash: "#token" },
  setTimeout: (run, ms) => { const id = timers.size + 1; timers.set(id, [now + ms, run]); return id; },
  clearTimeout: (id) => { if (timers.has(id)) timers.set(id, null); },
};
vm.runInNewContext(fs.readFileSync(process.argv[2], "utf8"), page);

(async () => {
  const until = async (ms) => {
    for (; now < ms; now += 1000) {
      await new Promise((resolve) => setImmediate(resolve));
      for (const [id, timer] of timers) if (timer && timer[0] <= now) { timers.set(id, null); timer[1](); }
    }
    await new Promise((resolve) => setImmediate(resolve));
  };
  await until(19000);
  assert.strictEqual(document.body.className, "on", "a change can take 20 seconds to come");
  await until(60000);
  assert.strictEqual(document.body.className, "lost", "the computer has been gone for a minute");
})().catch((error) => { console.error(error); process.exit(1); });
