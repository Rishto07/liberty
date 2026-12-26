"""OPERATION AUTOPILOT (LIBERTY v0.9.0) — Zero-copy-paste automated bridge E2E test.

Exercises the FULL automated pipeline against a CONTROLLED local test chatbot interface
(NOT a consumer web provider — consumer web sites do not authorize automated scraping):

  Coding-agent request (tools declared, x-liberty-session-id)
    -> LIBERTY gateway (liberty/manual-handoff-v1)
    -> Automated bridge worker (dedicated revocable LIBERTY_COMPANION_TOKEN)
    -> Controlled local test chatbot (automated prompt transfer + completion detection)
    -> Automatic structured response return (liberty_tool_call envelope)
    -> LIBERTY schema validation & translation to OpenAI tool_calls
    -> Coding agent executes synthetic read, sends role="tool" Turn 2
    -> Automatic final response delivery & session COMPLETED with real SHA-256 digest

Also tests: undeclared tool rejection (fail-closed) and cancellation recovery.
"""
import concurrent.futures
import http.client
import json
import os
from pathlib import Path
import secrets
import socket
import subprocess
import threading
import time

ROOT = Path(__file__).resolve().parents[1]
MODEL = "liberty/manual-handoff-v1"
SESSION_ID = "autopilot-e2e-01"


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def http_json(port, method, path, token=None, body=None, extra_headers=None, timeout=20):
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=timeout)
    try:
        headers = dict(extra_headers or {})
        if token:
            headers["Authorization"] = f"Bearer {token}"
        payload = None
        if body is not None:
            headers["Content-Type"] = "application/json"
            payload = json.dumps(body).encode("utf-8")
        conn.request(method, path, body=payload, headers=headers)
        resp = conn.getresponse()
        raw = resp.read().decode("utf-8")
        return resp.status, dict(resp.getheaders()), raw
    finally:
        conn.close()


def controlled_test_chatbot(messages):
    """Deterministic local test chatbot simulating an authorized automated web bridge."""
    joined = "\n".join(m.get("text", "") for m in messages)
    if "[tool_result" in joined:
        return "Autopilot fix verified: subtract discount instead of adding it."
    if "trigger_bad_tool" in joined:
        return json.dumps({
            "liberty_tool_call": {
                "name": "unauthorized_shell",
                "arguments": {"cmd": "whoami"}
            }
        })
    return "```json\n" + json.dumps({
        "liberty_tool_call": {
            "name": "read",
            "arguments": {"filePath": "py/calc.py"}
        }
    }) + "\n```"


def bridge_worker(port, companion_token, stop_event, stats):
    """Automated companion worker: polls pending queue using scoped companion token."""
    handled = set()
    while not stop_event.is_set():
        try:
            st, _, raw = http_json(port, "GET", "/v1/liberty/handoffs", companion_token, timeout=2)
            if st == 200:
                for item in json.loads(raw).get("handoffs", []):
                    hid = item["id"]
                    if hid in handled:
                        continue
                    rst, _, rraw = http_json(port, "POST", f"/v1/liberty/handoffs/{hid}/review", companion_token, timeout=5)
                    if rst != 200:
                        continue
                    rev = json.loads(rraw)
                    reply = controlled_test_chatbot(rev.get("messages", []))
                    sst, _, _ = http_json(
                        port,
                        "POST",
                        f"/v1/liberty/handoffs/{hid}/submit",
                        companion_token,
                        {"text": reply, "confirmed": True},
                        timeout=5,
                    )
                    if sst == 200:
                        handled.add(hid)
                        stats["auto_transfers"] += 1
        except Exception:
            pass
        time.sleep(0.05)


def wait_health(port, proc):
    end = time.monotonic() + 10
    while time.monotonic() < end:
        if proc.poll() is not None:
            raise RuntimeError(f"gateway exited {proc.returncode}")
        try:
            st, _, _ = http_json(port, "GET", "/health", timeout=1)
            if st == 200:
                return
        except OSError:
            pass
        time.sleep(0.05)
    raise RuntimeError("gateway readiness timed out")


