import { useMemo, useState, type FormEvent } from "react";
import type {
  CoreCommand,
  GatewayAuthMode,
  GatewayTestResult,
  GatewayView,
} from "../../types/core";
import { buildCandidateGatewayEndpoint } from "../../utils/gatewayFormBuilder";
import {
  deriveUniqueGatewayIdentity,
  redactUiError,
  sameGatewayDestination,
} from "../../utils/gatewayValidation";
import { IconChevron } from "../Icons";
import { GatewayAdvancedFields } from "./GatewayAdvancedFields";
import { GatewayImportPanel } from "./GatewayImportPanel";

export type GatewayFormMode = "add" | "import" | "edit";

interface GatewayFormPanelProps {
  mode: GatewayFormMode;
  prefillUri?: string;
  editingGateway: GatewayView | null;
  existingGateways: GatewayView[];
  lastTestResult: GatewayTestResult | null;
  onClearTestResult: () => void;
  onSwitchToImport: (prefillUri: string) => void;
  onCancel: () => void;
  onSuccess: () => void;
  onDispatchLocal: (command: CoreCommand) => Promise<void>;
}

export function GatewayFormPanel({
  mode,
  prefillUri = "",
  editingGateway,
  existingGateways,
  lastTestResult,
  onClearTestResult,
  onSwitchToImport,
  onCancel,
  onSuccess,
  onDispatchLocal,
}: GatewayFormPanelProps) {
  const isEdit = mode === "edit" && editingGateway !== null;
  const [baseUrl, setBaseUrl] = useState(isEdit ? editingGateway.base_http_url : "");
  const [displayName, setDisplayName] = useState(isEdit ? editingGateway.display_name : "");
  const [customNameTouched, setCustomNameTouched] = useState(isEdit);
  const [gatewayId, setGatewayId] = useState(isEdit ? editingGateway.gateway_id : "");
  const [customIdTouched, setCustomIdTouched] = useState(isEdit);
  const [authMode, setAuthMode] = useState<GatewayAuthMode>(
    isEdit ? editingGateway.auth_mode : "auto",
  );
  const [username, setUsername] = useState(isEdit ? (editingGateway.username ?? "") : "");
  const [secret, setSecret] = useState("");
  const [clearSecret, setClearSecret] = useState(false);
  const [enabled, setEnabled] = useState(isEdit ? editingGateway.enabled : true);
  const [roleTag, setRoleTag] = useState(isEdit ? (editingGateway.role_tag ?? "") : "");
  const [defaultProfile, setDefaultProfile] = useState(
    isEdit ? (editingGateway.default_profile ?? "") : "",
  );
  const [cfId, setCfId] = useState(isEdit ? (editingGateway.cf_access_client_id ?? "") : "");
  const [cfSecret, setCfSecret] = useState("");
  const [advancedOpen, setAdvancedOpen] = useState(
    Boolean(
      isEdit &&
        (editingGateway.cf_access_client_id ||
          editingGateway.role_tag ||
          editingGateway.default_profile),
    ),
  );
  const [busyAction, setBusyAction] = useState<"test" | "submit" | null>(null);
  const [error, setError] = useState<string | null>(null);

  const existingIds = useMemo(
    () => existingGateways.map((g) => g.gateway_id),
    [existingGateways],
  );
  const existingNames = useMemo(
    () => existingGateways.map((g) => g.display_name),
    [existingGateways],
  );
  const autoIdentity = useMemo(
    () => deriveUniqueGatewayIdentity(baseUrl, existingIds, existingNames),
    [baseUrl, existingIds, existingNames],
  );

  if (mode === "import") {
    return (
      <GatewayImportPanel
        initialUri={prefillUri}
        existingIds={existingIds}
        onCancel={onCancel}
        onSuccess={onSuccess}
        onDispatchLocal={onDispatchLocal}
      />
    );
  }

  const effectiveId = isEdit
    ? editingGateway.gateway_id
    : customIdTouched && gatewayId.trim()
      ? gatewayId.trim()
      : autoIdentity.id;
  const effectiveLabel =
    customNameTouched && displayName.trim()
      ? displayName.trim()
      : isEdit
        ? displayName.trim()
        : baseUrl.trim()
          ? autoIdentity.label
          : "";

  const destinationChanged =
    isEdit &&
    Boolean(baseUrl.trim()) &&
    !sameGatewayDestination(baseUrl, editingGateway.base_http_url);

  const buildCandidate = () =>
    buildCandidateGatewayEndpoint({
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
    });

  const handleTest = async () => {
    onClearTestResult();
    const built = buildCandidate();
    if (!built.ok) {
      setError(built.error);
      return;
    }
    setError(null);
    setBusyAction("test");
    try {
      await onDispatchLocal({
        command: "test_gateway",
        endpoint: built.endpoint,
        existing_gateway_id: isEdit ? editingGateway.gateway_id : undefined,
        secret: secret.trim(),
        cf_access_client_secret: cfSecret.trim() || undefined,
      });
    } catch (err) {
      const raw = err instanceof Error ? err.message : String(err);
      setError(redactUiError(raw, [secret, cfSecret]));
    } finally {
      setBusyAction(null);
    }
  };

  const handleSubmit = async (e: FormEvent) => {
    e.preventDefault();
    onClearTestResult();
    const built = buildCandidate();
    if (!built.ok) {
      setError(built.error);
      return;
    }
    setError(null);
    setBusyAction("submit");
    try {
      if (isEdit) {
        await onDispatchLocal({
          command: "update_gateway",
          endpoint: built.endpoint,
          secret: secret.trim() || undefined,
          cf_access_client_secret: cfSecret.trim() || undefined,
          clear_secret: clearSecret,
          clear_cf_access_secret:
            !built.endpoint.cf_access_client_id && Boolean(editingGateway.has_cf_access_secret),
        });
      } else {
        await onDispatchLocal({
          command: "register_gateway",
          endpoint: built.endpoint,
          secret: secret.trim(),
          cf_access_client_secret: cfSecret.trim() || undefined,
        });
      }
      setSecret("");
      setCfSecret("");
      onSuccess();
    } catch (err) {
      const raw = err instanceof Error ? err.message : String(err);
      setError(redactUiError(raw, [secret, cfSecret]));
    } finally {
      setBusyAction(null);
    }
  };

  const pastedDeepLink = /^conduit:\/\//i.test(baseUrl.trim());

  return (
    <form
      className="settings-form-panel"
      aria-label={isEdit ? `Edit ${editingGateway.display_name}` : "Add Gateway"}
      onSubmit={(e) => void handleSubmit(e)}
    >
      <div className="row-between">
        <div className="row" style={{ gap: 8 }}>
          <strong>{isEdit ? `Edit ${editingGateway.display_name}` : "Add Hermes Gateway"}</strong>
          <span className="status-tag">ID: {effectiveId}</span>
        </div>
        <button type="button" className="btn-ghost" disabled={busyAction !== null} onClick={onCancel}>
          Cancel
        </button>
      </div>

      {error && (
        <div className="settings-notice error" role="alert">
          <span>{error}</span>
        </div>
      )}

      {pastedDeepLink && !isEdit && (
        <div className="settings-notice warn" role="status">
          <span>Detected a Conduit deep link. Switch to Import Link to handle credentials safely.</span>
          <button
            type="button"
            className="btn"
            onClick={() => {
              const raw = baseUrl.trim();
              setBaseUrl("");
              onSwitchToImport(raw);
            }}
          >
            Use Import Link
          </button>
        </div>
      )}

      {destinationChanged &&
        (editingGateway?.has_stored_secret || editingGateway?.has_cf_access_secret) && (
          <div className="settings-notice warn" role="status">
            <span>
              Destination URL changed. Stored credentials will never be reused for a new URL — enter
              new credentials or clear stored credentials.
            </span>
          </div>
        )}

      {lastTestResult && (
        <div className="settings-notice ok" role="status">
          <span>Connection test passed (not saved): {lastTestResult.message}</span>
        </div>
      )}

      <div className="settings-form-grid">
        <label className="settings-field">
          <span className="settings-field-label">Gateway Base URL</span>
          <input
            autoFocus={!isEdit}
            aria-label="Gateway URL"
            className="input"
            autoComplete="off"
            spellCheck={false}
            placeholder="https://node.example.com or http://127.0.0.1:9120"
            value={baseUrl}
            onChange={(e) => {
              setBaseUrl(e.target.value);
              setError(null);
              onClearTestResult();
            }}
          />
        </label>

        <label className="settings-field">
          <span className="settings-field-label">Display Name</span>
          <input
            aria-label="Display Name"
            className="input"
            placeholder={autoIdentity.label}
            value={customNameTouched ? displayName : effectiveLabel}
            onChange={(e) => {
              setCustomNameTouched(true);
              setDisplayName(e.target.value);
            }}
          />
        </label>
      </div>

      <div className="settings-form-grid">
        <label className="settings-field">
          <span className="settings-field-label">Authentication</span>
          <select
            aria-label="Auth mode"
            className="select"
            value={authMode}
            onChange={(e) => {
              setAuthMode(e.target.value as GatewayAuthMode);
              onClearTestResult();
            }}
          >
            <option value="auto">Auto (Probe Gateway)</option>
            <option value="password">Username & Password</option>
            <option value="token">Bearer / Session Token</option>
          </select>
        </label>

        {authMode !== "token" && (
          <label className="settings-field">
            <span className="settings-field-label">
              Username {authMode === "auto" ? "(optional)" : ""}
            </span>
            <input
              aria-label="Username"
              className="input"
              autoComplete="off"
              placeholder="Operator username"
              value={username}
              onChange={(e) => setUsername(e.target.value)}
            />
          </label>
        )}

        <label className="settings-field">
          <span className="settings-field-label">
            {authMode === "password"
              ? "Password"
              : authMode === "token"
                ? "Token"
                : "Password or Token (optional)"}
          </span>
          <input
            aria-label="Password or Token"
            className="input"
            type="password"
            autoComplete="new-password"
            disabled={clearSecret}
            placeholder={
              isEdit && editingGateway.has_stored_secret && !destinationChanged
                ? "Stored in keystore — leave blank to keep"
                : authMode === "password"
                  ? "Enter password"
                  : "Enter token"
            }
            value={secret}
            onChange={(e) => {
              setSecret(e.target.value);
              onClearTestResult();
            }}
          />
        </label>
      </div>

      <div className="row-between" style={{ flexWrap: "wrap", gap: 10 }}>
        <label className="row" style={{ fontSize: 12, gap: 7 }}>
          <input
            type="checkbox"
            aria-label="Enable gateway"
            checked={enabled}
            onChange={(e) => setEnabled(e.target.checked)}
          />
          <span>{isEdit ? "Gateway enabled" : "Connect immediately on save"}</span>
        </label>

        {isEdit && editingGateway.has_stored_secret && authMode !== "password" && (
          <label className="row" style={{ fontSize: 12, gap: 7 }}>
            <input
              type="checkbox"
              aria-label="Clear stored credentials"
              checked={clearSecret}
              onChange={(e) => {
                setClearSecret(e.target.checked);
                if (e.target.checked) setSecret("");
              }}
            />
            <span>Clear stored password/token</span>
          </label>
        )}

        <button
          type="button"
          className="btn-subtle-action row"
          aria-expanded={advancedOpen}
          onClick={() => setAdvancedOpen((v) => !v)}
        >
          <IconChevron size={12} open={advancedOpen} />
          <span>Advanced (ID, Role, Cloudflare Access)</span>
        </button>
      </div>

      {advancedOpen && (
        <GatewayAdvancedFields
          isEdit={isEdit}
          gatewayIdValue={customIdTouched || isEdit ? gatewayId : effectiveId}
          roleTag={roleTag}
          defaultProfile={defaultProfile}
          cfId={cfId}
          cfSecret={cfSecret}
          hasStoredCfSecret={Boolean(editingGateway?.has_cf_access_secret)}
          destinationChanged={destinationChanged}
          onChangeGatewayId={(val) => {
            setCustomIdTouched(true);
            setGatewayId(val);
          }}
          onChangeRoleTag={setRoleTag}
          onChangeDefaultProfile={setDefaultProfile}
          onChangeCfId={setCfId}
          onChangeCfSecret={setCfSecret}
        />
      )}

      <div className="row" style={{ justifyContent: "flex-end", gap: 8, flexWrap: "wrap" }}>
        <button
          type="button"
          className="btn"
          disabled={busyAction !== null || !baseUrl.trim()}
          onClick={() => void handleTest()}
        >
          {busyAction === "test" ? "Testing..." : "Test Connection"}
        </button>
        <button type="submit" className="btn btn-accent" disabled={busyAction !== null}>
          {busyAction === "submit"
            ? isEdit
              ? "Saving..."
              : enabled
                ? "Connecting & Saving..."
                : "Saving..."
            : isEdit
              ? "Save Changes"
              : enabled
                ? "Add & Connect"
                : "Save Disabled Gateway"}
        </button>
      </div>
    </form>
  );
}
