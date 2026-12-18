"""Example with one image and three processes around a Redis queue.

    python /app/queue_app.py api         HTTP: GET / shows counters, POST /jobs queues a job
    python /app/queue_app.py worker      takes jobs from the queue and "works" on them
    python /app/queue_app.py scheduler   queues a job every SCHEDULE_SECONDS
    python /app/queue_app.py ready       health check of the api
    python /app/queue_app.py check ROLE  release check of one process, offline

The worker and the scheduler stop cleanly on SIGTERM: the worker finishes the
job in hand first, which is why its stop_grace_period is longer than a job.
Only the Python standard library is used; Redis is spoken directly (RESP).
"""

import json
import os
import signal
import socket
import sys
import time
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

QUEUE = "jobs"
DONE = "jobs:done"


class Redis:
    """A minimal Redis client: one connection, one command at a time."""

    def __init__(self, host, port=6379):
        self.sock = socket.create_connection((host, port), timeout=30)
        self.reader = self.sock.makefile("rb")

    def call(self, *args):
        parts = [f"*{len(args)}\r\n".encode()]
        for arg in args:
            data = str(arg).encode()
            parts.append(b"$%d\r\n%s\r\n" % (len(data), data))
        self.sock.sendall(b"".join(parts))
        return self._reply()

    def close(self):
        self.reader.close()
        self.sock.close()

    def _reply(self):
        line = self.reader.readline()
        kind, rest = line[:1], line[1:-2]
        if kind == b"+":
            return rest.decode()
        if kind == b"-":
            raise RuntimeError(rest.decode())
        if kind == b":":
            return int(rest)
        if kind == b"$":
            size = int(rest)
            return None if size < 0 else self.reader.read(size + 2)[:-2].decode()
        if kind == b"*":
            size = int(rest)
            return None if size < 0 else [self._reply() for _ in range(size)]
        raise RuntimeError(f"unexpected reply {line!r}")


def setting(name, low, high):
    """A whole number from the env_file `queue.env` of the Installation."""
    value = os.environ.get(name, "")
    if not value.isdigit() or not low <= int(value) <= high:
        raise ValueError(f"{name} in queue.env must be a number from {low} to {high}")
    return int(value)


def redis():
    deadline = time.monotonic() + 60
    while True:
        try:
            return Redis(os.environ["REDIS_HOST"])
        except OSError as error:
            if time.monotonic() > deadline:
                raise
            print(f"waiting for redis: {error}", flush=True)
            time.sleep(2)


class Stop:
    """Set by SIGTERM; the loops below finish their step and return."""

    requested = False

    @classmethod
    def install(cls):
        def handler(signum, frame):
            print("stop requested", flush=True)
            cls.requested = True

        signal.signal(signal.SIGTERM, handler)


def api():
    class Handler(BaseHTTPRequestHandler):
        def answer(self, status, value):
            body = (json.dumps(value) + "\n").encode()
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.end_headers()
            self.wfile.write(body)

        def do_GET(self):
            db = redis()
            try:
                if self.path == "/healthz":
                    value = {"redis": db.call("PING")}
                else:
                    value = {"queued": db.call("LLEN", QUEUE), "done": int(db.call("GET", DONE) or 0)}
            finally:
                db.close()
            self.answer(200, value)

        def do_POST(self):
            if self.path != "/jobs":
                self.answer(404, {"error": "POST /jobs"})
                return
            job = f"manual-{time.time():.0f}"
            db = redis()
            try:
                db.call("LPUSH", QUEUE, job)
            finally:
                db.close()
            self.answer(202, {"queued": job})

        def log_message(self, format, *args):
            if self.path != "/healthz":
                super().log_message(format, *args)

    print("api listening on :8080", flush=True)
    # PID 1 of a container has no default action for SIGTERM: without a handler
    # a stop waits for the grace period and kills the process.
    signal.signal(signal.SIGTERM, lambda signum, frame: sys.exit(0))
    ThreadingHTTPServer(("0.0.0.0", 8080), Handler).serve_forever()


def worker():
    seconds = setting("JOB_SECONDS", 0, 60)
    Stop.install()
    db = redis()
    print("worker started", flush=True)
    while not Stop.requested:
        item = db.call("BRPOP", QUEUE, 5)  # wait at most 5 s, then look at Stop again
        if item is None:
            continue
        job = item[1]
        print(f"working on {job}", flush=True)
        time.sleep(seconds)
        db.call("INCR", DONE)
        print(f"done {job}", flush=True)
    print("worker stopped", flush=True)


def scheduler():
    every = setting("SCHEDULE_SECONDS", 5, 86400)
    Stop.install()
    db = redis()
    print(f"scheduler queues a job every {every} s", flush=True)
    next_run = time.monotonic()
    while not Stop.requested:
        if time.monotonic() >= next_run:
            job = f"scheduled-{time.time():.0f}"
            db.call("LPUSH", QUEUE, job)
            print(f"queued {job}", flush=True)
            next_run += every
        time.sleep(1)
    print("scheduler stopped", flush=True)


def ready():
    with urllib.request.urlopen("http://127.0.0.1:8080/healthz", timeout=3) as response:
        if response.status != 200:
            raise SystemExit(1)


def check(role):
    """Runs without network: validate the settings this process reads."""
    if role == "worker":
        setting("JOB_SECONDS", 0, 60)
    elif role == "scheduler":
        setting("SCHEDULE_SECONDS", 5, 86400)
    elif role != "api":
        raise SystemExit(f"unknown role {role}")
    if not os.environ.get("REDIS_HOST"):
        raise SystemExit("REDIS_HOST is not set")
    print(f"{role}: configuration is valid")


if __name__ == "__main__":
    command = sys.argv[1]
    if command == "check":
        check(sys.argv[2])
    else:
        {"api": api, "worker": worker, "scheduler": scheduler, "ready": ready}[command]()
