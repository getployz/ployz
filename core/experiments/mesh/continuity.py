"""Sample actual DNS and Caddy listeners on a running verify-server fixture."""
from contextlib import contextmanager
import json
import selectors
import subprocess

PROBE = r'''
from http.client import HTTPResponse
import json
import socket
import subprocess
import sys
import threading
import time

address = json.load(open("/run/ployz/dns.json"))["listen"].split(":")[0]
name = "web." + sys.argv[1] + "-production.internal"


def dns():
    result = subprocess.run(["dig", "@" + address, name, "A", "+short", "+tries=1", "+time=2"],
                            timeout=4, capture_output=True, check=True)
    return sorted(result.stdout.decode().split())


def http():
    with socket.socket(socket.AF_UNIX) as s:
        s.settimeout(10)
        s.connect("/run/ployz/ingress/tunnel/origin.sock")
        s.sendall(b"GET / HTTP/1.1\r\nHost: mesh.ployz.test\r\nConnection: close\r\n\r\n")
        response = HTTPResponse(s)
        response.begin()
        return response.status == 200 and b"Welcome to nginx!" in response.read()


stop = threading.Event()
measurements = {}
def sample(read, expected):
    data = measurements[read.__name__] = dict(sent=0, ok=0, errors=[], max_ms=0)
    while not stop.is_set():
        started = time.monotonic()
        data["sent"] += 1
        try:
            actual = read()
            if actual == expected:
                data["ok"] += 1
            elif len(data["errors"]) < 5:
                data["errors"].append([time.time(), actual])
        except Exception as e:
            if len(data["errors"]) < 5:
                data["errors"].append([time.time(), str(e)])
        data["max_ms"] = max(data["max_ms"], round((time.monotonic() - started) * 1000, 1))
        stop.wait(.05)


expected = dns()
if not expected or not http():
    sys.exit("seed the web fixture before switching")
threads = [threading.Thread(target=sample, args=(read, result)) for read, result in [(dns, expected), (http, True)]]
for thread in threads:
    thread.start()
print(json.dumps(expected), flush=True)
sys.stdin.read(1)
stop.set()
for thread in threads:
    thread.join()
print(json.dumps(measurements), flush=True)
'''


@contextmanager
def observe(servers, project):
    jobs = {}
    addresses = None
    try:
        for server in servers:
            backend = server.backend
            name = server.node["name"]
            process = subprocess.Popen(
                [*backend.prefix, "--project", backend.project, "exec", name,
                 "--mode=non-interactive", "--", "python3", "-u", "-c", PROBE, project],
                stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
            jobs[name] = process
            with selectors.DefaultSelector() as wait:
                wait.register(process.stdout, selectors.EVENT_READ)
                if not wait.select(15):
                    raise TimeoutError("no response from " + name)
            expected = json.loads(process.stdout.readline())
            if addresses is not None and addresses != expected:
                raise RuntimeError(f"{name} disagrees with {addresses}")
            addresses = expected
        print("serving", addresses, flush=True)
        yield
    finally:
        bad = []
        for name, process in jobs.items():
            output, _ = process.communicate("q", timeout=22)
            print(name, output.strip(), flush=True)
            if process.returncode or not output or any(
                data["sent"] != data["ok"] or not data["ok"] for data in json.loads(output).values()
            ):
                bad.append(name)
        if bad:
            raise RuntimeError(f"interrupted service on {bad}")
