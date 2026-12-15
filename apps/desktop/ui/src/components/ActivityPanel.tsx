import { useState, type FormEvent } from "react";
import type {
  CoreCommand,
  GatewayView,
  SubagentInfo,
  UnifiedConversationSummary,
} from "../types/core";
import { resolveConversationAvatar, resolveProfileAvatar } from "../utils/avatars";
import { Avatar } from "./Avatar";
import { IconClose, IconPopOut, IconStop } from "./Icons";
import { WorkingIndicator } from "./WorkingIndicator";

interface ActivityPanelProps {
  conversation: UnifiedConversationSummary | null;
  conversations: UnifiedConversationSummary[];
  gateways: GatewayView[];
  subagents: SubagentInfo[];
  subagentTail: { gatewayId: string; subagentId: string; tail: unknown } | null;
  onPopOutChat?: (conversationId: string, title: string) => void;
  onDispatch: (command: CoreCommand) => Promise<void>;
}

function formatTailPreview(tail: unknown): string {
  if (tail === undefined || tail === null) return "";
  if (typeof tail === "string") return tail;
  if (typeof tail === "object" && "lines" in tail && Array.isArray((tail as { lines: unknown[] }).lines)) {
    return (tail as { lines: unknown[] }).lines.map(String).join("\n");
  }
  try {
    return JSON.stringify(tail, null, 2);
  } catch {
    return String(tail);
  }
}

