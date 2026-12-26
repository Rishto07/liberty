import { useState } from "react";
import type { ModelEntry, SmokeTestResult } from "../types";

interface Props {
  models: ModelEntry[];
  gatewayRunning: boolean;
  onSmokeTest: (model: string, prompt: string, maxTokens: number) => Promise<SmokeTestResult>;
}

const READINESS_BADGE: Record<ModelEntry["readiness"], { label: string; tone: string }> = {
  ready: { label: "Ready", tone: "emerald" },
  experimental: { label: "Experimental", tone: "amber" },
  requires_review: { label: "Requires Review", tone: "amber" },
  unavailable: { label: "Unavailable", tone: "neutral" },
};

export function ModelsView({ models, gatewayRunning, onSmokeTest }: Props) {
  const [selectedModel, setSelectedModel] = useState<string>("liberty/mock-v1");
  const [prompt, setPrompt] = useState("Reply concisely to verify LIBERTY transport.");
  const [maxTokens, setMaxTokens] = useState(64);
  const [running, setRunning] = useState(false);
  const [result, setResult] = useState<SmokeTestResult | null>(null);

  const localModels = models.filter((m) => m.readiness !== "unavailable" && m.access_mode !== "openai_siwc_plan");
  const activeModel = localModels.some((m) => m.id === selectedModel) ? selectedModel : localModels[0]?.id ?? "";
  const [testError, setTestError] = useState<string | null>(null);

  const handleTest = async () => {
    if (!activeModel) return;
    setRunning(true);
    setResult(null);
    setTestError(null);
    try {
      const res = await onSmokeTest(activeModel, prompt, maxTokens);
      setResult(res);
    } catch (error) {
      setTestError(String(error));
    } finally {
      setRunning(false);
    }
  };

  return (
    <div className="stack">
      <div className="notice">
        <div>
          Only models genuinely exposed by the running gateway appear below. No fabricated model
          names, context windows, benchmark scores, or token counts are displayed.
        </div>
      </div>

      {!gatewayRunning ? (
        <div className="empty-state">
          Start the LIBERTY gateway from Overview to inspect live exposed models and run smoke
          tests.
        </div>
      ) : models.length === 0 ? (
        <div className="empty-state">No models are currently exposed by the gateway.</div>
      ) : (
        <div className="table-wrap">
          <table>
            <thead>
              <tr>
                <th>Model ID</th>
                <th>Provider</th>
                <th>Access Mode</th>
                <th>Streaming</th>
                <th>Tool Calling</th>
                <th>Readiness</th>
                <th>Limitations</th>
              </tr>
            </thead>
            <tbody>
              {models.map((m) => {
                const rd = READINESS_BADGE[m.readiness];
                return (
                  <tr key={m.id}>
                    <td className="mono">{m.id}</td>
                    <td>{m.provider}</td>
                    <td>
                      <span className="badge neutral">{m.access_mode}</span>
                    </td>
                    <td>{m.streaming ? "Yes" : "No"}</td>
                    <td>
                      <span className={`badge ${m.tool_calling === "native" || m.tool_calling === "translated" ? "emerald" : m.tool_calling !== "none" ? "amber" : "neutral"}`}>
                        {{ simulated_fixture: "Fixture only", native: "Native", translated: "Function translation",
                           human_translated: "Human proposals", unverified: "Unverified", none: "None" }[m.tool_calling]}
                      </span>
                    </td>
                    <td>
                      <span className={`badge ${rd.tone}`}>{rd.label}</span>
                    </td>
                    <td style={{ color: "var(--text-secondary)", fontSize: 12 }}>
                      {m.limitations}
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      )}

      <div className="card">
        <div className="card-header">
          <div>
            <h3 className="card-title">Local Model Smoke Test</h3>
            <p className="card-desc">
              Sends an authenticated loopback request to <code>/v1/chat/completions</code> using the
              desktop-managed client credential. For ChatGPT plan models, use Provider Studio and confirm plan usage.
            </p>
          </div>
        </div>

        <div className="grid-2" style={{ marginBottom: 12 }}>
          <label className="field">
            <span className="field-label">Enabled model</span>
            <select
              className="select mono"
              value={activeModel}
              onChange={(e) => setSelectedModel(e.target.value)}
              disabled={!gatewayRunning || localModels.length === 0}
            >
              {localModels.map((m) => (
                <option key={m.id} value={m.id}>
                  {m.id}
                </option>
              ))}
            </select>
          </label>
          <label className="field">
            <span className="field-label">Max output units (1–4096)</span>
            <input
              type="number"
              className="input tabular"
              min={1}
              max={4096}
              value={maxTokens}
              onChange={(e) => setMaxTokens(Math.max(1, Math.min(4096, Number(e.target.value) || 64)))}
            />
          </label>
        </div>

        <label className="field" style={{ marginBottom: 12 }}>
          <span className="field-label">Synthetic prompt (never logged)</span>
          <textarea
            className="textarea"
            value={prompt}
            onChange={(e) => setPrompt(e.target.value)}
            placeholder="Enter a short synthetic test prompt…"
          />
        </label>

        {activeModel === "liberty/manual-handoff-v1" && (
          <div className="notice amber" style={{ marginBottom: 12 }}>
            <div>
              Manual handoff waits for operator review and submission in the Manual Handoff Center.
              You can trigger a request here and review it in the Handoff tab.
            </div>
          </div>
        )}

        <div className="row">
          <button
            className="btn btn-primary"
            disabled={!gatewayRunning || !activeModel || running || !prompt.trim()}
            onClick={handleTest}
          >
            {running ? "Running Smoke Test…" : "Run Smoke Test"}
          </button>
        </div>

        {testError && <div className="notice danger">{testError}</div>}
        {result && (
          <div className="stack" style={{ marginTop: 14, gap: 8 }}>
            <div className={`notice ${result.ok ? "emerald" : "danger"}`}>
              <div>
                <strong>{result.ok ? "PASS" : "FAILED"}</strong> ·{" "}
                <span className="mono">{result.model}</span> ·{" "}
                <span className="tabular">{result.latency_ms} ms</span>
                {result.finish_reason ? ` · finish: ${result.finish_reason}` : ""}
                {result.provenance ? ` · provenance: ${result.provenance}` : ""}
              </div>
            </div>
            {result.error && <pre className="code-block">{result.error}</pre>}
            {result.output_preview && (
              <pre className="code-block" style={{ whiteSpace: "pre-wrap" }}>
                {result.output_preview}
              </pre>
            )}
          </div>
        )}
      </div>
    </div>
  );
}
