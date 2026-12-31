import type { Dispatch, MutableRefObject, SetStateAction } from "react";
import type { CoreBridge } from "../ipc/bridge";
import type { AppStateSnapshot, CoreCommand } from "../types/core";
import {
  AbandonedCompositionError,
  confirmCreatedDirectConversation,
  isAbandonedCompositionError,
  preparePendingRetry,
  type CarryOverOverlay,
  type PendingDirectComposition,
} from "../utils/directCompositionHelpers";
import { createClientId } from "../utils/ids";

export interface CompositionRuntimeContext {
  bridge: CoreBridge;
  latestSnapshotRef: MutableRefObject<AppStateSnapshot | null>;
  setSnapshot: Dispatch<SetStateAction<AppStateSnapshot | null>>;
  pendingRef: MutableRefObject<PendingDirectComposition | null>;
  activeGenerationRef: MutableRefObject<number>;
  desiredOpenConvIdRef: MutableRefObject<string | null>;
  sendingTempId: () => string | null;
  updatePending: (next: PendingDirectComposition | null) => void;
  restoreDesiredSelection: () => Promise<void>;
  setCreatedWindowConvId: (id: string | null) => void;
  setSettledOrigin: (conversationId: string, tempId: string) => void;
  setCarryOver: (conversationId: string, overlay: CarryOverOverlay) => void;
  clearCarryOver: (conversationId: string) => void;
  setBannerError: (err: string | null) => void;
  setReplyTargetNull: () => void;
  rawDispatchStrict: (command: CoreCommand) => Promise<void>;
}

export function buildCarryOverFromPending(
  live: PendingDirectComposition,
): CarryOverOverlay | null {
  if (!live.draftText && !live.configDirty) return null;
  return {
    draftText: live.draftText || undefined,
    model: live.configDirty ? live.model : undefined,
    provider: live.configDirty ? live.provider : undefined,
    reasoningEffort: live.configDirty ? live.reasoningEffort : undefined,
  };
}

export async function executePendingCreation(
  ctx: CompositionRuntimeContext,
  entry: PendingDirectComposition,
  generation: number,
): Promise<string> {
  const isStillActive = () =>
    ctx.activeGenerationRef.current === generation &&
    ctx.pendingRef.current?.tempId === entry.tempId;

  const abortIfAbandoned = async (): Promise<void> => {
    if (!isStillActive()) {
      if (!ctx.pendingRef.current) await ctx.restoreDesiredSelection();
      throw new AbandonedCompositionError();
    }
  };

  let dispatchedCreate = false;
  try {
    dispatchedCreate = true;
    await ctx.bridge.dispatch({
      command: "create_direct_chat",
      gateway_id: entry.gatewayId,
      profile: entry.profile || undefined,
      model: entry.boundModel || undefined,
      reasoning_effort: entry.boundReasoningEffort || undefined,
      intent_id: entry.intentId,
    });
    await abortIfAbandoned();

    const createdId = await confirmCreatedDirectConversation(
      ctx.bridge,
      entry.intentId,
      entry.gatewayId,
      () => ctx.latestSnapshotRef.current,
      (refreshed) => {
        if (isStillActive()) {
          ctx.latestSnapshotRef.current = refreshed;
          ctx.setSnapshot(refreshed);
        }
      },
    );
    await abortIfAbandoned();

    if (ctx.latestSnapshotRef.current?.open_conversation_id !== createdId) {
      await ctx.bridge.dispatch({ command: "open_conversation", conversation_id: createdId });
      await abortIfAbandoned();
    }

    const live = ctx.pendingRef.current!;
    const created = ctx.latestSnapshotRef.current?.conversations.find((c) => c.id === createdId);
    const needsProvider = live.model && live.provider && created?.provider !== live.provider;
    if (live.configDirty || needsProvider) {
      await ctx.bridge.dispatch({
        command: "set_session_config",
        conversation_id: createdId,
        model: live.model || undefined,
        provider: live.provider || undefined,
        reasoning_effort: live.reasoningEffort ?? undefined,
      });
      await abortIfAbandoned();
    }

    const latestLive = ctx.pendingRef.current!;
    ctx.desiredOpenConvIdRef.current = createdId;
    ctx.setSettledOrigin(createdId, entry.tempId);
    ctx.setCreatedWindowConvId(createdId);
    ctx.setBannerError(null);

    if (ctx.sendingTempId() !== entry.tempId) {
      const overlay = buildCarryOverFromPending(latestLive);
      if (overlay) {
        ctx.setCarryOver(createdId, overlay);
      }
      ctx.updatePending(null);
      if (latestLive.draftText) {
        void ctx.bridge
          .dispatch({
            command: "set_conversation_draft",
            conversation_id: createdId,
            text: latestLive.draftText,
          })
          .catch(() => {});
      }
    }

    return createdId;
  } catch (err) {
    if (isAbandonedCompositionError(err) || !isStillActive()) {
      if (!ctx.pendingRef.current) await ctx.restoreDesiredSelection();
      throw isAbandonedCompositionError(err) ? err : new AbandonedCompositionError();
    }
    if (dispatchedCreate) {
      await ctx.restoreDesiredSelection();
    }
    const message = err instanceof Error ? err.message : String(err);
    // A queued first send reports the rejection inline in the composer.
    if (ctx.sendingTempId() !== entry.tempId) ctx.setBannerError(message);
    if (ctx.pendingRef.current?.tempId === entry.tempId) {
      ctx.updatePending({ ...ctx.pendingRef.current, status: "failed" });
    }
    throw err instanceof Error ? err : new Error(message);
  }
}

