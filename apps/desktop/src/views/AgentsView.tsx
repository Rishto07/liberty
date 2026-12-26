import { useState } from "react";
import type { AgentProfile, BackupEntry, ModelEntry } from "../types";

interface Props {
  profiles: AgentProfile[];
  models: ModelEntry[];
  backups: BackupEntry[];
  selectedModel: string;
  bindAddress: string;
  onSelectModel: (model: string) => void;
  onCopyClientToken: () => Promise<string>;
  onRestoreBackup: (backupId: string) => Promise<void>;
}

const COMPAT_BADGE: Record<AgentProfile["compatibility_status"], { label: string; tone: string }> = {
  verified_live: { label: "Live verified", tone: "emerald" },
  experimental_siwc: { label: "SIWC experimental", tone: "amber" },
  human_review: { label: "Human review", tone: "amber" },
  partial_fixture: { label: "Partial (Fixture)", tone: "amber" },
  experimental_local: { label: "Experimental Local", tone: "blue" },
  unverified: { label: "Unverified", tone: "neutral" },
};

export function AgentsView({
  profiles,
  models,
  backups,
  selectedModel,
  bindAddress,
  onSelectModel,
  onCopyClientToken,
  onRestoreBackup,
}: Props) {
  const selectable = models.filter((m) => m.readiness !== "unavailable");
  const [copiedId, setCopiedId] = useState<string | null>(null);
  const [tokenMsg, setTokenMsg] = useState<string | null>(null);

  const copySnippet = async (id: string, text: string) => {
    try {
      await navigator.clipboard.writeText(text);
      setCopiedId(id);
      setTimeout(() => setCopiedId((curr) => (curr === id ? null : curr)), 2000);
    } catch {
      setTokenMsg("Clipboard access denied by system.");
    }
  };

  const handleCopyToken = async () => {
    try {
      const msg = await onCopyClientToken();
      setTokenMsg(msg);
      setTimeout(() => setTokenMsg(null), 3500);
    } catch (e) {
      setTokenMsg(String(e));
    }
  };

  return (
    <div className="stack">
      <div className="card">
        <div className="row-between">
          <div>
            <h3 className="card-title">Client Connection Parameters</h3>
            <p className="card-desc">
              LIBERTY never silently overwrites coding-agent configurations. Copy model-specific snippets
              and keep the client credential separate from operator handoff credentials.
            </p>
          </div>
          <div className="row">
            <select
              className="select mono"
              value={selectedModel}
              onChange={(e) => onSelectModel(e.target.value)}
              disabled={selectable.length === 0}
            >
              <option value="">{selectable.length ? "Select a live model" : "Start gateway to discover models"}</option>
              {selectable.map((m) => (
                <option key={m.id} value={m.id}>
                  {m.id} — {m.provider}
                </option>
              ))}
            </select>
            <button className="btn" onClick={handleCopyToken}>
              Copy Client Credential
            </button>
          </div>
        </div>
        <div className="row" style={{ marginTop: 10 }}>
          <span className="badge neutral mono">Base URL: {bindAddress}/v1</span>
          <span className="badge neutral">Auth: Bearer (LIBERTY_LOCAL_TOKEN)</span>
          <span className="badge emerald">Browser origins rejected</span>
        </div>
        {tokenMsg && (
          <div className="notice emerald" style={{ marginTop: 10 }}>
            <div>{tokenMsg}</div>
          </div>
        )}
      </div>

      {profiles.length === 0 && <div className="empty-state">Select an available gateway model to generate matching configurations.</div>}
      <div className="grid-2">
        {profiles.map((agent) => {
          const cb = COMPAT_BADGE[agent.compatibility_status];
          return (
            <div className="card" key={agent.id}>
              <div className="card-header">
                <div>
                  <div className="row">
                    <h3 className="card-title">{agent.name}</h3>
                    <span className={`badge ${cb.tone}`}>{cb.label}</span>
                  </div>
                  <p className="card-desc">
                    Protocol: {agent.protocol} · Path hint:{" "}
                    <code className="mono">{agent.config_path_hint}</code>
                  </p>
                </div>
                <button
                  className="btn btn-sm"
                  onClick={() => copySnippet(agent.id, agent.snippet)}
                >
                  {copiedId === agent.id ? "Copied" : "Copy Config"}
                </button>
              </div>
              <pre className="code-block" style={{ marginBottom: 10 }}>
                {agent.snippet}
              </pre>
              <div style={{ fontSize: 12, color: "var(--text-secondary)" }}>
                <strong>Limitations:</strong> {agent.limitations}
              </div>
            </div>
          );
        })}
      </div>

      <div className="card">
        <div className="card-header">
          <div>
            <h3 className="card-title">Configuration Backups &amp; Restoration</h3>
            <p className="card-desc">
              Reversible backup registry created whenever LIBERTY performs an explicitly approved
              configuration write.
            </p>
          </div>
        </div>
        {backups.length === 0 ? (
          <div className="empty-state">
            No configuration files have been modified by LIBERTY.
          </div>
        ) : (
          <div className="table-wrap">
            <table>
              <thead>
                <tr>
                  <th>Agent</th>
                  <th>Target Path</th>
                  <th>Backup Path</th>
                  <th>Action</th>
                </tr>
              </thead>
              <tbody>
                {backups.map((b) => (
                  <tr key={b.id}>
                    <td>{b.agent_id}</td>
                    <td className="mono">{b.target_path}</td>
                    <td className="mono">{b.backup_path}</td>
                    <td>
                      <button
                        className="btn btn-sm"
                        onClick={() => onRestoreBackup(b.id)}
                      >
                        Restore
                      </button>
                    </td>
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
