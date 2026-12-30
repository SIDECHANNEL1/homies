import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { CallHud } from "./components/CallHud";
import { CallSheet } from "./components/CallSheet";
import { CallWindow } from "./components/CallWindow";
import { ChatTimeline } from "./components/ChatTimeline";
import { CommandPalette } from "./components/CommandPalette";
import { ConversationSidebar } from "./components/ConversationSidebar";
import { FloatingChatWindow } from "./components/FloatingChatWindow";
import { GatewayRail } from "./components/GatewayRail";
import { ImageViewerHost } from "./components/ImageViewer";
import { InspectorPane } from "./components/InspectorPane";
import { LockScreen } from "./components/LockScreen";
import { NewChatModal } from "./components/NewChatModal";
import { NewGroupModal } from "./components/NewGroupModal";
import { PersonaEditorModal } from "./components/PersonaEditorModal";
import { SettingsView } from "./components/SettingsView";
import { useDetachedCallWindow } from "./hooks/useDetachedCallWindow";
import { useGlassIslands } from "./hooks/useGlassIslands";
import { useThemeAndRenderMode } from "./hooks/useThemeAndRenderMode";
import { useWindowDragRegions } from "./hooks/useWindowDragRegions";
import type { CoreBridge } from "./ipc/bridge";
import { useHomiesStore } from "./state/useHomiesStore";
import type { CoreCommand, UnifiedConversationSummary } from "./types/core";
import { parseCallConversationId, parseFloatingConversationId } from "./utils/windowRoutes";
interface AppProps {
  bridge?: CoreBridge;
  floatingConversationId?: string | null;
}
export function App({ bridge, floatingConversationId }: AppProps) {
  const store = useHomiesStore(bridge);
  const initialDetachedConvId =
    floatingConversationId !== undefined
      ? floatingConversationId
      : parseFloatingConversationId();
  const isFloatingWindow = initialDetachedConvId !== null;
  const callConversationId = parseCallConversationId();
  const [alwaysOnTop, setAlwaysOnTop] = useState(false);
  const prevInitialDetachedRef = useRef(initialDetachedConvId);
  useWindowDragRegions();
  const {
    theme,
    setTheme,
    cycleTheme,
    renderMode,
    toggleRenderMode,
    motionPreference,
    setMotionPreference,
    transparencyPreference,
    setTransparencyPreference,
    osReduceTransparency,
    supportsLiquidGlass,
    glassEnvKey,
  } = useThemeAndRenderMode(store.bridge);
  const {
    snapshot, scopeFilter, setScopeFilter, dirtyBoxTab, setDirtyBoxTab,
    gatewayFilterId, setGatewayFilterId,
    inspectorOpen, setInspectorOpen, inspectorTab, setInspectorTab,
    personaTarget, setPersonaTarget, reasoningExpandedById, toggleReasoningExpanded,
    incomingCall, outgoingCall, activeCall, requestCall, cancelOutgoingCall,
    acceptIncomingCall, declineIncomingCall, endActiveCall, toggleCallMute, toggleCallSpeaker,
    settingsOpen, setSettingsOpen, settingsSection, setSettingsSection, openSettings,
    lastGatewayTest, clearGatewayTest, lastGatewaySave, clearGatewaySave,
    newGroupOpen, setNewGroupOpen,
    newChatOpen, setNewChatOpen, newChatInitialGatewayId, newChatNotice,
    paletteOpen, setPaletteOpen, searchOpen, setSearchOpen, replyTarget, setReplyTarget,
    isPendingComposition, createdWindowConvId, resetCreatedWindowConvId,
    decorateOpenConversation, startShortcutNewChat, startContactDirectChat,
  } = store;
  const submit = store.dispatch;
  const submitStrict = store.dispatchStrict;
  const submitLocal = store.dispatchLocal;
  const dispatch = useCallback(
    async (command: CoreCommand) => {
      await submit(command);
    },
    [submit],
  );
  useEffect(() => {
    if (prevInitialDetachedRef.current !== initialDetachedConvId) {
      prevInitialDetachedRef.current = initialDetachedConvId;
      resetCreatedWindowConvId();
    }
  }, [initialDetachedConvId, resetCreatedWindowConvId]);
  const shellActive = Boolean(snapshot) && !snapshot?.locked;
  const activeDetachedConvId = isFloatingWindow
    ? (createdWindowConvId ?? initialDetachedConvId)
    : null;
  const targetConvId = isFloatingWindow
    ? activeDetachedConvId
    : (snapshot?.open_conversation_id ?? null);
  const rawOpenConversation =
    snapshot?.conversations.find((c) => c.id === targetConvId) ?? null;
  const openConversation = decorateOpenConversation(rawOpenConversation);
  const showInspector =
    inspectorOpen && (Boolean(openConversation) || inspectorTab === "activity");
  const modalOpen =
    settingsOpen || newGroupOpen || newChatOpen || Boolean(personaTarget) || Boolean(incomingCall);
  const layoutKey = `${shellActive ? "1" : "0"}:${isFloatingWindow ? "float" : "main"}:${showInspector ? "split" : "std"}:${inspectorTab}:${paletteOpen ? "pal" : ""}:${modalOpen ? "mod" : ""}:${activeCall || outgoingCall ? "call" : ""}`;
  useGlassIslands(store.bridge, theme, renderMode, layoutKey, glassEnvKey);
  const { detached: callDetached, open: openDetachedCall } = useDetachedCallWindow({
    incomingCall,
    openCallWindow: store.openCallWindow,
  });
  useEffect(() => {
    if (!shellActive || activeDetachedConvId === null || isPendingComposition) return;
    if (snapshot?.open_conversation_id !== activeDetachedConvId) {
      void dispatch({ command: "open_conversation", conversation_id: activeDetachedConvId });
    }
  }, [shellActive, activeDetachedConvId, isPendingComposition, snapshot?.open_conversation_id, dispatch]);
  useLayoutEffect(() => {
    if (!shellActive) return;
    const onKeyDown = (e: KeyboardEvent) => {
      const mod = e.metaKey || e.ctrlKey;
      const key = e.key.toLowerCase();
      if (e.defaultPrevented || settingsOpen) return;
      if (mod && !e.altKey && key === "," && !isFloatingWindow && !modalOpen) {
        e.preventDefault();
        setPaletteOpen(false);
        openSettings();
      } else if (mod && !e.altKey && key === "k") {
        e.preventDefault();
        setPaletteOpen((v) => !v);
      } else if (mod && !e.altKey && key === "f") {
        e.preventDefault();
        setSearchOpen(true);
      } else if (mod && !e.altKey && key === "i" && !isFloatingWindow) {
        e.preventDefault();
        setInspectorOpen((v) => !v);
      } else if (mod && !e.altKey && key === "n" && e.shiftKey && !isFloatingWindow) {
        e.preventDefault();
        if (!e.repeat) setNewGroupOpen(true);
      } else if (mod && !e.altKey && !e.shiftKey && key === "n") {
        e.preventDefault();
        if (e.repeat || modalOpen || paletteOpen) return;
        startShortcutNewChat(isFloatingWindow ? activeDetachedConvId : undefined);
      } else if (e.key === "Escape") {
        if (paletteOpen) setPaletteOpen(false);
        else if (personaTarget) setPersonaTarget(null);

        else if (newGroupOpen) setNewGroupOpen(false);
        else if (newChatOpen) setNewChatOpen(false);
        else if (searchOpen) setSearchOpen(false);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [
    shellActive, isFloatingWindow, modalOpen, activeDetachedConvId, startShortcutNewChat,
    paletteOpen, personaTarget, settingsOpen, newGroupOpen, newChatOpen, searchOpen,
    setPaletteOpen, setPersonaTarget, setSearchOpen, setInspectorOpen,
    setSettingsOpen, openSettings, setNewGroupOpen, setNewChatOpen,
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
  if (isFloatingWindow && activeDetachedConvId !== null) {
    return (
      <FloatingChatWindow
        snapshot={snapshot}
        targetConvId={activeDetachedConvId}
        openConversation={openConversation}
        isPendingComposition={isPendingComposition}
        newChatOpen={newChatOpen}
        newChatInitialGatewayId={newChatInitialGatewayId}
        newChatNotice={newChatNotice}
        replyTarget={replyTarget}
        reasoningExpandedById={reasoningExpandedById}
        searchOpen={searchOpen}
        alwaysOnTop={alwaysOnTop}
        bannerError={store.bannerError}
        activeCall={activeCall}
        outgoingCall={outgoingCall}
        incomingCall={incomingCall}
        onCloseNewChat={() => setNewChatOpen(false)}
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
  const activeContactTarget =
    openConversation?.kind === "direct"
      ? {
          gatewayId: openConversation.gateway_id,
          profile: openConversation.profile ?? "default",
        }
      : null;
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
            onOpenGateways={() => openSettings("gateways")}
            onOpenSettings={() => openSettings()}
            settingsOpen={settingsOpen}
            onOpenNewGroup={() => setNewGroupOpen(true)}
            onDispatch={dispatch}
          />
        </div>
        <ConversationSidebar
          conversations={snapshot.conversations}
          gateways={snapshot.gateways}
          scopeFilter={scopeFilter}
          dirtyBoxTab={dirtyBoxTab}
          onSelectDirtyBoxTab={setDirtyBoxTab}
          gatewayFilterId={gatewayFilterId}
          openConversationId={openConversation?.id ?? null}
          theme={theme}
          activeContactTarget={activeContactTarget}
          onClearGatewayFilter={() => setGatewayFilterId(null)}
          onOpenPalette={() => setPaletteOpen(true)}
          onOpenNewChat={() => setNewChatOpen(true)}
          onOpenNewGroup={() => setNewGroupOpen(true)}
          onOpenGateways={() => openSettings("gateways")}
          onStartContactChat={startContactDirectChat}
          onStartCall={handleStartCall}
          onPopOutChat={handlePopOut}
          onDispatch={dispatch}
        />
        <ChatTimeline
          conversation={openConversation}
          gateways={snapshot.gateways}
          messages={isPendingComposition ? [] : snapshot.open_messages}
          hasMoreHistory={isPendingComposition ? false : snapshot.open_has_more}
          streamingThinking={isPendingComposition ? "" : snapshot.open_streaming_thinking}
          streamingText={isPendingComposition ? "" : snapshot.open_streaming_text}
          toolEvents={isPendingComposition ? [] : snapshot.open_tool_events}
          waitingItems={isPendingComposition ? [] : snapshot.waiting_items}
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
      <SettingsView
        open={settingsOpen}
        section={settingsSection}
        onSelectSection={setSettingsSection}
        gateways={snapshot.gateways}
        theme={theme}
        renderMode={renderMode}
        supportsLiquidGlass={supportsLiquidGlass}
        motionPreference={motionPreference}
        transparencyPreference={transparencyPreference}
        osReduceTransparency={osReduceTransparency}
        lastGatewayTest={lastGatewayTest}
        lastGatewaySave={lastGatewaySave}
        onClearGatewayTest={clearGatewayTest}
        onClearGatewaySave={clearGatewaySave}
        onSelectTheme={setTheme}
        onToggleRenderMode={toggleRenderMode}
        onChangeMotionPreference={setMotionPreference}
        onChangeTransparencyPreference={setTransparencyPreference}
        onClose={() => setSettingsOpen(false)}
        onDispatchLocal={submitLocal}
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
        initialGatewayId={newChatInitialGatewayId}
        notice={newChatNotice}
        onClose={() => setNewChatOpen(false)}
        onDispatch={submitStrict}
      />
      <CommandPalette
        open={paletteOpen}
        conversations={snapshot.conversations}
        gateways={snapshot.gateways}
        theme={theme}
        supportsLiquidGlass={supportsLiquidGlass}
        canEditPersona={openConversation?.kind === "direct" && !isPendingComposition}
        onSelectTheme={setTheme}
        onClose={() => setPaletteOpen(false)}
        onOpenConversation={(id) =>
          void dispatch({ command: "open_conversation", conversation_id: id })
        }
        onOpenGateways={() => openSettings("gateways")}
        onOpenSettings={() => openSettings()}
        onOpenAppearance={() => openSettings("appearance")}
        onOpenNewGroup={() => setNewGroupOpen(true)}
        onOpenNewChat={() => setNewChatOpen(true)}
        onOpenActivity={handleOpenActivity}
        onEditPersona={
          openConversation?.kind === "direct" && !isPendingComposition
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
