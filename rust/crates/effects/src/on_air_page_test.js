// The sign's page with a stand-in browser whose clock runs fast.
const fs = require("fs"), vm = require("vm"), assert = require("assert");

// Opens the page on a computer that answers its requests with `answer`(how many it had before, the request), and gives what the page is and a way to let time pass
function open(answer) {
  let now = 0;
  let asked = 0;
  const timers = new Map();
  const elements = { sign: {}, note: {} };
  const document = { body: {}, getElementById: (id) => elements[id], addEventListener() {}, visibilityState: "visible" };
  function fetch(url, options) {
    const state = answer(asked++, url);
    if (state instanceof Error) return Promise.reject(state);
    if (state) return Promise.resolve({ ok: true, status: 200, json: async () => state });
    // No answer and no error either: nothing tells a browser that the other end fell asleep
    return new Promise((_, fail) => options.signal?.addEventListener("abort", () => fail(new Error("aborted"))));
  }
  const page = {
    document, fetch, AbortController, navigator: {}, location: { hash: "#token" },
    setTimeout: (run, ms) => { const id = timers.size + 1; timers.set(id, [now + ms, run]); return id; },
    clearTimeout: (id) => { if (timers.has(id)) timers.set(id, null); },
  };
  vm.runInNewContext(fs.readFileSync(process.argv[2], "utf8"), page);
  const until = async (ms) => {
    for (; now < ms; now += 1000) {
      await new Promise((resolve) => setImmediate(resolve));
      for (const [id, timer] of timers) if (timer && timer[0] <= now) { timers.set(id, null); timer[1](); }
    }
    await new Promise((resolve) => setImmediate(resolve));
  };
  return { document, until };
}

const ON = { on: true, text: "On air", note: "", seq: 1 };
const OFF = { on: false, text: "Off air", note: "", seq: 1 };

async function aComputerThatFallsAsleep() {
  const { document, until } = open((before) => before === 0 && ON);
  await until(19000);
  assert.strictEqual(document.body.className, "on", "a change can take 20 seconds to come");
  await until(60000);
  assert.strictEqual(document.body.className, "lost", "the computer has been gone for a minute");
}

async function aTelescopeThatStartsAgain() {
  // The new one counts from the start too, and only answers at once when the page doesn't have its number already
  const { document, until } = open((before, url) => before === 0 ? ON : before === 1 ? new Error("refused") : url === "/state?after=1" ? null : OFF);
  await until(4000);
  assert.strictEqual(document.body.className, "off", "the new Telescope says off");
}

aComputerThatFallsAsleep().then(aTelescopeThatStartsAgain).catch((error) => { console.error(error); process.exit(1); });
