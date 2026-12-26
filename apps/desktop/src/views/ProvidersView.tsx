import { useEffect, useMemo, useState } from "react";
import { api, formatError } from "../api";
import type { ProviderCard, ProviderUiState, SiwcModel, SiwcStatus, SiwcTestResult } from "../types";

interface Props {
  providers: ProviderCard[];
  gatewayRunning: boolean;
  onRefresh: () => Promise<void>;
}

const STATE_META: Record<ProviderUiState, { label: string; tone: string }> = {
  available: { label: "Available", tone: "emerald" },
  configured: { label: "Configured", tone: "emerald" },
  experimental: { label: "Experimental", tone: "amber" },
  permission_required: { label: "Permission Required", tone: "amber" },
  unavailable: { label: "Unavailable", tone: "neutral" },
  error: { label: "Error", tone: "danger" },
  disabled: { label: "Disabled", tone: "neutral" },
};

const ACCESS_LABELS: Record<string, string> = {
  deterministic_fixture: "Deterministic Fixture",
  local_runtime: "Loopback Local Runtime",
  manual_handoff: "Manual Human Handoff",
  unapproved_web: "Unapproved Web Service",
};

export function ProvidersView({ providers, gatewayRunning, onRefresh }: Props) {
  const [filter, setFilter] = useState<"all" | "enabled" | "disabled">("all");
  const [refreshing, setRefreshing] = useState(false);
  const [siwc, setSiwc] = useState<SiwcStatus | null>(null);
  const [siwcBusy, setSiwcBusy] = useState(false);
  const [siwcMsg, setSiwcMsg] = useState<string | null>(null);
  const [siwcModels, setSiwcModels] = useState<SiwcModel[]>([]);
  const [siwcSelectedModel, setSiwcSelectedModel] = useState<string>("");
  const [siwcConfirmUse, setSiwcConfirmUse] = useState(false);
  const [siwcTestResult, setSiwcTestResult] = useState<SiwcTestResult | null>(null);

  useEffect(() => {
    void api.siwcGetStatus().then(setSiwc).catch(() => {});
  }, []);

  useEffect(() => {
    if (siwc?.state !== "signing_in") return;
    const id = window.setInterval(() => {
      void api.siwcGetStatus().then(setSiwc).catch(() => {});
    }, 1500);
    return () => window.clearInterval(id);
  }, [siwc?.state]);

  const handleSiwcStart = async () => {
    setSiwcBusy(true);
    setSiwcMsg(null);
    try {
      const res = await api.siwcStartSignIn();
      setSiwc(await api.siwcGetStatus());
      setSiwcMsg(`Opened official OpenAI authorization page (callback: ${res.redirect_uri}).`);
    } catch (e) {
      setSiwcMsg(formatError(e));
    } finally {
      setSiwcBusy(false);
    }
  };

  const filtered = useMemo(() => {
    if (filter === "enabled") return providers.filter((p) => p.enabled);
    if (filter === "disabled") return providers.filter((p) => !p.enabled);
    return providers;
  }, [providers, filter]);

  const handleRefresh = async () => {
    setRefreshing(true);
    try {
      await onRefresh();
    } finally {
      setRefreshing(false);
    }
  };

  return (
    <div className="stack">
      <div className="card">
        <div className="card-header">
          <div>
            <div className="row">
              <h3 className="card-title">Continue with ChatGPT (Official SIWC OAuth)</h3>
              <span
                className={`badge ${
                  siwc?.state === "connected"
                    ? "emerald"
                    : siwc?.state === "signing_in"
                    ? "amber"
                    : siwc?.state === "error"
                    ? "danger"
                    : "neutral"
                }`}
              >
                {siwc?.state === "connected"
                  ? "Connected"
                  : siwc?.state === "signing_in"
                  ? "Waiting for browser consent…"
                  : siwc?.state === "error"
                  ? "Error"
                  : "Not Connected"}
              </span>
            </div>
            <p className="card-desc">
              {siwc?.plan_note ??
                "Official OpenAI OAuth with PKCE S256, dynamic client registration, and Windows Credential Manager storage."}
            </p>
          </div>
          <div className="row">
            {siwc?.state === "signing_in" ? (
              <button
                className="btn btn-sm btn-danger"
                onClick={() => void api.siwcCancelSignIn().then(setSiwc)}
              >
                Cancel Sign-In
              </button>
            ) : siwc?.state === "connected" ? (
              <>
                <button
                  className="btn btn-sm"
                  disabled={siwcBusy}
                  onClick={async () => {
                    setSiwcBusy(true);
                    try {
                      setSiwc(await api.siwcRefreshToken());
                      setSiwcMsg("Tokens refreshed.");
                    } catch (e) {
                      setSiwcMsg(formatError(e));
                    } finally {
                      setSiwcBusy(false);
                    }
                  }}
                >
                  Refresh Token
                </button>
                <button
                  className="btn btn-sm btn-danger"
                  disabled={siwcBusy}
                  onClick={async () => {
                    setSiwc(await api.siwcDisconnect());
                    setSiwcMsg("Disconnected and removed local credentials.");
                  }}
                >
                  Disconnect
                </button>
              </>
            ) : (
              <button
                className="btn btn-sm btn-primary"
                disabled={siwcBusy}
                onClick={() => void handleSiwcStart()}
              >
                Continue with ChatGPT
              </button>
            )}
          </div>
        </div>
        {siwc && (
          <div className="row" style={{ fontSize: 12, color: "var(--text-secondary)" }}>
            <span className="mono">Host ID: {siwc.host_id}</span>
            {siwc.email && <span>· Account: {siwc.email}</span>}
            {siwc.state === "connected" && (
              <span className={`badge ${siwc.has_plan_usage_scope ? "emerald" : "amber"}`}>
                {siwc.has_plan_usage_scope
                  ? "Plan-usage scope granted"
                  : "Identity only (no plan-usage scope)"}
              </span>
            )}
          </div>
        )}
        {siwc?.state === "connected" && siwc.has_plan_usage_scope && (
          <div
            style={{
              marginTop: 12,
              paddingTop: 12,
              borderTop: "1px solid var(--border-subtle)",
            }}
            className="stack"
          >
            <div className="row-between">
              <div className="row">
                <button
                  className="btn btn-sm"
                  disabled={siwcBusy}
                  onClick={async () => {
                    setSiwcBusy(true);
                    setSiwcMsg(null);
                    try {
                      const list = await api.siwcListModels();
                      setSiwcModels(list);
                      if (list.length > 0 && !siwcSelectedModel) {
                        setSiwcSelectedModel(list[0].id);
                      }
                      setSiwcMsg(`Discovered ${list.length} authorized model(s) from official catalog.`);
                    } catch (e) {
                      setSiwcMsg(formatError(e));
                    } finally {
                      setSiwcBusy(false);
                    }
                  }}
                >
                  Discover Models
                </button>
                {siwcModels.length > 0 && (
                  <select
                    className="select mono"
                    value={siwcSelectedModel}
                    onChange={(e) => setSiwcSelectedModel(e.target.value)}
                  >
                    {siwcModels.map((m) => (
                      <option key={m.id} value={m.id}>
                        {m.display_name} ({m.id})
                      </option>
                    ))}
                  </select>
                )}
              </div>
              <button
                className="btn btn-sm btn-primary"
                disabled={siwcBusy || !siwcSelectedModel || !siwcConfirmUse}
                onClick={async () => {
                  setSiwcBusy(true);
                  setSiwcTestResult(null);
                  setSiwcMsg(null);
                  try {
                    const res = await api.siwcTestConnection(siwcSelectedModel, siwcConfirmUse);
                    setSiwcTestResult(res);
                  } catch (e) {
                    setSiwcMsg(formatError(e));
                  } finally {
                    setSiwcBusy(false);
                  }
                }}
              >
                Test Connection
              </button>
            </div>
            <label className="checkbox-row" style={{ fontSize: 12 }}>
              <input
                type="checkbox"
                checked={siwcConfirmUse}
                onChange={(e) => setSiwcConfirmUse(e.target.checked)}
              />
              <span>
                Confirm this request consumes my eligible ChatGPT plan allowance (never paid API billing).
              </span>
            </label>
            {siwcTestResult && (
              <div className={`notice ${siwcTestResult.ok ? "emerald" : "danger"}`}>
                <div>
                  <strong>{siwcTestResult.ok ? "PASS" : "FAILED"}</strong> ·{" "}
                  <span className="mono">{siwcTestResult.model}</span> ·{" "}
                  <span className="tabular">{siwcTestResult.latency_ms} ms</span> ·{" "}
                  response.completed: {siwcTestResult.saw_response_completed ? "yes" : "no"}
                  {siwcTestResult.output_preview && (
                    <pre className="code-block" style={{ marginTop: 6, whiteSpace: "pre-wrap" }}>
                      {siwcTestResult.output_preview}
                    </pre>
                  )}
                  {siwcTestResult.error && (
                    <pre className="code-block" style={{ marginTop: 6, whiteSpace: "pre-wrap" }}>
                      {siwcTestResult.error}
                    </pre>
                  )}
                </div>
              </div>
            )}
          </div>
        )}

        {siwc?.last_error ? (
          <div className="notice danger" style={{ marginTop: 10 }} role="alert">
            <div>
              <strong>OAuth Error:</strong> {siwc.last_error}
            </div>
          </div>
        ) : siwcMsg ? (
          <div className="notice blue" style={{ marginTop: 10 }} role="status">
            <div>{siwcMsg}</div>
          </div>
        ) : null}
      </div>

      <div className="notice blue">
        <div>
          <strong>Fail-closed provider registry.</strong> Consumer web providers (ChatGPT, Claude,
          Gemini, Qwen, Kimi, Arena, DeepSeek) remain disabled until an official, authorized access
          mechanism is explicitly verified. No fake enable buttons are provided.
        </div>
        <button className="btn btn-sm" disabled={refreshing} onClick={handleRefresh}>
          {refreshing ? "Refreshing…" : "Refresh"}
        </button>
      </div>

      {!gatewayRunning && (
        <div className="notice amber">
          <div>
            Gateway is stopped. Showing static backend capability policy; start the gateway to
            verify live enabled providers.
          </div>
        </div>
      )}

      <div className="row-between">
        <div className="row">
          <button
            className={`btn btn-sm ${filter === "all" ? "btn-primary" : ""}`}
            onClick={() => setFilter("all")}
          >
            All ({providers.length})
          </button>
          <button
            className={`btn btn-sm ${filter === "enabled" ? "btn-primary" : ""}`}
            onClick={() => setFilter("enabled")}
          >
            Enabled ({providers.filter((p) => p.enabled).length})
          </button>
          <button
            className={`btn btn-sm ${filter === "disabled" ? "btn-primary" : ""}`}
            onClick={() => setFilter("disabled")}
          >
            Disabled ({providers.filter((p) => !p.enabled).length})
          </button>
        </div>
      </div>

      {filtered.length === 0 ? (
        <div className="empty-state">No providers match the current filter.</div>
      ) : (
        <div className="grid-2">
          {filtered.map((p) => {
            const st = STATE_META[p.ui_state] ?? { label: p.ui_state, tone: "neutral" };
            return (
              <div className="card" key={p.id}>
                <div className="card-header" style={{ marginBottom: 8 }}>
                  <div>
                    <h3 className="card-title">{p.name}</h3>
                    <div className="mono" style={{ fontSize: 11.5, color: "var(--text-muted)" }}>
                      {p.id}
                    </div>
                  </div>
                  <span className={`badge ${st.tone}`}>{st.label}</span>
                </div>

                <p style={{ margin: "0 0 10px", fontSize: 12.5, color: "var(--text-secondary)" }}>
                  {p.reason}
                </p>

                <div className="row" style={{ gap: 6 }}>
                  <span className="badge neutral">
                    {ACCESS_LABELS[p.access_mode] ?? p.access_mode}
                  </span>
                  {p.text && <span className="badge blue">Text</span>}
                  {p.streaming && <span className="badge emerald">Streaming</span>}
                  {p.buffered_sse && <span className="badge amber">Buffered SSE</span>}
                  {p.responses_api && <span className="badge blue">Responses API</span>}
                  {p.simulated_tool_calls && (
                    <span className="badge amber">Simulated Tools</span>
                  )}
                  {p.native_tools && <span className="badge emerald">Native Tools</span>}
                  {!p.official_token_usage && (
                    <span className="badge neutral">Usage: null</span>
                  )}
                </div>

                {p.provenance && (
                  <div
                    style={{
                      marginTop: 10,
                      paddingTop: 8,
                      borderTop: "1px solid var(--border-subtle)",
                      fontSize: 11.5,
                      color: "var(--text-muted)",
                    }}
                  >
                    Provenance header: <code className="mono">{p.provenance}</code>
                  </div>
                )}
              </div>
            );
          })}
        </div>
      )}
    </div>
  );
}
