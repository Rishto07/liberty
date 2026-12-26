# LIBERTY coding-agent benchmarks

Four small repair tasks validate end-to-end agent behavior without sending private project code. These are integration smoke tasks, not a broad model-quality benchmark.

| Task | Objective | Acceptance command |
|---|---|---|
| A | Correct discount subtraction and rounding | `python -B py/test_calc.py` |
| B | Normalize whitespace in a TypeScript slug | `node --experimental-strip-types ts/strings.test.mjs` |
| C | Format an invoice using its specified currency | `python -B py/test_pricing.py` |
| D | Reject insufficient-stock reservations without changing stock | `python -B py/test_inventory.py` |

Tasks A-D have verified live-agent results on the documented setup. The checked-in Task A implementation preserves the real fix. The runner restores its original failing behavior only in a fresh copy.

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

## Automated live run (OpenCode v2.6.7)

Start LIBERTY's gateway with a connected, eligible SIWC account. In a terminal at the root of the LIBERTY repository:

```powershell
./scripts/run-live-benchmarks.ps1
```

In Coding Agent Hub, click **Copy Client Credential**. The Windows launcher uses PowerShell secure input and the runner checks local authentication before any model requests. Use `./scripts/run-live-benchmarks.ps1 -CheckAuth` to validate the credential and discover models without inference. If you get HTTP 401, copy the current client credential again. The runner prompts once for the hidden **local client credential**, discovers the genuine SIWC model catalog, and asks for explicit confirmation before sending any live inference. It creates distinct disposable workspaces and session IDs, invokes OpenCode in an isolated configuration, and independently checks unchanged acceptance tests. The default tasks are B, C, and D; use `-Tasks A` with the Windows launcher to repeat A. No manual prompt or reply copy/paste is required.

The runner selects only models marked `openai-siwc` in LIBERTY's catalog. It configures OpenCode to permit only the selected gateway provider, deny shell and external-directory tools, and restrict edits to the relevant fixture implementation files. Those are application permissions, not an OS sandbox. Acceptance tests execute agent-generated code locally. Do not use this runner with private repositories. Read more in [OpenCode permissions](https://opencode.ai/docs/permissions) and [policies](https://opencode.ai/docs/policies/).

Each successful result requires an unchanged test suite, a relevant implementation edit, successful independent acceptance tests, and at least two completed gateway SIWC turns with matching session IDs and response digests. It stops at the first unverified task without retrying. Timeouts are not token caps. The runner writes a metadata-only local report; the adjacent private OpenCode state can contain conversation data, so never publish that folder.

A live run consumes the account's plan allowance. CI runs only the offline checks. The live-runner path was qualified end to end for Tasks B-D on Windows with LIBERTY v0.9.0, OpenCode v2.6.7 and GPT-6.2-Astra. Task A was independently verified in a previous real-agent run. See the [sanitized report](../docs/benchmarks/2026-12-26-siwc.json).
