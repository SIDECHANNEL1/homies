import { useCallback, useMemo, useRef, useState } from "react";
import type { Dispatch, MutableRefObject, SetStateAction } from "react";
import type { CoreBridge } from "../ipc/bridge";
import type {
  AppStateSnapshot,
  CoreCommand,
  DirectContactTarget,
  UnifiedConversationSummary,
  UnifiedMessage,
} from "../types/core";
import {
  resolveContactChatSpec,
  resolveDirectChatInheritance,
  type DirectChatCreationSpec,
} from "../utils/directChatModel";
import {
  applyCarryOverOverlay,
  buildPendingConversationSummary,
  focusComposerTextarea,
  preparePendingRetry,
  tagCompositionSessionKey,
  type CarryOverOverlay,
  type PendingDirectComposition,
} from "../utils/directCompositionHelpers";
import { resolveCanonicalGateway } from "../utils/gateways";
import { createClientId } from "../utils/ids";
import {
  executeManualDirectCreate,
  executePendingCreation,
  executePendingFirstSend,
  interceptPendingCommand,
  type CompositionRuntimeContext,
} from "./directCompositionActions";

export type { PendingDirectComposition } from "../utils/directCompositionHelpers";

interface UseDirectCompositionArgs {
  bridge: CoreBridge;
  snapshot: AppStateSnapshot | null;
  setSnapshot: Dispatch<SetStateAction<AppStateSnapshot | null>>;
  latestSnapshotRef: MutableRefObject<AppStateSnapshot | null>;
  rawDispatch: (command: CoreCommand) => Promise<void>;
  rawDispatchStrict: (command: CoreCommand) => Promise<void>;
  setReplyTarget: (msg: UnifiedMessage | null) => void;
  setBannerError: (err: string | null) => void;
  openManualNewChat: (opts?: { initialGatewayId?: string; notice?: string | null }) => void;
}

