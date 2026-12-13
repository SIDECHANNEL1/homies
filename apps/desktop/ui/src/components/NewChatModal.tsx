import { useEffect, useMemo, useRef, useState, type FormEvent } from "react";
import { useModalDismiss } from "../hooks/useModalDismiss";
import type { CoreCommand, GatewayView } from "../types/core";
import { resolveProfileAvatar } from "../utils/avatars";
import {
  listGatewayModels,
  resolveDefaultProfileModel,
  supportsModelReasoning,
} from "../utils/directChatModel";
import { dedupeGateways } from "../utils/gateways";
import { createClientId } from "../utils/ids";
import { Avatar } from "./Avatar";
import { IconCheck, IconClose } from "./Icons";

interface NewChatModalProps {
  open: boolean;
  gateways: GatewayView[];
  initialGatewayId?: string;
  notice?: string | null;
  onClose: () => void;
  onDispatch: (command: CoreCommand) => Promise<void>;
}

const EFFORT_OPTIONS = [
  { value: "", label: "Default effort" },
  { value: "none", label: "Off" },
  { value: "low", label: "Low" },
  { value: "medium", label: "Medium" },
  { value: "high", label: "High" },
  { value: "xhigh", label: "Max" },
];

export function NewChatModal({
  open,
  gateways,
  initialGatewayId,
  notice = null,
  onClose,
  onDispatch,
}: NewChatModalProps) {
  const connected = useMemo(
    () => dedupeGateways(gateways).filter((g) => g.connected),
    [gateways],
  );
  const [gatewayId, setGatewayId] = useState("");
  const [profile, setProfile] = useState("");
  const [modelOverride, setModelOverride] = useState("");
  const [effortOverride, setEffortOverride] = useState("");
  const [title, setTitle] = useState("");
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const submittingRef = useRef(false);
  const requestIdRef = useRef<string | null>(null);
  const dismiss = useModalDismiss(open, onClose);

  useEffect(() => {
    submittingRef.current = false;
    requestIdRef.current = null;
    setSubmitting(false);
    setError(null);
    if (open) {
      setGatewayId(initialGatewayId ?? "");
      setProfile("");
      setModelOverride("");
      setEffortOverride("");
    }
  }, [open, initialGatewayId]);

  if (!open) return null;

  const preferred =
    connected.find((g) => g.conduit_plugin_available) ?? connected[0] ?? null;
  const activeGw =
    connected.find((g) => g.gateway_id === gatewayId) ?? preferred;
  const activeGwId = activeGw?.gateway_id ?? "";
  const profiles = activeGw?.profiles.length
    ? activeGw.profiles
    : [{ name: "default", display_name: "Default", active: true }];
  const activeProfile =
    profiles.find((p) => p.name === profile)?.name ??
    profiles.find((p) => p.active)?.name ??
    "default";

  const modelCatalog = listGatewayModels(activeGw);
  const uniqueModels = modelCatalog.filter(
    (entry, idx, arr) => arr.findIndex((x) => x.model === entry.model) === idx,
  );
  const defaultModel = resolveDefaultProfileModel(activeGw, activeProfile);
  const effectiveModelOverride = uniqueModels.some((m) => m.model === modelOverride)
    ? modelOverride
    : "";
  const effectiveModel = effectiveModelOverride || defaultModel || "";
  const canReason = supportsModelReasoning(effectiveModel, activeGw);

  const handleSubmit = async (e: FormEvent) => {
    e.preventDefault();
    if (!activeGwId || submittingRef.current) return;
    submittingRef.current = true;
    setSubmitting(true);
    setError(null);
    const requestId = requestIdRef.current ?? createClientId();
    requestIdRef.current = requestId;
    try {
      await onDispatch({
        command: "create_direct_chat",
        gateway_id: activeGwId,
        profile: activeProfile || undefined,
        title: title.trim() || undefined,
        model: effectiveModelOverride || undefined,
        reasoning_effort: canReason && effortOverride ? effortOverride : undefined,
        intent_id: requestId,
      });
      requestIdRef.current = null;
      setTitle("");
      setModelOverride("");
      setEffortOverride("");
      onClose();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      submittingRef.current = false;
      setSubmitting(false);
    }
  };

  return (
    <div
      className="modal-backdrop"
      role="dialog"
      aria-modal="true"
      aria-label="New 1:1 Chat"
      onMouseDown={dismiss.onBackdropMouseDown}
      onClick={dismiss.onBackdropClick}
    >
      <div
        className="modal-card"
        style={{ width: "min(460px, 92vw)" }}
        data-glass-island="modal-new-chat"
        data-glass-layer="3"
        data-glass-variant="overlay"
      >
        <div className="row-between">
          <div>
            <h2 className="pane-title">New 1:1 Chat</h2>
            <span className="pane-subtitle">
              {connected.length > 1
                ? "Pick an agent and optional model override."
                : "Start a direct session with the connected agent."}
            </span>
          </div>
          <button type="button" className="icon-btn" aria-label="Close" onClick={onClose}>
            <IconClose size={15} />
          </button>
        </div>

        {notice && (
          <div className="banner-alert banner-warn" role="status">
            <span>{notice}</span>
          </div>
        )}

        <form className="stack" onSubmit={handleSubmit}>
          {connected.length === 0 ? (
            <div className="banner-alert" role="alert">No connected gateway.</div>
          ) : connected.length === 1 && activeGw ? (
            <div className="gateway-choice-single">
              <Avatar
                src={resolveProfileAvatar(gateways, activeGw.gateway_id, activeProfile)}
                name={
                  profiles.find((p) => p.name === activeProfile)?.display_name ||
                  activeGw.display_name
                }
                seed={`${activeGw.gateway_id}:${activeProfile}`}
                size="sm"
              />
              <span className="gateway-choice-copy">
                <strong>{activeGw.display_name}</strong>
                <span>{activeGw.connected ? "LIVE" : "OFFLINE"}</span>
              </span>
            </div>
          ) : (
            <div className="gateway-choice-grid" role="radiogroup" aria-label="Hermes gateway">
              {connected.map((gw) => {
                const selected = gw.gateway_id === activeGwId;
                return (
                  <button
                    key={gw.gateway_id}
                    type="button"
                    role="radio"
                    aria-checked={selected}
                    className={selected ? "gateway-choice selected" : "gateway-choice"}
                    onClick={() => {
                      requestIdRef.current = null;
                      setGatewayId(gw.gateway_id);
                      setProfile("");
                      setModelOverride("");
                      setEffortOverride("");
                    }}
                  >
                    <Avatar
                      src={resolveProfileAvatar(gateways, gw.gateway_id, "default")}
                      name={gw.display_name}
                      seed={gw.gateway_id}
                      size="sm"
                    />
                    <span className="gateway-choice-copy">
                      <strong>{gw.display_name}</strong>
                      <span>{gw.profiles.length || 1} agents · {gw.connected ? "LIVE" : "OFFLINE"}</span>
                    </span>
                    {selected && <IconCheck size={13} className="gateway-choice-check" />}
                  </button>
                );
              })}
            </div>
          )}

          {profiles.length > 1 ? (
            <div className="profile-choice-row" role="radiogroup" aria-label="Agent profile">
              {profiles.map((p) => {
                const selected = p.name === activeProfile;
                return (
                  <button
                    key={p.name}
                    type="button"
                    role="radio"
                    aria-checked={selected}
                    className={selected ? "profile-choice selected" : "profile-choice"}
                    onClick={() => {
                      requestIdRef.current = null;
                      setProfile(p.name);
                      setModelOverride("");
                      setEffortOverride("");
                    }}
                  >
                    <Avatar
                      src={resolveProfileAvatar(gateways, activeGwId, p.name)}
                      name={p.display_name || p.name}
                      seed={`${activeGwId}:${p.name}`}
                      size="xs"
                    />
                    <span>{p.display_name || p.name}</span>
                  </button>
                );
              })}
            </div>
          ) : (
            <div className="meta-text">
              Agent: {profiles[0]?.display_name || profiles[0]?.name || "Default"}
            </div>
          )}

          {connected.length > 0 && (
            <div className="row" style={{ gap: 8 }}>
              <select
                aria-label="Model"
                className="select"
                value={effectiveModelOverride}
                onChange={(e) => {
                  requestIdRef.current = null;
                  setModelOverride(e.target.value);
                }}
              >
                <option value="">
                  {defaultModel ? `Agent default (${defaultModel})` : "Agent default"}
                </option>
                {uniqueModels.map((entry) => (
                  <option key={entry.model} value={entry.model}>
                    {entry.model} ({entry.providerName})
                  </option>
                ))}
              </select>

              {canReason && (
                <select
                  aria-label="Reasoning effort"
                  className="select"
                  style={{ maxWidth: 152 }}
                  value={effortOverride}
                  onChange={(e) => {
                    requestIdRef.current = null;
                    setEffortOverride(e.target.value);
                  }}
                >
                  {EFFORT_OPTIONS.map((opt) => (
                    <option key={opt.value} value={opt.value}>
                      {opt.label}
                    </option>
                  ))}
                </select>
              )}
            </div>
          )}

          <input
            aria-label="Chat title"
            className="input"
            placeholder="Optional name — blank uses the agent name"
            value={title}
            onChange={(e) => {
              requestIdRef.current = null;
              setTitle(e.target.value);
            }}
          />

          {error && (
            <div className="banner-alert" role="alert">
              {error}
            </div>
          )}

          <button type="submit" className="btn btn-accent" disabled={!activeGwId || submitting}>
            {submitting ? "Starting…" : "Start chat"}
          </button>
        </form>
      </div>
    </div>
  );
}
