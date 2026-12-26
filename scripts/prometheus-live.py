"""Actual subprocess HTTP smoke. No provider API keys or external web traffic.

Without arguments, verifies the manual handoff with synthetic operator input.
With --xollama EXE --models DIR, additionally starts the user's installed
xOllama in explicitly local-only mode, pinned to preinstalled Phi-4 Mini.
No model downloads, changes to global config, or existing processes are stopped.
"""
import argparse
import concurrent.futures
import http.client
import json
import os
from pathlib import Path
import secrets
import socket
import subprocess
import time

ROOT = Path(__file__).resolve().parents[1]
MANUAL = "liberty/manual-handoff-v1"
LOCAL = "liberty/local-phi4-mini"


def port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def call(p, method, path, token=None, body=None, timeout=195):
    conn = http.client.HTTPConnection("127.0.0.1", p, timeout=timeout)
    try:
        headers = {} if token is None else {"Authorization": "Bearer " + token}
        payload = None
        if body is not None:
            headers["Content-Type"] = "application/json"
            payload = json.dumps(body).encode()
        conn.request(method, path, body=payload, headers=headers)
        r = conn.getresponse()
        data = r.read().decode("utf-8")
        return r.status, dict(r.getheaders()), data
    finally:
        conn.close()


def data(r):
    return json.loads(r[2])


def wait_ready(proc, p, path, timeout=15):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        if proc.poll() is not None:
            raise RuntimeError(f"subprocess exited {proc.returncode} before readiness")
        try:
            if call(p, "GET", path, timeout=1)[0] == 200:
                return
        except OSError:
            pass
        time.sleep(.1)
    raise RuntimeError("subprocess readiness deadline exceeded")


def stop(proc):
    if proc and proc.poll() is None:
        proc.terminate()
        try:
            proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait(timeout=5)


def queue(p, operator, count):
    for _ in range(100):
        items = data(call(p, "GET", "/v1/liberty/handoffs", operator))["handoffs"]
        if len(items) == count:
            return items
        time.sleep(.05)
    raise AssertionError("pending queue did not reach expected size")


def manual(p, client, operator):
    path = "/v1/liberty/handoffs"
    assert call(p, "GET", path, client)[0] == 401
    assert call(p, "GET", "/v1/models", operator)[0] == 401
    print("PASS 1: distinct caller/operator credentials", flush=True)
    with concurrent.futures.ThreadPoolExecutor(max_workers=1) as executor:
        future = executor.submit(call, p, "POST", "/v1/responses", client,
            {"model": MANUAL, "input": "synthetic review draft", "stream": True, "store": False}, timeout=15)
        pending = queue(p, operator, 1)[0]
        assert "synthetic review draft" not in json.dumps(pending)
        uri = path + "/" + pending["id"]
        assert call(p, "POST", uri + "/submit", operator, {"text": "reply", "confirmed": True})[0] == 409
        shown = data(call(p, "POST", uri + "/review", operator))
        assert shown["messages"][0]["text"] == "synthetic review draft"
        assert call(p, "POST", uri + "/submit", operator, {"text": "reply", "confirmed": False})[0] == 400
        assert call(p, "POST", uri + "/submit", operator, {"text": "synthetic human supplied reply", "confirmed": True})[0] == 200
        status, headers, raw = future.result(timeout=10)
        assert status == 200 and headers["x-liberty-provenance"] == "human_supplied_unverified"
        events = [json.loads(line[6:]) for line in raw.splitlines() if line.startswith("data: ")]
        assert events[-1]["type"] == "response.completed"
        assert events[-1]["response"]["output"][0]["content"][0]["text"] == "synthetic human supplied reply"
        assert call(p, "POST", uri + "/submit", operator, {"text": "duplicate", "confirmed": True})[0] == 404
    print("PASS 2: real HTTP review, one-time submit, buffered Responses SSE, explicit provenance", flush=True)
    with concurrent.futures.ThreadPoolExecutor(max_workers=1) as executor:
        future = executor.submit(call, p, "POST", "/v1/chat/completions", client,
            {"model": MANUAL, "messages": [{"role": "user", "content": "cancel sample"}], "stream": True}, timeout=15)
        pending = queue(p, operator, 1)[0]
        assert call(p, "POST", "/v1/liberty/turns/" + pending["id"] + "/cancel", client)[0] == 200
        _, _, raw = future.result(timeout=10)
        assert "turn_cancelled" in raw and "[DONE]" not in raw
    queue(p, operator, 0)
    assert data(call(p, "GET", "/v1/liberty/status", client))["active_turns"] == 0
    print("PASS 3: cancellation removes real handoff and releases slot", flush=True)


