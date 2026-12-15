import { useMemo, useState } from "react";
import type {
  CoreCommand,
  GatewaySaveOutcome,
  GatewayTestResult,
  GatewayView,
} from "../../types/core";
import { redactUiError } from "../../utils/gatewayValidation";
import { IconLink, IconRefresh } from "../ActionIcons";
import { IconPlus } from "../Icons";
import { GatewayCard } from "./GatewayCard";
import { GatewayFormPanel, type GatewayFormMode } from "./GatewayFormPanel";

type FleetStatusFilter = "all" | "connected" | "attention" | "disabled";

interface GatewaysSectionProps {
  gateways: GatewayView[];
  searchQuery: string;
  confirmRemoveId: string | null;
  lastGatewayTest: GatewayTestResult | null;
  lastGatewaySave: GatewaySaveOutcome | null;
  onSetConfirmRemoveId: (id: string | null) => void;
  onClearGatewayTest: () => void;
  onClearGatewaySave: () => void;
  onDispatchLocal: (command: CoreCommand) => Promise<void>;
}

export function GatewaysSection({
  gateways,
  searchQuery,
  confirmRemoveId,
  lastGatewayTest,
  lastGatewaySave,
  onSetConfirmRemoveId,
  onClearGatewayTest,
  onClearGatewaySave,
  onDispatchLocal,
}: GatewaysSectionProps) {
  const [formState, setFormState] = useState<{
    mode: GatewayFormMode;
    gateway: GatewayView | null;
    prefillUri?: string;
    key: number;
  } | null>(null);
  const [statusFilter, setStatusFilter] = useState<FleetStatusFilter>("all");
  const [toolbarBusy, setToolbarBusy] = useState<"import-local" | "refresh" | "link" | null>(null);
  const [toolbarError, setToolbarError] = useState<string | null>(null);
  const [linkHost, setLinkHost] = useState("");
  const [linkTarget, setLinkTarget] = useState("");
  const [markOwn, setMarkOwn] = useState(true);

  const connectedGateways = useMemo(
    () => gateways.filter((g) => g.connected),
    [gateways],
  );
  const attentionCount = useMemo(
    () => gateways.filter((g) => g.enabled && !g.connected).length,
    [gateways],
  );
  const roomsReadyCount = useMemo(
    () => gateways.filter((g) => g.connected && g.rooms_setup_ready).length,
    [gateways],
  );

  const filteredGateways = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    return gateways.filter((gw) => {
      if (statusFilter === "connected" && !gw.connected) return false;
      if (statusFilter === "attention" && !(gw.enabled && !gw.connected)) return false;
      if (statusFilter === "disabled" && gw.enabled) return false;
      if (!q) return true;
      return (
        gw.display_name.toLowerCase().includes(q) ||
        gw.gateway_id.toLowerCase().includes(q) ||
        gw.base_http_url.toLowerCase().includes(q) ||
        (gw.role_tag ?? "").toLowerCase().includes(q) ||
        (gw.username ?? "").toLowerCase().includes(q) ||
        gw.auth_mode.toLowerCase().includes(q)
      );
    });
  }, [gateways, searchQuery, statusFilter]);

  const openForm = (
    mode: GatewayFormMode,
    gateway: GatewayView | null = null,
    prefillUri?: string,
  ) => {
    onClearGatewayTest();
    onClearGatewaySave();
    setToolbarError(null);
    setFormState((prev) => ({ mode, gateway, prefillUri, key: (prev?.key ?? 0) + 1 }));
  };

  const runToolbarOp = async (kind: "import-local" | "refresh" | "link", cmd: CoreCommand) => {
    setToolbarError(null);
    setToolbarBusy(kind);
    try {
      await onDispatchLocal(cmd);
    } catch (err) {
      const raw = err instanceof Error ? err.message : String(err);
      setToolbarError(redactUiError(raw));
    } finally {
      setToolbarBusy(null);
    }
  };

  const resolvedHost = linkHost || connectedGateways[0]?.gateway_id || "";
  const resolvedTarget =
    linkTarget && linkTarget !== resolvedHost
      ? linkTarget
      : (connectedGateways.find((g) => g.gateway_id !== resolvedHost)?.gateway_id ?? "");

  return (
    <>
      <section className="settings-group" aria-label="Fleet Overview">
        <div className="settings-fleet-summary">
          <div className="settings-metric-tile">
            <span className="settings-metric-value">{gateways.length}</span>
            <span className="settings-metric-label">Configured</span>
          </div>
          <div className="settings-metric-tile">
            <span className="settings-metric-value">{connectedGateways.length}</span>
            <span className="settings-metric-label">Connected</span>
          </div>
          <div className="settings-metric-tile">
            <span className="settings-metric-value">{attentionCount}</span>
            <span className="settings-metric-label">Offline / Attention</span>
          </div>
          <div className="settings-metric-tile">
            <span className="settings-metric-value">{roomsReadyCount}</span>
            <span className="settings-metric-label">Rooms Ready</span>
          </div>
        </div>

        <div className="row-between" style={{ flexWrap: "wrap", gap: 8, marginTop: 4 }}>
          <div className="row-wrap" style={{ gap: 6 }}>
            <button
              type="button"
              className="btn btn-accent"
              onClick={() => openForm("add")}
            >
              <IconPlus size={13} />
              <span>Add Gateway</span>
            </button>
            <button
              type="button"
              className="btn"
              onClick={() => openForm("import")}
            >
              <IconLink size={13} />
              <span>Import Link</span>
            </button>
            <button
              type="button"
              className="btn"
              disabled={toolbarBusy !== null}
              onClick={() => void runToolbarOp("import-local", { command: "auto_import_local" })}
            >
              {toolbarBusy === "import-local" ? "Scanning..." : "Auto-Import Local"}
            </button>
            {connectedGateways.length > 0 && (
              <button
                type="button"
                className="btn"
                disabled={toolbarBusy !== null}
                onClick={() => void runToolbarOp("refresh", { command: "refresh_all" })}
              >
                <IconRefresh size={13} />
                <span>{toolbarBusy === "refresh" ? "Refreshing..." : "Refresh"}</span>
              </button>
            )}
          </div>

          {gateways.length > 1 && (
            <div className="row" style={{ gap: 4 }} role="group" aria-label="Filter gateways by status">
              {(["all", "connected", "attention", "disabled"] as const).map((f) => (
                <button
                  key={f}
                  type="button"
                  aria-pressed={statusFilter === f}
                  className={statusFilter === f ? "btn" : "btn-ghost"}
                  style={{ height: 27, padding: "0 9px", textTransform: "capitalize" }}
                  onClick={() => setStatusFilter(f)}
                >
                  {f}
                </button>
              ))}
            </div>
          )}
        </div>
      </section>

      {toolbarError && (
        <div className="settings-notice error" role="alert">
          <span>{toolbarError}</span>
          <button type="button" className="btn-subtle-action" onClick={() => setToolbarError(null)}>
            Dismiss
          </button>
        </div>
      )}

      {lastGatewaySave && (
        <div
          className={
            lastGatewaySave.connection_attempted && !lastGatewaySave.connected
              ? "settings-notice warn"
              : "settings-notice ok"
          }
          role="status"
        >
          <span>
            {lastGatewaySave.connection_attempted && !lastGatewaySave.connected
              ? `Settings saved for '${lastGatewaySave.gateway_id}', but connection failed: ${lastGatewaySave.connection_error ?? "unreachable"}`
              : lastGatewaySave.connected
                ? `Gateway '${lastGatewaySave.gateway_id}' saved and connected.`
                : `Settings saved for '${lastGatewaySave.gateway_id}' (not connected).`}
          </span>
          <button type="button" className="btn-subtle-action" onClick={onClearGatewaySave}>
            Dismiss
          </button>
        </div>
      )}

      {formState && (
        <GatewayFormPanel
          key={`${formState.mode}:${formState.gateway?.gateway_id ?? "new"}:${formState.key}`}
          mode={formState.mode}
          prefillUri={formState.prefillUri}
          editingGateway={formState.gateway}
          existingGateways={gateways}
          lastTestResult={lastGatewayTest}
          onClearTestResult={onClearGatewayTest}
          onSwitchToImport={(rawUri) => {
            openForm("import", null, rawUri);
          }}
          onCancel={() => {
            setFormState(null);
            onClearGatewayTest();
          }}
          onSuccess={() => {
            setFormState(null);
            onClearGatewayTest();
          }}
          onDispatchLocal={onDispatchLocal}
        />
      )}

      <section className="settings-group" aria-label="Configured Gateways">
        <div className="settings-group-header">
          <h3 className="settings-group-title">Endpoints ({filteredGateways.length})</h3>
        </div>

        {filteredGateways.length === 0 ? (
          <div className="settings-notice">
            <span>
              {gateways.length === 0
                ? "No gateways configured yet. Add a Hermes gateway or import a Conduit link."
                : "No gateways match the active filter or search."}
            </span>
          </div>
        ) : (
          <div className="stack" style={{ gap: 10 }}>
            {filteredGateways.map((gw) => (
              <GatewayCard
                key={gw.gateway_id}
                gateway={gw}
                allGateways={gateways}
                confirmingRemove={confirmRemoveId === gw.gateway_id}
                rowTestResult={
                  !formState && lastGatewayTest?.endpoint_id === gw.gateway_id
                    ? lastGatewayTest
                    : null
                }
                onRequestRemove={onSetConfirmRemoveId}
                onEdit={(target) => openForm("edit", target)}
                onClearRowTest={onClearGatewayTest}
                onDispatchLocal={onDispatchLocal}
              />
            ))}
          </div>
        )}
      </section>

      {connectedGateways.length >= 2 && (
        <section className="settings-group" aria-label="Multiplayer Fleet Links">
          <div className="settings-group-header">
            <h3 className="settings-group-title">Link Connected Gateways</h3>
          </div>
          <div className="settings-card">
            <div className="settings-row" style={{ flexWrap: "wrap" }}>
              <div className="row" style={{ gap: 8, flex: "1 1 280px" }}>
                <select
                  aria-label="Host gateway"
                  className="select"
                  value={resolvedHost}
                  onChange={(e) => setLinkHost(e.target.value)}
                >
                  {connectedGateways.map((g) => (
                    <option key={g.gateway_id} value={g.gateway_id}>
                      {g.display_name}
                    </option>
                  ))}
                </select>
                <select
                  aria-label="Target gateway"
                  className="select"
                  value={resolvedTarget}
                  onChange={(e) => setLinkTarget(e.target.value)}
                >
                  {connectedGateways
                    .filter((g) => g.gateway_id !== resolvedHost)
                    .map((g) => (
                      <option key={g.gateway_id} value={g.gateway_id}>
                        {g.display_name}
                      </option>
                    ))}
                </select>
              </div>
              <div className="row-wrap" style={{ gap: 10 }}>
                <label className="row" style={{ fontSize: 12, gap: 6 }}>
                  <input
                    type="checkbox"
                    checked={markOwn}
                    onChange={(e) => setMarkOwn(e.target.checked)}
                  />
                  <span>Own Fleet (auto-join)</span>
                </label>
                <button
                  type="button"
                  className="btn btn-accent"
                  disabled={
                    toolbarBusy !== null || !resolvedHost || !resolvedTarget || resolvedHost === resolvedTarget
                  }
                  onClick={() =>
                    void runToolbarOp("link", {
                      command: "link_gateways",
                      host_gateway_id: resolvedHost,
                      target_gateway_id: resolvedTarget,
                      mark_own: markOwn,
                    })
                  }
                >
                  {toolbarBusy === "link" ? "Linking..." : "Link Pair"}
                </button>
              </div>
            </div>
          </div>
        </section>
      )}
    </>
  );
}
