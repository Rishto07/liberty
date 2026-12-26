"""Real OpenAI Python SDK over the authenticated local HTTP server. No actual AI provider.

Run after cargo build --workspace --offline --locked.
Requires openai and httpx already installed (no dependency installation performed).
"""
import json
import os
from pathlib import Path
import secrets
import socket
import subprocess
import time

import httpx
from openai import OpenAI

ROOT = Path(__file__).resolve().parents[1]
MODEL = "liberty/nexus-fixture-v1"
READ = "liberty_fixture_read"
TEST = "liberty_fixture_test"
SUITE = {"type": "object", "properties": {"suite": {"type": "string"}}, "required": ["suite"], "additionalProperties": False}
PATH = {"type": "object", "properties": {"path": {"type": "string"}}, "required": ["path"], "additionalProperties": False}
FUNCTIONS = [{"name": READ, "parameters": PATH, "strict": True}, {"name": TEST, "parameters": SUITE, "strict": True}]
CHAT_TOOLS = [{"type": "function", "function": item} for item in FUNCTIONS]
RESPONSE_TOOLS = [{"type": "function", **item} for item in FUNCTIONS]
SOURCE = "export function add(a, b) { return a + b; }"


def execute(name, raw, seen, call_id):
    """Execute only two synthetic, in-memory operations, never model-supplied code."""
    assert call_id not in seen
    seen.add(call_id)
    assert name in (READ, TEST)
    args = json.loads(raw)
    if name == READ:
        assert args == {"path": "src/math.js"}
        return json.dumps({"path": "src/math.js", "source": SOURCE})
    assert args == {"suite": "math"}
    # Fixed Python implementation of the synthetic source; no eval or filesystem access.
    def add(a, b):
        return a + b
    cases = [(2, 3, 5), (-5, 2, -3), (0, 0, 0)]
    passed = sum(add(a, b) == expected for a, b, expected in cases)
    assert passed == len(cases)
    return json.dumps({"passed": passed, "total": len(cases), "fixture": True})


def chat_loop(client, streaming):
    messages = [{"role": "user", "content": "Run the synthetic coding fixture"}]
    seen = set()
    for index in range(3):
        response = client.chat.completions.create(
            model=MODEL, messages=messages, tools=CHAT_TOOLS,
            stream=streaming, parallel_tool_calls=False,
        )
        if streaming:
            text, name, args, cid, finish = "", "", "", "", None
            with response as events:
                for chunk in events:
                    assert chunk.model == MODEL
                    choice = chunk.choices[0]
                    text += choice.delta.content or ""
                    for call in choice.delta.tool_calls or []:
                        assert call.index == 0
                        cid = call.id or cid
                        if call.function:
                            name += call.function.name or ""
                            args += call.function.arguments or ""
                    finish = choice.finish_reason or finish
        else:
            choice = response.choices[0]
            assert response.usage is None
            finish = choice.finish_reason
            text = choice.message.content or ""
            if choice.message.tool_calls:
                call = choice.message.tool_calls[0]
                name, args, cid = call.function.name, call.function.arguments, call.id
            else:
                name = args = cid = ""
        if index < 2:
            assert finish == "tool_calls" and name == [READ, TEST][index]
            output = execute(name, args, seen, cid)
            messages += [{"role": "assistant", "content": None, "tool_calls": [
                {"id": cid, "type": "function", "function": {"name": name, "arguments": args}}
            ]}, {"role": "tool", "tool_call_id": cid, "content": output}]
        else:
            assert finish == "stop" and "client-supplied" in text and len(seen) == 2


def response_loop(client, streaming):
    history = [{"role": "user", "content": "Run the synthetic coding fixture"}]
    seen = set()
    for index in range(3):
        response = client.responses.create(
            model=MODEL, input=history, tools=RESPONSE_TOOLS,
            stream=streaming, store=False, parallel_tool_calls=False,
        )
        if streaming:
            final, args, text, sequence = None, "", "", -1
            with response as events:
                for event in events:
                    assert event.sequence_number == sequence + 1
                    sequence = event.sequence_number
                    if event.type == "response.function_call_arguments.delta":
                        args += event.delta
                    elif event.type == "response.output_text.delta":
                        text += event.delta
                    elif event.type == "response.completed":
                        final = event.response
                assert final is not None
            response = final
        assert response.status == "completed" and response.usage is None
        item = response.output[0]
        if index < 2:
            assert item.type == "function_call" and item.name == [READ, TEST][index]
            if streaming:
                assert item.arguments == args
            output = execute(item.name, item.arguments, seen, item.call_id)
            # Replay exactly the supported wire fields, not SDK-added nullable fields.
            history += [{"type": "function_call", "id": item.id, "call_id": item.call_id,
                "name": item.name, "arguments": item.arguments, "status": "completed"},
                {"type": "function_call_output", "call_id": item.call_id, "output": output}]
        else:
            assert item.type == "message" and len(seen) == 2
            assert "client-supplied" in item.content[0].text
            if streaming:
                assert item.content[0].text == text


def main():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        port = s.getsockname()[1]
    token = secrets.token_hex(32)
    binary = ROOT / "target" / "debug" / ("liberty-gateway.exe" if os.name == "nt" else "liberty-gateway")
    env = {**os.environ, "LIBERTY_PORT": str(port), "LIBERTY_LOCAL_TOKEN": token}
    proc = subprocess.Popen([str(binary)], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                            creationflags=subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0)
    base = f"http://127.0.0.1:{port}"
    try:
        # Ignore any environment proxy settings: all SDK traffic stays on the local socket.
        with httpx.Client(trust_env=False, timeout=5) as transport:
            for _ in range(80):
                if proc.poll() is not None:
                    raise RuntimeError("gateway exited before readiness")
                try:
                    if transport.get(base + "/health").status_code == 200:
                        break
                except httpx.TransportError:
                    time.sleep(.05)
            else:
                raise RuntimeError("gateway did not become ready")
            with OpenAI(base_url=base + "/v1", api_key=token, max_retries=0, http_client=transport) as client:
                assert {m.id for m in client.models.list()} == {"liberty/mock-v1", MODEL}
                print("PASS 1: OpenAI Python SDK model catalog")
                chat_loop(client, False)
                print("PASS 2: Chat Completions nonstream three-turn agent loop")
                chat_loop(client, True)
                print("PASS 3: Chat Completions streaming three-turn agent loop")
                response_loop(client, False)
                print("PASS 4: Responses nonstream three-turn agent loop")
                response_loop(client, True)
                print("PASS 5: Responses streaming three-turn agent loop")
                assert transport.get(base + "/v1/liberty/status", headers={"Authorization": f"Bearer {token}"}).json()["active_turns"] == 0
                print("PASS 6: SDK agent loops release all active turns")
                print("LIVE SDK SMOKE: 6/6 passed; 12 completion requests, 8 synthetic client tool executions")
    finally:
        if proc.poll() is None:
            proc.terminate()
            proc.wait(timeout=5)


if __name__ == "__main__":
    main()