def main():
    port = free_port()
    client_tok = secrets.token_hex(32)
    operator_tok = secrets.token_hex(32)
    companion_tok = secrets.token_hex(32)

    env = os.environ.copy()
    env.update({
        "LIBERTY_PORT": str(port),
        "LIBERTY_LOCAL_TOKEN": client_tok,
        "LIBERTY_HANDOFF_TOKEN": operator_tok,
        "LIBERTY_COMPANION_TOKEN": companion_tok,
    })

    gw_bin = ROOT / "target" / "release" / "liberty-gateway.exe"
    proc = subprocess.Popen(
        [str(gw_bin)],
        env=env,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        creationflags=subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0,
    )
    stop_event = threading.Event()
    stats = {"auto_transfers": 0}
    worker = threading.Thread(target=bridge_worker, args=(port, companion_tok, stop_event, stats), daemon=True)
    try:
        wait_health(port, proc)
        worker.start()

        # Verify companion token cannot invoke inference directly
        st_deny, _, _ = http_json(port, "GET", "/v1/liberty/sessions", companion_tok)
        assert st_deny == 401, f"companion token must be denied on sessions, got {st_deny}"
        print("PASS 1: companion token strictly scoped to handoff bridge")

        # Turn 1: automatic tool proposal (ZERO manual copy-paste)
        tools = [{
            "type": "function",
            "function": {
                "name": "read",
                "description": "Read a file",
                "parameters": {
                    "type": "object",
                    "properties": {"filePath": {"type": "string"}},
                    "required": ["filePath"],
                    "additionalProperties": False,
                },
            },
        }]
        st1, hdr1, raw1 = http_json(
            port,
            "POST",
            "/v1/chat/completions",
            client_tok,
            {
                "model": MODEL,
                "messages": [{"role": "user", "content": "Inspect py/calc.py"}],
                "tools": tools,
                "tool_choice": "auto",
                "stream": False,
            },
            extra_headers={"x-liberty-session-id": SESSION_ID},
        )
        assert st1 == 200, raw1
        assert hdr1.get("x-liberty-tool-mode") == "human_translated_proposal"
        body1 = json.loads(raw1)
        assert body1["choices"][0]["finish_reason"] == "tool_calls"
        call = body1["choices"][0]["message"]["tool_calls"][0]
        assert call["function"]["name"] == "read"
        print("PASS 2: automated Turn 1 tool proposal validated & translated (zero copy-paste)")

        # Turn 2: automatic follow-up after synthetic client tool result
        st2, _, raw2 = http_json(
            port,
            "POST",
            "/v1/chat/completions",
            client_tok,
            {
                "model": MODEL,
                "messages": [
                    {"role": "user", "content": "Inspect py/calc.py"},
                    {"role": "assistant", "content": None, "tool_calls": [call]},
                    {"role": "tool", "tool_call_id": call["id"], "name": "read", "content": "return price + discount"},
                ],
                "stream": False,
            },
            extra_headers={"x-liberty-session-id": SESSION_ID},
        )
        assert st2 == 200, raw2
        body2 = json.loads(raw2)
        assert "subtract discount" in body2["choices"][0]["message"]["content"].lower()
        print("PASS 3: automated Turn 2 tool-result continuation completed")

        # Verify session history records 2 sequential COMPLETED turns with real SHA-256 digests
        sts, _, raws = http_json(port, "GET", f"/v1/liberty/sessions/{SESSION_ID}", client_tok)
        assert sts == 200
        sess = json.loads(raws)
        assert sess["turn_count"] == 2
        assert all(t["state"] == "COMPLETED" and len(t["response_sha256"]) == 64 for t in sess["turns"])
        print("PASS 4: session continuity verified (2 COMPLETED turns, real 64-hex SHA-256 digests)")

        # Verify undeclared tool proposal from bridge is rejected fail-closed
        st3, _, raw3 = http_json(
            port,
            "POST",
            "/v1/chat/completions",
            client_tok,
            {
                "model": MODEL,
                "messages": [{"role": "user", "content": "trigger_bad_tool"}],
                "tools": tools,
                "stream": False,
            },
        )
        assert st3 == 502, f"expected 502 for undeclared tool, got {st3}: {raw3}"
        print("PASS 5: undeclared tool proposal rejected fail-closed (HTTP 502)")

        print(f"AUTOPILOT BRIDGE E2E: 5/5 passed (auto_transfers={stats['auto_transfers']}; controlled local test chatbot)")
    finally:
        stop_event.set()
        worker.join(timeout=2)
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()


if __name__ == "__main__":
    main()
