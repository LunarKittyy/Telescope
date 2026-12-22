#!/usr/bin/env python3
"""Runs in the test machine: a page that opens the camera called Telescope and writes what it got to a file."""

import sys
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path

PAGE = b"""<!doctype html><meta charset="utf-8"><title>Camera check</title><video id="v" autoplay muted></video><script>
const report = text => fetch('/', {method: 'POST', body: text});
(async () => {
  try {
    (await navigator.mediaDevices.getUserMedia({video: true})).getTracks().forEach(t => t.stop());
    const cameras = (await navigator.mediaDevices.enumerateDevices()).filter(d => d.kind === 'videoinput');
    const ours = cameras.filter(d => d.label.includes('Telescope'));
    const camera = ours[0];
    if (ours.length !== 1) return report('FAIL ' + ours.length + ' cameras called Telescope, of: ' + cameras.map(d => d.label).join(', '));
    v.srcObject = await navigator.mediaDevices.getUserMedia({video: {deviceId: {exact: camera.deviceId}}});
    await v.play();
    await new Promise(done => setTimeout(done, 3000));
    const c = new OffscreenCanvas(64, 36).getContext('2d');
    c.drawImage(v, 0, 0, 64, 36);
    const grey = c.getImageData(0, 0, 64, 36).data.filter((_, i) => i % 4 === 0);
    const mean = grey.reduce((a, b) => a + b, 0) / grey.length;
    const spread = Math.sqrt(grey.reduce((a, b) => a + (b - mean) ** 2, 0) / grey.length);
    report((spread > 20 ? 'OK ' : 'FAIL one flat colour, ') + v.videoWidth + 'x' + v.videoHeight + ' from ' + camera.label);
  } catch (e) { report('FAIL ' + e); }
})();
</script>"""


class Page(BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.end_headers()
        self.wfile.write(PAGE)

    def do_POST(self):
        length = min(int(self.headers.get("Content-Length", 0)), 4096)
        Path(sys.argv[1]).write_bytes(self.rfile.read(length))
        self.send_response(204)
        self.end_headers()

    def log_message(self, *_):
        pass


HTTPServer(("127.0.0.1", 8765), Page).serve_forever()
