# Contributing to LIBERTY

Thanks for contributing! We value useful, original improvements backed by reproducible evidence.

## First contribution

1. Read the [architecture](docs/architecture.md) and [compatibility matrix](docs/compatibility.md).
2. Open an issue or discuss the expected behavior before major changes.
3. Create a focused branch and add regression tests.
4. Run the checks below. Describe the change, evidence, limitations, and any relevant AI assistance in the PR.

```powershell
npm --prefix apps/desktop ci
npm --prefix apps/desktop run build
cargo fmt --all --check
cargo build -p liberty-gateway --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo build --release --workspace --locked
```

The desktop tests use the Windows platform and expect a built gateway executable. The `--offline` flag is optional for an already populated Cargo cache. Account-based live tests are opt-in, not CI requirements.

## Ground rules

- Keep API and provider contracts precise; distinguish synthetic test fixtures from genuine intelligence.
- Do not commit secrets, user data, private logs, local state, dependency caches, or built executables.
- Add authorized provider integrations only; do not bypass provider restrictions or access private consumer endpoints.
- Do not claim support based merely on a successful HTTP request. A coding-agent benchmark needs a verified task result.
- Maintain local authentication, prompt privacy, cancellation, and agent approval boundaries.
- Flag limitations honestly and disclose AI-assisted contributions when relevant. Contributors remain responsible for reviewing their changes.

## Security

Report security issues privately; see [SECURITY.md](SECURITY.md). Please follow the [code of conduct](CODE_OF_CONDUCT.md).
