import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { SetStateAction } from "react";
import { useConduitCalls } from "../hooks/useConduitCalls";
import { useDirectComposition } from "../hooks/useDirectComposition";
import { createCoreBridge, type CoreBridge } from "../ipc/bridge";
import type {
  AppStateSnapshot,
  CoreCommand,
  CoreEvent,
  DirtyBoxTab,
  GatewaySaveOutcome,
  GatewayTestResult,
  InspectorTab,
  ScopeFilter,
  SettingsSection,
  UnifiedMessage,
} from "../types/core";

const SIDEBAR_TAB_KEY = "homies-sidebar-tab";

function readSidebarTab(): DirtyBoxTab {
  try {
    return window.localStorage.getItem(SIDEBAR_TAB_KEY) === "homies" ? "homies" : "chats";
  } catch {
    return "chats";
  }
}

export function useHomiesStore(providedBridge?: CoreBridge) {
  const bridge = useMemo(() => providedBridge ?? createCoreBridge(), [providedBridge]);
  const [snapshot, setSnapshot] = useState<AppStateSnapshot | null>(null);
  const latestSnapshotRef = useRef<AppStateSnapshot | null>(null);
  const [scopeFilter, setScopeFilterState] = useState<ScopeFilter>("dirty_box");
  const [dirtyBoxTab, setTab] = useState<DirtyBoxTab>(readSidebarTab);
  const setDirtyBoxTab = useCallback((tab: DirtyBoxTab) => {
    setTab(tab);
    try {
      window.localStorage.setItem(SIDEBAR_TAB_KEY, tab);
    } catch {
      // Keep the current window usable when storage is unavailable.
    }
  }, []);
  const [gatewayFilterId, setGatewayFilterId] = useState<string | null>(null);
  const [inspectorOpen, setInspectorOpen] = useState(true);
  const [inspectorTab, setInspectorTab] = useState<InspectorTab>("overview");
  const [personaTarget, setPersonaTarget] = useState<{
    gatewayId: string;
    profile: string;
  } | null>(null);
  const [reasoningExpandedById, setReasoningExpandedById] = useState<Record<string, boolean>>({});
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [settingsSection, setSettingsSection] = useState<SettingsSection>("gateways");
  const [lastGatewayTest, setLastGatewayTest] = useState<GatewayTestResult | null>(null);
  const [lastGatewaySave, setLastGatewaySave] = useState<GatewaySaveOutcome | null>(null);
  const [newGroupOpen, setNewGroupOpen] = useState(false);
  const [newChatOpen, setNewChatOpenState] = useState(false);
  const [newChatInitialGatewayId, setNewChatInitialGatewayId] = useState<string | undefined>(
    undefined,
  );
  const [newChatNotice, setNewChatNotice] = useState<string | null>(null);
  const [paletteOpen, setPaletteOpen] = useState(false);
  const [searchOpen, setSearchOpen] = useState(false);
  const [replyTarget, setReplyTarget] = useState<UnifiedMessage | null>(null);
  const [bannerError, setBannerError] = useState<string | null>(null);
  const [subagentTail, setSubagentTail] = useState<{
    gatewayId: string;
    subagentId: string;
    tail: unknown;
  } | null>(null);

  const setScopeFilter = useCallback((next: ScopeFilter) => {
    setScopeFilterState(next);
    setGatewayFilterId(null);
  }, []);

  const setNewChatOpen = useCallback((action: SetStateAction<boolean>) => {
    setNewChatOpenState((prev) => {
      const next = typeof action === "function" ? action(prev) : action;
      if (!next) {
        setNewChatInitialGatewayId(undefined);
        setNewChatNotice(null);
      } else if (!prev) {
        setNewChatInitialGatewayId(undefined);
        setNewChatNotice(null);
      }
      return next;
    });
  }, []);

  const openManualNewChat = useCallback(
    (opts?: { initialGatewayId?: string; notice?: string | null }) => {
      setNewChatInitialGatewayId(opts?.initialGatewayId);
      setNewChatNotice(opts?.notice ?? null);
      setNewChatOpenState(true);
    },
    [],
  );

  const rawDispatch = useCallback(
    async (command: CoreCommand): Promise<void> => {
      try {
        await bridge.dispatch(command);
        if (command.command === "open_conversation") {
          setReplyTarget(null);
          setBannerError(null);
        }
      } catch (err) {
        setBannerError(err instanceof Error ? err.message : String(err));
      }
    },
    [bridge],
  );

  const rawDispatchStrict = useCallback(
    async (command: CoreCommand): Promise<void> => {
      try {
        await bridge.dispatch(command);
        setBannerError(null);
      } catch (err) {
        const message = err instanceof Error ? err.message : String(err);
        setBannerError(message);
        throw err instanceof Error ? err : new Error(message);
      }
    },
    [bridge],
  );

  const dispatchLocal = useCallback(
    async (command: CoreCommand): Promise<void> => {
      await bridge.dispatch(command);
    },
    [bridge],
  );

  const openSettings = useCallback((section?: SettingsSection) => {
    if (section) {
      setSettingsSection(section);
    }
    setSettingsOpen(true);
  }, []);

  const composition = useDirectComposition({
    bridge,
    snapshot,
    setSnapshot,
    latestSnapshotRef,
    rawDispatch,
    rawDispatchStrict,
    setReplyTarget,
    setBannerError,
    openManualNewChat,
  });

  const calls = useConduitCalls({ snapshot, dispatch: composition.dispatch });
  const callEventHandlerRef = useRef(calls.handleCallEvent);
  callEventHandlerRef.current = calls.handleCallEvent;

  useEffect(() => {
    let mounted = true;
    const unsub = bridge.subscribe((ev: CoreEvent) => {
      if (!mounted) return;
      switch (ev.event) {
        case "state_updated":
          latestSnapshotRef.current = ev.snapshot;
          setSnapshot(ev.snapshot);
          break;
        case "group_creation_updated":
          setSnapshot((prev) => {
            const next = prev ? { ...prev, group_creation: ev.progress } : prev;
            latestSnapshotRef.current = next;
            return next;
          });
          break;
        case "subagent_tail_received":
          setSubagentTail({
            gatewayId: ev.gateway_id,
            subagentId: ev.subagent_id,
            tail: ev.tail,
          });
          break;
        case "toast_notice":
          if (ev.level === "error") {
            setBannerError(ev.message);
          }
          break;
        case "gateway_tested":
          setLastGatewayTest(ev.result);
          break;
        case "gateway_saved":
          setLastGatewaySave(ev.outcome);
          break;
        case "call_rings_received":
        case "call_state_changed":
          callEventHandlerRef.current(ev);
          break;
      }
    });

    void bridge
      .getSnapshot()
      .then((snap) => {
        if (mounted) {
          latestSnapshotRef.current = snap;
          setSnapshot(snap);
        }
      })
      .catch((err) => {
        if (mounted) setBannerError(err instanceof Error ? err.message : String(err));
      });

    return () => {
      mounted = false;
      unsub();
    };
  }, [bridge]);

  const openChatWindow = useCallback(
    async (conversationId: string, title: string): Promise<void> => {
      if (!bridge.openChatWindow) return;
      try {
        await bridge.openChatWindow(conversationId, title);
      } catch (err) {
        setBannerError(err instanceof Error ? err.message : String(err));
      }
    },
    [bridge],
  );

  const openCallWindow = useCallback(
    async (conversationId: string, title: string): Promise<boolean> => {
      if (!bridge.openCallWindow) return false;
      try {
        await bridge.openCallWindow(conversationId, title);
        return true;
      } catch (err) {
        setBannerError(err instanceof Error ? err.message : String(err));
        return false;
      }
    },
    [bridge],
  );

  const setWindowAlwaysOnTop = useCallback(
    async (alwaysOnTop: boolean): Promise<void> => {
      if (!bridge.setWindowAlwaysOnTop) return;
      try {
        await bridge.setWindowAlwaysOnTop(alwaysOnTop);
      } catch (err) {
        setBannerError(err instanceof Error ? err.message : String(err));
      }
    },
    [bridge],
  );

  const focusMainWindow = useCallback(async (): Promise<void> => {
    if (!bridge.focusMainWindow) return;
    try {
      await bridge.focusMainWindow();
    } catch (err) {
      setBannerError(err instanceof Error ? err.message : String(err));
    }
  }, [bridge]);

  const toggleReasoningExpanded = useCallback((id: string, defaultOpen = false) => {
    setReasoningExpandedById((prev) => {
      const current = prev[id] ?? defaultOpen;
      return { ...prev, [id]: !current };
    });
  }, []);

  return {
    bridge,
    snapshot,
    scopeFilter,
    setScopeFilter,
    dirtyBoxTab,
    setDirtyBoxTab,
    gatewayFilterId,
    setGatewayFilterId,
    inspectorOpen,
    setInspectorOpen,
    inspectorTab,
    setInspectorTab,
    personaTarget,
    setPersonaTarget,
    reasoningExpandedById,
    toggleReasoningExpanded,
    rings: calls.rings,
    incomingCall: calls.incomingCall,
    outgoingCall: calls.outgoingCall,
    activeCall: calls.activeCall,
    callHistory: calls.callHistory,
    requestCall: calls.requestCall,
    cancelOutgoingCall: calls.cancelOutgoingCall,
    acceptIncomingCall: calls.acceptIncomingCall,
    declineIncomingCall: calls.declineIncomingCall,
    endActiveCall: calls.endActiveCall,
    toggleCallMute: calls.toggleCallMute,
    toggleCallSpeaker: calls.toggleCallSpeaker,
    settingsOpen,
    setSettingsOpen,
    settingsSection,
    setSettingsSection,
    openSettings,
    gatewayManagerOpen: settingsOpen,
    setGatewayManagerOpen: setSettingsOpen,
    lastGatewayTest,
    clearGatewayTest: () => setLastGatewayTest(null),
    lastGatewaySave,
    clearGatewaySave: () => setLastGatewaySave(null),
    newGroupOpen,
    setNewGroupOpen,
    newChatOpen,
    setNewChatOpen,
    newChatInitialGatewayId,
    newChatNotice,
    openManualNewChat,
    paletteOpen,
    setPaletteOpen,
    searchOpen,
    setSearchOpen,
    replyTarget,
    setReplyTarget,
    bannerError,
    dismissError: () => setBannerError(null),
    subagentTail,
    openChatWindow,
    openCallWindow,
    setWindowAlwaysOnTop,
    focusMainWindow,
    pendingComposition: composition.pendingComposition,
    isPendingComposition: composition.isPendingComposition,
    createdWindowConvId: composition.createdWindowConvId,
    resetCreatedWindowConvId: composition.resetCreatedWindowConvId,
    decorateOpenConversation: composition.decorateOpenConversation,
    startShortcutNewChat: composition.startShortcutNewChat,
    startContactDirectChat: composition.startContactDirectChat,
    dispatch: composition.dispatch,
    dispatchStrict: composition.dispatchStrict,
    dispatchLocal,
  };
}
