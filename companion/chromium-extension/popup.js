// LIBERTY v0.8.1 Browser Handoff Companion (user-controlled, least privilege).
// No cookies, no <all_urls>, no content scripts, no automatic extraction.
// NOTE: Gateway intentionally rejects browser Origin headers by default for CSRF defense;
// this companion requires a separately configured revocable loopback token or native host.
const DESTINATIONS = [
  { name: "ChatGPT", url: "https://chatgpt.com" },
  { name: "Claude", url: "https://claude.ai" },
  { name: "Gemini", url: "https://gemini.google.com" },
  { name: "Qwen", url: "https://chat.qwen.ai" },
  { name: "Kimi", url: "https://www.kimi.com" },
  { name: "DeepSeek", url: "https://chat.deepseek.com" },
  { name: "Arena", url: "https://lmarena.ai" },
];

const portInput = document.getElementById("portInput");
const tokenInput = document.getElementById("tokenInput");
const statusEl = document.getElementById("status");
const queueEl = document.getElementById("queueList");
const reviewPanel = document.getElementById("reviewPanel");
const activeIdEl = document.getElementById("activeId");
const promptBox = document.getElementById("promptBox");
const replyInput = document.getElementById("replyInput");
const confirmBox = document.getElementById("confirmBox");
const msgEl = document.getElementById("msg");

let activeId = null;

const destGrid = document.getElementById("destinations");
for (const d of DESTINATIONS) {
  const b = document.createElement("button");
  b.textContent = d.name;
  b.addEventListener("click", () => chrome.tabs.create({ url: d.url }));
  destGrid.appendChild(b);
}

chrome.storage.local.get(["libertyPort"], (res) => {
  if (res.libertyPort) portInput.value = String(res.libertyPort);
});

async function apiCall(method, path, body) {
  const port = Number(portInput.value) || 8787;
  const token = tokenInput.value.trim();
  if (!token) throw new Error("Enter your revocable companion token first.");
  chrome.storage.local.set({ libertyPort: port });
  const resp = await fetch(`http://127.0.0.1:${port}${path}`, {
    method,
    headers: {
      Authorization: `Bearer ${token}`,
      ...(body ? { "Content-Type": "application/json" } : {}),
    },
    body: body ? JSON.stringify(body) : undefined,
  });
  if (resp.status === 403) {
    throw new Error("Gateway blocked browser Origin (403 CSRF guard). Use LIBERTY Desktop → Manual Handoff or native messaging host.");
  }
  if (resp.status === 401) {
    throw new Error("Unauthorized (401): token invalid or revoked.");
  }
  if (!resp.ok) {
    throw new Error(`Gateway returned HTTP ${resp.status}.`);
  }
  return resp.json();
}

async function syncQueue() {
  msgEl.textContent = "";
  try {
    const data = await apiCall("GET", "/v1/liberty/handoffs");
    const items = data.handoffs || [];
    statusEl.textContent = `Connected · ${items.length} pending`;
    queueEl.innerHTML = "";
    if (items.length === 0) {
      queueEl.innerHTML = '<div class="empty">No pending handoffs.</div>';
      return;
    }
    for (const h of items) {
      const row = document.createElement("div");
      row.className = "q-item";
      const label = document.createElement("span");
      label.textContent = `${h.id.slice(0, 14)}… (${h.input_bytes}B)`;
      const btn = document.createElement("button");
      btn.textContent = "Review";
      btn.addEventListener("click", () => openReview(h.id));
      row.append(label, btn);
      queueEl.appendChild(row);
    }
  } catch (e) {
    statusEl.textContent = "Not connected";
    msgEl.textContent = String(e.message || e);
  }
}

async function openReview(id) {
  msgEl.textContent = "";
  try {
    const rev = await apiCall("POST", `/v1/liberty/handoffs/${encodeURIComponent(id)}/review`);
    activeId = rev.id;
    activeIdEl.textContent = rev.id.slice(0, 14) + "…";
    promptBox.textContent = (rev.messages || []).map((m) => `[${m.role}]\n${m.text}`).join("\n\n");
    replyInput.value = "";
    confirmBox.checked = false;
    reviewPanel.classList.remove("hidden");
  } catch (e) {
    msgEl.textContent = String(e.message || e);
  }
}

document.getElementById("refreshBtn").addEventListener("click", syncQueue);
document.getElementById("copyPromptBtn").addEventListener("click", async () => {
  await navigator.clipboard.writeText(promptBox.textContent);
  msgEl.textContent = "Prompt copied. Paste manually into your chosen browser chat.";
});
document.getElementById("declineBtn").addEventListener("click", async () => {
  if (!activeId) return;
  try {
    await apiCall("POST", `/v1/liberty/handoffs/${encodeURIComponent(activeId)}/decline`);
    reviewPanel.classList.add("hidden");
    activeId = null;
    await syncQueue();
  } catch (e) {
    msgEl.textContent = String(e.message || e);
  }
});
document.getElementById("submitBtn").addEventListener("click", async () => {
  if (!activeId) return;
  if (!confirmBox.checked) {
    msgEl.textContent = "Check the confirmation box before submitting.";
    return;
  }
  const text = replyInput.value.trim();
  if (!text) {
    msgEl.textContent = "Paste a non-empty reply.";
    return;
  }
  try {
    await apiCall("POST", `/v1/liberty/handoffs/${encodeURIComponent(activeId)}/submit`, { text, confirmed: true });
    msgEl.textContent = "Submitted one-time reply.";
    reviewPanel.classList.add("hidden");
    activeId = null;
    await syncQueue();
  } catch (e) {
    msgEl.textContent = String(e.message || e);
  }
});
