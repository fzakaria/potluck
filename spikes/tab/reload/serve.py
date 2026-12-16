"""Serve the reload test to a headless Chromium and print what it reports.

usage: serve.py <page directory> <unkernel directory> <chromium>
"""

import functools
import http.server
import pathlib
import subprocess
import sys
import tempfile
import threading

TIMEOUT_SECONDS = 120
DONE = "done"

page, unkernel, chromium = sys.argv[1:]
finished = threading.Event()


class Handler(http.server.SimpleHTTPRequestHandler):
    def translate_path(self, path):
        prefix = "/unkernel/"
        if path.startswith(prefix):
            return str(pathlib.Path(unkernel) / path.removeprefix(prefix))
        return super().translate_path(path)

    # The guest's CPUs share memory, which a browser allows only to a
    # page isolated from other origins.
    def end_headers(self):
        self.send_header("Cross-Origin-Opener-Policy", "same-origin")
        self.send_header("Cross-Origin-Embedder-Policy", "require-corp")
        super().end_headers()

    def do_POST(self):
        text = self.rfile.read(int(self.headers["Content-Length"])).decode()
        self.send_response(204)
        self.end_headers()
        print(text, flush=True)
        if text == DONE:
            finished.set()

    def log_message(self, *_):
        pass


http.server.SimpleHTTPRequestHandler.extensions_map[".mjs"] = "text/javascript"
handler = functools.partial(Handler, directory=page)
server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
threading.Thread(target=server.serve_forever, daemon=True).start()

# The browser's helpers may still write as the profile is removed.
with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as profile:
    browser = subprocess.Popen(
        [
            chromium,
            "--headless=new",
            f"--user-data-dir={profile}",
            f"http://127.0.0.1:{server.server_port}/index.html",
        ],
        stderr=subprocess.DEVNULL,
    )
    ended = finished.wait(TIMEOUT_SECONDS)
    browser.terminate()
    browser.wait()

sys.exit(0 if ended else "the page never finished")
