import { useState } from "react";
import type { HandoffMetadata, HandoffReview } from "../types";

interface Props {
  enabled: boolean;
  gatewayRunning: boolean;
  handoffs: HandoffMetadata[];
  onRefresh: () => Promise<void>;
  onReview: (id: string) => Promise<HandoffReview>;
  onSubmit: (id: string, text: string, confirmed: boolean) => Promise<void>;
  onDecline: (id: string) => Promise<void>;
}

export function HandoffView({
  enabled,
  gatewayRunning,
  handoffs,
  onRefresh,
  onReview,
  onSubmit,
  onDecline,
}: Props) {
  const [selected, setSelected] = useState<HandoffReview | null>(null);
  const [targetService, setTargetService] = useState("Manual / Generic");
  const [copiedPrompt, setCopiedPrompt] = useState(false);
  const [replyText, setReplyText] = useState("");
  const [confirmed, setConfirmed] = useState(false);
  const [busy, setBusy] = useState(false);
  const [feedback, setFeedback] = useState<{ tone: string; text: string } | null>(null);

  const copyApprovedPrompt = async () => {
    if (!selected) return;
    const formatted = selected.messages
      .map((m) => `### ${m.role.toUpperCase()}\n${m.text}`)
      .join("\n\n");
    try {
      await navigator.clipboard.writeText(formatted);
      setCopiedPrompt(true);
      setTimeout(() => setCopiedPrompt(false), 2000);
      setFeedback({
        tone: "blue",
        text: `Prompt copied for manual paste into ${targetService}. Review carefully before submitting externally.`,
      });
    } catch {
      setFeedback({ tone: "danger", text: "Clipboard write was denied by the OS." });
    }
  };

  const handleReview = async (id: string) => {
    setBusy(true);
    setFeedback(null);
    try {
      const rev = await onReview(id);
      setSelected(rev);
      setReplyText("");
      setConfirmed(false);
    } catch (e) {
      setFeedback({ tone: "danger", text: String(e) });
    } finally {
      setBusy(false);
    }
  };

  const handleSubmit = async () => {
    if (!selected) return;
    setBusy(true);
    setFeedback(null);
    try {
      await onSubmit(selected.id, replyText, confirmed);
      setFeedback({ tone: "emerald", text: `One-time reply submitted for ${selected.id}.` });
      setSelected(null);
      setReplyText("");
      setConfirmed(false);
    } catch (e) {
      setFeedback({ tone: "danger", text: String(e) });
    } finally {
      setBusy(false);
    }
  };

  const handleDecline = async (id: string) => {
    setBusy(true);
    setFeedback(null);
    try {
      await onDecline(id);
      setFeedback({ tone: "amber", text: `Handoff ${id} declined.` });
      if (selected?.id === id) {
        setSelected(null);
        setReplyText("");
        setConfirmed(false);
      }
    } catch (e) {
      setFeedback({ tone: "danger", text: String(e) });
    } finally {
      setBusy(false);
    }
  };

  const charCount = [...replyText].length;
  const budget = selected?.output_units ?? 0;
  const overBudget = selected !== null && charCount > budget;
  const canSubmit =
    selected !== null && confirmed && replyText.trim().length > 0 && !overBudget && !busy;

  return (
    <div className="stack">
      <div className="notice amber">
        <div>
          <strong>Separate operator authorization boundary.</strong> Handoff actions use the
          distinct operator credential managed inside Rust. A coding agent&apos;s gateway
          credential never grants review or submit privileges. LIBERTY never opens browsers,
          reads cookies, or interacts with consumer chat websites.
        </div>
        <button className="btn btn-sm" disabled={!gatewayRunning || !enabled} onClick={onRefresh}>
          Refresh Queue
        </button>
      </div>

      {feedback && (
        <div className={`notice ${feedback.tone}`} role="status">
          <div>{feedback.text}</div>
        </div>
      )}

      {!gatewayRunning ? (
        <div className="empty-state">Start the gateway to access the manual handoff queue.</div>
      ) : !enabled ? (
        <div className="empty-state">
          Manual handoff is currently disabled. Enable it in Settings &amp; Security and restart the
          gateway to activate the distinct operator boundary.
        </div>
      ) : (
        <div className="grid-2" style={{ alignItems: "start" }}>
          <div className="card">
            <div className="card-header">
              <div>
                <h3 className="card-title">Pending Requests ({handoffs.length})</h3>
                <p className="card-desc">Metadata-only list until you explicitly open a draft.</p>
              </div>
            </div>
            {handoffs.length === 0 ? (
              <div className="empty-state">
                No pending manual handoff requests. Requests expire or clear on caller cancellation.
              </div>
            ) : (
              <div className="stack" style={{ gap: 10 }}>
                {handoffs.map((h) => (
                  <div
                    key={h.id}
                    className="card"
                    style={{
                      padding: 12,
                      background:
                        selected?.id === h.id ? "var(--bg-elevated)" : "var(--bg-code)",
                      borderColor:
                        selected?.id === h.id ? "var(--accent-border)" : "var(--border-subtle)",
                    }}
                  >
                    <div className="row-between" style={{ marginBottom: 6 }}>
                      <span className="mono" style={{ fontSize: 11.5 }}>
                        {h.id}
                      </span>
                      <span
                        className={`badge ${h.state === "reviewed" ? "blue" : "amber"}`}
                      >
                        {h.state === "reviewed" ? "Reviewed" : "Pending Review"}
                      </span>
                    </div>
                    <div
                      className="row"
                      style={{ fontSize: 12, color: "var(--text-secondary)", marginBottom: 10 }}
                    >
                      <span>{h.message_count} messages</span>
                      <span>·</span>
                      <span className="tabular">{h.input_bytes} bytes</span>
                      <span>·</span>
                      <span className="tabular">max {h.output_units} chars</span>
                    </div>
                    <div className="row">
                      <button
                        className="btn btn-sm btn-primary"
                        disabled={busy}
                        onClick={() => handleReview(h.id)}
                      >
                        Review Full Draft
                      </button>
                      <button
                        className="btn btn-sm btn-danger"
                        disabled={busy}
                        onClick={() => handleDecline(h.id)}
                      >
                        Decline
                      </button>
                    </div>
                  </div>
                ))}
              </div>
            )}
          </div>

          <div className="card">
            <div className="card-header">
              <div>
                <h3 className="card-title">Draft Review &amp; One-Time Reply</h3>
                <p className="card-desc">
                  Inspect carefully for secrets or private source code before acting.
                </p>
              </div>
            </div>

            {!selected ? (
              <div className="empty-state">
                Select a pending request and click &ldquo;Review Full Draft&rdquo; to inspect its
                content and supply a manual reply.
              </div>
            ) : (
              <div className="stack" style={{ gap: 12 }}>
                <div className="notice amber" style={{ fontSize: 12 }}>
                  <div>{selected.notice}</div>
                </div>

                <div className="row-between" style={{ gap: 8 }}>
                  <select
                    className="select"
                    value={targetService}
                    onChange={(e) => setTargetService(e.target.value)}
                    aria-label="Destination service label"
                  >
                    <option value="Manual / Generic">Manual / Generic</option>
                    <option value="ChatGPT Web (manual paste)">ChatGPT Web (manual paste)</option>
                    <option value="Claude Web (manual paste)">Claude Web (manual paste)</option>
                    <option value="Gemini Web (manual paste)">Gemini Web (manual paste)</option>
                    <option value="Qwen Chat (manual paste)">Qwen Chat (manual paste)</option>
                    <option value="Kimi (manual paste)">Kimi (manual paste)</option>
                    <option value="DeepSeek Web (manual paste)">DeepSeek Web (manual paste)</option>
                    <option value="Arena (manual paste)">Arena (manual paste)</option>
                  </select>
                  <button
                    className="btn btn-sm"
                    disabled={busy}
                    onClick={copyApprovedPrompt}
                  >
                    {copiedPrompt ? "Prompt Copied" : "Copy Approved Prompt"}
                  </button>
                </div>

                <div className="stack" style={{ gap: 8 }}>
                  {selected.messages.map((m, idx) => (
                    <div
                      key={idx}
                      style={{
                        background: "var(--bg-code)",
                        border: "1px solid var(--border-subtle)",
                        borderRadius: 6,
                        padding: 10,
                      }}
                    >
                      <div
                        className="badge neutral"
                        style={{ marginBottom: 6, textTransform: "uppercase" }}
                      >
                        {m.role}
                      </div>
                      <pre
                        style={{
                          margin: 0,
                          whiteSpace: "pre-wrap",
                          wordBreak: "break-word",
                          fontFamily: "var(--font-mono, Consolas, monospace)",
                          fontSize: 12,
                        }}
                      >
                        {m.text}
                      </pre>
                    </div>
                  ))}
                </div>

                <label className="field">
                  <div className="row-between">
                    <span className="field-label">Manually supplied reply</span>
                    <span
                      className={`mono tabular ${overBudget ? "badge danger" : "badge neutral"}`}
                    >
                      {charCount} / {budget} chars
                    </span>
                  </div>
                  <textarea
                    className="textarea"
                    style={{ minHeight: 120 }}
                    value={replyText}
                    onChange={(e) => setReplyText(e.target.value)}
                    placeholder="Paste only a reply you are authorized to use…"
                  />
                </label>

                <label className="checkbox-row">
                  <input
                    type="checkbox"
                    checked={confirmed}
                    onChange={(e) => setConfirmed(e.target.checked)}
                  />
                  <span>
                    I reviewed the draft, removed sensitive data as needed, and confirm this
                    one-time reply is authorized.
                  </span>
                </label>

                <div className="row">
                  <button
                    className="btn btn-primary"
                    disabled={!canSubmit}
                    onClick={handleSubmit}
                  >
                    Submit One-Time Reply
                  </button>
                  <button
                    className="btn btn-danger"
                    disabled={busy}
                    onClick={() => handleDecline(selected.id)}
                  >
                    Decline Request
                  </button>
                </div>
              </div>
            )}
          </div>
        </div>
      )}
    </div>
  );
}
