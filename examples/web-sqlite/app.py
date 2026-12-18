"""Example application that owns its SQLite data and migrates it when it starts.

state.py keeps the example driver of the deferred state-driver contract
(docs/contracts/state-driver.md); the first release does not run it.
"""

import json
import signal
import sqlite3
import sys
import urllib.request
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path


def settings():
    value = json.loads(Path("/config/settings.json").read_text())
    if set(value) != {"message"} or not isinstance(value["message"], str):
        raise ValueError("Invalid application settings")
    return value


SCHEMA_VERSION = 1


def migrate():
    """Bring both databases to SCHEMA_VERSION; refuse data from a newer version."""
    for key in ("primary", "audit"):
        with sqlite3.connect(f"/state/{key}/data.sqlite") as db:
            version = db.execute("pragma user_version").fetchone()[0]
            if version > SCHEMA_VERSION:
                raise ValueError("Data was written by a newer application version")
            if version == 0:
                db.execute("create table entries (id integer primary key, message text not null)")
                db.execute(f"pragma user_version={SCHEMA_VERSION}")


def databases():
    for key in ("primary", "audit"):
        with sqlite3.connect(f"file:/state/{key}/data.sqlite?mode=rw", uri=True) as db:
            if db.execute("pragma user_version").fetchone()[0] != SCHEMA_VERSION:
                raise ValueError("Database is not at the expected schema version")


if __name__ == "__main__":
    settings()
    if sys.argv[1] == "serve":
        migrate()
    if sys.argv[1] != "check":
        databases()
    if sys.argv[1] == "ready":
        with urllib.request.urlopen("http://127.0.0.1:8080/", timeout=3) as response:
            assert response.status == 200
    if sys.argv[1] == "serve":

        class Handler(BaseHTTPRequestHandler):
            def do_GET(self):
                databases()
                self.send_response(200)
                self.end_headers()
                self.wfile.write(settings()["message"].encode())

        # PID 1 of a container has no default action for SIGTERM: without a
        # handler a stop waits for the grace period and kills the process.
        signal.signal(signal.SIGTERM, lambda signum, frame: sys.exit(0))
        HTTPServer(("0.0.0.0", 8080), Handler).serve_forever()
