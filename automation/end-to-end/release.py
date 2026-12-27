"""The project's download page for the app in the lab, over HTTPS: as fast as it's told to be, cut off or not there at all."""

import http.server
import ssl
import threading
import time
from pathlib import Path

from lab import Trouble, run

HOST = "github.com"


class Release:
    def __init__(self, folder: Path, files: list):
        """Nobody answers until `open`. files are served by their names, whatever the folder in the address."""
        self.files, self.folder = {f.name: f for f in files}, folder / "release"
        self.folder.mkdir(exist_ok=True)
        # Bytes a second, how much of a file is sent before the connection ends, and every request
        self.speed, self.cut, self.asked, self.server = None, 1.0, [], None
        path = lambda name: self.folder / name
        curve = ("-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes", "-days", "2")
        for made in (run("openssl", "req", "-x509", *curve, "-subj", "/CN=The lab", "-keyout", path("ca-key.pem"), "-out", path("ca.pem")),
                     run("openssl", "req", "-x509", *curve, "-CA", path("ca.pem"), "-CAkey", path("ca-key.pem"), "-subj", f"/CN={HOST}", "-addext", f"subjectAltName=DNS:{HOST}",
                         "-addext", "basicConstraints=critical,CA:FALSE", "-keyout", path("key.pem"), "-out", path("certificate.pem"))):
            if made.returncode:
                raise Trouble(f"openssl made no certificate: {made.stderr[-200:]}")
        self.env = {"SSL_CERT_FILE": str(path("ca.pem"))}
        self.tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        self.tls.load_cert_chain(path("certificate.pem"), path("key.pem"))
        hosts = self.folder / "hosts"
        hosts.write_text(f"127.0.0.1 localhost {HOST}\n")
        run("mount", "--bind", hosts, "/etc/hosts", check=True)

    def open(self, speed: float | None = None, cut: float = 1.0) -> None:
        self.speed, self.cut = speed, cut
        if self.server:
            return
        release = self

        class Answer(http.server.BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_GET(self):
                file = release.files.get(self.path.rsplit("/", 1)[1])
                release.asked.append(self.path)
                if not file:
                    return self.send_error(404)
                data = file.read_bytes()
                self.send_response(200)
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                try:
                    for at in range(0, int(len(data) * release.cut), 1 << 16):
                        self.wfile.write(data[at:min(at + (1 << 16), int(len(data) * release.cut))])
                        if release.speed:
                            time.sleep((1 << 16) / release.speed)
                except OSError:
                    pass
        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 443), Answer)
        self.server.daemon_threads = True
        self.server.socket = self.tls.wrap_socket(self.server.socket, server_side=True)
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def close(self) -> None:
        if self.server:
            self.server.shutdown()
            self.server.server_close()
            self.server = None
