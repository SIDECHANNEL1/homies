import { useMemo } from "react";
import type { DirectContactTarget, GatewayView } from "../types/core";
import { resolveHomieAgents } from "../utils/gateways";
import { Avatar } from "./Avatar";

interface HomiesAgentListProps {
  gateways: GatewayView[];
  query: string;
  activeTarget: DirectContactTarget | null;
  onStartContactChat: (target: DirectContactTarget) => void;
  onOpenGateways?: () => void;
}

function shortModelLabel(raw: string | null): string | null {
  if (!raw) return null;
  const clean = raw.trim();
  if (!clean) return null;
  const idx = clean.lastIndexOf("/");
  if (idx >= 0 && idx < clean.length - 1) {
    return clean.slice(idx + 1);
  }
  return clean;
}

export function HomiesAgentList({
  gateways,
  query,
  activeTarget,
  onStartContactChat,
  onOpenGateways,
}: HomiesAgentListProps) {
  const agents = useMemo(() => resolveHomieAgents(gateways), [gateways]);
  const needle = query.trim().toLowerCase();

  const filtered = useMemo(() => {
    if (!needle) return agents;
    return agents.filter((agent) => {
      const fields = [
        agent.displayName,
        agent.botTitle ?? "",
        agent.profileName,
        agent.description ?? "",
        agent.model ?? "",
        agent.disambiguator ?? "",
      ];
      return fields.some((field) => field.toLowerCase().includes(needle));
    });
  }, [agents, needle]);

  if (agents.length === 0) {
    return (
      <div className="stack" style={{ padding: "28px 14px", textAlign: "center", alignItems: "center" }}>
        <span className="pane-subtitle">No connected agents available.</span>
        {onOpenGateways && (
          <button type="button" className="btn" onClick={onOpenGateways}>
            Manage Gateways
          </button>
        )}
      </div>
    );
  }

  if (filtered.length === 0) {
    return (
      <div className="stack" style={{ padding: "28px 14px", textAlign: "center" }}>
        <span className="pane-subtitle">No agents match this search.</span>
      </div>
    );
  }

  return (
    <>
      {filtered.map((agent) => {
        const isCurrent =
          activeTarget !== null &&
          activeTarget.gatewayId === agent.target.gatewayId &&
          activeTarget.profile === agent.target.profile;
        const modelTag = shortModelLabel(agent.model);
        const accessibleLabel = agent.disambiguator
          ? `${agent.displayName} (${agent.disambiguator})`
          : agent.displayName;

        return (
          <div key={agent.key} className="chat-row-shell" role="listitem">
            <button
              type="button"
              aria-label={accessibleLabel}
              className={isCurrent ? "chat-row homie-row active" : "chat-row homie-row"}
              data-glass-island={isCurrent ? "active-chat-row" : undefined}
              data-glass-layer={isCurrent ? "2" : undefined}
              data-glass-variant="pill"
              data-glass-interactive={isCurrent ? "true" : undefined}
              onClick={() => onStartContactChat(agent.target)}
            >
              <Avatar
                src={agent.avatarUrl}
                name={agent.displayName}
                seed={`${agent.instanceKey}:${agent.profileName}`}
                presence="online"
              />

              <div className="chat-row-body">
                <div className="chat-row-top">
                  <div className="chat-row-title-wrap">
                    <span className="chat-row-title">{agent.displayName}</span>
                    {agent.disambiguator && (
                      <span className="status-tag">{agent.disambiguator}</span>
                    )}
                  </div>
                  {modelTag && <span className="status-tag">{modelTag}</span>}
                </div>

                <div className="chat-row-meta">
                  <span className="chat-row-gw">
                    {agent.botTitle || `@${agent.profileName}`}
                  </span>
                  {agent.botTitle && agent.profileName !== "default" && (
                    <span className="meta-text">@{agent.profileName}</span>
                  )}
                </div>

                <div className="chat-row-bottom">
                  <span className="chat-row-preview">
                    {agent.description || "Start a direct conversation"}
                  </span>
                </div>
              </div>
            </button>
          </div>
        );
      })}
    </>
  );
}
