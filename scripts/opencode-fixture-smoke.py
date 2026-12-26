"""Optional isolated real OpenCode v2 CLI smoke; never modifies global configuration.

Pass an explicit path to an installed OpenCode executable. All generated state is
under a new directory in the project's target directory. The process receives no
inherited provider keys and is configured with deny-all tool permissions. This is
not an OS sandbox: OpenCode may still discover its normal user skill locations.
"""
import json
import os
from pathlib import Path
import secrets
import socket
import sqlite3
import subprocess
import sys
import time
import urllib.request

ROOT = Path(__file__).resolve().parents[1]
MODEL = "liberty/nexus-fixture-v1"


def main():
    if len(sys.argv) != 2:
        raise SystemExit("Usage: python scripts/opencode-fixture-smoke.py <path-to-opencode-executable>")
    cli = Path(sys.argv[1]).resolve(strict=True)
    if not cli.is_file():
        raise SystemExit("Explicit CLI path must point to an executable")
    root = ROOT / "target" / f"opencode-fixture-{secrets.token_hex(8)}"
    root.mkdir(parents=True)
    dirs = {name: root / name for name in ("config", "data", "cache", "state", "project", "home", "tmp")}
    for path in dirs.values():
        path.mkdir()
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        port = s.getsockname()[1]
    token = secrets.token_hex(32)
    base = f"http://127.0.0.1:{port}"
    # Deliberately avoid inheriting user API credentials, proxy configuration and plugin settings.
    allowed = {"SYSTEMROOT", "WINDIR", "PATH", "PATHEXT", "COMSPEC", "SYSTEMDRIVE", "OS", "NUMBER_OF_PROCESSORS", "PROCESSOR_ARCHITECTURE", "LANG"}
    env = {key: val for key, val in os.environ.items() if key.upper() in allowed}
    env.update({
        "HOME": str(dirs["home"]), "USERPROFILE": str(dirs["home"]),
        "APPDATA": str(dirs["data"]), "LOCALAPPDATA": str(dirs["data"]),
        "XDG_CONFIG_HOME": str(dirs["config"]), "XDG_DATA_HOME": str(dirs["data"]),
        "XDG_CACHE_HOME": str(dirs["cache"]), "XDG_STATE_HOME": str(dirs["state"]),
        "TMP": str(dirs["tmp"]), "TEMP": str(dirs["tmp"]),
        "OPENCODE_DISABLE_AUTOUPDATE": "true", "OPENCODE_DISABLE_MODELS_FETCH": "true",
        "OPENCODE_DISABLE_LSP_DOWNLOAD": "true", "OPENCODE_DISABLE_DEFAULT_PLUGINS": "true",
        "LIBERTY_LOCAL_TOKEN": token, "LIBERTY_PORT": str(port),
        "NO_PROXY": "127.0.0.1,localhost",
    })
    deny = [{"action": "*", "resource": "*", "effect": "deny"}]
    config = {
        "providers": {"liberty": {
            "name": "LIBERTY fixture only", "env": ["LIBERTY_LOCAL_TOKEN"],
            "package": "@opencode/ai/providers/openai-compatible",
            "settings": {"baseURL": base + "/v1"},
            "models": {MODEL: {"name": "NEXUS deterministic fixture",
                               "limit": {"context": 8192, "input": 4096, "output": 512}}},
        }},
        "enabled_providers": ["liberty"],
        "model": "liberty/" + MODEL,
        "update": "disable",
        "permissions": deny,
    }
    (dirs["project"] / "opencode.json").write_text(json.dumps(config, indent=2), encoding="utf-8")
    binary = ROOT / "target" / "debug" / ("liberty-gateway.exe" if os.name == "nt" else "liberty-gateway")
    flags = subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0
    proc = subprocess.Popen([str(binary)], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, creationflags=flags)
    try:
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        for _ in range(80):
            if proc.poll() is not None:
                raise RuntimeError("gateway exited before readiness")
            try:
                with opener.open(base + "/health", timeout=2) as health:
                    if health.status == 200:
                        break
            except OSError:
                time.sleep(.05)
        else:
            raise RuntimeError("gateway was not ready")
        try:
            result = subprocess.run(
                [str(cli), "run", "--standalone", "--model", "liberty/" + MODEL,
                 "--format", "json", "Return the deterministic LIBERTY fixture response. Do not execute tools."],
                env=env, cwd=dirs["project"], capture_output=True, text=True, encoding="utf-8",
                errors="replace", timeout=20, creationflags=flags,
            )
        except subprocess.TimeoutExpired:
            # A run can drain the local session but fail to exit. Read only the
            # database created by this exact isolated test; never inspect user sessions.
            db = dirs["data"] / "opencode" / "opencode.db"
            try:
                with sqlite3.connect(db.resolve().as_uri() + "?mode=ro", uri=True) as connection:
                    text_count = connection.execute(
                        "SELECT count(*) FROM session_part p JOIN session_message m ON p.message_id=m.id "
                        "WHERE m.type=? AND p.type=? AND p.data LIKE ?",
                        ("assistant", "text", "%[LIBERTY NEXUS fixture] Ready for a deterministic coding-agent protocol test.%"),
                    ).fetchone()[0]
                    idle_count = connection.execute(
                        "SELECT count(*) FROM session_message WHERE type=?", ("idle",)
                    ).fetchone()[0]
                if text_count > 0 and idle_count > 0:
                    print("PARTIAL PASS: OpenCode persisted the exact local assistant text and idle record, but CLI exit timed out.")
                    raise SystemExit(2)
            except sqlite3.Error:
                pass
            print("BLOCKED: OpenCode did not complete within its isolated 20-second smoke deadline.")
            raise SystemExit(1)
        # Do not expose tokens even if the CLI prints a configuration diagnostic.
        combined = (result.stdout + "\n" + result.stderr).replace(token, "[REDACTED]")
        if result.returncode == 0 and "LIBERTY NEXUS fixture" in combined:
            print("PASS: real OpenCode CLI received the local deterministic fixture text")
        else:
            print(f"BLOCKED: OpenCode exit {result.returncode}; deterministic response not observed")
            print(combined[-5000:])
            raise SystemExit(1)
    finally:
        if proc.poll() is None:
            proc.terminate()
            proc.wait(timeout=5)


if __name__ == "__main__":
    main()
