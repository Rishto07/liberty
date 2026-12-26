export type NavSection =
  | "overview"
  | "providers"
  | "models"
  | "agents"
  | "requests"
  | "handoff"
  | "settings";

export type ThemeMode = "dark" | "light";

export type GatewayPhase = "stopped" | "starting" | "running" | "error";

export interface DiagnosticEntry {
  timestamp_ms: number;
  level: "info" | "warn" | "error";
  component: string;
  message: string;
}

export interface RuntimeStatus {
  configured_port: number | null;
  confirmed_local_only: boolean;
  detected_binary: string | null;
  detected_models_dir: string | null;
  reachable: boolean;
  phi4_mini_available: boolean;
  detail: string;
}

export interface GatewayOverview {
  phase: GatewayPhase;
  version: string;
  bind_address: string;
  port: number;
  pid: number | null;
  owned_process: boolean;
  mode: string;
  active_requests: number;
  available_slots: number;
  max_slots: number;
  enabled_providers: number;
  disabled_providers: number;
  manual_handoff_enabled: boolean;
  local_runtime_configured: boolean;
  runtime: RuntimeStatus;
  last_error: string | null;
  diagnostics: DiagnosticEntry[];
  client_credential_source: string;
  operator_credential_source: string;
}

export type ProviderUiState =
  | "available"
  | "configured"
  | "unavailable"
  | "permission_required"
  | "experimental"
  | "error"
  | "disabled";

export interface ProviderCard {
  id: string;
  name: string;
  access_mode: string;
  ui_state: ProviderUiState;
  enabled: boolean;
  reason: string;
  text: boolean;
  streaming: boolean;
  native_tools: boolean;
  simulated_tool_calls: boolean;
  responses_api: boolean;
  official_token_usage: boolean;
  buffered_sse: boolean;
  provenance: string | null;
}

export interface ModelEntry {
  id: string;
  provider: string;
  access_mode: string;
  streaming: boolean;
  tool_calling: "none" | "simulated_fixture" | "native" | "translated" | "human_translated" | "unverified";
  readiness: "ready" | "experimental" | "requires_review" | "unavailable";
  limitations: string;
  owned_by: string;
}

export interface SmokeTestResult {
  model: string;
  ok: boolean;
  latency_ms: number;
  provenance: string | null;
  finish_reason: string | null;
  output_preview: string | null;
  error: string | null;
}

export interface TurnItem {
  id: string;
  model: string;
  started_at_ms: number;
  elapsed_ms: number;
  state: "active" | "completed" | "cancelled" | "error";
  streaming: boolean;
  access_mode: string;
}

export interface HandoffMetadata {
  id: string;
  state: "pending_review" | "reviewed";
  message_count: number;
  input_bytes: number;
  output_units: number;
}

export interface HandoffMessage {
  role: string;
  text: string;
}

export interface HandoffReview {
  id: string;
  state: string;
  messages: HandoffMessage[];
  output_units: number;
  notice: string;
}

export interface AgentProfile {
  id: string;
  name: string;
  protocol: string;
  compatibility_status: "partial_fixture" | "experimental_local" | "verified_live" | "experimental_siwc" | "human_review" | "unverified";
  config_format: string;
  config_path_hint: string;
  snippet: string;
  limitations: string;
}

export interface BackupEntry {
  id: string;
  agent_id: string;
  target_path: string;
  backup_path: string;
  created_at_ms: number;
}

export interface AppPreferences {
  theme: ThemeMode;
  port: number;
  auto_start_gateway: boolean;
  enable_manual_handoff: boolean;
  enable_local_runtime: boolean;
  local_runtime_port: number;
  local_runtime_confirmed: boolean;
  request_timeout_secs: number;
  store_credentials_in_os_vault: boolean;
  redact_diagnostics: boolean;
}

export interface MaskedCredentialInfo {
  role: "client" | "operator";
  present: boolean;
  source: string;
  fingerprint: string;
}

export interface SiwcStatus {
  state: "disconnected" | "signing_in" | "connected" | "error";
  host_id: string;
  email: string | null;
  name: string | null;
  has_plan_usage_scope: boolean;
  expires_at_secs: number | null;
  last_error: string | null;
  plan_note: string;
}

export interface SiwcStartResult {
  authorize_url: string;
  redirect_uri: string;
}

export interface SiwcModel {
  id: string;
  display_name: string;
  owned_by: string;
}

export interface SiwcTestResult {
  ok: boolean;
  model: string;
  latency_ms: number;
  saw_response_completed: boolean;
  output_preview: string;
  error: string | null;
  plan_usage_note: string;
}
