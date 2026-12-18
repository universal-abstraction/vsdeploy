"""Example API with a Postgres database.

One file, three entry points (the manifest picks one per use):

    python /app/app.py serve   the API: migrates the database, then answers HTTP
    python /app/app.py ready   the health check: asks the running API for /healthz
    python /app/app.py check   the release check: validates configuration offline

The application owns its schema: `serve` applies the migrations below under a
Postgres advisory lock before it answers, so a new Release migrates on its
first start. Add a migration by appending to MIGRATIONS; never edit one that a
deployed Release has applied.
"""

import os
import signal
import sys
import time
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

PASSWORD_FILE = Path("/config/db-password")
MIGRATIONS = [
    (1, "CREATE TABLE visits (id bigserial PRIMARY KEY, at timestamptz NOT NULL DEFAULT now())"),
]
LOCK = 4242


def greeting():
    """GREETING comes from the env_file `app.env` of the Installation."""
    value = os.environ.get("GREETING", "").strip()
    if not value or len(value) > 200:
        raise ValueError("GREETING in app.env must be 1 to 200 characters")
    return value


def password():
    """The password file is shared with the database service."""
    value = PASSWORD_FILE.read_text().strip()
    if len(value) < 12 or value.startswith("CHANGEME"):
        raise ValueError("set a real password of at least 12 characters in db-password")
    return value


def connect():
    import pg8000.native

    return pg8000.native.Connection(
        user=os.environ["DB_USER"],
        password=password(),
        host=os.environ["DB_HOST"],
        database=os.environ["DB_NAME"],
        timeout=10,
    )


def migrate(db):
    db.run("SELECT pg_advisory_lock(:lock)", lock=LOCK)
    try:
        db.run("CREATE TABLE IF NOT EXISTS schema_version (version integer NOT NULL)")
        rows = db.run("SELECT coalesce(max(version), 0) FROM schema_version")
        current = rows[0][0]
        for version, statement in MIGRATIONS:
            if version > current:
                db.run("BEGIN")
                db.run(statement)
                db.run("INSERT INTO schema_version VALUES (:v)", v=version)
                db.run("COMMIT")
                print(f"applied migration {version}", flush=True)
    finally:
        db.run("SELECT pg_advisory_unlock(:lock)", lock=LOCK)


def serve():
    text = greeting()
    deadline = time.monotonic() + 60
    while True:
        try:
            db = connect()
            break
        except Exception as error:  # the driver wraps socket errors in its own types
            if time.monotonic() > deadline:
                raise
            print(f"waiting for the database: {error}", flush=True)
            time.sleep(2)
    migrate(db)
    db.close()

    class Handler(BaseHTTPRequestHandler):
        def do_GET(self):
            conn = connect()
            try:
                if self.path == "/healthz":
                    conn.run("SELECT 1")
                    body = b"ok\n"
                else:
                    conn.run("INSERT INTO visits DEFAULT VALUES")
                    count = conn.run("SELECT count(*) FROM visits")[0][0]
                    body = f"{text} (visit {count})\n".encode()
            finally:
                conn.close()
            self.send_response(200)
            self.send_header("Content-Type", "text/plain; charset=utf-8")
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, format, *args):
            if self.path != "/healthz":
                super().log_message(format, *args)

    print("listening on :8080", flush=True)
    # PID 1 of a container has no default action for SIGTERM: without a handler
    # a stop waits for the grace period and kills the process.
    signal.signal(signal.SIGTERM, lambda signum, frame: sys.exit(0))
    ThreadingHTTPServer(("0.0.0.0", 8080), Handler).serve_forever()


def ready():
    with urllib.request.urlopen("http://127.0.0.1:8080/healthz", timeout=3) as response:
        if response.status != 200:
            raise SystemExit(1)


def check():
    """Runs without network: validate what can be validated offline."""
    greeting()
    password()
    import pg8000.native  # noqa: F401  the driver is installed in the image

    print("configuration is valid")


if __name__ == "__main__":
    {"serve": serve, "ready": ready, "check": check}[sys.argv[1]]()
