#!/usr/bin/env python3
"""Run explicit, live SIWC coding-agent benchmarks through the local LIBERTY gateway."""
from __future__ import annotations

import argparse
import getpass
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
import uuid
import warnings

import benchmark

OWNER = "openai-siwc"
PROVENANCE = "openai_siwc_plan"
MODEL_RE = re.compile(r"[A-Za-z0-9._-]{1,128}\Z")
CREDENTIAL_RE = re.compile(r"[A-Za-z0-9_-]{32,128}\Z")
TASK_EDITS = {
    "A": ("py/calc.py",),
    "B": ("ts/strings.ts",),
    "C": ("py/pricing.py", "py/formatter.py"),
    "D": ("py/inventory.py",),
}
PROMPTS = {
    "A": "Repair calculate_discount in py/calc.py to satisfy py/test_calc.py.",
    "B": "Repair normalizeSlug in ts/strings.ts to satisfy ts/strings.test.mjs.",
    "C": "Inspect py/pricing.py, py/formatter.py and py/test_pricing.py. Repair invoice formatting to satisfy the tests.",
    "D": "Repair stock reservations in py/inventory.py to satisfy py/test_inventory.py. Preserve stock on rejected reservations.",
}
MAX_RESPONSE = 2 * 1024 * 1024


class GatewayError(RuntimeError):
    pass


class GatewayAuthError(GatewayError):
    pass


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        raise GatewayError("Unexpected gateway redirect; stopped")


class Gateway:
    def __init__(self, port: int, token: str = ""):
        if not 1 <= port <= 65535:
            raise ValueError("Invalid local port")
        self.base = f"http://127.0.0.1:{port}"
        self.token = token
        self.opener = urllib.request.build_opener(urllib.request.ProxyHandler({}), NoRedirect())

    def get(self, path: str) -> dict:
        headers = {"Authorization": f"Bearer {self.token}"} if self.token else {}
        request = urllib.request.Request(self.base + path, headers=headers)
        try:
            with self.opener.open(request, timeout=12) as response:
                raw = response.read(MAX_RESPONSE + 1)
                if len(raw) > MAX_RESPONSE:
                    raise GatewayError("Gateway metadata exceeded size limit")
                value = json.loads(raw)
        except urllib.error.HTTPError as error:
            if error.code == 401:
                raise GatewayAuthError("HTTP 401: local client credential rejected. Copy the current Client Credential from Coding Agent Hub; do not use account, operator, or companion credentials.") from None
            raise GatewayError(f"Gateway returned HTTP {error.code} for metadata request") from None
        except (urllib.error.URLError, TimeoutError, ValueError):
            raise GatewayError("Gateway metadata request failed") from None
        if not isinstance(value, dict):
            raise GatewayError("Invalid gateway metadata")
        return value


def read_credential(use_env: bool = False) -> str:
    if use_env:
        # Consume the wrapper-provided value rather than inheriting it into subprocesses.
        value = os.environ.pop("LIBERTY_LOCAL_TOKEN", "")
    else:
        with warnings.catch_warnings():
            warnings.simplefilter("error", getpass.GetPassWarning)
            value = getpass.getpass("Paste LIBERTY local client credential (hidden): ")
    value = value.strip()
    if not CREDENTIAL_RE.fullmatch(value):
        raise GatewayAuthError("Credential format is invalid. Copy the current Client Credential from Coding Agent Hub and paste the complete value.")
    return value


def authorized_models(catalog: dict) -> list[str]:
    entries = catalog.get("data", [])
    if not isinstance(entries, list):
        return []
    return sorted({entry["id"] for entry in entries
                   if isinstance(entry, dict) and entry.get("owned_by") == OWNER
                   and isinstance(entry.get("id"), str) and MODEL_RE.fullmatch(entry["id"])})


def config(port: int, model: str, session: str, task: str) -> dict:
    if not MODEL_RE.fullmatch(model):
        raise ValueError("Invalid model identifier")
    policies = [
        {"action": "provider.use", "resource": "*", "effect": "deny"},
        {"action": "provider.use", "resource": "liberty", "effect": "allow"},
    ]
    # Policies hard-deny shell, external file access, web, plugins and subagents.
    for action in ("shell:*", "external_directory:*", "webfetch:*",
                   "websearch:*", "subagent:*", "execute:*"):
        policies.append({"action": "tool.use", "resource": action, "effect": "deny"})
    for action in ("mcp.use", "plugin.use", "skill.use", "websearch.use"):
        policies.append({"action": action, "resource": "*", "effect": "deny"})
    permissions = [{"action": "edit", "resource": "*", "effect": "deny"}]
    permissions.extend({"action": "edit", "resource": path, "effect": "allow"}
                       for path in TASK_EDITS[task])
    return {
        "$schema": "https://opencode.ai/config.json",
        "model": f"liberty/{model}",
        "update": "disable",
        "providers": {"liberty": {
            "name": "LIBERTY local SIWC",
            "package": "aisdk:@ai-sdk/openai-compatible",
            "settings": {"baseURL": f"http://127.0.0.1:{port}/v1",
                         "apiKey": "{env:LIBERTY_LOCAL_TOKEN}"},
            "headers": {"x-liberty-session-id": session},
            "models": {model: {"name": model, "capabilities": {"tools": True}}},
        }},
        "permissions": permissions,
        "policies": policies,
    }


