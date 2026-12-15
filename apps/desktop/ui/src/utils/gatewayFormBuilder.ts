import type { AgentEndpoint, GatewayAuthMode, GatewayView } from "../types/core";
import { validateGatewayBaseUrl } from "./gatewayValidation";

export interface CandidateGatewayFormInput {
  isEdit: boolean;
  editingGateway: GatewayView | null;
  existingIds: string[];
  effectiveId: string;
  effectiveLabel: string;
  baseUrl: string;
  authMode: GatewayAuthMode;
  username: string;
  secret: string;
  clearSecret: boolean;
  enabled: boolean;
  roleTag: string;
  defaultProfile: string;
  cfId: string;
  cfSecret: string;
  destinationChanged: boolean;
}

export function buildCandidateGatewayEndpoint(
  input: CandidateGatewayFormInput,
): { ok: true; endpoint: AgentEndpoint } | { ok: false; error: string } {
  const {
    isEdit,
    editingGateway,
    existingIds,
    effectiveId,
    effectiveLabel,
    baseUrl,
    authMode,
    username,
    secret,
    clearSecret,
    enabled,
    roleTag,
    defaultProfile,
    cfId,
    cfSecret,
    destinationChanged,
  } = input;

  const urlRes = validateGatewayBaseUrl(baseUrl);
  if (!urlRes.ok) return { ok: false, error: urlRes.error };
  if (!effectiveId || /\s/.test(effectiveId)) {
    return { ok: false, error: "Gateway ID must not be empty or contain spaces." };
  }
  if (!isEdit && existingIds.includes(effectiveId)) {
    return {
      ok: false,
      error: `Gateway ID '${effectiveId}' already exists. Choose a unique ID or edit the existing gateway.`,
    };
  }
  if (!effectiveLabel) return { ok: false, error: "Display Name is required." };

  const cleanUser = username.trim();
  const cleanSecret = secret.trim();
  const cleanCfId = cfId.trim();
  const cleanCfSecret = cfSecret.trim();

  if (authMode === "password" && !cleanUser) {
    return { ok: false, error: "Username is required for password authentication." };
  }
  if (authMode === "password" && !cleanSecret) {
    if (!isEdit || !editingGateway?.has_stored_secret || destinationChanged || clearSecret) {
      return {
        ok: false,
        error: destinationChanged
          ? "Destination URL changed; enter the password for the new destination."
          : "Password is required for password authentication.",
      };
    }
    if ((editingGateway.username ?? "") !== cleanUser) {
      return { ok: false, error: "Username changed; re-enter the password for this user." };
    }
  }
  if (
    isEdit &&
    editingGateway &&
    destinationChanged &&
    editingGateway.has_stored_secret &&
    authMode === "token" &&
    !cleanSecret &&
    !clearSecret
  ) {
    return {
      ok: false,
      error: "Destination URL changed; enter a token for the new URL or clear stored credentials.",
    };
  }
  if (!cleanCfId && cleanCfSecret) {
    return { ok: false, error: "Enter a CF Access Client ID when providing a Client Secret." };
  }
  if (cleanCfId && !cleanCfSecret) {
    const canReuseStoredCf =
      isEdit &&
      editingGateway !== null &&
      !destinationChanged &&
      Boolean(editingGateway.has_cf_access_secret) &&
      editingGateway.cf_access_client_id === cleanCfId;
    if (!canReuseStoredCf) {
      return {
        ok: false,
        error: destinationChanged
          ? "Destination URL changed; re-enter the CF Access Client Secret for the new destination."
          : "CF Access Client Secret is required when Client ID is configured.",
      };
    }
  }

  return {
    ok: true,
    endpoint: {
      id: effectiveId,
      display_name: effectiveLabel,
      base_http_url: urlRes.normalizedUrl,
      profile: defaultProfile.trim() || null,
      enabled,
      role_tag: roleTag.trim() || null,
      auth_mode: authMode,
      username: authMode === "token" ? null : cleanUser || null,
      accent_color: isEdit ? (editingGateway?.accent_color ?? null) : null,
      cf_access_client_id: cleanCfId || null,
    },
  };
}
