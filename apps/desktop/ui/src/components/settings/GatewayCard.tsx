import { useState, type FormEvent } from "react";
import type { CoreCommand, GatewayTestResult, GatewayView } from "../../types/core";
import { resolveProfileAvatar } from "../../utils/avatars";
import { redactUiError } from "../../utils/gatewayValidation";
import { IconEdit, IconTrash } from "../ActionIcons";
import { Avatar } from "../Avatar";
import { IconKey } from "../Icons";
import { GatewayDetailsDrawer } from "./GatewayDetailsDrawer";

interface GatewayCardProps {
  gateway: GatewayView;
  allGateways: GatewayView[];
  confirmingRemove: boolean;
  rowTestResult: GatewayTestResult | null;
  onRequestRemove: (gatewayId: string | null) => void;
  onEdit: (gateway: GatewayView) => void;
  onClearRowTest: () => void;
  onDispatchLocal: (command: CoreCommand) => Promise<void>;
}

export function GatewayCard({
  gateway: gw,
  allGateways,
  confirmingRemove,
  rowTestResult,
  onRequestRemove,
  onEdit,
  onClearRowTest,
  onDispatchLocal,
}: GatewayCardProps) {
  const [detailsOpen, setDetailsOpen] = useState(false);
  const [reauthOpen, setReauthOpen] = useState(false);
  const [reauthSecret, setReauthSecret] = useState("");
  const [reauthCfSecret, setReauthCfSecret] = useState("");
  const [busyOp, setBusyOp] = useState<string | null>(null);
  const [inlineError, setInlineError] = useState<string | null>(null);

  const statusLabel = !gw.enabled
    ? "DISABLED"
    : gw.connecting
      ? "CONNECTING"
      : gw.connected
        ? "CONNECTED"
        : gw.last_error
          ? "ATTENTION"
          : "OFFLINE";

  const statusTagClass = !gw.enabled
    ? "status-tag"
    : gw.connected
      ? "status-tag ok"
      : gw.last_error
        ? "status-tag danger"
        : "status-tag warn";

  const barClass = !gw.enabled
    ? "settings-gw-bar muted"
    : gw.connected
      ? "settings-gw-bar"
      : gw.last_error
        ? "settings-gw-bar danger"
        : "settings-gw-bar warn";

  const runAction = async (label: string, cmd: CoreCommand, secrets: string[] = []) => {
    setInlineError(null);
    setBusyOp(label);
    try {
      await onDispatchLocal(cmd);
    } catch (err) {
      const raw = err instanceof Error ? err.message : String(err);
      setInlineError(redactUiError(raw, secrets));
    } finally {
      setBusyOp(null);
    }
  };

  const handleReauthSubmit = async (e: FormEvent) => {
    e.preventDefault();
    const clean = reauthSecret.trim();
    if (!clean) {
      setInlineError("Enter a password or token to update credentials.");
      return;
    }
    setInlineError(null);
    setBusyOp("reauth");
    try {
      await onDispatchLocal({
        command: "update_gateway_secret",
        gateway_id: gw.gateway_id,
        secret: clean,
        cf_access_client_secret: reauthCfSecret.trim() || undefined,
      });
      setReauthSecret("");
      setReauthCfSecret("");
      setReauthOpen(false);
    } catch (err) {
      const raw = err instanceof Error ? err.message : String(err);
      setInlineError(redactUiError(raw, [reauthSecret, reauthCfSecret]));
    } finally {
      setBusyOp(null);
    }
  };

  const handleRowTest = async () => {
    onClearRowTest();
    await runAction("test", {
      command: "test_gateway",
      endpoint: {
        id: gw.gateway_id,
        display_name: gw.display_name,
        base_http_url: gw.base_http_url,
        profile: gw.default_profile ?? null,
        enabled: gw.enabled,
        role_tag: gw.role_tag ?? null,
        auth_mode: gw.auth_mode,
        username: gw.username ?? null,
        accent_color: gw.accent_color ?? null,
        cf_access_client_id: gw.cf_access_client_id ?? null,
      },
      existing_gateway_id: gw.gateway_id,
      secret: "",
    });
  };

  const busy = busyOp !== null || gw.connecting;
  const displayError = inlineError ?? gw.last_error ?? null;

  return (
    <article
      className={
        gw.enabled && !gw.connected && gw.last_error
          ? "settings-gw-card attention"
          : "settings-gw-card"
      }
      aria-label={`Gateway ${gw.display_name}`}
    >
      <div className="settings-gw-top">
        <div className="settings-gw-identity">
          <span className={barClass} aria-hidden="true" />
          <Avatar
            src={resolveProfileAvatar(allGateways, gw.gateway_id, "default")}
            name={gw.display_name}
            seed={gw.gateway_id}
            size="sm"
            ariaLabel={`${gw.display_name} avatar`}
          />
          <div className="settings-gw-meta">
            <div className="row-wrap" style={{ gap: 6 }}>
              <strong>{gw.display_name}</strong>
              <span className={statusTagClass}>{statusLabel}</span>
              {gw.role_tag && <span className="status-tag">{gw.role_tag}</span>}
              {gw.rooms_setup_ready && <span className="status-tag accent">ROOMS READY</span>}
              {gw.cf_access_client_id && <span className="status-tag">CF ACCESS</span>}
            </div>
            <span className="settings-gw-url">
              {gw.base_http_url} · {gw.authenticated_user ?? gw.username ?? gw.auth_mode}
              {gw.server_version ? ` · v${gw.server_version}` : ""}
            </span>
          </div>
        </div>

        <div className="settings-gw-actions">
          <button
            type="button"
            role="switch"
            aria-label={`Enable ${gw.display_name}`}
            aria-checked={gw.enabled}
            title={gw.enabled ? "Disable gateway" : "Enable gateway"}
            disabled={busy}
            className="settings-switch"
            onClick={() =>
              void runAction("toggle", {
                command: "set_gateway_enabled",
                gateway_id: gw.gateway_id,
                enabled: !gw.enabled,
              })
            }
          >
            <span className="settings-switch-thumb" />
          </button>

          {gw.connected ? (
            <>
              <button
                type="button"
                className="btn"
                disabled={busy}
                onClick={() =>
                  void runAction("reconnect", {
                    command: "connect_gateway",
                    gateway_id: gw.gateway_id,
                  })
                }
              >
                {busyOp === "reconnect" ? "Reconnecting..." : "Reconnect"}
              </button>
              <button
                type="button"
                className="btn"
                disabled={busy}
                onClick={() =>
                  void runAction("disconnect", {
                    command: "disconnect_gateway",
                    gateway_id: gw.gateway_id,
                  })
                }
              >
                Disconnect
              </button>
            </>
          ) : (
            <button
              type="button"
              className="btn"
              disabled={busy || !gw.enabled}
              title={!gw.enabled ? "Enable gateway before connecting" : undefined}
              onClick={() =>
                void runAction("connect", {
                  command: "connect_gateway",
                  gateway_id: gw.gateway_id,
                })
              }
            >
              {gw.connecting || busyOp === "connect" ? "Connecting..." : "Connect"}
            </button>
          )}

          <button type="button" className="btn" disabled={busy} onClick={() => void handleRowTest()}>
            {busyOp === "test" ? "Testing..." : "Test"}
          </button>

          <button
            type="button"
            className="btn"
            disabled={busy}
            aria-expanded={reauthOpen}
            onClick={() => {
              setReauthOpen((v) => !v);
              setInlineError(null);
            }}
          >
            <IconKey size={13} />
            <span>Re-auth</span>
          </button>

          <button
            type="button"
            className="btn"
            disabled={busy}
            aria-label={`Edit ${gw.display_name}`}
            onClick={() => onEdit(gw)}
          >
            <IconEdit size={13} />
            <span>Edit</span>
          </button>

          <button
            type="button"
            className="btn-ghost"
            aria-expanded={detailsOpen}
            onClick={() => setDetailsOpen((v) => !v)}
          >
            {detailsOpen ? "Hide Details" : "Details"}
          </button>

          <button
            type="button"
            className="icon-btn"
            disabled={busy}
            aria-label={`Remove ${gw.display_name}`}
            title={`Remove ${gw.display_name}`}
            onClick={() => onRequestRemove(confirmingRemove ? null : gw.gateway_id)}
          >
            <IconTrash size={14} />
          </button>
        </div>
      </div>

      {displayError && (
        <div className="settings-gw-drawer">
          <div className="settings-notice error" role="alert">
            <span>{displayError}</span>
            {!reauthOpen && (
              <button type="button" className="btn" onClick={() => setReauthOpen(true)}>
                Update Credentials
              </button>
            )}
          </div>
        </div>
      )}

      {rowTestResult && (
        <div className="settings-gw-drawer">
          <div className="settings-notice ok" role="status">
            <span>Connection test passed: {rowTestResult.message}</span>
            <button type="button" className="btn-subtle-action" onClick={onClearRowTest}>
              Dismiss
            </button>
          </div>
        </div>
      )}

      {confirmingRemove && (
        <div className="settings-gw-drawer" role="region" aria-label={`Confirm removal of ${gw.display_name}`}>
          <div className="settings-notice error">
            <span>
              Remove <strong>{gw.display_name}</strong> (<code>{gw.gateway_id}</code>)? Stored
              keystore credentials and endpoint settings will be deleted permanently.
            </span>
            <div className="row" style={{ gap: 6, flexShrink: 0 }}>
              <button type="button" className="btn" disabled={busy} onClick={() => onRequestRemove(null)}>
                Cancel
              </button>
              <button
                type="button"
                className="btn btn-danger"
                disabled={busy}
                onClick={() =>
                  void runAction("remove", {
                    command: "remove_gateway",
                    gateway_id: gw.gateway_id,
                  }).then(() => onRequestRemove(null))
                }
              >
                {busyOp === "remove" ? "Removing..." : "Confirm Remove"}
              </button>
            </div>
          </div>
        </div>
      )}

      {reauthOpen && (
        <form className="settings-gw-drawer" onSubmit={(e) => void handleReauthSubmit(e)}>
          <div className="row-wrap" style={{ gap: 8 }}>
            <input
              autoFocus
              aria-label={`New password or token for ${gw.display_name}`}
              className="input"
              style={{ flex: "1 1 200px" }}
              type="password"
              autoComplete="new-password"
              placeholder={
                gw.enabled
                  ? "Enter new password or token to verify & reconnect..."
                  : "Enter new password or token to verify (stays disabled)..."
              }
              value={reauthSecret}
              onChange={(e) => setReauthSecret(e.target.value)}
            />
            {gw.cf_access_client_id && (
              <input
                aria-label={`CF Access Client Secret for ${gw.display_name}`}
                className="input"
                style={{ flex: "1 1 200px" }}
                type="password"
                autoComplete="new-password"
                placeholder="Optional new CF-Access-Client-Secret"
                value={reauthCfSecret}
                onChange={(e) => setReauthCfSecret(e.target.value)}
              />
            )}
            <button type="submit" className="btn btn-accent" disabled={busy || !reauthSecret.trim()}>
              {busyOp === "reauth" ? "Verifying..." : "Verify & Save"}
            </button>
            <button
              type="button"
              className="btn"
              disabled={busy}
              onClick={() => {
                setReauthOpen(false);
                setReauthSecret("");
                setReauthCfSecret("");
              }}
            >
              Cancel
            </button>
          </div>
        </form>
      )}

      {detailsOpen && (
        <GatewayDetailsDrawer
          gateway={gw}
          busy={busy}
          busyOp={busyOp}
          onRunAction={(label, cmd) => runAction(label, cmd)}
        />
      )}
    </article>
  );
}
