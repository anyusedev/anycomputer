#!/usr/bin/env python3
"""Runs the whole prototype on this machine and attacks it. See README.md.

Everything is real except the public parts: Pebble, Let's Encrypt's test
server, stands in for the certificate authority, and every name resolves to
this machine.
"""

import asyncio
import json
import os
import re
import shutil
import socket
import ssl
import subprocess
import sys
import tempfile
import time
import urllib.request
from contextlib import contextmanager
from pathlib import Path

import httpx2
from cryptography import x509
from cryptography.hazmat.primitives.serialization import Encoding, PublicFormat
from mcp import Client
from mcp.client.streamable_http import streamable_http_client

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
PROTOTYPE = HERE / "target/debug/relay-prototype"
ANYCOMPUTER = ROOT / "target/debug/anycomputer"
TOKEN = "token-that-the-relay-must-not-see"
SECRET = "my-secret-password"

work = Path(tempfile.mkdtemp(prefix="relay-demo-"))
# Typed into a terminal in the top left corner, so that it leaves a file behind.
proof = work / "typed"
CLICK = ("computer_left_click", {"coordinate": [100, 100]})
TYPE = ("computer_type", {"text": f"echo {SECRET} > {proof}\n"})
SCREENSHOT = ("computer_screenshot", {})
SESSION = [SCREENSHOT, CLICK, TYPE]
failures = 0
results = []


def check(what, ok, detail=""):
    global failures
    failures += not ok
    line = f"{'PASS' if ok else 'FAIL'}  {what}" + (f" ({detail})" if detail else "")
    results.append(line)
    print(line, flush=True)


@contextmanager
def running(name, command, ready, env=None):
    """Run a program for the length of the block. Yields its log."""
    log = work / f"{name}.log"
    with log.open("w") as out:
        process = subprocess.Popen(
            [str(part) for part in command], stdout=out, stderr=subprocess.STDOUT, env={**os.environ, **(env or {})}
        )
    try:
        deadline = time.time() + 30
        while not re.search(ready, log.read_text()):
            if process.poll() is not None or time.time() > deadline:
                raise RuntimeError(f"{name} didn't start:\n{log.read_text()}")
            time.sleep(0.05)
        yield log
    finally:
        process.terminate()
        process.wait()


def free_ports(count):
    sockets = [socket.create_server(("127.0.0.1", 0)) for _ in range(count)]
    ports = [s.getsockname()[1] for s in sockets]
    for s in sockets:
        s.close()
    return ports


# Every name under the relay's domain is this machine.
real_getaddrinfo = socket.getaddrinfo


def getaddrinfo(host, *args, **kwargs):
    name = host.decode() if isinstance(host, bytes) else host
    return real_getaddrinfo("127.0.0.1" if name and name.endswith(".test") else host, *args, **kwargs)


socket.getaddrinfo = getaddrinfo


async def agent(url, root, calls):
    """An ordinary MCP client, as a cloud agent would be. Returns its results."""
    tls = ssl.create_default_context(cafile=root)
    headers = {"Authorization": f"Bearer {TOKEN}"}
    async with httpx2.AsyncClient(verify=tls, headers=headers, trust_env=False, timeout=20) as http:
        async with Client(streamable_http_client(url, http_client=http)) as client:
            return [await client.call_tool(name, arguments) for name, arguments in calls]


def attempt(url, root, calls):
    """Returns the results, or the error's text."""
    try:
        return asyncio.run(asyncio.wait_for(agent(url, root, calls), 30))
    except BaseException as error:
        while isinstance(error, BaseExceptionGroup):
            error = error.exceptions[0]
        return f"{type(error).__name__}: {error}"


def public_key(certificate):
    return certificate.public_key().public_bytes(Encoding.DER, PublicFormat.SubjectPublicKeyInfo)


def offered_key(name, port, root):
    """The key that a visitor meets, after the usual checks of the certificate."""
    tls = ssl.create_default_context(cafile=root)
    with socket.create_connection(("127.0.0.1", port), 10) as raw, tls.wrap_socket(raw, server_hostname=name) as s:
        return public_key(x509.load_der_x509_certificate(s.getpeercert(binary_form=True))), s.version()


def picture(answer):
    """The data of the screenshot that SESSION starts with."""
    return "" if isinstance(answer, str) else next((c.data for c in answer[0].content if c.type == "image"), "")


