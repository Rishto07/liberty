import { useCallback, useEffect, useState } from "react";
import { api, formatError } from "./api";
import type {
  AgentProfile,
  AppPreferences,
  BackupEntry,
  GatewayOverview,
  HandoffMetadata,
  MaskedCredentialInfo,
  ModelEntry,
  NavSection,
  ProviderCard,
  TurnItem,
} from "./types";
import { AgentsView } from "./views/AgentsView";
import { HandoffView } from "./views/HandoffView";
import { ModelsView } from "./views/ModelsView";
import { OverviewView } from "./views/OverviewView";
import { ProvidersView } from "./views/ProvidersView";
import { RequestsView } from "./views/RequestsView";
import { SettingsView } from "./views/SettingsView";

const NAV_ITEMS: { id: NavSection; label: string; subtitle: string; key: string }[] = [
  { id: "overview", label: "Overview", subtitle: "Gateway lifecycle & diagnostics", key: "1" },
  { id: "providers", label: "Provider Studio", subtitle: "Fail-closed capability registry", key: "2" },
  { id: "models", label: "Model Explorer", subtitle: "Exposed models & smoke tests", key: "3" },
  { id: "agents", label: "Coding Agent Hub", subtitle: "Verified client configurations", key: "4" },
  { id: "requests", label: "Request Monitor", subtitle: "Metadata-only turn lifecycle", key: "5" },
  { id: "handoff", label: "Manual Handoff", subtitle: "Operator review boundary", key: "6" },
  { id: "settings", label: "Settings & Security", subtitle: "Preferences & OS vault", key: "7" },
];

