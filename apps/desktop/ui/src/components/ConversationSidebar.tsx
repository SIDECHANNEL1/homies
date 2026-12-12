import { useEffect, useRef, useState } from "react";
import type { CSSProperties } from "react";
import type { ThemeMode } from "../ipc/bridge";
import type {
  CoreCommand,
  GatewayView,
  ScopeFilter,
  UnifiedConversationSummary,
} from "../types/core";
import { isConversationCallCompatible, resolveConversationAvatar } from "../utils/avatars";
import { dedupeGateways } from "../utils/gateways";
import { IconPhone } from "./ActionIcons";
import { Avatar } from "./Avatar";
import { ConversationRowMenu } from "./ConversationRowMenu";
import { IconArchive, IconPin, IconPlus, IconPopOut, IconSearch, IconUsers } from "./Icons";
import { TypingIndicator } from "./TypingIndicator";
import { useChromeHeight } from "../hooks/useChromeHeight";

interface ConversationSidebarProps {
  conversations: UnifiedConversationSummary[];
  gateways: GatewayView[];
  scopeFilter: ScopeFilter;
  gatewayFilterId: string | null;
  openConversationId: string | null;
  theme: ThemeMode;
  onClearGatewayFilter: () => void;
  onOpenPalette: () => void;
  onOpenNewChat: () => void;
  onOpenNewGroup: () => void;
  onStartCall?: (conversation: UnifiedConversationSummary) => void;
  onPopOutChat?: (conversationId: string, title: string) => void;
  onDispatch: (command: CoreCommand) => Promise<void>;
}

function formatChatTime(unixSecs?: number | null): string {
  if (!unixSecs) return "";
  const date = new Date(unixSecs * 1000);
  const hh = String(date.getHours()).padStart(2, "0");
  const mm = String(date.getMinutes()).padStart(2, "0");
  return `${hh}:${mm}`;
}

function matchesGatewayFilter(
  conv: UnifiedConversationSummary,
  gatewayFilterId: string | null,
  gateways: GatewayView[],
): boolean {
  if (!gatewayFilterId) return true;
  if (conv.participating_gateway_ids.includes(gatewayFilterId)) return true;
  if (conv.kind !== "direct") return false;
  const inst = gateways.find((g) => g.gateway_id === gatewayFilterId)?.instance_id?.trim();
  if (!inst) return false;
  return gateways.some(
    (g) =>
      g.instance_id?.trim() === inst &&
      (g.gateway_id === conv.gateway_id || conv.participating_gateway_ids.includes(g.gateway_id)),
  );
}

