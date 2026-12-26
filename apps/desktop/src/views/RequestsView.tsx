import type { TurnItem } from "../types";

interface Props {
  turns: TurnItem[];
  gatewayRunning: boolean;
  onRefresh: () => Promise<void>;
  onCancel: (turnId: string) => Promise<void>;
}

const STATE_TONE: Record<TurnItem["state"], string> = {
  active: "blue",
  completed: "emerald",
  cancelled: "amber",
  error: "danger",
};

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

export function RequestsView({ turns, gatewayRunning, onRefresh, onCancel }: Props) {
  const activeCount = turns.filter((t) => t.state === "active").length;

  return (
    <div className="stack">
      <div className="notice">
        <div>
          <strong>Privacy-by-default lifecycle monitor.</strong> Displays request metadata only —
          prompts, source code, responses, and credentials are never recorded or shown here.
        </div>
        <button className="btn btn-sm" disabled={!gatewayRunning} onClick={onRefresh}>
          Refresh
        </button>
      </div>

      <div className="grid-3">
        <div className="card">
          <div className="metric-label">Active Turns</div>
          <div className="metric-value tabular">{activeCount}</div>
          <div className="metric-sub">Cancellable in real time</div>
        </div>
        <div className="card">
          <div className="metric-label">Recent Recorded</div>
          <div className="metric-value tabular">{turns.length}</div>
          <div className="metric-sub">Rolling in-memory buffer (max 64)</div>
        </div>
        <div className="card">
          <div className="metric-label">Content Logging</div>
          <div className="metric-value" style={{ fontSize: 16 }}>
            Disabled
          </div>
          <div className="metric-sub">Metadata-only inspection</div>
        </div>
      </div>

      {!gatewayRunning ? (
        <div className="empty-state">Start the gateway to monitor live request lifecycles.</div>
      ) : turns.length === 0 ? (
        <div className="empty-state">
          No requests recorded since gateway startup. Run a smoke test in Model Explorer or send a
          loopback client request.
        </div>
      ) : (
        <div className="table-wrap">
          <table>
            <thead>
              <tr>
                <th>Request ID</th>
                <th>Model</th>
                <th>Started</th>
                <th>State</th>
                <th>Elapsed</th>
                <th>Stream</th>
                <th>Access Mode</th>
                <th>Action</th>
              </tr>
            </thead>
            <tbody>
              {turns.map((t) => (
                <tr key={t.id}>
                  <td className="mono" style={{ fontSize: 11.5 }}>
                    {t.id}
                  </td>
                  <td className="mono">{t.model}</td>
                  <td className="mono tabular">{formatTime(t.started_at_ms)}</td>
                  <td>
                    <span className={`badge ${STATE_TONE[t.state]}`}>{t.state}</span>
                  </td>
                  <td className="mono tabular">{t.elapsed_ms} ms</td>
                  <td>{t.streaming ? "SSE" : "Buffered"}</td>
                  <td>
                    <span className="badge neutral">{t.access_mode}</span>
                  </td>
                  <td>
                    {t.state === "active" ? (
                      <button
                        className="btn btn-sm btn-danger"
                        onClick={() => onCancel(t.id)}
                      >
                        Cancel
                      </button>
                    ) : (
                      <span style={{ color: "var(--text-muted)", fontSize: 12 }}>—</span>
                    )}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
    </div>
  );
}