def client_executable() -> str:
    # Launch the native executable, not an untrusted command string or shell shim.
    path = shutil.which("opencode.exe" if os.name == "nt" else "opencode")
    if os.name == "nt" and not path:
        shim = shutil.which("opencode.cmd")
        if shim:
            candidate = Path(shim).parent / "node_modules/@opencode/cli/bin/opencode.exe"
            if candidate.is_file():
                path = str(candidate)
    if not path:
        raise RuntimeError("OpenCode executable not found; install the supported CLI first")
    return str(Path(path).resolve())


def client_environment(state: Path, token: str = "") -> dict:
    # Keep only OS/process basics; never inherit other provider or cloud credentials.
    basics = {
        "PATH", "PATHEXT", "SYSTEMROOT", "WINDIR", "SYSTEMDRIVE", "COMSPEC",
        "TEMP", "TMP", "USERPROFILE", "HOME", "APPDATA", "LOCALAPPDATA",
        "PROGRAMFILES", "PROGRAMFILES(X86)", "PROGRAMW6432", "PROGRAMDATA",
        "HOMEDRIVE", "HOMEPATH", "USERNAME", "USERDOMAIN", "LANG", "LC_ALL",
        "PROCESSOR_ARCHITECTURE", "NUMBER_OF_PROCESSORS",
    }
    env = {name: value for name, value in os.environ.items() if name.upper() in basics}
    for key, folder in (("XDG_DATA_HOME", "data"), ("XDG_CONFIG_HOME", "config"),
                        ("XDG_STATE_HOME", "state"), ("XDG_CACHE_HOME", "cache")):
        dest = state / folder
        dest.mkdir(parents=True, exist_ok=True)
        env[key] = str(dest)
    if token:
        env["LIBERTY_LOCAL_TOKEN"] = token
    return env


def snapshot(workspace: Path) -> dict[str, str]:
    result = {}
    for item in workspace.rglob("*"):
        if item.is_symlink():
            raise ValueError("Unexpected symlink in benchmark workspace")
        if item.is_file():
            if len(result) >= 64 or item.stat().st_size > 1024 * 1024:
                raise ValueError("Unexpected benchmark workspace size")
            result[item.relative_to(workspace).as_posix()] = hashlib.sha256(item.read_bytes()).hexdigest()
    return result


def changes_allowed(before: dict, after: dict, task: str) -> bool:
    changed = {key for key in before.keys() | after.keys() if before.get(key) != after.get(key)}
    return bool(changed) and changed <= set(TASK_EDITS[task]) and before.keys() == after.keys()


def completed_siwc_turns(session: dict, history: dict, session_id: str, model: str) -> int:
    if session.get("session_id") != session_id or session.get("provider_id") != model:
        return 0
    turns = session.get("turns", [])
    records = history.get("turns", [])
    if not isinstance(turns, list) or not isinstance(records, list):
        return 0
    verified_ids = {r.get("id") for r in records if isinstance(r, dict)
                    and r.get("model") == model and r.get("access_mode") == PROVENANCE
                    and r.get("state") == "completed" and isinstance(r.get("id"), str)}
    return len({t["turn_id"] for t in turns if isinstance(t, dict)
                and t.get("session_id") == session_id and t.get("provider_id") == model
                and t.get("state") == "COMPLETED" and t.get("turn_id") in verified_ids
                and isinstance(t.get("response_sha256"), str)
                and re.fullmatch(r"[0-9a-f]{64}", t["response_sha256"])})


