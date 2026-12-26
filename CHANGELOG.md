# Changelog

## 0.9.0 — Developer preview (2026-12-26)

- Official Sign in with ChatGPT: dynamic OAuth registration, consent, model discovery, streaming inference, token refresh, and DPAPI-encrypted local storage on Windows.
- Secure desktop-hosted SIWC bridge and local gateway protocol translation for supported requests, including function calls and results.
- Verified live GPT-6.2-Astra inference and four real OpenCode coding-agent integration tasks (A-D). The automated B-D runner recorded 12 correlated completed SIWC turns and all acceptance tests passed independently.
- Added a consent-gated Windows benchmark launcher with secure credential entry, authentication preflight and reproducible disposable workspaces.
- Limitations: account eligibility, provider quota, four small smoke tasks on one qualified client/model setup, unsigned development executables, incomplete coverage of other coding agents.

## 0.8.1 — Integration hardening

- Real session tracking, fixture exclusion from automatic routing, scoped companion credential, response digests and streaming lifecycle updates.
- Human-assisted tool proposal translation for compatible clients.

## 0.8.0 — Continuous sessions

- Session state-machine groundwork and production automatic routing; companion prototype.

## 0.7.0 — Live proof groundwork

- Authenticated routing endpoint, lifecycle transaction fix, isolated coding benchmarks and manually verified browser handoff.

## 0.6.0 — Provider SDK

- Provider contract, registry, routing policy, and diagnostic CLI.

## 0.5.0 — Desktop hardening

- Credential synchronization, Windows credential persistence, lifecycle and backup integrity checks.

## 0.4.0 — Native desktop

- Tauri/React Windows control center and request monitoring.

## 0.3.0 — Local intelligence

- Experimental local inference and human-reviewed text handoff.

## 0.2.0 — Agent protocol

- Stateless Chat Completions/Responses subsets and synthetic tool-call fixture.

## 0.1.0 — Gateway

- Authenticated loopback gateway, streaming, cancellation and conformance tests.
