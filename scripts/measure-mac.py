#!/usr/bin/env python3
"""Times the installed anycomputer app on a Mac, read-only, in about 75 seconds.

Start: python3 measure-mac.py
It only takes screenshots and zooms and asks where the pointer is. It presses no
keys, doesn't move the mouse, and throws every picture away at once: it prints
only times, sizes, types, processor time and memory. It doesn't start the app,
and stops at the first call that is refused, such as while control is paused.
"""
import json, statistics, subprocess, sys, time

APP = "/Applications/anycomputer.app/Contents/MacOS/"
if len(sys.argv) > 1:  # Another folder with both binaries, to try this script.
    APP = sys.argv[1]


def run(*command):
    return subprocess.run(command, capture_output=True, text=True).stdout


def seconds(clock):  # [[dd-]hh:]mm:ss.cc
    days, _, rest = clock.rpartition("-")
    total = 0.0
    for part in rest.split(":"):
        total = total * 60 + float(part)
    return total + 86400 * int(days or 0)


def processes():
    """The app and the WebKit processes that started with it: (pid, cpu seconds, MB)."""
    found = []
    for line in run("ps", "-axo", "pid=,etime=,time=,rss=,comm=").splitlines():
        pid, etime, cpu, rss, name = line.split(None, 4)
        found.append((int(pid), seconds(etime), seconds(cpu), int(rss) / 1024, name))
    app = next((p for p in found if p[4].endswith("anycomputer-app")), None)
    if not app:
        sys.exit("The app isn't running, so there is nothing to measure.")
    web = [p for p in found if "com.apple.WebKit" in p[4] and abs(p[1] - app[1]) <= 5]
    return app, web


def load(what, wait):
    before, start = processes(), time.time()
    wait()
    after, took = processes(), time.time() - start
    cpu = lambda ps: sum(p[2] for p in ps)
    print(f"{what:34} app {100 * (after[0][2] - before[0][2]) / took:5.1f}% of a core, {after[0][3]:4.0f} MB;  "
          f"its web views {100 * (cpu(after[1]) - cpu(before[1])) / took:5.1f}%, "
          f"{sum(p[3] for p in after[1]):4.0f} MB in {len(after[1])} processes", flush=True)


class Client:
    def __init__(self):
        self.id = 0
        self.process = subprocess.Popen([APP + "anycomputer", "stdio"], stdin=subprocess.PIPE,
                                        stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        self.request("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                                    "clientInfo": {"name": "measure", "version": "0"}})
        self.send({"method": "notifications/initialized"})

    def send(self, message):
        self.process.stdin.write((json.dumps({"jsonrpc": "2.0", **message}) + "\n").encode())
        self.process.stdin.flush()

    def request(self, method, params):
        self.id += 1
        self.send({"id": self.id, "method": method, "params": params})
        while line := self.process.stdout.readline():
            answer = json.loads(line)
            if answer.get("id") == self.id:
                return answer.get("result") or {"isError": True}, len(line)
        sys.exit("The bridge ended.")

    def time(self, what, tool, arguments, times):
        took = []
        for _ in range(times):
            start = time.perf_counter()
            result, size = self.request("tools/call", {"name": tool, "arguments": arguments})
            took.append((time.perf_counter() - start) * 1000)
            if result.get("isError"):
                self.process.stdin.close()
                sys.exit(f"{what}: refused, so stopping here: {str(result.get('content'))[:200]}")
        picture = next((c for c in result["content"] if c["type"] == "image"), None)
        note = f"{size / 1e6:.2f} MB, {picture['mimeType']}" if picture else ""
        print(f"{what:34} first {took[0]:6.0f} ms, median {statistics.median(took):6.1f} ms, "
              f"slowest {max(took):6.0f} ms  {note}", flush=True)


processes()
print("macOS", run("sw_vers", "-productVersion").strip(), run("sysctl", "-n", "machdep.cpu.brand_string").strip(),
      run(APP + "anycomputer", "--version").strip())
load("idle before, 10 s", lambda: time.sleep(10))
start = time.perf_counter()
client = Client()
print(f"bridge ready after {(time.perf_counter() - start) * 1000:.0f} ms")
client.time("pointer position", "computer_cursor_position", {}, 15)
load("while taking 20 screenshots", lambda: client.time("screenshot", "computer_screenshot", {}, 20))
client.time("zoom 400x225", "computer_zoom", {"region": [200, 200, 600, 425]}, 10)
load("frame and label shown, 12 s", lambda: time.sleep(12))
time.sleep(12)  # They go away 20 s after the last action.
load("idle again, 20 s", lambda: time.sleep(20))
client.process.stdin.close()
client.process.wait()
