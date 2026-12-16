#!/usr/bin/env python3
"""Measures each layout. Needs `oha`, `node` and a release build.

usage: bench.py <database> [seconds] [setup name ...]
"""
import json, os, subprocess, sys, time, urllib.request

HERE = os.path.dirname(os.path.abspath(__file__))
EXE = os.path.join(HERE, "../target/release/spike-layout")
PORT = "4000"
DB = sys.argv[1]
SECONDS = sys.argv[2] if len(sys.argv) > 2 else "5"
RATE = "2000"

SERVE = [EXE, "serve", "--db", DB, "--port", PORT, "--workers"]
SETUPS = {  # four runtimes each, or four processes of 16
    "node": ["node", os.path.join(HERE, "app/node.mjs"), PORT, "4", DB],
    "together": SERVE + ["4"],
    "together fresh": SERVE + ["4", "--fresh"],
    "apart 4x1": SERVE + ["4", "--apart"],
    "apart 1x4": SERVE + ["1", "--runtimes", "4", "--apart"],
    "apart 4x1 fresh": SERVE + ["4", "--apart", "--fresh"],
    "apart 4x16": SERVE + ["4", "--runtimes", "16", "--apart"],
    "apart 4x16 fresh": SERVE + ["4", "--runtimes", "16", "--apart", "--fresh"],
    "apart 4x1 overlap 16": SERVE + ["4", "--apart", "--overlap", "16"],
}
ROUTES = {
    "constant": "null",
    "validate": '{"sku":"A1","quantity":3}',
    "read1": '{"id":5}',
    "read5": '{"id":5}',
    "wait": "null",
}


def tree(root):
    rows = [line.split() for line in subprocess.check_output(["ps", "-axo", "pid=,ppid=,rss=,time="], text=True).splitlines()]
    found, grew = {str(root)}, True
    while grew:
        new = {r[0] for r in rows if r[1] in found} | found
        grew, found = len(new) > len(found), new
    return [r for r in rows if r[0] in found]


def cpu(root):
    total = 0.0
    for row in tree(root):
        parts = [float(p) for p in row[3].replace("-", ":").split(":")]
        total += sum(p * 60**i for i, p in enumerate(reversed(parts)))
    return total


def load(route, *extra, seconds=SECONDS):
    command = ["oha", "--no-tui", "--output-format", "json", "-z", f"{seconds}s", "-m", "POST", "-d", ROUTES[route], *extra]
    result = json.loads(subprocess.check_output([*command, f"http://127.0.0.1:{PORT}/{route}"], text=True))
    codes = result["statusCodeDistribution"]
    bad = sum(n for code, n in codes.items() if code != "200")
    tail = result["latencyPercentiles"]
    return result["summary"]["requestsPerSec"], tail["p50"] * 1000, tail["p99"] * 1000, sum(codes.values()), bad


print(f"{'setup':<21} {'route':<9} {'max req/s':>9} {'cpu us/req':>10} | at {RATE}/s: {'p50 ms':>6} {'p99 ms':>7} {'bad':>4}")
for name, command in SETUPS.items():
    if sys.argv[3:] and name not in sys.argv[3:]:
        continue
    server = subprocess.Popen(command, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        time.sleep(1.5)
        for route in ROUTES:
            load(route, "-c", "64", seconds="1")  # warm up
            before = cpu(server.pid)
            rate, _, _, count, bad = load(route, "-c", "64")
            used = (cpu(server.pid) - before) / count * 1e6
            paced = ["-c", "128", "-q", RATE, "--latency-correction"]
            _, p50, p99, _, bad2 = load(route, *paced)
            print(f"{name:<21} {route:<9} {rate:>9.0f} {used:>10.0f} |            {p50:>6.2f} {p99:>7.2f} {bad + bad2:>4}", flush=True)
        memory = [int(r[2]) // 1024 for r in tree(server.pid)]
        print(f"{name:<21} memory MB: {memory} total {sum(memory)}", flush=True)
    finally:
        server.terminate()
        server.wait()
        time.sleep(0.5)
