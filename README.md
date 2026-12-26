# LIBERTY

[![Verify](https://github.com/Rishto07/liberty/actions/workflows/ci.yml/badge.svg)](https://github.com/Rishto07/liberty/actions/workflows/ci.yml)

**Your models. Your tools. Your workflow.**

A local-first AI interoperability gateway and Windows desktop control center that connects coding agents to supported AI providers through a consistent, authenticated local interface.

[![Version](https://img.shields.io/badge/source_preview-v0.10.0-0f766e)](CHANGELOG.md) [![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE) [![Platform](https://img.shields.io/badge/platform-Windows-0078d4)](docs/getting-started.md)

> **Developer preview.** LIBERTY currently supports authorized ChatGPT plan access through official Sign in with ChatGPT (SIWC), local inference, and human-assisted handoff. It does not provide unlimited free AI, automate unsupported consumer websites, or bypass provider usage limits. Eligibility and limits are determined by each provider.

## Why LIBERTY?

- **One local interface.** Connect compatible coding agents to the models you are authorized to use.
- **Account-based access.** For eligible ChatGPT plans, sign in through the official OAuth flow instead of creating a provider API key.
- **Real agent workflows.** Streaming, function tool calls, tool-result continuation, and model discovery through the authenticated gateway.
- **Local-first security.** Windows DPAPI-encrypted account credentials, separate local client/operator credentials, and loopback-only communication. The desktop retains OAuth credentials.
- **Honest capabilities.** Test fixtures, live inference, and human-assisted responses are explicitly distinguished.

## Verified v0.9.0 preview milestone

| Evidence | Result |
|---|---|
| Official SIWC sign-in and plan-use permission | Granted |
| Live GPT-6.2-Astra streaming test | Completed, 1,884 ms observed |
| OpenCode v2.6.7 live integration tasks | **4/4 passed** without manual prompt or response transfer |
| Task A Python acceptance | 3/3 passed |
| Automated Tasks B-D | 3/3 passed; 12 correlated completed SIWC turns |
| Automated Tasks B-D elapsed | 15.29 s / 14.01 s / 12.36 s |

The benchmark used an eligible user's existing ChatGPT plan allowance, not unrestricted or free inference. These are observed development results, not a claim of generalized coding accuracy or a security certification. See [compatibility and evidence](docs/compatibility.md), the [sanitized live report](docs/benchmarks/2026-12-26-siwc.json), and [observed implementation repairs](docs/benchmarks/2026-12-26-repairs.patch).

The v0.10.0 source candidate improves live catalog classification, explicit model selection and OpenCode v2 configuration generation. Its native UI and live agent regression are pending; the evidence above is from v0.9.0.

## Quick start (Windows)

Prerequisites: Rust 1.99 (tested toolchain), Cargo, Node.js 20 or later, MSVC Build Tools, and the WebView2 Runtime. See [getting started](docs/getting-started.md).

```powershell
npm --prefix apps/desktop ci
npm --prefix apps/desktop run build
cargo build --release --workspace --locked
.\target\release\liberty-desktop.exe
```

1. In Provider Studio, use **Continue with ChatGPT** if your account is eligible. Approve only the permissions you intend to grant.
2. Discover available models and run a confirmed connection test.
3. Start the gateway and copy its **local client credential**. This is a local bearer token, not an OpenAI API key.
4. Open **Coding Agent Hub**, choose an available model and copy its model-specific configuration. OpenCode v2.6.7 with GPT-6.2-Astra was verified in v0.9.0; other combinations remain unverified. Review the config and tool permissions before using it.

Both release executables must reside in the same directory. Never expose the gateway to a public network or share account tokens.

### OpenCode example

The disposable `benchmark-repo/opencode.json` includes a local provider example. Select the actual model available to your account before running it. The following command uses the model observed in the development benchmark; availability varies.

```powershell
python scripts/benchmark.py prepare --output "$env:TEMP/liberty-bench-example"
cd "$env:TEMP/liberty-bench-example"
$env:LIBERTY_LOCAL_TOKEN = [System.Net.NetworkCredential]::new("", (Read-Host "Local client credential" -AsSecureString)).Password
try {
  opencode run --model "liberty/gpt-6.2-astra" "Inspect py/calc.py and its tests. Fix the discount calculation so the tests pass."
} finally {
  Remove-Item Env:\LIBERTY_LOCAL_TOKEN -ErrorAction SilentlyContinue
}
```

Account-based requests use the selected account's plan allowance; authorize source sharing and review agent tool permissions before running a task. The benchmark currently preserves the successful Task A edit.

## Reproducible benchmarks

Run `python scripts/benchmark.py check-baselines` to verify all four failing fixtures without consuming provider usage. The [benchmark guide](benchmark-repo/README.md) explains disposable workspaces and independent test verification. The live runner (`./scripts/run-live-benchmarks.ps1`) automates Tasks B-D after explicit account-usage consent. It passed all three tasks with GPT-6.2-Astra through LIBERTY v0.9.0 on the verified Windows setup.

## Architecture

```mermaid
flowchart LR
  A[Compatible coding agent] -->|Authenticated loopback API| G[Rust gateway]
  D[Native Windows desktop] -->|Owns lifecycle| G
  G -->|Scoped internal bridge| D
  D -->|Official consent-based OAuth| S[Eligible ChatGPT plan]
  G --> L[Optional local runtime]
  G --> H[Human-reviewed handoff]
```

- `crates/core` â€” provider contracts, routing, session state and protocol logic
- `crates/gateway` â€” authenticated local HTTP gateway and protocol translation
- `crates/desktop` â€” Tauri host, gateway lifecycle, SIWC OAuth and encrypted account storage
- `apps/desktop` â€” React and TypeScript control center
- `companion/chromium-extension` â€” optional user-controlled browser handoff helper
- `benchmark-repo` â€” disposable coding-agent tasks
- `scripts` â€” local protocol and workflow smoke tests

## Project status

| Capability | Status |
|---|---|
| OAuth-backed ChatGPT plan access | Verified on an eligible account |
| OpenCode + GPT-6.2-Astra | 4/4 live integration tasks verified |
| Optional local Phi-4 Mini | Experimental, text-only |
| Human-reviewed browser response handoff | Available |
| Other consumer web-chat automated access | Not enabled |
| Other coding agents / platforms | Not yet qualified |
| Signed installers | Not yet available |

## Contributing

Read [CONTRIBUTING.md](CONTRIBUTING.md), [security policy](SECURITY.md), and the [technical documentation](docs/architecture.md). Contributions that improve protocol correctness, accessible integrations, privacy, and reproducible benchmarks are especially welcome.

## License

MIT â€” see [LICENSE](LICENSE). Third-party services, SDKs, model access and dependencies retain their own terms and licenses. LIBERTY is an independent project and is not affiliated with or endorsed by the providers it supports.
