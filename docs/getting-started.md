# Getting started

## Supported development environment

Windows, Rust 1.99 (tested toolchain), Node.js 20+, MSVC Build Tools with C++ components, WebView2 Runtime. Other platforms are not release-qualified.

```powershell
npm --prefix apps/desktop ci
npm --prefix apps/desktop run build
cargo build --release --workspace --locked
.\target\release\liberty-desktop.exe
```

The desktop executable and gateway executable must be siblings. Do not launch a binary from `target/release/deps`.

## Connect a provider

Open Provider Studio. For an eligible ChatGPT account, initiate the official sign-in, review the requested scopes, approve plan usage if desired, and discover your account-specific model catalog. A connection test consumes your plan allowance. No provider key is required for this flow, but access is not unlimited and is subject to eligibility and limits. Unsupported browser-chat services remain disabled for automatic access.

Start Gateway on Overview. Use Coding Agent Hub to copy the local client credential. By default, the API is `http://127.0.0.1:8787/v1`. Provide clients with the local token only, not the OAuth token. Never paste it into a chat or commit it to a config file.

## Troubleshooting

- **Gateway executable not found:** launch from `target/release` with both executables together.
- **No models:** rediscover models under Provider Studio; inspect the account eligibility and plan scope.
- **Unauthorized:** verify the local client credential and port. Do not use the operator or account credential.
- **Usage limit:** stop or choose another genuinely eligible model or approved provider; do not evade service limits.
- **Tool error:** consult the compatibility matrix. Save a sanitized error and client version for a bug report.

## Release status

The current build is an unsigned Windows developer preview, not a signed installed release. The repository workflows can build portable sibling executables after CI succeeds. Validate checksums before distributing archives; an unsigned checksum does not establish publisher identity.
