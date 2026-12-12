import { useCallback, useEffect, useRef, useState } from "react";
import { CallHud } from "./components/CallHud";
import { CallSheet } from "./components/CallSheet";
import { CallWindow } from "./components/CallWindow";
import { ChatTimeline } from "./components/ChatTimeline";
import { CommandPalette } from "./components/CommandPalette";
import { ConversationSidebar } from "./components/ConversationSidebar";
import { FloatingChatWindow } from "./components/FloatingChatWindow";
import { GatewayManagerModal } from "./components/GatewayManagerModal";
import { GatewayRail } from "./components/GatewayRail";
import { InspectorPane } from "./components/InspectorPane";
import { ImageViewerHost } from "./components/ImageViewer";
import { LockScreen } from "./components/LockScreen";
import { NewChatModal } from "./components/NewChatModal";
import { NewGroupModal } from "./components/NewGroupModal";
import { PersonaEditorModal } from "./components/PersonaEditorModal";
import { useGlassIslands } from "./hooks/useGlassIslands";
import { useThemeAndRenderMode } from "./hooks/useThemeAndRenderMode";
import { useWindowDragRegions } from "./hooks/useWindowDragRegions";
import type { CoreBridge } from "./ipc/bridge";
import { useHomiesStore } from "./state/useHomiesStore";
import { useDetachedCallWindow } from "./hooks/useDetachedCallWindow";
import { parseCallConversationId, parseFloatingConversationId } from "./utils/windowRoutes";
import type { CoreCommand, UnifiedConversationSummary } from "./types/core";

interface AppProps {
  bridge?: CoreBridge;
  floatingConversationId?: string | null;
}