export function ConversationSidebar({
  conversations,
  gateways,
  scopeFilter,
  gatewayFilterId,
  openConversationId,
  theme,
  onClearGatewayFilter,
  onOpenPalette,
  onOpenNewChat,
  onOpenNewGroup,
  onStartCall,
  onPopOutChat,
  onDispatch,
}: ConversationSidebarProps) {
  const [query, setQuery] = useState("");
  const [showHidden, setShowHidden] = useState(false);
  const [hiddenError, setHiddenError] = useState<string | null>(null);
  const hiddenRef = useRef({ seq: 0, desired: false, settledSeq: 0, ok: false });
  const [menuConvId, setMenuConvId] = useState<string | null>(null);
  const [renamingConvId, setRenamingConvId] = useState<string | null>(null);
  const [renameDraft, setRenameDraft] = useState("");
  const needle = query.trim().toLowerCase();
  const displayGateways = dedupeGateways(gateways);
  const displayGatewayLabel = (conv: UnifiedConversationSummary, fallback: string) =>
    displayGateways.find(
      (gw) =>
        gw.gateway_id === conv.gateway_id ||
        conv.participating_gateway_ids.includes(gw.gateway_id),
    )?.display_name ?? fallback;

  const setHiddenVisibility = (next: boolean) => {
    const st = hiddenRef.current;
    if (next === st.desired) return;
    const seq = ++st.seq;
    st.desired = next;
    setHiddenError(null);
    setShowHidden(next);
    let call: Promise<void>;
    try {
      call = onDispatch({ command: "set_include_hidden_sessions", include_hidden: next });
    } catch (err) {
      call = Promise.reject(err);
    }
    void Promise.resolve(call).then(
      () => {
        if (seq > st.settledSeq) {
          st.settledSeq = seq;
          st.ok = next;
        }
      },
      (err: unknown) => {
        if (st.seq !== seq) return;
        st.settledSeq = seq;
        st.desired = st.ok;
        setShowHidden(st.ok);
        setHiddenError(err instanceof Error ? err.message : String(err));
      },
    );
  };

  useEffect(() => {
    if (!menuConvId) return;
    const close = () => setMenuConvId(null);
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setMenuConvId(null);
    };
    document.addEventListener("mousedown", close);
    window.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", close);
      window.removeEventListener("keydown", onKey);
    };
  }, [menuConvId]);

  const filtered = conversations.filter((c) => {
    if (c.is_archived && !showHidden) return false;
    if (scopeFilter === "direct" && c.kind !== "direct") return false;
    if (scopeFilter === "groups" && c.kind !== "group") return false;
    if (scopeFilter === "needs" && c.waiting_count === 0) return false;
    if (!matchesGatewayFilter(c, gatewayFilterId, gateways)) return false;
    if (!needle) return true;
    const labelText =
      c.kind === "direct"
        ? displayGatewayLabel(c, c.gateway_labels.join(" · "))
        : c.gateway_labels.join(" · ");
    return (
      c.title.toLowerCase().includes(needle) ||
      labelText.toLowerCase().includes(needle) ||
      (c.last_message_preview ?? "").toLowerCase().includes(needle)
    );
  });

  const activeFilterGw = gatewayFilterId
    ? (displayGateways.find((g) => g.gateway_id === gatewayFilterId) ??
      gateways.find((g) => g.gateway_id === gatewayFilterId))
    : null;

  const { chromeRef, chromeHeight } = useChromeHeight<HTMLDivElement>();

  return (
    <aside
      className="pane-sidebar"
      aria-label="Conversations"
      data-glass-island="sidebar"
      data-glass-layer="1"
      data-glass-variant="sidebar"
      style={{ "--pane-chrome-height": `${chromeHeight}px` } as CSSProperties}
    >
      <div className="pane-chrome" ref={chromeRef}>
        <div className="pane-header" data-tauri-drag-region="deep">
          <div className="sidebar-search-bar">
            <div className="chat-search-wrap">
              <IconSearch size={14} className="chat-search-icon" />
              <input
                aria-label="Search conversations"
                className="input chat-search-input"
                placeholder="Search"
                value={query}
                onChange={(e) => setQuery(e.target.value)}
              />
            </div>
            <button
              type="button"
              className="kbd-trigger"
              title="Command Palette (Cmd+K)"
              onClick={onOpenPalette}
            >
              ⌘K
            </button>
            <button
              type="button"
              className="icon-btn"
              title="New 1:1 Chat (Cmd+N)"
              aria-label="New 1:1 Chat"
              onClick={onOpenNewChat}
            >
              <IconPlus size={15} />
            </button>
            <button
              type="button"
              className="icon-btn"
              title="New Multiplayer Group (Cmd+Shift+N)"
              aria-label="New Group"
              onClick={onOpenNewGroup}
            >
              <IconUsers size={15} />
            </button>
            <button
              type="button"
              className={showHidden ? "icon-btn active" : "icon-btn"}
              title={showHidden ? "Hide archived conversations" : "Show hidden & archived"}
              aria-label={showHidden ? "Hide archived conversations" : "Show hidden conversations"}
              aria-pressed={showHidden}
              onClick={() => setHiddenVisibility(!showHidden)}
            >
              <IconArchive size={15} />
            </button>
          </div>
        </div>

        {showHidden && (
          <div className="timeline-subbar">
            <span className="meta-text">Showing hidden & archived</span>
            <button
              type="button"
              className="btn-subtle-action"
              onClick={() => setHiddenVisibility(false)}
            >
              Hide
            </button>
          </div>
        )}

        {hiddenError && (
          <div className="timeline-subbar" role="alert">
            <span className="meta-text">{hiddenError}</span>
          </div>
        )}

        {activeFilterGw && (
          <div className="timeline-subbar">
            <span className="meta-text">Gateway: {activeFilterGw.display_name}</span>
            <button
              type="button"
              className="btn-subtle-action"
              onClick={onClearGatewayFilter}
            >
              Show All
            </button>
          </div>
        )}
      </div>

      <div className="chat-list-scroll" role="list" data-glass-clip="true">
        {filtered.map((conv) => {
          const isActive = conv.id === openConversationId;
          // In the glass theme the selected row is a dark inset, not a glass island.
          const registerAsIsland = isActive && theme !== "glass";
          const time = formatChatTime(conv.last_message_date);
          const convAvatar = resolveConversationAvatar(conv, gateways);
          const callCompatible = isConversationCallCompatible(conv, gateways);
          const metaLabel =
            conv.kind === "group"
              ? `${conv.gateway_labels.join(" · ")} · ${conv.member_count} bots`
              : displayGatewayLabel(conv, conv.gateway_labels.join(" · "));
          const showWorking = conv.working && !conv.draft_text;

          return (
            <div
              key={conv.id}
              className="chat-row-shell"
              role="listitem"
              onContextMenu={(e) => {
                e.preventDefault();
                setMenuConvId((cur) => (cur === conv.id ? null : conv.id));
              }}
            >
              <button
                type="button"
                className={isActive ? "chat-row active" : "chat-row"}
                data-glass-island={registerAsIsland ? "active-chat-row" : undefined}
                data-glass-layer={registerAsIsland ? "2" : undefined}
                data-glass-variant="pill"
                data-glass-interactive={registerAsIsland ? "true" : undefined}
                onClick={() => void onDispatch({ command: "open_conversation", conversation_id: conv.id })}
              >
                <Avatar
                  src={convAvatar.src}
                  name={convAvatar.name}
                  seed={convAvatar.seed}
                  variant={convAvatar.isGroup ? "group" : "circle"}
                  memberAvatars={convAvatar.memberAvatars}
                  presence={conv.working ? "working" : conv.blocked ? "waiting" : "none"}
                />

                <div className="chat-row-body">
                  <div className="chat-row-top">
                    <div className="chat-row-title-wrap">
                      {conv.is_pinned && <IconPin size={11} className="meta-text" />}
                      <span className="chat-row-title">{conv.title || "New chat"}</span>
                      {conv.is_archived && <span className="status-tag">ARCHIVED</span>}
                    </div>
                    <span className="chat-row-time">{time}</span>
                  </div>

                  <div className="chat-row-meta">
                    <span className="chat-row-gw">{metaLabel}</span>
                    {conv.live_status_label && (
                      <span className={conv.blocked ? "status-tag warn" : "status-tag ok"}>
                        {conv.live_status_label}
                      </span>
                    )}
                  </div>

                  <div className="chat-row-bottom">
                    <span className="chat-row-preview">
                      {conv.draft_text ? (
                        <>
                          <span className="chat-row-draft-prefix">Draft: </span>
                          {conv.draft_text}
                        </>
                      ) : showWorking ? (
                        <TypingIndicator
                          active
                          label={conv.live_status_label}
                          variant="row"
                        />
                      ) : (
                        conv.last_message_preview || "No messages yet"
                      )}
                    </span>
                    <div className="row" style={{ gap: 4, flexShrink: 0 }}>
                      {conv.unread_count > 0 && (
                        <span className="unread-pill" title="Unread messages">
                          {conv.unread_count}
                        </span>
                      )}
                      {conv.waiting_count > 0 && (
                        <span className="unread-pill" title="Needs attention">
                          {conv.waiting_count}
                        </span>
                      )}
                    </div>
                  </div>
                </div>
              </button>

              <div className="chat-row-hover-actions">
                {onStartCall && (
                  <button
                    type="button"
                    className="chat-row-popout"
                    disabled={!callCompatible}
                    title={
                      callCompatible
                        ? `Call ${conv.title}`
                        : "Calls require a connected gateway with the Conduit plugin enabled"
                    }
                    aria-label={`Call ${conv.title}`}
                    onClick={(e) => {
                      e.stopPropagation();
                      onStartCall(conv);
                    }}
                  >
                    <IconPhone size={12} />
                  </button>
                )}
                {onPopOutChat && (
                  <button
                    type="button"
                    className="chat-row-popout"
                    title="Pop out into floating window"
                    aria-label={`Pop out ${conv.title}`}
                    onClick={(e) => {
                      e.stopPropagation();
                      onPopOutChat(conv.id, conv.title);
                    }}
                  >
                    <IconPopOut size={13} />
                  </button>
                )}
              </div>

              {menuConvId === conv.id && (
                <ConversationRowMenu
                  conv={conv}
                  callCompatible={callCompatible}
                  onStartCall={onStartCall}
                  onPopOutChat={onPopOutChat}
                  onCloseMenu={() => setMenuConvId(null)}
                  onStartRename={(target) => {
                    setRenamingConvId(target.id);
                    setRenameDraft(target.title || "");
                  }}
                  onDispatch={onDispatch}
                />
              )}

              {renamingConvId === conv.id && conv.room_id && (
                <form
                  className="sidebar-rename-form"
                  onSubmit={(e) => {
                    e.preventDefault();
                    const next = renameDraft.trim();
                    setRenamingConvId(null);
                    if (next && next !== conv.title) {
                      void onDispatch({
                        command: "rename_group",
                        room_id: conv.room_id!,
                        name: next,
                      });
                    }
                  }}
                >
                  <input
                    aria-label={`Rename ${conv.title || "conversation"}`}
                    className="input"
                    value={renameDraft}
                    autoFocus
                    onChange={(e) => setRenameDraft(e.target.value)}
                    onKeyDown={(e) => {
                      if (e.key === "Escape") setRenamingConvId(null);
                    }}
                  />
                  <button type="submit" className="btn-subtle-action">
                    Save
                  </button>
                  <button
                    type="button"
                    className="btn-subtle-action"
                    onClick={() => setRenamingConvId(null)}
                  >
                    Cancel
                  </button>
                </form>
              )}
            </div>
          );
        })}

        {filtered.length === 0 && (
          <div className="stack" style={{ padding: "28px 14px", textAlign: "center" }}>
            <span className="pane-subtitle">No conversations match this filter.</span>
          </div>
        )}
      </div>
    </aside>
  );
}
