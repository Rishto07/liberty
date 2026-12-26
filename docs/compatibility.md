# Compatibility and observed evidence

## Provider support

| Access mode | Status | Notes |
|---|---|---|
| Official ChatGPT plan usage (SIWC) | Verified on an eligible account | OAuth; no manually created provider API key; subject to plan allowance. Free-plan eligibility unverified. |
| Local Phi-4 Mini via xOllama | Experimental | Earlier transport smoke passed, text-only. Model quality varies. |
| Human-reviewed browser handoff | Available | Requires user review/response submission; not provider automation. |
| Other consumer web chatbots | Not enabled | No authorized automatic access mechanism has been established in LIBERTY. |
| Mock / NEXUS fixture | Testing only | Deterministic, never real model inference. |

## Coding agents

| Client | Status |
|---|---|
| OpenCode v2.6.7 + authorized GPT-6.2-Astra | Task A verified end to end |
| Official Python SDK | Earlier deterministic-fixture conformance verified |
| Codex-compatible clients | Experimental protocol subset; real task unverified |
| Aider, Cline, Roo Code, OpenAI JS SDK | Not yet release-qualified |

## Actual benchmark evidence (2026-12-26)

Task A baseline failed with `110.0 != 90.0`. A real OpenCode run through LIBERTY used model `gpt-6.2-astra`, read `py/test_calc.py` and `py/calc.py`, searched the repository, patched one file, and ran `python -B py/test_calc.py`. All three tests passed; the corrected file was independently inspected and the same tests independently rerun successfully. No manual prompt/response handoff was required.

The desktop's confirmed inference test returned `LIBERTY SIWC OK`, with `response.completed` observed and 1884 ms displayed. The displayed time is one observed request, not a latency distribution.

| Benchmark | Status |
|---|---|
| A: Python calculation | Passed (3/3, actual agent) |
| B: TypeScript string behavior | Pending |
| C: Multi-file pricing/formatting | Pending |
| D: Multi-turn inventory regression | Pending |

The checked-in Task A file preserves the observed fix. Use the [benchmark runner](../benchmark-repo/README.md) to produce a failing baseline in a **disposable copy** and verify the final repair. Do not alter acceptance tests. No live account tests run automatically in CI.

These results prove one practical integration, not broad benchmark accuracy, unlimited free usage, or production security.

## Source publication checks (2026-12-26)

- Formatting and frontend build passed; Task A acceptance tests independently passed (3/3).
- Core and gateway test suites passed.
- Desktop library tests passed (5/5); desktop integration tests passed 14/16. Two Windows integration tests were blocked by the current restricted execution environment: Credential Manager returned access denied and the intentional crash-recovery test could not terminate its child process. These tests remain enabled; rerun both on a normal Windows development account before declaring full desktop readiness.
- Remote CI and signed distribution have not yet been verified.

## Experimental automated live benchmark runner

The previous published source and benchmark-tool commits passed GitHub's Windows CI, including the desktop tests that were permission-blocked in the restricted local environment. The new runner uses a distinct gateway session per task, filters the actual SIWC catalog, restricts the configured OpenCode tools, independently checks fixture changes, and requires correlated completed SIWC turns before recording a pass. Eight offline regression tests pass, including credential-input validation and safe handling of HTTP 401. The Windows launcher checks the current local client credential before any model discovery or inference. A standalone OpenCode configuration inspection timed out locally; live Tasks B-D remain unverified. See [benchmark instructions](../benchmark-repo/README.md).