def local(p, client):
    started = time.monotonic()
    status, headers, raw = call(p, "POST", "/v1/chat/completions", client, {
        "model": LOCAL, "messages": [{"role": "user", "content": "What is the output of Python print(sum([2, 3, 7]))? Answer only the integer."}],
        "stream": True, "max_tokens": 32,
    })
    assert status == 200 and headers["x-liberty-provenance"] == "local_runtime"
    frames = [line[6:] for line in raw.splitlines() if line.startswith("data: ")]
    assert frames[-1] == "[DONE]" and frames.count("[DONE]") == 1, raw[-500:]
    chunks = [json.loads(x) for x in frames[:-1]]
    text = "".join(x["choices"][0]["delta"].get("content", "") for x in chunks)
    assert text.strip() and all("error" not in chunk and chunk["model"] == LOCAL for chunk in chunks)
    assert chunks[-1]["choices"][0]["finish_reason"] in ("stop", "length")
    quality = int(text.strip() == "12")
    print(f"PASS 4: real Phi-4 Mini Chat Completions SSE, {time.monotonic()-started:.2f}s", flush=True)
    print(f"QUALITY 1: expected '12', observed {text[:160]!r}; {'correct' if quality else 'incorrect'}", flush=True)
    status, headers, raw = call(p, "POST", "/v1/responses", client, {
        "model": LOCAL, "instructions": "Answer only the integer.",
        "input": "What is the length of the Python list [9, 8, 7, 6]?",
        "store": False, "max_output_tokens": 32,
    })
    assert status == 200, raw[-500:]
    response = json.loads(raw)
    assert headers["x-liberty-provenance"] == "local_runtime" and response["usage"] is None
    assert response["model"] == LOCAL and response["status"] in ("completed", "incomplete")
    answer = response["output"][0]["content"][0]["text"]
    assert answer.strip()
    is_correct = answer.strip() == "4"
    quality += int(is_correct)
    print("PASS 5: actual Phi-4 Mini Responses nonstream", flush=True)
    print(f"QUALITY 2: expected '4', observed {answer[:160]!r}; {'correct' if is_correct else 'incorrect'}", flush=True)
    assert data(call(p, "GET", "/v1/liberty/status", client))["active_turns"] == 0
    print("PASS 6: real provider turns released", flush=True)
    print(f"MODEL ANSWER ACCURACY (two tiny diagnostic prompts, not a benchmark): {quality}/2", flush=True)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--xollama", type=Path)
    parser.add_argument("--models", type=Path)
    args = parser.parse_args()
    if bool(args.xollama) != bool(args.models):
        parser.error("Both --xollama and --models are required for actual local inference.")
    runtime = gateway = None
    log = None
    client, operator = secrets.token_hex(32), secrets.token_hex(32)
    gateway_port = port()
    flags = subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0
    # Do not inherit provider credentials or proxy settings into launched processes.
    allow = {"SYSTEMROOT", "WINDIR", "PATH", "PATHEXT", "COMSPEC", "SYSTEMDRIVE", "OS", "NUMBER_OF_PROCESSORS", "PROCESSOR_ARCHITECTURE", "USERPROFILE", "HOME", "LOCALAPPDATA", "APPDATA", "TEMP", "TMP"}
    env = {k: v for k, v in os.environ.items() if k.upper() in allow}
    env.update({"LIBERTY_LOCAL_TOKEN": client, "LIBERTY_HANDOFF_TOKEN": operator, "LIBERTY_PORT": str(gateway_port)})
    try:
        if args.xollama:
            exe = args.xollama.resolve(strict=True)
            models = args.models.resolve(strict=True)
            manifest = models / "manifests" / "registry.ollama.ai" / "library" / "phi4-mini" / "latest"
            assert manifest.is_file(), "Phi-4 Mini is not preinstalled; no model download will be attempted."
            runtime_port = port()
            if runtime_port == gateway_port:
                runtime_port = port()
            runtime_env = {k: v for k, v in env.items() if not k.startswith("LIBERTY_")}
            runtime_env.update({"XOLLAMA_HOST": f"127.0.0.1:{runtime_port}", "XOLLAMA_NO_CLOUD": "1",
                "XOLLAMA_MODELS": str(models), "XOLLAMA_NOPRUNE": "1", "XOLLAMA_NUM_PARALLEL": "1",
                "XOLLAMA_KEEP_ALIVE": "0", "XOLLAMA_CONTEXT_LENGTH": "8192",
                "XOLLAMA_ENGINE": "llamacpp"})
            log_path = ROOT / "target" / f"xollama-prometheus-{secrets.token_hex(6)}.log"
            log = log_path.open("wb")
            runtime = subprocess.Popen([str(exe), "serve"], env=runtime_env, stdout=log, stderr=subprocess.STDOUT, creationflags=flags)
            wait_ready(runtime, runtime_port, "/api/tags", timeout=30)
            tags = data(call(runtime_port, "GET", "/api/tags"))
            assert any(m.get("name") == "phi4-mini:latest" and m.get("size", 0) > 0 for m in tags["models"])
            print("Local-only xOllama subprocess ready; pinned installed Phi-4 Mini present.", flush=True)
            env.update({"LIBERTY_LOCAL_RUNTIME_PORT": str(runtime_port), "LIBERTY_LOCAL_RUNTIME_CONFIRMED": "1"})
        binary = ROOT / "target" / "debug" / ("liberty-gateway.exe" if os.name == "nt" else "liberty-gateway")
        gateway = subprocess.Popen([str(binary)], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, creationflags=flags)
        wait_ready(gateway, gateway_port, "/health")
        manual(gateway_port, client, operator)
        if args.xollama:
            local(gateway_port, client)
        print("PROMETHEUS LIVE: " + ("6/6 passed" if args.xollama else "3/3 manual handoff checks passed"), flush=True)
    finally:
        stop(gateway)
        stop(runtime)
        if log:
            log.close()


if __name__ == "__main__":
    main()
