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


def finish(name, process):
    try:
        output, _ = process.communicate("q", timeout=22)
    except subprocess.TimeoutExpired:
        process.kill()
        process.communicate()
        raise
    print(name, output.strip(), flush=True)
    results = json.loads(output)
    return (not process.returncode and results.keys() == {"dns", "http"}
            and all(data["sent"] == data["ok"] > 0 for data in results.values()))


@contextmanager
def observe(servers, project, *, recovering=False):
    jobs = {}
    bad = set()
    addresses = None
    try:
        for server in servers:
            backend = server.backend
            name = server.node["name"]
            try:
                process = subprocess.Popen(
                    [*backend.prefix, "--project", backend.project, "exec", name,
                     "--mode=non-interactive", "--", "python3", "-u", "-c", PROBE, project],
                    stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
                jobs[name] = process
                with selectors.DefaultSelector() as wait:
                    wait.register(process.stdout, selectors.EVENT_READ)
                    if not wait.select(15):
                        raise TimeoutError("no initial sample")
                expected = json.loads(process.stdout.readline())
                if addresses is not None and addresses != expected:
                    raise ValueError(f"disagrees with {addresses}")
                addresses = expected
            except (OSError, ValueError) as error:
                if not recovering:
                    raise RuntimeError(f"{name} failed its initial probe") from error
                print(name, "cannot verify continuity during recovery", error, flush=True)
                bad.add(name)
        print("serving", addresses, flush=True)
        yield
    finally:
        for name, process in jobs.items():
            try:
                if not finish(name, process):
                    bad.add(name)
            except (OSError, ValueError, KeyError, TypeError, subprocess.TimeoutExpired) as error:
                print(name, "probe failed", error, flush=True)
                bad.add(name)
    if bad:
        raise RuntimeError(f"interrupted or unverified service on {sorted(bad)}")
