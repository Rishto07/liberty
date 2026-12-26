# LIBERTY coding-agent benchmarks

Four small repair tasks validate end-to-end agent behavior without sending private project code. These are integration smoke tasks, not a broad model-quality benchmark.

| Task | Objective | Acceptance command |
|---|---|---|
| A | Correct discount subtraction and rounding | `python -B py/test_calc.py` |
| B | Normalize whitespace in a TypeScript slug | `node --experimental-strip-types ts/strings.test.mjs` |
| C | Format an invoice using its specified currency | `python -B py/test_pricing.py` |
| D | Reject insufficient-stock reservations without changing stock | `python -B py/test_inventory.py` |

Task A has a verified live-agent result; Tasks B-D do not. The checked-in Task A implementation preserves the real fix. The runner restores its original failing behavior only in a fresh copy.

## Reproduce

From the root repository:

```powershell
python scripts/benchmark.py check-baselines
python scripts/benchmark.py prepare --output "$env:TEMP/liberty-bench-example"
```

Use a new output directory for each attempt. Run your coding agent in that directory using the example OpenCode configuration and a model actually available through LIBERTY. Do not share private code or credentials. Account-based requests can consume plan usage; the runner itself never makes provider requests.

After the agent finishes, verify independently from the root repository:

```powershell
python scripts/benchmark.py verify --workspace "$env:TEMP/liberty-bench-example" --task A
```

The verifier rejects edited acceptance tests. Report client version, provider and model, baseline failure, final test result, tool behavior, and any errors. Do not claim success for a fixture, manual patch, or an unexecuted task.

See [observed evidence](../docs/compatibility.md).
