import { invoke } from "@tauri-apps/api/core";
import type {
  AgentProfile,
  AppPreferences,
  BackupEntry,
  GatewayOverview,
  HandoffMetadata,
  HandoffReview,
  MaskedCredentialInfo,
  ModelEntry,
  ProviderCard,
  RuntimeStatus,
  SiwcModel,
  SiwcStartResult,
  SiwcStatus,
  SiwcTestResult,
  SmokeTestResult,
  TurnItem,
} from "./types";

/**
 * Narrowly scoped typed IPC layer for LIBERTY v0.4.0.
 * Zero arbitrary shell, filesystem, or HTTP proxy commands are exposed.
 */
export const api = {
  // Lifecycle & Overview
  getOverview: () => invoke<GatewayOverview>("get_overview"),
  startGateway: () => invoke<GatewayOverview>("start_gateway"),
  stopGateway: () => invoke<GatewayOverview>("stop_gateway"),
  restartGateway: () => invoke<GatewayOverview>("restart_gateway"),
  probeRuntime: (port?: number) => invoke<RuntimeStatus>("probe_runtime", { port: port ?? null }),

  // Providers & Models
  listProviders: () => invoke<ProviderCard[]>("list_providers"),
  listModels: () => invoke<ModelEntry[]>("list_models"),
  runModelSmokeTest: (model: string, prompt: string, maxTokens: number) =>
    invoke<SmokeTestResult>("run_model_smoke_test", { model, prompt, maxTokens }),

  // Coding Agent Hub
  listAgentProfiles: (selectedModel: string) =>
    invoke<AgentProfile[]>("list_agent_profiles", { selectedModel }),
  listConfigBackups: () => invoke<BackupEntry[]>("list_config_backups"),
  restoreConfigBackup: (backupId: string) =>
    invoke<string>("restore_config_backup", { backupId }),

  // Request Monitor
  listTurns: () => invoke<TurnItem[]>("list_turns"),
  cancelTurn: (turnId: string) => invoke<string>("cancel_turn", { turnId }),

  // Manual Handoff (Operator credential boundary enforced in Rust)
  listHandoffs: () => invoke<HandoffMetadata[]>("list_handoffs"),
  reviewHandoff: (id: string) => invoke<HandoffReview>("review_handoff", { id }),
  submitHandoff: (id: string, text: string, confirmed: boolean) =>
    invoke<string>("submit_handoff", { id, text, confirmed }),
  declineHandoff: (id: string) => invoke<string>("decline_handoff", { id }),

  // Settings & Security
  getPreferences: () => invoke<AppPreferences>("get_preferences"),
  savePreferences: (prefs: AppPreferences) =>
    invoke<AppPreferences>("save_preferences", { prefs }),
  getCredentialStatus: () => invoke<MaskedCredentialInfo[]>("get_credential_status"),
  rotateClientCredential: () => invoke<MaskedCredentialInfo>("rotate_client_credential"),
  rotateOperatorCredential: () => invoke<MaskedCredentialInfo>("rotate_operator_credential"),
  copyClientCredentialToClipboard: () => invoke<string>("copy_client_credential_to_clipboard"),
  clearDiagnostics: () => invoke<void>("clear_diagnostics"),

  // Official Sign in with ChatGPT (OAuth 2.0 + PKCE + JWKS RS256)
  siwcGetStatus: () => invoke<SiwcStatus>("siwc_get_status"),
  siwcStartSignIn: () => invoke<SiwcStartResult>("siwc_start_sign_in"),
  siwcCancelSignIn: () => invoke<SiwcStatus>("siwc_cancel_sign_in"),
  siwcDisconnect: () => invoke<SiwcStatus>("siwc_disconnect"),
  siwcRefreshToken: () => invoke<SiwcStatus>("siwc_refresh_token"),
  siwcListModels: () => invoke<SiwcModel[]>("siwc_list_models"),
  siwcTestConnection: (model: string, confirmed: boolean) =>
    invoke<SiwcTestResult>("siwc_test_connection", { model, confirmed }),
};

export function formatError(err: unknown): string {
  if (typeof err === "string") return err;
  if (err && typeof err === "object" && "message" in err) {
    return String((err as { message: unknown }).message);
  }
  return "An unexpected error occurred.";
}