export default function App() {
  const [section, setSection] = useState<NavSection>("overview");
  const [overview, setOverview] = useState<GatewayOverview | null>(null);
  const [providers, setProviders] = useState<ProviderCard[]>([]);
  const [models, setModels] = useState<ModelEntry[]>([]);
  const [turns, setTurns] = useState<TurnItem[]>([]);
  const [handoffs, setHandoffs] = useState<HandoffMetadata[]>([]);
  const [agents, setAgents] = useState<AgentProfile[]>([]);
  const [backups, setBackups] = useState<BackupEntry[]>([]);
  const [preferences, setPreferences] = useState<AppPreferences | null>(null);
  const [credentials, setCredentials] = useState<MaskedCredentialInfo[]>([]);
  const [agentModel, setAgentModel] = useState("");
  const [busy, setBusy] = useState(false);
  const [bannerError, setBannerError] = useState<string | null>(null);

  const loadOverviewAndCore = useCallback(async () => {
    try {
      const ov = await api.getOverview();
      setOverview(ov);
      const [prov, mod, prefs, creds, bks] = await Promise.all([
        api.listProviders(),
        api.listModels(),
        api.getPreferences(),
        api.getCredentialStatus(),
        api.listConfigBackups(),
      ]);
      setProviders(prov);
      setModels(mod);
      setAgentModel((current) => mod.some((m) => m.id === current && m.readiness !== "unavailable") ? current : "");
      setPreferences(prefs);
      setCredentials(creds);
      setBackups(bks);
      document.documentElement.setAttribute("data-theme", prefs.theme);
      setBannerError(null);
    } catch (e) {
      setModels([]);
      setAgentModel("");
      setAgents([]);
      setBannerError(formatError(e));
    }
  }, []);

  const loadTurns = useCallback(async () => {
    try {
      const data = await api.listTurns();
      setTurns(data);
    } catch {
      // Gateway may be stopped
    }
  }, []);

  const loadHandoffs = useCallback(async () => {
    try {
      const data = await api.listHandoffs();
      setHandoffs(data);
    } catch {
      setHandoffs([]);
    }
  }, []);

  useEffect(() => {
    void loadOverviewAndCore();
  }, [loadOverviewAndCore]);

  useEffect(() => {
    if (section === "agents" || section === "models") void loadOverviewAndCore();
  }, [section, loadOverviewAndCore]);

  // Ignore late responses when the user selects a different model or stops the gateway.
  useEffect(() => {
    setAgents([]);
    if (section !== "agents" || !agentModel || overview?.phase !== "running") return;
    let current = true;
    void api.listAgentProfiles(agentModel).then((data) => {
      if (current) setAgents(data);
    }).catch((e) => {
      if (current) setBannerError(formatError(e));
    });
    return () => { current = false; };
  }, [section, agentModel, overview?.phase, overview?.bind_address]);

  // Event-friendly gentle refresh only for the active live tab when gateway is running
  useEffect(() => {
    if (overview?.phase !== "running") return;
    if (section === "requests") {
      void loadTurns();
      const id = window.setInterval(() => void loadTurns(), 2000);
      return () => window.clearInterval(id);
    }
    if (section === "handoff" && overview.manual_handoff_enabled) {
      void loadHandoffs();
      const id = window.setInterval(() => void loadHandoffs(), 2500);
      return () => window.clearInterval(id);
    }
    return undefined;
  }, [section, overview?.phase, overview?.manual_handoff_enabled, loadTurns, loadHandoffs]);

  // Keyboard shortcuts: Alt+1..7 to jump across sections
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.altKey && !e.ctrlKey && !e.metaKey) {
        const match = NAV_ITEMS.find((n) => n.key === e.key);
        if (match) {
          e.preventDefault();
          setSection(match.id);
        }
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  const runAction = async (fn: () => Promise<void>) => {
    setBusy(true);
    setBannerError(null);
    try {
      await fn();
      await loadOverviewAndCore();
    } catch (e) {
      setBannerError(formatError(e));
    } finally {
      setBusy(false);
    }
  };

  const toggleTheme = async () => {
    if (!preferences) return;
    const next: AppPreferences = {
      ...preferences,
      theme: preferences.theme === "dark" ? "light" : "dark",
    };
    await runAction(async () => {
      const saved = await api.savePreferences(next);
      setPreferences(saved);
      document.documentElement.setAttribute("data-theme", saved.theme);
    });
  };

  const activeNav = NAV_ITEMS.find((n) => n.id === section) ?? NAV_ITEMS[0];
  const isRunning = overview?.phase === "running";

  return (
    <div className="app-shell">
      <aside className="sidebar" aria-label="Primary navigation">
        <div className="brand">
          <div className="brand-mark" aria-hidden="true">
            L
          </div>
          <div className="brand-text">
            <span className="brand-name">LIBERTY</span>
            <span className="brand-sub">v{overview?.version ?? "0.10.0"}</span>
          </div>
        </div>

        <nav className="nav-list">
          {NAV_ITEMS.map((item) => {
            const active = section === item.id;
            const showHandoffCount = item.id === "handoff" && handoffs.length > 0;
            return (
              <button
                key={item.id}
                className={`nav-item ${active ? "active" : ""}`}
                aria-current={active ? "page" : undefined}
                onClick={() => setSection(item.id)}
                title={`${item.label} (Alt+${item.key})`}
              >
                <span className="nav-item-left">
                  <span>{item.label}</span>
                </span>
                {showHandoffCount && (
                  <span className="nav-badge amber tabular">{handoffs.length}</span>
                )}
              </button>
            );
          })}
        </nav>

        <div className="sidebar-footer">
          <div className="status-pill-row">
            <span className="row" style={{ gap: 7 }}>
              <span className={`status-dot ${overview?.phase ?? "stopped"}`} />
              <span style={{ fontWeight: 500 }}>
                {overview?.phase === "running"
                  ? "Gateway Online"
                  : overview?.phase === "starting"
                  ? "Starting…"
                  : overview?.phase === "error"
                  ? "Gateway Error"
                  : "Gateway Stopped"}
              </span>
            </span>
            <span className="mono tabular" style={{ color: "var(--text-muted)", fontSize: 11 }}>
              :{overview?.port ?? 8787}
            </span>
          </div>
          <button className="btn btn-sm" onClick={() => void toggleTheme()}>
            {preferences?.theme === "light" ? "Switch to Dark" : "Switch to Light"}
          </button>
        </div>
      </aside>

      <div className="main-area">
        <header className="topbar">
          <div className="topbar-title-group">
            <h1 className="topbar-title">{activeNav.label}</h1>
            <span className="topbar-subtitle">{activeNav.subtitle}</span>
          </div>
          <div className="topbar-actions">
            <button
              className="btn btn-sm btn-ghost"
              onClick={() => {
                void loadOverviewAndCore();
                if (section === "requests") void loadTurns();
                if (section === "handoff") void loadHandoffs();
              }}
            >
              Refresh
            </button>
            {isRunning ? (
              <button
                className="btn btn-sm btn-danger"
                disabled={busy}
                onClick={() => void runAction(async () => { await api.stopGateway(); })}
              >
                Stop
              </button>
            ) : (
              <button
                className="btn btn-sm btn-primary"
                disabled={busy}
                onClick={() => void runAction(async () => { await api.startGateway(); })}
              >
                Start
              </button>
            )}
          </div>
        </header>

        <main className="content">
          {bannerError && (
            <div className="notice danger" role="alert" style={{ marginBottom: 14 }}>
              <div>
                <strong>Error:</strong> {bannerError}
              </div>
              <button className="btn btn-sm btn-ghost" onClick={() => setBannerError(null)}>
                Dismiss
              </button>
            </div>
          )}

          {section === "overview" && (
            <OverviewView
              overview={overview}
              busy={busy}
              onStart={() => runAction(async () => { await api.startGateway(); })}
              onStop={() => runAction(async () => { await api.stopGateway(); })}
              onRestart={() => runAction(async () => { await api.restartGateway(); })}
              onProbeRuntime={() => runAction(async () => { await api.probeRuntime(); })}
              onClearDiagnostics={() => runAction(async () => { await api.clearDiagnostics(); })}
              onNavigate={(target) => setSection(target)}
            />
          )}

          {section === "providers" && (
            <ProvidersView
              providers={providers}
              gatewayRunning={isRunning}
              onRefresh={loadOverviewAndCore}
            />
          )}

          {section === "models" && (
            <ModelsView
              models={models}
              gatewayRunning={isRunning}
              onSmokeTest={async (model, prompt, maxTokens) => {
                const res = await api.runModelSmokeTest(model, prompt, maxTokens);
                void loadOverviewAndCore();
                return res;
              }}
            />
          )}

          {section === "agents" && (
            <AgentsView
              profiles={agentModel && isRunning ? agents : []}
              models={models}
              backups={backups}
              selectedModel={agentModel}
              bindAddress={overview?.bind_address ?? "http://127.0.0.1:8787"}
              onSelectModel={(model) => { setAgents([]); setAgentModel(model); }}
              onCopyClientToken={() => api.copyClientCredentialToClipboard()}
              onRestoreBackup={(id) =>
                runAction(async () => {
                  await api.restoreConfigBackup(id);
                })
              }
            />
          )}

          {section === "requests" && (
            <RequestsView
              turns={turns}
              gatewayRunning={isRunning}
              onRefresh={loadTurns}
              onCancel={async (id) => {
                try {
                  await api.cancelTurn(id);
                  await loadTurns();
                } catch (e) {
                  setBannerError(formatError(e));
                }
              }}
            />
          )}

          {section === "handoff" && (
            <HandoffView
              enabled={overview?.manual_handoff_enabled ?? false}
              gatewayRunning={isRunning}
              handoffs={handoffs}
              onRefresh={loadHandoffs}
              onReview={(id) => api.reviewHandoff(id)}
              onSubmit={async (id, text, confirmed) => {
                await api.submitHandoff(id, text, confirmed);
                await loadHandoffs();
              }}
              onDecline={async (id) => {
                await api.declineHandoff(id);
                await loadHandoffs();
              }}
            />
          )}

          {section === "settings" && (
            <SettingsView
              preferences={preferences}
              credentials={credentials}
              onSavePreferences={(p) =>
                runAction(async () => {
                  await api.savePreferences(p);
                })
              }
              onRotateClient={() =>
                runAction(async () => {
                  await api.rotateClientCredential();
                })
              }
              onRotateOperator={() =>
                runAction(async () => {
                  await api.rotateOperatorCredential();
                })
              }
              onCopyClient={() => api.copyClientCredentialToClipboard()}
            />
          )}
        </main>
      </div>
    </div>
  );
}