def typed():
    """Whether the terminal got the text. Forgets it, for the next time."""
    for _ in range(40):
        if proof.exists() and SECRET in proof.read_text():
            proof.unlink()
            return True
        time.sleep(0.05)
    return False


def readable(answer, folder):
    """Which parts of a session can be read in the files of a folder."""
    parts = {"token": TOKEN, "typed text": SECRET, "request": "tools/call", "picture": picture(answer)[1000:1040]}
    content = read_all(folder)
    return [what for what, text in parts.items() if text and text.encode() in content], len(content)


def read_all(folder):
    return b"".join(file.read_bytes() for file in sorted(folder.iterdir()) if file.is_file())


def main(pebble, dns_server):
    acme, management, public, computers, local, http, dns, dns_management, inner = free_ports(9)

    certificates = work / "pebble"
    certificates.mkdir()
    new = "openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 2 "
    for command in (
        "-subj /CN=test -addext basicConstraints=critical,CA:TRUE -addext keyUsage=critical,keyCertSign -keyout ca.key -out ca.pem",
        "-subj /CN=localhost -addext basicConstraints=CA:FALSE -addext subjectAltName=DNS:localhost"
        " -CA ca.pem -CAkey ca.key -keyout key.pem -out cert.pem",
    ):
        subprocess.run((new + command).split(), cwd=certificates, check=True, capture_output=True)
    config = {
        "listenAddress": f"127.0.0.1:{acme}", "managementListenAddress": f"127.0.0.1:{management}",
        "certificate": str(certificates / "cert.pem"), "privateKey": str(certificates / "key.pem"),
        "httpPort": http, "tlsPort": public, "keyAlgorithm": "ecdsa", "retryAfter": {"authz": 1, "order": 1},
        "profiles": {"default": {"description": "default", "validityPeriod": 7776000}},
    }
    (certificates / "config.json").write_text(json.dumps({"pebble": config}))
    authority = ["--authority", f"https://localhost:{acme}/dir", "--authority-root", certificates / "ca.pem"]

    seen, state, root = work / "seen", work / "computer", work / "root.pem"
    seen.mkdir()

    def relay(port, *more):
        command = [PROTOTYPE, "relay", "--public", f"127.0.0.1:{port}", "--computers", f"127.0.0.1:{computers}", *more]
        return running("relay", command, "agents on")

    def hostile(name, *more):
        command = [PROTOTYPE, "hostile", "--victim", victim, "--public", f"127.0.0.1:{public}"]
        command += ["--relay", f"127.0.0.1:{inner}", "--loot", work / name, *more]
        return running(name, command, "posing as")

    computer = [PROTOTYPE, "computer", "--relay", f"127.0.0.1:{computers}", "--state", state]
    computer += ["--anycomputer", f"127.0.0.1:{local}", *authority]

    with (
        running("dns", [
            dns_server, "-dnsserver", f"127.0.0.1:{dns}", "-management", f"127.0.0.1:{dns_management}",
            "-defaultIPv6", "", "-http01", "", "-https01", "", "-doh", "", "-tlsalpn01", "",
        ], "(?i)starting"),
        running("pebble", [pebble, "-config", certificates / "config.json", "-dnsserver", f"127.0.0.1:{dns}"],
                "(?i)listening on", {"PEBBLE_VA_NOSLEEP": "1", "PEBBLE_WFE_NONCEREJECT": "0"}),
        running("anycomputer", [ANYCOMPUTER, "http", "--port", local, "--token", TOKEN, "--no-takeover-detection"],
                "listening on"),
        running("terminal", ["xterm", "-geometry", "80x24+0+0"], ""),
    ):
        opener = urllib.request.build_opener(
            urllib.request.ProxyHandler({}),
            urllib.request.HTTPSHandler(context=ssl.create_default_context(cafile=certificates / "ca.pem")),
        )
        root.write_bytes(opener.open(f"https://localhost:{management}/roots/0").read())

        print("\nAn honest relay")
        with relay(public, "--capture", seen) as relay_log:
            with running("computer", computer, "/mcp") as log:
                victim = re.search(r"https://(\S+)/mcp", log.read_text())[1]
                url = f"https://{victim}:{public}/mcp"
                certificate = x509.load_pem_x509_certificate((state / "certificate.pem").read_bytes())
                names = certificate.extensions.get_extension_for_class(x509.SubjectAlternativeName).value
                check("the computer got a certificate for its name through the relay",
                      names.get_values_for_type(x509.DNSName) == [victim], victim)
                answer = attempt(url, root, SESSION)
                size = len(picture(answer)) * 3 // 4
                check("an ordinary MCP client takes a screenshot, clicks and types", size > 1000 and typed(),
                      f"picture of {size} bytes" if size else str(answer))
                wrong = subprocess.run(
                    ["curl", "-s", "-o", "/dev/null", "-w", "%{http_code}", "--noproxy", victim, "--cacert", root,
                     "--resolve", f"{victim}:{public}:127.0.0.1", "-H", "Authorization: Bearer wrong", url],
                    capture_output=True, text=True).stdout
                check("a stranger who knows the address is refused", wrong == "401", f"HTTP {wrong}")
                time.sleep(0.5)
                found, searched = readable(answer, seen)
                check("the relay passed on nothing readable", not found and searched > size, f"{searched} bytes")
                check("the relay does see the computer's name", victim.encode() in read_all(seen))
                genuine = public_key(certificate)
                met, version = offered_key(victim, public, root)
                check("the key that visitors meet is the computer's own", met == genuine, version)
                print("  all that the relay learned about those visits:")
                for line in relay_log.read_text().splitlines():
                    print("   ", line)
                latency(url, f"http://127.0.0.1:{local}/mcp", root)

        print("\nA relay that restarts")
        first = relay(public)
        first.__enter__()
        with running("computer", computer, "/mcp"):
            first.__exit__(None, None, None)
            with relay(public) as log:
                while "is online" not in log.read_text():
                    time.sleep(0.05)
                answer = attempt(url, root, SESSION)
                check("the computer comes back by itself", bool(picture(answer)) and typed())

        print("\nA relay that changes the traffic")
        with relay(public, "--tamper"), running("computer", computer, "/mcp") as log:
            answer = attempt(url, root, SESSION)
            check("a changed bit breaks the connection, and no request arrives",
                  isinstance(answer, str) and "POST" not in log.read_text(), str(answer)[:90])

        print("\nA relay whose owner poses as the computer")
        with relay(inner), running("computer", computer, "/mcp") as log:
            with hostile("made-up", "--self-signed"):
                answer = attempt(url, root, SESSION)
                check("with a made-up certificate: the agent refuses",
                      isinstance(answer, str) and "CERTIFICATE_VERIFY_FAILED" in answer, str(answer)[:90])
            with hostile("real", *authority):
                answer = attempt(url, root, SESSION)
                found, _ = readable(answer, work / "real")
                check("KNOWN WEAKNESS: with a real certificate for the name, it reads everything",
                      len(found) == 4 and typed(), ", ".join(found) or str(answer)[:90])
                met, _ = offered_key(victim, public, root)
                check("our own apps, which know the computer's key, can tell and refuse", met != genuine)


def latency(relayed, direct, root):
    """What the relay adds on one machine. The network between will add more."""
    async def timed(url):
        tls = ssl.create_default_context(cafile=root)
        headers = {"Authorization": f"Bearer {TOKEN}"}
        async with httpx2.AsyncClient(verify=tls, headers=headers, trust_env=False, timeout=20) as http:
            async with Client(streamable_http_client(url, http_client=http)) as client:
                times = []
                for _ in range(15):
                    start = time.perf_counter()
                    await client.call_tool("computer_cursor_position", {})
                    times.append((time.perf_counter() - start) * 1000)
                return sorted(times)[len(times) // 2]

    print(f"  median call: {asyncio.run(timed(direct)):.1f} ms direct, {asyncio.run(timed(relayed)):.1f} ms relayed")


if __name__ == "__main__":
    if len(sys.argv) != 3:
        sys.exit("usage: demo.py <pebble> <pebble-challtestsrv>")
    try:
        main(*sys.argv[1:])
        shutil.rmtree(work)
    except BaseException:
        print(f"logs are in {work}", file=sys.stderr)
        raise
    print(f"\n{len(results) - failures} of {len(results)} checks passed")
    sys.exit(failures != 0)
