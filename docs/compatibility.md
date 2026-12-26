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
| OpenCode v2.6.7 + authorized GPT-6.2-Astra | Tasks A-D verified end to end on Windows |
| Official Python SDK | Earlier deterministic-fixture conformance verified |
| Codex-compatible clients | Experimental protocol subset; real task unverified |
| Aider, Cline, Roo Code, OpenAI JS SDK | Not yet release-qualified |

## Actual benchmark evidence (2026-12-26)

Task A baseline failed with `110.0 != 90.0`. A real OpenCode run through LIBERTY used model `gpt-6.2-astra`, read `py/test_calc.py` and `py/calc.py`, searched the repository, patched one file, and ran `python -B py/test_calc.py`. All three tests passed; the corrected file was independently inspected and the same tests independently rerun successfully. No manual prompt/response handoff was required.

The desktop's confirmed inference test returned `LIBERTY SIWC OK`, with `response.completed` observed and 1884 ms displayed. The displayed time is one observed request, not a latency distribution.

| Benchmark | Independent acceptance | Completed SIWC turns | Agent elapsed |
|---|---|---:|---:|
| A: Python calculation | 3/3 tests passed | Not recorded by automated runner | Not recorded |
| B: TypeScript string behavior | Both assertions passed | 4 | 15.29 s |
| C: Pricing/formatting | 2/2 tests passed | 4 | 14.01 s |
| D: Inventory regression | 2/2 tests passed | 4 | 12.36 s |

All B-D baselines failed as expected, then passed after the real OpenCode agent made only allowed implementation changes. LIBERTY v0.9.0 authenticated the existing eligible ChatGPT plan account. The automated run selected `gpt-6.2-astra` from the actual SIWC catalog and recorded 12 completed SIWC turns correlated to task-specific sessions, with valid response digests. Agent processes exited successfully. Independent reruns confirmed all acceptance tests still passed and the acceptance files were unchanged.

Total observed agent elapsed for B-D: **41.66 seconds**. This is a single run across three small tasks, not a general speed benchmark. Task C modified only the formatter implementation; no claim of multiple edited files is made.

The [sanitized measurement report](benchmarks/2026-12-26-siwc.json) and [implementation-only repairs](benchmarks/2026-12-26-repairs.patch) preserve evidence without publishing account identities, tokens, session IDs, raw conversations, or local paths.

The checked-in Task A file preserves the observed fix. Use the [benchmark runner](../benchmark-repo/README.md) to produce a failing baseline in a **disposable copy** and verify the final repair. Do not alter acceptance tests. No live account tests run automatically in CI.

These results qualify four small integration smoke tasks with one client/model/account setup, not broad benchmark accuracy, unlimited free usage, universal provider access, or production security.

## Source publication checks (2026-12-26)

- Formatting and frontend build passed; Task A acceptance tests independently passed (3/3).
- Core and gateway test suites passed.
- Desktop library tests passed (5/5); desktop integration tests passed 14/16. Two Windows integration tests were blocked by the current restricted execution environment: Credential Manager returned access denied and the intentional crash-recovery test could not terminate its child process. These tests remain enabled; rerun both on a normal Windows development account before declaring full desktop readiness.
- The previously published commits passed the full Windows GitHub Actions workflow, including the desktop integration tests. The evidence commit 4d92b14 also passed remote Windows CI; signed distribution is not verified.

## Experimental automated live benchmark runner

The previous published source and benchmark-tool commits passed GitHub's Windows CI, including the desktop tests that were permission-blocked in the restricted local environment. The new runner uses a distinct gateway session per task, filters the actual SIWC catalog, restricts the configured OpenCode tools, independently checks fixture changes, and requires correlated completed SIWC turns before recording a pass. Eight offline regression tests pass, including credential-input validation and safe handling of HTTP 401. The Windows launcher checks the current local client credential before any model discovery or inference. A standalone configuration inspection timed out in the restricted environment, but the subsequent live run in the user's regular Windows PowerShell completed Tasks B-D successfully. See [benchmark instructions](../benchmark-repo/README.md).

## v0.10.0 interoperability candidate

The desktop uses the authenticated gateway model catalog for configuration generation.
GPT-6.2-Astra's previous live qualification refers specifically to the v0.9.0 / OpenCode v2.6.7 benchmark; the new generated UI configuration and other discovered SIWC models are not independently live-qualified. Account authorization and plan limits still apply.

Unknown or ambiguous model identities are not eligible for client configuration. The generic local smoke-test path cannot silently consume a ChatGPT plan request; use the Provider Studio's confirmed connection test. The OpenCode v2 config restricts provider selection to LIBERTY but does not impose an operating-system sandbox. Review client tool and edit permissions before use.

The next acceptance gates are a clean Windows build, a native walkthrough, a consented OpenCode regression using the generated configuration, and live qualification of additional coding clients. Source and benchmark evidence do not establish universal provider compatibility.

Local candidate checks: formatting, frontend production build, strict workspace Clippy, 11 core tests, 96 gateway tests, 10 desktop library tests, 14 desktop integration tests, and 12 benchmark-script regression tests passed. All four disposable baseline checks produced their expected failures. The two remaining Windows desktop integration tests were blocked by restricted credential-store/process permissions, as in the earlier local verification; they have not been skipped or weakened. Full Windows CI for the candidate is required.
