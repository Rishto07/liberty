# Architecture

LIBERTY separates coding-agent transport, provider contracts, account authorization, and user interface. It is intended for a local single-user environment, not a shared or remotely hosted model proxy.

| Component | Responsibility |
|---|---|
| Core | Canonical provider abstractions, routing capability checks, sessions, protocol validation |
| Gateway | Authenticated IPv4 loopback endpoints, request translation, streaming, provider selection and cancellation |
| Desktop | Owns gateway child process, Windows protection for account state, SIWC OAuth and private local SIWC bridge |
| Frontend | Provider status, account controls, model selection, local key copy, diagnostics and handoff review |
| Companion | Optional explicit manual handoff operations; not a consumer-web automation engine |

## SIWC path

A compatible local client sends a request using the gateway credential. The gateway translates supported protocol fields into the approved Responses format and uses a scoped internal bridge to the desktop. The desktop uses official consent-based account authorization; access/refresh tokens remain in its trusted backend. Streaming events return to the client. The local agent, not LIBERTY, executes approved tools.

The implementation uses official public provider endpoints and account-specific model discovery. For documented preview limitations and scope requirements, consult [OpenAI SIWC documentation](https://developers.openai.com/siwc/token-sharing-open-source). Do not treat this integration as access to existing ChatGPT conversations.

## Other paths

Optional local inference attaches to a configured loopback runtime. Human-assisted handoff uses separate operator privileges to review and submit a response. Fixture providers are explicitly for testing. Normal automatic routing must not silently select a deterministic fixture.

## Trust model and limitations

- Local single-user, trusted host; network access remains loopback for local client/bridge services.
- Credentials are scoped to their responsibilities; model output is untrusted.
- Provider permissions and agent tool approvals are not interchangeable.
- Requests are bounded and session metadata tracked. Account/API limitations and unsupported fields must be surfaced to clients.
- No claim of independent security audit, universal OpenAI protocol parity or arbitrary model/provider access.
