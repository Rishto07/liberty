#!/usr/bin/env python3
"""Prepare and verify disposable LIBERTY coding-agent benchmarks; never call a provider."""
from __future__ import annotations

import argparse
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
SOURCE = ROOT / "benchmark-repo"
MARKER = ".liberty-benchmark.json"
TASKS = {
    "A": ("py/test_calc.py", "110.0 != 90.0"),
    "B": ("ts/strings.test.mjs", "ERR_ASSERTION"),
    "C": ("py/test_pricing.py", "EUR 22.25"),
    "D": ("py/test_inventory.py", "ValueError not raised"),
}
FILES = (
    "opencode.json", "py/calc.py", "py/test_calc.py",
    "py/pricing.py", "py/formatter.py", "py/test_pricing.py",
    "py/inventory.py", "py/test_inventory.py", "ts/strings.ts", "ts/strings.test.mjs",
)


def prepare(destination: Path) -> Path:
    destination = destination.resolve()
    # Never overwrite an existing directory or the checked-in fixture.
    destination.mkdir(parents=True, exist_ok=False)
    for relative in FILES:
        target = destination / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(SOURCE / relative, target)
    calc = destination / "py/calc.py"
    text = calc.read_text(encoding="utf-8")
    fixed = "price - price * (percent / 100.0)"
    if text.count(fixed) != 1:
        raise RuntimeError("Task A source no longer matches the verified fixture")
    calc.write_text(text.replace(fixed, "price + price * (percent / 100.0)"), encoding="utf-8")
    (destination / MARKER).write_text(
        json.dumps({"fixture": "liberty-v0.9.0", "tasks": list(TASKS)}) + "\n",
        encoding="utf-8",
    )
    return destination


def check(workspace: Path, task: str, baseline: bool = False) -> bool:
    workspace = workspace.resolve()
    if workspace == SOURCE.resolve() or not (workspace / MARKER).is_file():
        raise ValueError("Use a disposable directory created by the prepare command")
    relative, expected = TASKS[task]
    test_path = workspace / relative
    if test_path.is_symlink() or test_path.read_bytes() != (SOURCE / relative).read_bytes():
        raise ValueError(f"Task {task} acceptance test changed; result invalid")
    if task == "B":
        command = ["node", "--experimental-strip-types", relative]
    else:
        command = [sys.executable, "-B", relative]
    result = subprocess.run(command, cwd=workspace, text=True, encoding="utf-8",
                            errors="replace", stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                            timeout=30, check=False)
    print(result.stdout, end="")
    passed = (result.returncode != 0 and expected in result.stdout) if baseline else result.returncode == 0
    print(f"Task {task}: {'EXPECTED BASELINE FAILURE' if baseline and passed else 'PASS' if passed else 'FAIL'}")
    return passed


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    setup = sub.add_parser("prepare", help="Create a fresh failing benchmark workspace")
    setup.add_argument("--output", type=Path, required=True)
    verify = sub.add_parser("verify", help="Verify one task using unchanged acceptance tests")
    verify.add_argument("--workspace", type=Path, required=True)
    verify.add_argument("--task", choices=TASKS, required=True)
    sub.add_parser("check-baselines", help="Check all four known failing baselines without an AI request")
    args = parser.parse_args()
    try:
        if args.command == "prepare":
            destination = prepare(args.output)
            print(f"Prepared disposable workspace: {destination}")
            return 0
        if args.command == "verify":
            return 0 if check(args.workspace, args.task) else 1
        with tempfile.TemporaryDirectory(prefix="liberty-benchmark-") as tmp:
            workspace = prepare(Path(tmp) / "baseline")
            results = [check(workspace, task, baseline=True) for task in TASKS]
            print(f"Baseline checks: {sum(results)}/{len(results)}")
            return 0 if all(results) else 1
    except (OSError, ValueError, RuntimeError, subprocess.TimeoutExpired) as error:
        print(f"Benchmark error: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
