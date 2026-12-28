"""Cameras somebody adds during the day: an app that sends its picture and sound here over SRT or RTMP, and a browser with the camera link open."""

import json
import os
import subprocess
import threading
import time
from pathlib import Path

import test_cameras
from lab import Lab, Trouble, wait

TONES, RATE = {"olive": 660, "red": 880}, 48000  # what each of them sounds like, in Hz

# A camera for the browser: test_cameras.draw() on a canvas, and a tone for its microphone
CAMERA = """
navigator.mediaDevices.getUserMedia = async (wants) => {
  const canvas = document.createElement("canvas"), tracks = [];
  if (wants.video) {
    [canvas.width, canvas.height] = [WIDTH, HEIGHT];
    const c = canvas.getContext("2d");
    const draw = () => {
      const at = Date.now() / 1000 + OFFSET, stamp = Math.floor(at * 10) & 0xFFFF;
      c.fillStyle = "rgb(COLOUR)"; c.fillRect(0, 0, WIDTH, HEIGHT);
      for (let i = 0; i < BITS; i++) {
        c.fillStyle = stamp >> (BITS - 1 - i) & 1 ? "rgb(235,235,235)" : "rgb(20,20,20)";
        c.fillRect(LEFT + i % ACROSS * CELL, TOP + Math.floor(i / ACROSS) * CELL, CELL, CELL);
      }
      c.fillStyle = "rgb(235,235,235)"; c.fillRect(Math.floor(at * 120) % (WIDTH - CELL), HEIGHT - 60, CELL, CELL);
    };
    draw(); setInterval(draw, 1000 / FPS);
    tracks.push(...canvas.captureStream(FPS).getTracks());
  }
  if (wants.audio) {
    const sound = new AudioContext(), tone = sound.createOscillator(), out = sound.createMediaStreamDestination();
    tone.frequency.value = HZ; tone.connect(out); tone.start(); tracks.push(...out.stream.getTracks());
  }
  return new MediaStream(tracks);
};"""