export async function executeManualDirectCreate(
  ctx: CompositionRuntimeContext,
  command: Extract<CoreCommand, { command: "create_direct_chat" }>,
  intentId: string,
  generation: number,
  strict: boolean,
): Promise<void> {
  try {
    await ctx.bridge.dispatch({ ...command, intent_id: intentId });
    if (ctx.activeGenerationRef.current !== generation) {
      if (!ctx.pendingRef.current) await ctx.restoreDesiredSelection();
      return;
    }
    const createdId = await confirmCreatedDirectConversation(
      ctx.bridge,
      intentId,
      command.gateway_id,
      () => ctx.latestSnapshotRef.current,
      (refreshed) => {
        if (ctx.activeGenerationRef.current === generation) {
          ctx.latestSnapshotRef.current = refreshed;
          ctx.setSnapshot(refreshed);
        }
      },
    );
    if (ctx.activeGenerationRef.current !== generation) {
      if (!ctx.pendingRef.current) await ctx.restoreDesiredSelection();
      return;
    }
    if (ctx.latestSnapshotRef.current?.open_conversation_id !== createdId) {
      await ctx.bridge.dispatch({ command: "open_conversation", conversation_id: createdId });
      if (ctx.activeGenerationRef.current !== generation) {
        if (!ctx.pendingRef.current) await ctx.restoreDesiredSelection();
        return;
      }
    }
    ctx.desiredOpenConvIdRef.current = createdId;
    ctx.setCreatedWindowConvId(createdId);
    ctx.setReplyTargetNull();
    ctx.setBannerError(null);
    ctx.updatePending(null);
  } catch (err) {
    if (ctx.activeGenerationRef.current !== generation) {
      if (!ctx.pendingRef.current) await ctx.restoreDesiredSelection();
      return;
    }
    await ctx.restoreDesiredSelection();
    const message = err instanceof Error ? err.message : String(err);
    ctx.setBannerError(message);
    if (strict) {
      throw err instanceof Error ? err : new Error(message);
    }
  }
}

export async function executePendingFirstSend(
  ctx: CompositionRuntimeContext,
  activePending: PendingDirectComposition,
  command: Extract<CoreCommand, { command: "send_message" }>,
  sendGen: number,
  runCreation: (entry: PendingDirectComposition, generation: number) => Promise<string>,
): Promise<void> {
  try {
    let entryToRun = ctx.pendingRef.current ?? activePending;
    if (entryToRun.status === "failed") {
      entryToRun = preparePendingRetry(entryToRun, createClientId);
      ctx.updatePending(entryToRun);
    }
    const createdId = await runCreation(entryToRun, sendGen);
    if (
      ctx.activeGenerationRef.current !== sendGen ||
      ctx.pendingRef.current?.tempId !== activePending.tempId
    ) {
      return;
    }
    const live = ctx.pendingRef.current;
    const overlay = buildCarryOverFromPending(live);
    if (overlay) {
      ctx.setCarryOver(createdId, overlay);
    }
    ctx.updatePending(null);

    try {
      await ctx.rawDispatchStrict({
        ...command,
        conversation_id: createdId,
        model: command.model ?? (live.configDirty ? live.model || undefined : undefined),
        reasoning_effort:
          command.reasoning_effort ??
          (live.configDirty ? live.reasoningEffort || undefined : undefined),
      });
      ctx.clearCarryOver(createdId);
    } catch (sendErr) {
      const fallbackDraft = live.draftText || command.text;
      if (fallbackDraft) {
        void ctx.bridge
          .dispatch({
            command: "set_conversation_draft",
            conversation_id: createdId,
            text: fallbackDraft,
          })
          .catch(() => {});
      }
      throw sendErr;
    }
  } catch (err) {
    if (isAbandonedCompositionError(err) || ctx.activeGenerationRef.current !== sendGen) {
      return;
    }
    throw err;
  }
}

export function interceptPendingCommand(
  activePending: PendingDirectComposition | null,
  command: CoreCommand,
  onUpdatePending: (next: PendingDirectComposition | null) => void,
  onAbandonToConversation: (conversationId: string) => void,
): "handled" | "forward" {
  if (!activePending) {
    if (command.command === "open_conversation") {
      onAbandonToConversation(command.conversation_id);
    }
    return "forward";
  }
  if (
    command.command === "set_conversation_draft" &&
    command.conversation_id === activePending.tempId
  ) {
    onUpdatePending({ ...activePending, draftText: command.text });
    return "handled";
  }
  if (
    command.command === "set_session_config" &&
    command.conversation_id === activePending.tempId
  ) {
    onUpdatePending({
      ...activePending,
      model: command.model ?? activePending.model,
      provider: command.provider ?? activePending.provider,
      reasoningEffort:
        command.reasoning_effort !== undefined
          ? command.reasoning_effort || null
          : activePending.reasoningEffort,
      configDirty: true,
    });
    return "handled";
  }
  if (
    command.command === "stop_conversation" &&
    command.conversation_id === activePending.tempId
  ) {
    return "handled";
  }
  if (
    command.command === "open_conversation" &&
    command.conversation_id !== activePending.tempId
  ) {
    onAbandonToConversation(command.conversation_id);
  }
  return "forward";
}