export function useDirectComposition({
  bridge,
  snapshot,
  setSnapshot,
  latestSnapshotRef,
  rawDispatch,
  rawDispatchStrict,
  setReplyTarget,
  setBannerError,
  openManualNewChat,
}: UseDirectCompositionArgs) {
  const [pending, setPending] = useState<PendingDirectComposition | null>(null);
  const [createdWindowConvId, setCreatedWindowConvId] = useState<string | null>(null);
  const [carryOverByConvId, setCarryOverByConvId] = useState<Record<string, CarryOverOverlay>>({});
  const [settledKeyByConvId, setSettledKeyByConvId] = useState<Record<string, string>>({});

  const pendingRef = useRef<PendingDirectComposition | null>(null);
  const activeGenerationRef = useRef(0);
  const desiredOpenConvIdRef = useRef<string | null>(null);
  const inFlightRef = useRef<{
    tempId: string;
    gatewayId: string;
    profile: string;
    generation: number;
    promise: Promise<string>;
  } | null>(null);
  const manualInFlightRef = useRef<Map<string, Promise<void>>>(new Map());
  const sendingOnPendingRef = useRef<{
    tempId: string;
    promise: Promise<void>;
  } | null>(null);

  const updatePending = useCallback((next: PendingDirectComposition | null) => {
    pendingRef.current = next;
    setPending(next);
  }, []);

  const clearCarryOver = useCallback((conversationId: string) => {
    setCarryOverByConvId((prev) => {
      if (!prev[conversationId]) return prev;
      const next = { ...prev };
      delete next[conversationId];
      return next;
    });
  }, []);

  const capturePriorOpenIfIdle = useCallback(() => {
    if (!pendingRef.current && manualInFlightRef.current.size === 0) {
      desiredOpenConvIdRef.current = latestSnapshotRef.current?.open_conversation_id ?? null;
    }
  }, [latestSnapshotRef]);

  const restoreDesiredSelection = useCallback(async () => {
    const restoreId = desiredOpenConvIdRef.current;
    const snap = latestSnapshotRef.current;
    if (
      restoreId &&
      snap &&
      snap.open_conversation_id !== restoreId &&
      snap.conversations.some((c) => c.id === restoreId)
    ) {
      await bridge
        .dispatch({ command: "open_conversation", conversation_id: restoreId })
        .catch(() => {});
    }
  }, [bridge, latestSnapshotRef]);

  const runtimeCtx = useMemo<CompositionRuntimeContext>(
    () => ({
      bridge,
      latestSnapshotRef,
      setSnapshot,
      pendingRef,
      activeGenerationRef,
      desiredOpenConvIdRef,
      sendingTempId: () => sendingOnPendingRef.current?.tempId ?? null,
      updatePending,
      restoreDesiredSelection,
      setCreatedWindowConvId,
      setSettledOrigin: (convId, tempId) =>
        setSettledKeyByConvId((prev) => ({ ...prev, [convId]: tempId })),
      setCarryOver: (convId, overlay) =>
        setCarryOverByConvId((prev) => ({ ...prev, [convId]: overlay })),
      clearCarryOver,
      setBannerError,
      setReplyTargetNull: () => setReplyTarget(null),
      rawDispatchStrict,
    }),
    [
      bridge,
      clearCarryOver,
      latestSnapshotRef,
      rawDispatchStrict,
      restoreDesiredSelection,
      setBannerError,
      setReplyTarget,
      setSnapshot,
      updatePending,
    ],
  );

  const runCreation = useCallback(
    (entry: PendingDirectComposition, generation: number): Promise<string> => {
      if (
        inFlightRef.current &&
        inFlightRef.current.tempId === entry.tempId &&
        inFlightRef.current.generation === generation
      ) {
        return inFlightRef.current.promise;
      }
      const promise = executePendingCreation(runtimeCtx, entry, generation).finally(() => {
        if (
          inFlightRef.current?.tempId === entry.tempId &&
          inFlightRef.current?.generation === generation
        ) {
          inFlightRef.current = null;
        }
      });
      inFlightRef.current = {
        tempId: entry.tempId,
        gatewayId: entry.gatewayId,
        profile: entry.profile,
        generation,
        promise,
      };
      return promise;
    },
    [runtimeCtx],
  );

  const retryFailedPending = useCallback(
    (failedEntry: PendingDirectComposition) => {
      const retrying = preparePendingRetry(failedEntry, createClientId);
      setBannerError(null);
      updatePending(retrying);
      focusComposerTextarea();
      void runCreation(retrying, activeGenerationRef.current).catch(() => {});
    },
    [runCreation, setBannerError, updatePending],
  );

  const beginWithSpec = useCallback(
    (spec: DirectChatCreationSpec) => {
      capturePriorOpenIfIdle();
      const generation = ++activeGenerationRef.current;
      inFlightRef.current = null;
      sendingOnPendingRef.current = null;

      const next: PendingDirectComposition = {
        tempId: `pending-direct:${createClientId()}`,
        intentId: createClientId(),
        gatewayId: spec.gatewayId,
        gatewayLabel: spec.gatewayLabel,
        profile: spec.profile,
        displayTitle: spec.displayTitle,
        model: spec.model,
        provider: spec.provider,
        reasoningEffort: spec.reasoningEffort,
        boundModel: spec.model,
        boundReasoningEffort: spec.reasoningEffort,
        draftText: "",
        configDirty: false,
        status: "creating",
      };
      setReplyTarget(null);
      setBannerError(null);
      updatePending(next);
      void runCreation(next, generation).catch(() => {});
    },
    [capturePriorOpenIfIdle, runCreation, setBannerError, setReplyTarget, updatePending],
  );

  const startShortcutNewChat = useCallback(
    (detachedId?: string | null) => {
      if (
        pendingRef.current &&
        inFlightRef.current &&
        inFlightRef.current.tempId === pendingRef.current.tempId
      ) {
        focusComposerTextarea();
        return;
      }
      if (pendingRef.current && pendingRef.current.status === "failed") {
        retryFailedPending(pendingRef.current);
        return;
      }
      // Use one snapshot for the shortcut source. A detached window owns its selection.
      const latest = latestSnapshotRef.current ?? snapshot;
      if (latest?.locked) return;
      const sourceId = detachedId === undefined ? latest?.open_conversation_id : detachedId;
      const activeConversation = latest?.conversations.find((c) => c.id === sourceId);
      if (!activeConversation) {
        openManualNewChat({ notice: null });
        return;
      }
      const gateways = latest?.gateways ?? [];
      if (activeConversation.kind !== "direct") {
        const hostGw =
          gateways.find((gw) => gw.gateway_id === activeConversation.gateway_id) ??
          resolveCanonicalGateway(gateways, activeConversation.gateway_id);
        openManualNewChat({
          initialGatewayId: hostGw?.connected ? hostGw.gateway_id : undefined,
          notice: null,
        });
        return;
      }
      const gateway =
        gateways.find((gw) => gw.gateway_id === activeConversation.gateway_id) ??
        resolveCanonicalGateway(gateways, activeConversation.gateway_id);
      if (!gateway || !gateway.connected) {
        const label = gateway?.display_name || activeConversation.gateway_id;
        openManualNewChat({
          notice: `${label} is offline. Choose a connected gateway to start a new chat.`,
        });
        return;
      }
      beginWithSpec(resolveDirectChatInheritance(activeConversation, gateway));
    },
    [beginWithSpec, openManualNewChat, retryFailedPending, latestSnapshotRef, snapshot],
  );

  const startContactDirectChat = useCallback(
    (target: DirectContactTarget) => {
      const targetProfile = target.profile.trim() || "default";
      if (
        pendingRef.current &&
        inFlightRef.current &&
        inFlightRef.current.tempId === pendingRef.current.tempId &&
        inFlightRef.current.gatewayId === target.gatewayId &&
        inFlightRef.current.profile === targetProfile
      ) {
        focusComposerTextarea();
        return;
      }
      if (
        pendingRef.current &&
        pendingRef.current.status === "failed" &&
        pendingRef.current.gatewayId === target.gatewayId &&
        pendingRef.current.profile === targetProfile
      ) {
        retryFailedPending(pendingRef.current);
        return;
      }
      const gateways = snapshot?.gateways ?? [];
      const gateway =
        gateways.find((gw) => gw.gateway_id === target.gatewayId) ??
        resolveCanonicalGateway(gateways, target.gatewayId);
      if (!gateway || !gateway.connected) {
        const label = gateway?.display_name || target.gatewayId;
        openManualNewChat({
          notice: `${label} is offline. Choose a connected gateway to start a new chat.`,
        });
        return;
      }
      beginWithSpec(resolveContactChatSpec(target, gateway));
    },
    [beginWithSpec, openManualNewChat, retryFailedPending, snapshot?.gateways],
  );

  const executeDirectCreateCommand = useCallback(
    async (
      command: Extract<CoreCommand, { command: "create_direct_chat" }>,
      strict: boolean,
    ): Promise<void> => {
      const intentId = command.intent_id?.trim() || createClientId();
      const existingFlight = manualInFlightRef.current.get(intentId);
      if (existingFlight) return existingFlight;

      capturePriorOpenIfIdle();
      const generation = ++activeGenerationRef.current;
      inFlightRef.current = null;
      sendingOnPendingRef.current = null;
      if (pendingRef.current) updatePending(null);

      const task = executeManualDirectCreate(
        runtimeCtx,
        command,
        intentId,
        generation,
        strict,
      ).finally(() => {
        manualInFlightRef.current.delete(intentId);
      });
      manualInFlightRef.current.set(intentId, task);
      return task;
    },
    [capturePriorOpenIfIdle, runtimeCtx, updatePending],
  );

  const dispatch = useCallback(
    async (command: CoreCommand): Promise<void> => {
      if (command.command === "create_direct_chat") {
        await executeDirectCreateCommand(command, false);
        return;
      }
      const outcome = interceptPendingCommand(
        pendingRef.current,
        command,
        updatePending,
        (conversationId) => {
          activeGenerationRef.current += 1;
          desiredOpenConvIdRef.current = conversationId;
          if (pendingRef.current) {
            inFlightRef.current = null;
            sendingOnPendingRef.current = null;
            updatePending(null);
          }
        },
      );
      if (outcome === "handled") return;
      if (command.command === "set_conversation_draft") {
        clearCarryOver(command.conversation_id);
      }
      await rawDispatch(command);
    },
    [clearCarryOver, executeDirectCreateCommand, rawDispatch, updatePending],
  );

  const dispatchStrict = useCallback(
    async (command: CoreCommand): Promise<void> => {
      const activePending = pendingRef.current;
      if (
        activePending &&
        command.command === "send_message" &&
        command.conversation_id === activePending.tempId
      ) {
        if (sendingOnPendingRef.current?.tempId === activePending.tempId) {
          return sendingOnPendingRef.current.promise;
        }
        const sendGen = activeGenerationRef.current;
        const sendPromise = executePendingFirstSend(
          runtimeCtx,
          activePending,
          command,
          sendGen,
          runCreation,
        ).finally(() => {
          if (sendingOnPendingRef.current?.tempId === activePending.tempId) {
            sendingOnPendingRef.current = null;
          }
        });
        sendingOnPendingRef.current = {
          tempId: activePending.tempId,
          promise: sendPromise,
        };
        return sendPromise;
      }
      if (command.command === "create_direct_chat") {
        await executeDirectCreateCommand(command, true);
        return;
      }
      if (command.command === "send_message") {
        clearCarryOver(command.conversation_id);
      }
      await rawDispatchStrict(command);
    },
    [clearCarryOver, executeDirectCreateCommand, rawDispatchStrict, runCreation, runtimeCtx],
  );

  const pendingConversation = useMemo(
    () => (pending ? buildPendingConversationSummary(pending) : null),
    [pending],
  );

  const decorateOpenConversation = useCallback(
    (conv: UnifiedConversationSummary | null): UnifiedConversationSummary | null => {
      if (pendingConversation) return pendingConversation;
      if (!conv) return null;
      const decorated = applyCarryOverOverlay(conv, carryOverByConvId[conv.id]) ?? conv;
      const settledOrigin = settledKeyByConvId[conv.id];
      return settledOrigin ? tagCompositionSessionKey(decorated, settledOrigin) : decorated;
    },
    [carryOverByConvId, pendingConversation, settledKeyByConvId],
  );

  return {
    pendingComposition: pending,
    isPendingComposition: Boolean(pendingConversation),
    createdWindowConvId,
    resetCreatedWindowConvId: () => setCreatedWindowConvId(null),
    decorateOpenConversation,
    startShortcutNewChat,
    startContactDirectChat,
    dispatch,
    dispatchStrict,
  };
}