class Sender:
    """An app like OBS or Larix that sends H.264 and AAC to an address, and tries again whenever nobody takes it."""

    def __init__(self, colour: str, address: str, format: str):
        self.colour, self.address, self.format, self.away, self.ended = colour, address, format, False, False
        threading.Thread(target=self._run, daemon=True).start()

    def _run(self) -> None:
        while not self.ended:
            if not self.away:
                self._send()
            time.sleep(0.5)

    def _send(self) -> None:
        size, fps = f"{test_cameras.WIDTH}x{test_cameras.HEIGHT}", str(test_cameras.FPS)
        app = subprocess.Popen(["ffmpeg", "-v", "error", "-f", "rawvideo", "-pix_fmt", "rgb24", "-s", size, "-r", fps, "-i", "-", "-re", "-f", "lavfi", "-i", f"sine={TONES[self.colour]}:sample_rate={RATE}",
                                "-c:v", "libx264", "-preset", "ultrafast", "-tune", "zerolatency", "-pix_fmt", "yuv420p", "-g", fps, "-b:v", "2M", "-c:a", "aac", "-f", self.format, self.address],
                               stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        began, pictures = time.monotonic(), 0
        try:
            while not (self.away or self.ended) and app.poll() is None:
                app.stdin.write(test_cameras.draw(self.colour, time.monotonic()).tobytes())
                app.stdin.flush()
                pictures += 1
                time.sleep(max(0, began + pictures / test_cameras.FPS - time.monotonic()))
        except OSError:
            pass
        # As an app that crashes or a phone that leaves the Wi-Fi: nobody says goodbye
        app.kill()
        app.wait()

    def close(self) -> None:
        self.ended = True


class Browser:
    """A Chromium nobody sees, told what to do over a pipe. Each page is one of its tabs."""

    def __init__(self, lab: Lab):
        self.lab, self.number, self.lock = lab, 0, threading.Lock()
        program = next((p for p in ("chromium-browser", "chromium", "google-chrome") if any((Path(d) / p).exists() for d in os.environ["PATH"].split(":"))), None)
        if not program:
            raise Trouble("there's no Chromium for the browser camera, see README.md")
        theirs, self.write = os.pipe()
        self.read, answers = os.pipe()

        def pipes():
            # Chromium has fixed numbers for the two. Through higher ones first, or one lands on the other
            high = [os.dup2(fd, n) for fd, n in ((theirs, 60), (answers, 61))]
            os.dup2(high[0], 3)
            os.dup2(high[1], 4)
        lab.start("browser", program, "--headless=new", "--no-sandbox", "--disable-gpu", "--ignore-certificate-errors", "--autoplay-policy=no-user-gesture-required", "--no-first-run",
                  "--disable-features=WebRtcHideLocalIpsWithMdns", "--disable-background-timer-throttling", "--disable-renderer-backgrounding", "--disable-backgrounding-occluded-windows", "--disable-dev-shm-usage", f"--user-data-dir={lab.folder / 'browser'}", "--remote-debugging-pipe", "about:blank",
                  preexec_fn=pipes, close_fds=False)
        os.close(theirs)
        os.close(answers)
        self.heard = b""

    def tell(self, method: str, session: str = "", **what) -> dict:
        """One command, and its answer."""
        with self.lock:
            self.number += 1
            os.write(self.write, json.dumps({"id": self.number, "method": method, "params": what, **({"sessionId": session} if session else {})}).encode() + b"\0")
            while True:
                while b"\0" not in self.heard:
                    more = os.read(self.read, 1 << 20)
                    if not more:
                        raise Trouble("the browser quit")
                    self.heard += more
                line, self.heard = self.heard.split(b"\0", 1)
                answer = json.loads(line)
                if answer.get("id") == self.number:
                    if "error" in answer:
                        raise Trouble(f"the browser said no to {method}: {answer['error']['message']}")
                    return answer["result"]

    def page(self, address: str, before: str = "") -> "Page":
        """before: a script that runs ahead of the page's own."""
        target = self.tell("Target.createTarget", url="about:blank")["targetId"]
        page = Page(self, target, self.tell("Target.attachToTarget", targetId=target, flatten=True)["sessionId"])
        self.tell("Page.enable", page.session)
        if before:
            self.tell("Page.addScriptToEvaluateOnNewDocument", page.session, source=before)
        page.go(address)
        return page

    def close(self) -> None:
        self.lab.stop("browser")
        os.close(self.write)
        os.close(self.read)


class Page:
    def __init__(self, browser: Browser, target: str, session: str):
        self.browser, self.target, self.session = browser, target, session

    def go(self, address: str) -> None:
        self.browser.tell("Page.navigate", self.session, url=address)

    def ask(self, script: str):
        """What a line of script comes to on the page."""
        answer = self.browser.tell("Runtime.evaluate", self.session, expression=script, returnByValue=True, awaitPromise=True)
        if "exceptionDetails" in answer:
            raise Trouble(f"the browser's page: {answer['exceptionDetails']['exception'].get('description', '')[:200]}")
        return answer["result"].get("value")

    def close(self) -> None:
        self.browser.tell("Target.closeTarget", targetId=self.target)


class BrowserCamera:
    """Somebody's browser with the camera link open."""

    def __init__(self, browser: Browser, address: str, colour: str):
        names = {**{n: getattr(test_cameras, n) for n in ("WIDTH", "HEIGHT", "CELL", "ACROSS", "BITS", "LEFT", "TOP", "FPS")}, "HZ": TONES[colour],
                 "OFFSET": time.monotonic() - time.time(), "COLOUR": ",".join(map(str, test_cameras.COLOURS[colour]))}
        script = CAMERA
        for name, value in names.items():
            script = script.replace(name, str(value))
        self.browser, self.address, self.script, self.tab = browser, address, script, None

    @property
    def away(self) -> bool:
        return self.tab is None

    @away.setter
    def away(self, gone: bool) -> None:
        if gone and self.tab:
            self.tab.close()
            self.tab = None
        elif not gone and not self.tab:
            self.tab = self.browser.page(self.address, self.script)
            wait("The camera page's Start button", lambda: self.tab.ask("document.readyState == 'complete' && !document.getElementById('start').hidden"), 15)
            self.tab.ask("document.getElementById('start').click()")

    def says(self) -> str:
        """What the page says about its connection."""
        return self.tab.ask("document.getElementById('status').textContent")

    def close(self) -> None:
        self.away = True