def run_task(root: Path, task: str, model: str, client: str, gateway: Gateway,
             timeout: int) -> dict:
    workspace = benchmark.prepare(root / f"task-{task}")
    session = f"bench-{task.lower()}-{uuid.uuid4().hex}"
    (workspace / "opencode.json").write_text(
        json.dumps(config(int(gateway.base.rsplit(":", 1)[1]), model, session, task), indent=2),
        encoding="utf-8",
    )
    before = snapshot(workspace)
    if not benchmark.check(workspace, task, baseline=True):
        return {"task": task, "status": "baseline_failed"}
    print(f"Task {task}: running OpenCode (no manual handoff)...", flush=True)
    started = time.monotonic()
    try:
        result = subprocess.run(
            [client, "--standalone", "run", "--model", f"liberty/{model}", "--format", "json",
             PROMPTS[task] + " Only edit the relevant implementation files; do not change tests. "
             "Do not run shell commands; the benchmark harness executes tests independently."],
            cwd=workspace, env=client_environment(root / f"state-{task}", gateway.token),
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=timeout, check=False,
        )
    except subprocess.TimeoutExpired:
        return {"task": task, "status": "timeout", "elapsed_seconds": round(time.monotonic() - started, 2)}
    # Capture only sanitized evidence, not raw model responses, command logs or secrets.
    try:
        allowed = changes_allowed(before, snapshot(workspace), task)
    except (OSError, ValueError):
        allowed = False
    # Do not execute tests if the agent modified any test, config or unrelated fixture.
    accepted = allowed and benchmark.check(workspace, task)
    try:
        session_data = gateway.get(f"/v1/liberty/sessions/{session}")
        history = gateway.get("/v1/liberty/turns")
        completed = completed_siwc_turns(session_data, history, session, model)
    except GatewayError:
        completed = 0
    passed = result.returncode == 0 and accepted and completed >= 2
    return {
        "task": task, "status": "passed" if passed else "not_verified",
        "agent_exit_code": result.returncode, "allowed_changes": allowed,
        "acceptance_passed": accepted, "verified_siwc_completed_turns": completed,
        "elapsed_seconds": round(time.monotonic() - started, 2),
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--port", type=int, default=8787)
    parser.add_argument("--model", help="A model returned by the current authorized SIWC catalog")
    parser.add_argument("--tasks", nargs="+", choices=list(TASK_EDITS), default=["B", "C", "D"])
    parser.add_argument("--timeout", type=int, default=240, help="Per-task timeout in seconds")
    parser.add_argument("--credential-env", action="store_true", help="Read the credential from the secure terminal launcher")
    parser.add_argument("--check-auth", action="store_true", help="Check local authentication and model discovery without inference")
    args = parser.parse_args()
    if not 30 <= args.timeout <= 600 or len(set(args.tasks)) != len(args.tasks):
        parser.error("Timeout must be 30-600 seconds; tasks must be unique")
    try:
        gateway = Gateway(args.port)
        health = gateway.get("/health")
        if health.get("service") != "liberty" or health.get("status") != "ok":
            raise GatewayError("LIBERTY gateway is not healthy")
        gateway.token = read_credential(args.credential_env)
        # This endpoint validates the local bearer without consuming provider inference.
        gateway.get("/v1/liberty/status")
        print("Local client authentication: PASS")
        models = authorized_models(gateway.get("/v1/models"))
        if not models:
            raise GatewayError("No authorized SIWC models discovered")
        print("Authorized SIWC models:", ", ".join(models))
        if args.check_auth:
            print("Credential and model discovery passed. No inference requested.")
            return 0
        client = client_executable()
        root = Path(tempfile.mkdtemp(prefix="liberty-live-bench-"))
        model = args.model or (models[0] if len(models) == 1 else input("Select exact model ID: ").strip())
        if model not in models:
            raise ValueError("Selected model is not in the authorized SIWC catalog")
        print(f"Tasks: {', '.join(args.tasks)} | Model: {model}")
        print("These real agent requests consume your eligible ChatGPT plan allowance. "
              "Each task has a time limit, not a guaranteed token or quota cap. "
              "Acceptance tests execute agent-generated code on this machine; OpenCode permissions are not an OS sandbox.")
        if input("Type RUN to authorize the selected live tasks: ").strip() != "RUN":
            print("Cancelled before inference.")
            return 0
        version = subprocess.run([client, "--version"], cwd=root,
                                 env=client_environment(root / "version"),
                                 capture_output=True, text=True, timeout=30, check=True).stdout.strip()
        if version != "opencode v2.6.7":
            raise RuntimeError("This runner is qualified for OpenCode v2.6.7 only")
        report = {"gateway_version": health.get("version"), "client_version": version,
                  "provider": OWNER, "model": model, "results": []}
        for task in args.tasks:
            entry = run_task(root, task, model, client, gateway, args.timeout)
            report["results"].append(entry)
            (root / "report.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
            print(json.dumps(entry))
            if entry["status"] != "passed":
                print("Stopped after the first unverified task; no automatic retries.")
                break
        print(f"Local report: {root / 'report.json'}")
        print("The adjacent isolated OpenCode state may contain conversation data; do not publish it.")
        return 0 if len(report["results"]) == len(args.tasks) and all(
            r["status"] == "passed" for r in report["results"]) else 1
    except GatewayError as error:
        print(f"Live benchmark stopped: {error}", file=sys.stderr)
        return 2
    except (OSError, RuntimeError, ValueError, subprocess.SubprocessError, getpass.GetPassWarning) as error:
        # Never print untrusted exception bodies, which could include secrets or internal paths.
        print(f"Live benchmark stopped: {type(error).__name__}. Check gateway/credential/model and CLI setup.",
              file=sys.stderr)
        return 2
    except KeyboardInterrupt:
        print("Cancelled; no further tasks will run.")
        return 130


if __name__ == "__main__":
    raise SystemExit(main())