export function ActivityPanel({
  conversation,
  conversations,
  gateways,
  subagents,
  subagentTail,
  onPopOutChat,
  onDispatch,
}: ActivityPanelProps) {
  const [focusedSubId, setFocusedSubId] = useState<string | null>(null);
  const [steerTargetId, setSteerTargetId] = useState<string | null>(null);
  const [steerInputs, setSteerInputs] = useState<Record<string, string>>({});

  const workingConversations = conversations.filter((c) => c.working);
  const defaultGwId = conversation?.gateway_id ?? gateways[0]?.gateway_id ?? "";
  const focusedSub = subagents.find((s) => s.id === focusedSubId) ?? null;

  const submitSteer = async (e: FormEvent, sub: SubagentInfo) => {
    e.preventDefault();
    const msg = (steerInputs[sub.id] ?? "").trim();
    if (!msg) return;
    const gwId = sub.gateway_id ?? defaultGwId;
    await onDispatch({
      command: "steer_subagent",
      gateway_id: gwId,
      subagent_id: sub.id,
      message: msg,
    });
    await onDispatch({ command: "list_subagents", gateway_id: gwId });
    setSteerInputs((prev) => ({ ...prev, [sub.id]: "" }));
    setSteerTargetId(null);
  };

  return (
    <div className="console-scroll" data-testid="activity-panel">
      <div className="agent-section first">
        <div className="row-between">
          <span className="section-heading">Subagents ({subagents.length})</span>
          <button
            type="button"
            className="btn-subtle-action"
            disabled={!defaultGwId}
            onClick={() =>
              void onDispatch({ command: "list_subagents", gateway_id: defaultGwId })
            }
          >
            Refresh
          </button>
        </div>

        {subagents.length === 0 && (
          <div className="agent-card">
            <span className="pane-subtitle">No active subagents reported.</span>
          </div>
        )}

        {subagents.map((sub) => {
          const gwId = sub.gateway_id ?? defaultGwId;
          const label = sub.role || sub.name || sub.id;
          const avatarSrc = resolveProfileAvatar(gateways, gwId, sub.profile);
          const liveTail =
            subagentTail && subagentTail.subagentId === sub.id
              ? formatTailPreview(subagentTail.tail)
              : sub.tail_preview ?? "";
          const steering = steerTargetId === sub.id;
          const isRunning = (sub.status ?? "running").toLowerCase() === "running";

          return (
            <div key={sub.id} className="agent-card activity-card" data-testid={`subagent-card-${sub.id}`}>
              <div className="row-between">
                <div className="row" style={{ gap: 8, minWidth: 0, flex: 1 }}>
                  <Avatar
                    src={avatarSrc}
                    name={label}
                    seed={`${gwId}:${sub.profile ?? sub.id}`}
                    size="sm"
                    presence={isRunning ? "working" : "none"}
                  />
                  <div className="stack" style={{ gap: 2, minWidth: 0 }}>
                    <strong className="activity-title">{label}</strong>
                    <span className="meta-text">
                      {sub.model ?? "default model"}
                      {sub.session_id ? ` · ${sub.session_id}` : ""}
                    </span>
                  </div>
                </div>
                <span className={isRunning ? "status-tag accent" : "status-tag"}>
                  {(sub.status ?? "running").toUpperCase()}
                </span>
              </div>

              {liveTail && <div className="activity-tail-preview">{liveTail}</div>}

              <div className="row-wrap" style={{ gap: 6 }}>
                <button
                  type="button"
                  className="btn"
                  onClick={() =>
                    void onDispatch({
                      command: "tail_subagent",
                      gateway_id: gwId,
                      subagent_id: sub.id,
                    })
                  }
                >
                  Tail
                </button>
                <button
                  type="button"
                  className="btn"
                  onClick={() => {
                    setFocusedSubId(sub.id);
                    void onDispatch({
                      command: "tail_subagent",
                      gateway_id: gwId,
                      subagent_id: sub.id,
                    });
                  }}
                >
                  Focus
                </button>
                <button
                  type="button"
                  className="btn"
                  onClick={() => setSteerTargetId(steering ? null : sub.id)}
                >
                  {steering ? "Cancel" : "Steer"}
                </button>
                <button
                  type="button"
                  className="btn btn-danger"
                  onClick={() => {
                    void onDispatch({
                      command: "interrupt_subagent",
                      gateway_id: gwId,
                      subagent_id: sub.id,
                    }).then(() =>
                      onDispatch({ command: "list_subagents", gateway_id: gwId }),
                    );
                  }}
                >
                  <IconStop size={11} />
                  <span>Stop</span>
                </button>
              </div>

              {steering && (
                <form className="row" style={{ gap: 6 }} onSubmit={(e) => void submitSteer(e, sub)}>
                  <input
                    aria-label={`Steer ${label}`}
                    className="input"
                    placeholder="Send steering instruction..."
                    value={steerInputs[sub.id] ?? ""}
                    onChange={(e) =>
                      setSteerInputs((prev) => ({ ...prev, [sub.id]: e.target.value }))
                    }
                  />
                  <button
                    type="submit"
                    className="btn btn-accent"
                    disabled={!(steerInputs[sub.id] ?? "").trim()}
                  >
                    Send
                  </button>
                </form>
              )}
            </div>
          );
        })}
      </div>

      <div className="agent-section">
        <span className="section-heading">
          Running Conversations ({workingConversations.length})
        </span>
        {workingConversations.length === 0 ? (
          <div className="agent-card">
            <span className="pane-subtitle">No active conversation turns right now.</span>
          </div>
        ) : (
          workingConversations.map((conv) => {
            const convAvatar = resolveConversationAvatar(conv, gateways);
            return (
              <div key={conv.id} className="agent-card activity-card">
                <div className="row" style={{ gap: 8, minWidth: 0 }}>
                  <Avatar
                    src={convAvatar.src}
                    name={convAvatar.name}
                    seed={convAvatar.seed}
                    size="sm"
                    variant={convAvatar.isGroup ? "group" : "circle"}
                    memberAvatars={convAvatar.memberAvatars}
                    presence="working"
                  />
                  <div className="stack" style={{ gap: 2, minWidth: 0, flex: 1 }}>
                    <strong>{conv.title}</strong>
                    <WorkingIndicator
                      compact
                      working={conv.working}
                      blocked={conv.blocked}
                      label={conv.live_status_label}
                    />
                  </div>
                </div>
                <div className="row-wrap" style={{ gap: 6 }}>
                  <button
                    type="button"
                    className="btn"
                    onClick={() =>
                      void onDispatch({
                        command: "open_conversation",
                        conversation_id: conv.id,
                      })
                    }
                  >
                    Open
                  </button>
                  {onPopOutChat && (
                    <button
                      type="button"
                      className="btn"
                      onClick={() => onPopOutChat(conv.id, conv.title)}
                    >
                      <IconPopOut size={12} />
                      <span>Pop out</span>
                    </button>
                  )}
                  <button
                    type="button"
                    className="btn btn-danger"
                    onClick={() =>
                      void onDispatch({
                        command: "stop_conversation",
                        conversation_id: conv.id,
                      })
                    }
                  >
                    <IconStop size={11} />
                    <span>Stop</span>
                  </button>
                </div>
              </div>
            );
          })
        )}
      </div>

      {focusedSub && (
        <div
          className="activity-focus-sheet"
          role="dialog"
          aria-label={`Focused subagent ${focusedSub.role || focusedSub.id}`}
          data-glass-island="activity-focus"
          data-glass-layer="3"
          data-glass-variant="overlay"
        >
          <div className="row-between">
            <div className="row" style={{ gap: 8, minWidth: 0 }}>
              <Avatar
                src={resolveProfileAvatar(
                  gateways,
                  focusedSub.gateway_id ?? defaultGwId,
                  focusedSub.profile,
                )}
                name={focusedSub.role || focusedSub.name || focusedSub.id}
                seed={`${focusedSub.gateway_id ?? defaultGwId}:${focusedSub.profile ?? focusedSub.id}`}
                size="sm"
              />
              <div className="stack" style={{ gap: 2 }}>
                <strong>{focusedSub.role || focusedSub.name || focusedSub.id}</strong>
                <span className="meta-text">
                  {focusedSub.model ?? "default"}
                  {focusedSub.session_id ? ` · ${focusedSub.session_id}` : ""}
                </span>
              </div>
            </div>
            <button
              type="button"
              className="icon-btn"
              aria-label="Close focused subagent"
              onClick={() => setFocusedSubId(null)}
            >
              <IconClose size={14} />
            </button>
          </div>

          <pre className="pre-code-block" style={{ maxHeight: 190, overflowY: "auto" }}>
            <code>
              {subagentTail && subagentTail.subagentId === focusedSub.id
                ? formatTailPreview(subagentTail.tail)
                : focusedSub.tail_preview || "Waiting for tail output..."}
            </code>
          </pre>

          <form className="row" style={{ gap: 6 }} onSubmit={(e) => void submitSteer(e, focusedSub)}>
            <input
              aria-label="Steer focused subagent"
              className="input"
              placeholder="Send message to subagent..."
              value={steerInputs[focusedSub.id] ?? ""}
              onChange={(e) =>
                setSteerInputs((prev) => ({ ...prev, [focusedSub.id]: e.target.value }))
              }
            />
            <button
              type="submit"
              className="btn btn-accent"
              disabled={!(steerInputs[focusedSub.id] ?? "").trim()}
            >
              Steer
            </button>
          </form>
        </div>
      )}
    </div>
  );
}