export function App({ bridge, floatingConversationId }: AppProps) {
  const store = useHomiesStore(bridge);
  const detachedConvId =
    floatingConversationId !== undefined
      ? floatingConversationId
      : parseFloatingConversationId();
  const isFloatingWindow = detachedConvId !== null;
  const callConversationId = parseCallConversationId();
  const [alwaysOnTop, setAlwaysOnTop] = useState(false);
  useWindowDragRegions();

  const {
    theme,
    setTheme,
    cycleTheme,
    renderMode,
    toggleRenderMode,
    supportsLiquidGlass,
    glassEnvKey,
  } = useThemeAndRenderMode(store.bridge);

  const {
    snapshot, scopeFilter, setScopeFilter, gatewayFilterId, setGatewayFilterId,
    inspectorOpen, setInspectorOpen, inspectorTab, setInspectorTab,
    personaTarget, setPersonaTarget, reasoningExpandedById, toggleReasoningExpanded,
    incomingCall, outgoingCall, activeCall, requestCall, cancelOutgoingCall,
    acceptIncomingCall, declineIncomingCall, endActiveCall, toggleCallMute, toggleCallSpeaker,
    gatewayManagerOpen, setGatewayManagerOpen, newGroupOpen, setNewGroupOpen,
    newChatOpen, setNewChatOpen, paletteOpen, setPaletteOpen,
    searchOpen, setSearchOpen, replyTarget, setReplyTarget,
  } = store;
  const submit = store.dispatch;
  const submitStrict = store.dispatchStrict;
  const dismissErrorRef = useRef(store.dismissError);
  dismissErrorRef.current = store.dismissError;
  const hiddenDispatchRef = useRef({ seq: 0, activeErrSeq: 0 });

  const dispatch = useCallback(
    async (command: CoreCommand) => {
      await submit(command);
    },
    [submit],
  );

  const sidebarDispatch = useCallback(
    async (command: CoreCommand) => {
      if (command.command !== "set_include_hidden_sessions") {
        await submit(command);
        return;
      }
      const st = hiddenDispatchRef.current;
      const seq = ++st.seq;
      st.activeErrSeq = 0;
      try {
        await submitStrict(command);
      } catch (err) {
        if (st.seq === seq) {
          st.activeErrSeq = seq;
        } else if (st.activeErrSeq === 0) {
          dismissErrorRef.current();
        }
        throw err;
      }
    },
    [submit, submitStrict],
  );

  const shellActive = Boolean(snapshot) && !snapshot?.locked;
  const targetConvId = isFloatingWindow
    ? detachedConvId
    : (snapshot?.open_conversation_id ?? null);
  const openConversation =
    snapshot?.conversations.find((c) => c.id === targetConvId) ?? null;
  const showInspector =
    inspectorOpen && (Boolean(openConversation) || inspectorTab === "activity");
  const modalOpen =
    gatewayManagerOpen || newGroupOpen || newChatOpen || Boolean(personaTarget) || Boolean(incomingCall);

  const layoutKey = `${shellActive ? "1" : "0"}:${isFloatingWindow ? "float" : "main"}:${showInspector ? "split" : "std"}:${inspectorTab}:${paletteOpen ? "pal" : ""}:${modalOpen ? "mod" : ""}:${activeCall || outgoingCall ? "call" : ""}`;
  useGlassIslands(store.bridge, theme, renderMode, layoutKey, glassEnvKey);

  const { detached: callDetached, open: openDetachedCall } = useDetachedCallWindow({
    incomingCall,
    openCallWindow: store.openCallWindow,
  });


  useEffect(() => {
    if (!shellActive || detachedConvId === null) return;
    if (snapshot?.open_conversation_id !== detachedConvId) {
      void dispatch({ command: "open_conversation", conversation_id: detachedConvId });
    }
  }, [shellActive, detachedConvId, snapshot?.open_conversation_id, dispatch]);

  useEffect(() => {
    if (!shellActive) return;
    const onKeyDown = (e: KeyboardEvent) => {
      const mod = e.metaKey || e.ctrlKey;
      const key = e.key.toLowerCase();
      if (mod && key === "k") {
        e.preventDefault();
        setPaletteOpen((v) => !v);
      } else if (mod && key === "f") {
        e.preventDefault();
        setSearchOpen(true);
      } else if (mod && key === "i" && !isFloatingWindow) {
        e.preventDefault();
        setInspectorOpen((v) => !v);
      } else if (mod && key === "n" && e.shiftKey && !isFloatingWindow) {
        e.preventDefault();
        setNewGroupOpen(true);
      } else if (mod && key === "n" && !isFloatingWindow) {
        e.preventDefault();
        setNewChatOpen(true);
      } else if (e.key === "Escape") {
        if (paletteOpen) setPaletteOpen(false);
        else if (personaTarget) setPersonaTarget(null);
        else if (gatewayManagerOpen) setGatewayManagerOpen(false);
        else if (newGroupOpen) setNewGroupOpen(false);
        else if (newChatOpen) setNewChatOpen(false);
        else if (searchOpen) setSearchOpen(false);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [
    shellActive, isFloatingWindow, paletteOpen, personaTarget, gatewayManagerOpen,
    newGroupOpen, newChatOpen, searchOpen, setPaletteOpen, setPersonaTarget,
    setSearchOpen, setInspectorOpen, setGatewayManagerOpen, setNewGroupOpen, setNewChatOpen,
  ]);

  if (!snapshot) {
    return (
      <main className="gate-screen" aria-label="Loading Homies">
        {store.bannerError ? (
          <div className="banner-alert" role="alert">
            <span>Engine unavailable: {store.bannerError}</span>
          </div>
        ) : (
          <span className="pane-subtitle">Loading encrypted local index...</span>
        )}
      </main>
    );
  }

  if (snapshot.locked) {
    return <LockScreen onDispatch={dispatch} />;
  }

  const handlePopOut = (conversationId: string, title: string) => {
    void store.openChatWindow(conversationId, title);
  };

  const handleToggleAlwaysOnTop = () => {
    const next = !alwaysOnTop;
    setAlwaysOnTop(next);
    void store.setWindowAlwaysOnTop(next);
  };

  const handleStartCall = (conv: UnifiedConversationSummary) => {
    void openDetachedCall(conv.id, conv.title);
    void requestCall(conv);
  };

  const handleOpenActivity = () => {
    setInspectorTab("activity");
    setInspectorOpen(true);
  };

  const activityCount =
    snapshot.open_subagents.length + snapshot.conversations.filter((c) => c.working).length;

  const personaGateway = personaTarget
    ? snapshot.gateways.find((g) => g.gateway_id === personaTarget.gatewayId) ?? null
    : null;

  if (callConversationId) {
    return <CallWindow conversationId={callConversationId} />;
  }

  if (isFloatingWindow) {
    return (
      <FloatingChatWindow
        snapshot={snapshot}
        targetConvId={detachedConvId}
        openConversation={openConversation}
        replyTarget={replyTarget}
        reasoningExpandedById={reasoningExpandedById}
        searchOpen={searchOpen}
        alwaysOnTop={alwaysOnTop}
        bannerError={store.bannerError}
        activeCall={activeCall}
        outgoingCall={outgoingCall}
        incomingCall={incomingCall}
        onToggleReasoning={toggleReasoningExpanded}
        onSetReplyTarget={setReplyTarget}
        onOpenSearch={() => setSearchOpen(true)}
        onCloseSearch={() => setSearchOpen(false)}
        onStartCall={handleStartCall}
        onDismissError={store.dismissError}
        onToggleAlwaysOnTop={handleToggleAlwaysOnTop}
        onFocusMainWindow={() => void store.focusMainWindow()}
        onToggleMute={toggleCallMute}
        onToggleSpeaker={toggleCallSpeaker}
        onEndCall={() => void endActiveCall()}
        onCancelOutgoing={cancelOutgoingCall}
        onAcceptCall={() => void acceptIncomingCall()}
        onDeclineCall={() => void declineIncomingCall()}
        onDispatch={dispatch}
        onDispatchStrict={submitStrict}
      />
    );
  }

  return (
    <div className="homies-root">
      {snapshot.salvaged_from_corruption && (
        <div className="banner-alert banner-warn" role="status">
          <span>
            The local encrypted index was damaged and has been salvaged. Cached state will refresh
            from connected gateways.
          </span>
        </div>
      )}

      <div className={showInspector ? "homies-shell mode-split" : "homies-shell"}>
        <div className="rail-column">
          <GatewayRail
            gateways={snapshot.gateways}
            scopeFilter={scopeFilter}
            gatewayFilterId={gatewayFilterId}
            health={snapshot.health}
            theme={theme}
            renderMode={renderMode}
            supportsLiquidGlass={supportsLiquidGlass}
            onCycleTheme={cycleTheme}
            onToggleRenderMode={toggleRenderMode}
            onSelectScope={setScopeFilter}
            onSelectGatewayFilter={setGatewayFilterId}
            onOpenGateways={() => setGatewayManagerOpen(true)}
            onOpenNewGroup={() => setNewGroupOpen(true)}
            onDispatch={dispatch}
          />
        </div>

        <ConversationSidebar
          conversations={snapshot.conversations}
          gateways={snapshot.gateways}
          scopeFilter={scopeFilter}
          gatewayFilterId={gatewayFilterId}
          openConversationId={openConversation?.id ?? null}
          theme={theme}
          onClearGatewayFilter={() => setGatewayFilterId(null)}
          onOpenPalette={() => setPaletteOpen(true)}
          onOpenNewChat={() => setNewChatOpen(true)}
          onOpenNewGroup={() => setNewGroupOpen(true)}
          onStartCall={handleStartCall}
          onPopOutChat={handlePopOut}
          onDispatch={sidebarDispatch}
        />

        <ChatTimeline
          conversation={openConversation}
          gateways={snapshot.gateways}
          messages={snapshot.open_messages}
          hasMoreHistory={snapshot.open_has_more}
          streamingThinking={snapshot.open_streaming_thinking}
          streamingText={snapshot.open_streaming_text}
          toolEvents={snapshot.open_tool_events}
          waitingItems={snapshot.waiting_items}
          replyTarget={replyTarget}
          reasoningExpandedById={reasoningExpandedById}
          onToggleReasoning={toggleReasoningExpanded}
          onSetReplyTarget={setReplyTarget}
          searchOpen={searchOpen}
          paletteOpen={paletteOpen}
          modalOpen={modalOpen}
          onOpenSearch={() => setSearchOpen(true)}
          onCloseSearch={() => setSearchOpen(false)}
          inspectorOpen={inspectorOpen}
          onToggleInspector={() => setInspectorOpen((v) => !v)}
          activityCount={activityCount}
          onOpenActivity={handleOpenActivity}
          onStartCall={handleStartCall}
          bannerError={store.bannerError}
          onDismissError={store.dismissError}
          onPopOutChat={handlePopOut}
          onDispatch={dispatch}
          onDispatchStrict={submitStrict}
          onRespondWaiting={submitStrict}
        />

        {showInspector && (
          <InspectorPane
            conversation={openConversation}
            conversations={snapshot.conversations}
            gateways={snapshot.gateways}
            subagents={snapshot.open_subagents}
            subagentTail={store.subagentTail}
            waitingItems={snapshot.waiting_items}
            activeTab={inspectorTab}
            onSelectTab={setInspectorTab}
            bridge={store.bridge}
            onEditPersona={(gatewayId, profile) => setPersonaTarget({ gatewayId, profile })}
            onPopOutChat={handlePopOut}
            onClose={() => setInspectorOpen(false)}
            onDispatch={dispatch}
            onDispatchStrict={submitStrict}
          />
        )}
      </div>

      {!callDetached && (
        <>
          <CallHud
            call={activeCall}
            outgoingCall={outgoingCall}
            onToggleMute={toggleCallMute}
            onToggleSpeaker={toggleCallSpeaker}
            onEnd={() => void endActiveCall()}
            onCancelOutgoing={cancelOutgoingCall}
          />

          <CallSheet
            call={incomingCall}
            onAccept={() => void acceptIncomingCall()}
            onDecline={() => void declineIncomingCall()}
          />
        </>
      )}

      <ImageViewerHost />

      <PersonaEditorModal
        open={Boolean(personaTarget)}
        gateway={personaGateway}
        profileName={personaTarget?.profile ?? "default"}
        onClose={() => setPersonaTarget(null)}
        onDispatch={submitStrict}
      />

      <GatewayManagerModal
        open={gatewayManagerOpen}
        gateways={snapshot.gateways}
        onClose={() => setGatewayManagerOpen(false)}
        onDispatch={dispatch}
      />

      <NewGroupModal
        open={newGroupOpen}
        gateways={snapshot.gateways}
        progress={snapshot.group_creation}
        onClose={() => setNewGroupOpen(false)}
        onDispatch={dispatch}
      />

      <NewChatModal
        open={newChatOpen}
        gateways={snapshot.gateways}
        onClose={() => setNewChatOpen(false)}
        onDispatch={submitStrict}
      />

      <CommandPalette
        open={paletteOpen}
        conversations={snapshot.conversations}
        gateways={snapshot.gateways}
        theme={theme}
        supportsLiquidGlass={supportsLiquidGlass}
        canEditPersona={openConversation?.kind === "direct"}
        onSelectTheme={setTheme}
        onClose={() => setPaletteOpen(false)}
        onOpenConversation={(id) =>
          void dispatch({ command: "open_conversation", conversation_id: id })
        }
        onOpenGateways={() => setGatewayManagerOpen(true)}
        onOpenNewGroup={() => setNewGroupOpen(true)}
        onOpenNewChat={() => setNewChatOpen(true)}
        onOpenActivity={handleOpenActivity}
        onEditPersona={
          openConversation?.kind === "direct"
            ? () =>
                setPersonaTarget({
                  gatewayId: openConversation.gateway_id,
                  profile: openConversation.profile ?? "default",
                })
            : undefined
        }
        onTestCall={
          snapshot.gateways.some((g) => g.connected && g.conduit_plugin_available)
            ? () => {
                const gw = snapshot.gateways.find(
                  (g) => g.connected && g.conduit_plugin_available,
                );
                if (gw) {
                  void dispatch({ command: "test_conduit_call", gateway_id: gw.gateway_id });
                }
              }
            : undefined
        }
      />
    </div>
  );
}
