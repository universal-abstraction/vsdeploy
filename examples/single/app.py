"""A tiny application; config validation belongs to the application."""

import json
import signal
import sys
import urllib.request
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path


def settings():
    value = json.loads(Path("/config/settings.json").read_text())
    if set(value) != {"message"} or not isinstance(value["message"], str):
        raise ValueError("Invalid application settings")
    return value


if __name__ == "__main__":
    settings()
    if sys.argv[1] == "ready":
        with urllib.request.urlopen("http://127.0.0.1:8080/", timeout=3) as response:
            assert response.status == 200
    if sys.argv[1] == "serve":

        class Handler(BaseHTTPRequestHandler):
            def do_GET(self):
                data = settings()["message"].encode()
                self.send_response(200)
                self.end_headers()
                self.wfile.write(data)

        # PID 1 of a container has no default action for SIGTERM: without a
        # handler a stop waits for the grace period and kills the process.
        signal.signal(signal.SIGTERM, lambda signum, frame: sys.exit(0))
        HTTPServer(("0.0.0.0", 8080), Handler).serve_forever()
