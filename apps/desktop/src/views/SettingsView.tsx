import { useEffect, useState } from "react";
import type { AppPreferences, MaskedCredentialInfo } from "../types";

interface Props {
  preferences: AppPreferences | null;
  credentials: MaskedCredentialInfo[];
  onSavePreferences: (prefs: AppPreferences) => Promise<void>;
  onRotateClient: () => Promise<void>;
  onRotateOperator: () => Promise<void>;
  onCopyClient: () => Promise<string>;
}

export function SettingsView({
  preferences,
  credentials,
  onSavePreferences,
  onRotateClient,
  onRotateOperator,
  onCopyClient,
}: Props) {
  const [draft, setDraft] = useState<AppPreferences | null>(preferences);
  const [saving, setSaving] = useState(false);
  const [notice, setNotice] = useState<{ tone: string; text: string } | null>(null);

  useEffect(() => {
    setDraft(preferences);
  }, [preferences]);

  if (!draft) {
    return <div className="empty-state">Loading preferences…</div>;
  }

  const update = <K extends keyof AppPreferences>(key: K, value: AppPreferences[K]) => {
    setDraft((prev) => (prev ? { ...prev, [key]: value } : prev));
  };

  const handleSave = async () => {
    setSaving(true);
    setNotice(null);
    try {
      await onSavePreferences(draft);
      setNotice({
        tone: "emerald",
        text: "Preferences saved atomically. Restart the gateway if port or runtime options changed.",
      });
    } catch (e) {
      setNotice({ tone: "danger", text: String(e) });
    } finally {
      setSaving(false);
    }
  };

  const handleRotate = async (role: "client" | "operator") => {
    setNotice(null);
    try {
      if (role === "client") {
        await onRotateClient();
      } else {
        await onRotateOperator();
      }
      setNotice({
        tone: "emerald",
        text: `Rotated ${role} credential and synchronized immediately with the running gateway (old credential invalidated).`,
      });
    } catch (e) {
      setNotice({ tone: "danger", text: String(e) });
    }
  };

  return (
    <div className="stack">
      {notice && (
        <div className={`notice ${notice.tone}`} role="status">
          <div>{notice.text}</div>
        </div>
      )}

      <div className="grid-2" style={{ alignItems: "start" }}>
        <div className="card">
          <div className="card-header">
            <div>
              <h3 className="card-title">Appearance &amp; Gateway Startup</h3>
              <p className="card-desc">Crash-safe local preferences (no secrets stored).</p>
            </div>
          </div>

          <div className="stack" style={{ gap: 12 }}>
            <label className="field">
              <span className="field-label">Theme</span>
              <select
                className="select"
                value={draft.theme}
                onChange={(e) => update("theme", e.target.value as "dark" | "light")}
              >
                <option value="dark">Deep Graphite (Dark)</option>
                <option value="light">Studio Slate (Light)</option>
              </select>
            </label>

            <div className="grid-2">
              <label className="field">
                <span className="field-label">Loopback port (1024–65535)</span>
                <input
                  type="number"
                  className="input tabular"
                  min={1024}
                  max={65535}
                  value={draft.port}
                  onChange={(e) => update("port", Number(e.target.value) || 8787)}
                />
              </label>
              <label className="field">
                <span className="field-label">Smoke-test timeout (secs)</span>
                <input
                  type="number"
                  className="input tabular"
                  min={5}
                  max={300}
                  value={draft.request_timeout_secs}
                  onChange={(e) =>
                    update("request_timeout_secs", Number(e.target.value) || 30)
                  }
                />
              </label>
            </div>

            <label className="checkbox-row">
              <input
                type="checkbox"
                checked={draft.auto_start_gateway}
                onChange={(e) => update("auto_start_gateway", e.target.checked)}
              />
              <span>Auto-start managed gateway when LIBERTY opens</span>
            </label>

            <label className="checkbox-row">
              <input
                type="checkbox"
                checked={draft.enable_manual_handoff}
                onChange={(e) => update("enable_manual_handoff", e.target.checked)}
              />
              <span>Enable Manual Handoff Center (distinct operator credential)</span>
            </label>

            <label className="checkbox-row">
              <input
                type="checkbox"
                checked={draft.redact_diagnostics}
                onChange={(e) => update("redact_diagnostics", e.target.checked)}
              />
              <span>Sanitize diagnostics &amp; suppress prompt/content logging</span>
            </label>
          </div>
        </div>

        <div className="card">
          <div className="card-header">
            <div>
              <h3 className="card-title">Local Inference Runtime (xOllama)</h3>
              <p className="card-desc">
                Loopback-only detection. Never downloads model weights or modifies global config.
              </p>
            </div>
          </div>

          <div className="stack" style={{ gap: 12 }}>
            <label className="checkbox-row">
              <input
                type="checkbox"
                checked={draft.enable_local_runtime}
                onChange={(e) => update("enable_local_runtime", e.target.checked)}
              />
              <span>Attach pre-started local loopback runtime on gateway start</span>
            </label>

            <label className="field">
              <span className="field-label">Local runtime port (must differ from gateway port)</span>
              <input
                type="number"
                className="input tabular"
                min={1024}
                max={65535}
                value={draft.local_runtime_port}
                onChange={(e) => update("local_runtime_port", Number(e.target.value) || 11434)}
              />
            </label>

            <label className="checkbox-row">
              <input
                type="checkbox"
                checked={draft.local_runtime_confirmed}
                onChange={(e) => update("local_runtime_confirmed", e.target.checked)}
              />
              <span>
                I confirm this runtime is local-only with cloud features disabled (required for
                Phi-4 Mini).
              </span>
            </label>

            <div className="notice" style={{ fontSize: 12 }}>
              <div>
                LIBERTY probes <code>http://127.0.0.1:&lt;port&gt;/api/tags</code> for{" "}
                <code>phi4-mini:latest</code> and rejects remote-tagged entries.
              </div>
            </div>
          </div>
        </div>
      </div>

      <div className="row">
        <button className="btn btn-primary" disabled={saving} onClick={handleSave}>
          {saving ? "Saving…" : "Save Preferences"}
        </button>
      </div>

      <div className="card">
        <div className="card-header">
          <div>
            <h3 className="card-title">Credential Management &amp; Isolation</h3>
            <p className="card-desc">
              Secrets are never stored in frontend localStorage, plaintext JSON config, or logs.
            </p>
          </div>
        </div>

        <label className="checkbox-row" style={{ marginBottom: 14 }}>
          <input
            type="checkbox"
            checked={draft.store_credentials_in_os_vault}
            onChange={(e) => update("store_credentials_in_os_vault", e.target.checked)}
          />
          <span>Persist credentials in Windows Credential Manager (OS keyring)</span>
        </label>

        <div className="table-wrap">
          <table>
            <thead>
              <tr>
                <th>Credential Role</th>
                <th>Storage Backend</th>
                <th>Fingerprint (masked)</th>
                <th>Actions</th>
              </tr>
            </thead>
            <tbody>
              {credentials.map((c) => (
                <tr key={c.role}>
                  <td style={{ fontWeight: 600 }}>
                    {c.role === "client"
                      ? "Client Bearer (LIBERTY_LOCAL_TOKEN)"
                      : "Operator Bearer (LIBERTY_HANDOFF_TOKEN)"}
                  </td>
                  <td>{c.source}</td>
                  <td className="mono">{c.fingerprint}</td>
                  <td>
                    <div className="row">
                      {c.role === "client" && (
                        <button
                          className="btn btn-sm"
                          onClick={async () => {
                            const msg = await onCopyClient();
                            setNotice({ tone: "emerald", text: msg });
                          }}
                        >
                          Copy
                        </button>
                      )}
                      <button
                        className="btn btn-sm btn-danger"
                        onClick={() => handleRotate(c.role)}
                      >
                        Rotate
                      </button>
                    </div>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </div>
    </div>
  );
}
