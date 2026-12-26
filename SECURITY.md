# Security policy

## Supported versions

| Version | Status |
|---|---|
| 0.9.x | Developer preview; current review target |
| Earlier versions | Historical; unsupported |

LIBERTY is not independently security-audited or production-certified. Use it only in a trusted local, single-user environment. Do not expose the gateway remotely.

## Trust boundaries

- Desktop-only OAuth and protected local credential storage (Windows DPAPI for account bundles).
- Loopback-only gateway; separate client/operator and scoped bridge/companion credentials. The SIWC bridge carries a separate per-launch local secret, not account tokens.
- Explicit provider permission and plan usage; no provider key harvesting, browser-cookie extraction, restricted-site scraping or quota circumvention.
- No arbitrary shell commands executed by LIBERTY from a model proposal. Client-side tools remain subject to the coding agent's permission controls.
- Metadata-oriented diagnostics and no intentional persistent raw prompt logging. Avoid supplying secrets even in authorized conversations.

These are design goals and tested boundaries, not a guarantee against every attack. The loopback service is not a defense against hostile processes running as the same user. Keep local credentials private.

## Vulnerability reporting

Use the repository's GitHub private vulnerability reporting once enabled. Until that mechanism is available, do not share sensitive details in public issues: request a private reporting channel without posting exploit data or credentials. Include affected version, reproduction steps, impact, and a sanitized proof of concept.

If compromised, stop the gateway, rotate local credentials, disconnect the account and review/revoke the application's granted account access through the provider's official settings.
