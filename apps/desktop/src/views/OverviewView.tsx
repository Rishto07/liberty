import { useState } from "react";
import type { GatewayOverview } from "../types";

interface Props {
  overview: GatewayOverview | null;
  busy: boolean;
  onStart: () => Promise<void>;
  onStop: () => Promise<void>;
  onRestart: () => Promise<void>;
  onProbeRuntime: () => Promise<void>;
  onClearDiagnostics: () => Promise<void>;
  onNavigate: (section: "providers" | "models" | "handoff" | "settings") => void;
}

function phaseBadge(phase: GatewayOverview["phase"]) {
  switch (phase) {
    case "running":
      return <span className="badge emerald">Running</span>;
    case "starting":
      return <span className="badge amber">Starting</span>;
    case "error":
      return <span className="badge danger">Error</span>;
    default:
      return <span className="badge neutral">Stopped</span>;
  }
}

function formatTime(ms: number): string {
  try {
    return new Date(ms).toLocaleTimeString([], {
      hour: "2-digit",
      minute: "2-digit",
      second: "2-digit",
    });
  } catch {
    return String(ms);
  }
}

export function OverviewView({
  overview,
  busy,
  onStart,
  onStop,
  onRestart,
  onProbeRuntime,
  onClearDiagnostics,
  onNavigate,
}: Props) {
  const [probing, setProbing] = useState(false);

  if (!overview) {
    return <div className="empty-state">Loading gateway status from native backend…</div>;
  }

  const isRunning = overview.phase === "running";

  const handleProbe = async () => {
    setProbing(true);
    try {
      await onProbeRuntime();
    } finally {
      setProbing(false);
    }
  };

  return (
    <div className="stack">
      <div className="card">
        <div className="row-between">
          <div>
            <div className="row">
              <h2 className="card-title">Gateway Lifecycle</h2>
              {phaseBadge(overview.phase)}
              <span className="badge neutral mono">v{overview.version}</span>
            </div>
            <p className="card-desc">
              Loopback-only local gateway at{" "}
              <code className="mono">{overview.bind_address}</code>
              {overview.pid ? ` · PID ${overview.pid} (LIBERTY-owned)` : " · No managed process"}
            </p>
          </div>
          <div className="row">
            <button
              className="btn btn-primary"
              disabled={busy || isRunning}
              onClick={onStart}
            >
              Start Gateway
            </button>
            <button
              className="btn"
              disabled={busy || !isRunning}
              onClick={onRestart}
            >
              Restart
            </button>
            <button
              className="btn btn-danger"
              disabled={busy || !isRunning}
              onClick={onStop}
            >
              Stop
            </button>
          </div>
        </div>
      </div>

      {overview.last_error && (
        <div className="notice danger" role="alert">
          <div>
            <strong>Last error:</strong> {overview.last_error}
          </div>
        </div>
      )}

      <div className="grid-4">
        <div className="card">
          <div className="metric-label">Active Requests</div>
          <div className="metric-value tabular">{overview.active_requests}</div>
          <div className="metric-sub tabular">
            {overview.available_slots} of {overview.max_slots} slots free
          </div>
        </div>

        <div className="card">
          <div className="metric-label">Providers</div>
          <div className="metric-value tabular">
            {overview.enabled_providers}{" "}
            <span style={{ fontSize: 13, fontWeight: 500, color: "var(--text-muted)" }}>
              enabled
            </span>
          </div>
          <div className="metric-sub tabular">
            {overview.disabled_providers} disabled / unverified
          </div>
        </div>

        <div className="card">
          <div className="metric-label">Local Runtime</div>
          <div className="metric-value" style={{ fontSize: 16 }}>
            {overview.runtime.phi4_mini_available
              ? "Phi-4 Mini Ready"
              : overview.runtime.reachable
              ? "Model Missing"
              : overview.runtime.detected_binary
              ? "Installed (Offline)"
              : "Not Detected"}
          </div>
          <div className="metric-sub">{overview.runtime.detail}</div>
        </div>

        <div className="card">
          <div className="metric-label">Gateway Mode</div>
          <div className="metric-value" style={{ fontSize: 16 }}>
            {overview.mode === "opt_in_local"
              ? "Opt-in Local"
              : overview.mode === "deterministic_fixture"
              ? "Fixture Only"
              : "Offline"}
          </div>
          <div className="metric-sub">
            {overview.manual_handoff_enabled ? "Manual handoff on" : "Manual handoff off"}
          </div>
        </div>
      </div>

      <div className="grid-2">
        <div className="card">
          <div className="card-header">
            <div>
              <h3 className="card-title">Runtime &amp; Boundary Status</h3>
              <p className="card-desc">Verified directly by the Rust desktop controller.</p>
            </div>
            <button className="btn btn-sm" disabled={probing} onClick={handleProbe}>
              {probing ? "Probing…" : "Probe Local Runtime"}
            </button>
          </div>
          <div className="kv-list">
            <div className="kv-row">
              <span className="kv-key">Bound address</span>
              <span className="kv-val mono">{overview.bind_address}</span>
            </div>
            <div className="kv-row">
              <span className="kv-key">Client credential store</span>
              <span className="kv-val">{overview.client_credential_source}</span>
            </div>
            <div className="kv-row">
              <span className="kv-key">Operator credential store</span>
              <span className="kv-val">{overview.operator_credential_source}</span>
            </div>
            <div className="kv-row">
              <span className="kv-key">xOllama binary</span>
              <span className="kv-val mono" style={{ fontSize: 11.5 }}>
                {overview.runtime.detected_binary ?? "Not found on PATH/default path"}
              </span>
            </div>
            <div className="kv-row">
              <span className="kv-key">External web automation</span>
              <span className="kv-val">
                <span className="badge neutral">Disabled (policy)</span>
              </span>
            </div>
          </div>
        </div>

        <div className="card">
          <div className="card-header">
            <div>
              <h3 className="card-title">Quick Actions</h3>
              <p className="card-desc">Jump to verified interoperability controls.</p>
            </div>
          </div>
          <div className="stack" style={{ gap: 8 }}>
            <button className="btn" style={{ justifyContent: "space-between" }} onClick={() => onNavigate("providers")}>
              <span>Inspect Provider Registry</span>
              <span className="badge neutral">{overview.enabled_providers + overview.disabled_providers}</span>
            </button>
            <button className="btn" style={{ justifyContent: "space-between" }} onClick={() => onNavigate("models")}>
              <span>Run Enabled Model Smoke Test</span>
              <span className="badge emerald">Live</span>
            </button>
            <button className="btn" style={{ justifyContent: "space-between" }} onClick={() => onNavigate("handoff")}>
              <span>Open Manual Handoff Queue</span>
              <span className={overview.manual_handoff_enabled ? "badge amber" : "badge neutral"}>
                {overview.manual_handoff_enabled ? "Operator" : "Off"}
              </span>
            </button>
            <button className="btn" style={{ justifyContent: "space-between" }} onClick={() => onNavigate("settings")}>
              <span>Configure Runtime &amp; Credentials</span>
              <span className="badge blue">Security</span>
            </button>
          </div>
        </div>
      </div>

      <div className="card">
        <div className="card-header">
          <div>
            <h3 className="card-title">Recent Sanitized Diagnostics</h3>
            <p className="card-desc">
              No prompts, source code, responses, or credentials are recorded here.
            </p>
          </div>
          <button
            className="btn btn-sm btn-ghost"
            disabled={overview.diagnostics.length === 0}
            onClick={onClearDiagnostics}
          >
            Clear Log
          </button>
        </div>
        {overview.diagnostics.length === 0 ? (
          <div className="empty-state">No diagnostic events recorded in this session.</div>
        ) : (
          <div className="table-wrap">
            <table>
              <thead>
                <tr>
                  <th>Time</th>
                  <th>Level</th>
                  <th>Component</th>
                  <th>Message</th>
                </tr>
              </thead>
              <tbody>
                {overview.diagnostics.slice(0, 12).map((d, idx) => (
                  <tr key={`${d.timestamp_ms}-${idx}`}>
                    <td className="mono tabular" style={{ whiteSpace: "nowrap" }}>
                      {formatTime(d.timestamp_ms)}
                    </td>
                    <td>
                      <span
                        className={`badge ${
                          d.level === "error"
                            ? "danger"
                            : d.level === "warn"
                            ? "amber"
                            : "neutral"
                        }`}
                      >
                        {d.level}
                      </span>
                    </td>
                    <td className="mono">{d.component}</td>
                    <td>{d.message}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </div>
    </div>
  );
}
