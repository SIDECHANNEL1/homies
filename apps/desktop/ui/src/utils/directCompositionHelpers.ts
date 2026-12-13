import type { CoreBridge } from "../ipc/bridge";
import type {
  AppStateSnapshot,
  GatewayView,
  UnifiedConversationSummary,
} from "../types/core";
import { resolveCanonicalGateway } from "./gateways";

export interface PendingDirectComposition {
  tempId: string;
  intentId: string;
  gatewayId: string;
  gatewayLabel: string;
  profile: string;
  displayTitle: string;
  model: string | null;
  provider: string | null;
  reasoningEffort: string | null;
  boundModel: string | null;
  boundReasoningEffort: string | null;
  draftText: string;
  configDirty: boolean;
  status: "creating" | "failed";
}

export interface CarryOverOverlay {
  draftText?: string;
  model?: string | null;
  provider?: string | null;
  reasoningEffort?: string | null;
}

export class AbandonedCompositionError extends Error {
  constructor() {
    super("Pending direct composition was abandoned.");
    this.name = "AbandonedCompositionError";
  }
}

export function isAbandonedCompositionError(err: unknown): boolean {
  return err instanceof AbandonedCompositionError;
}

const compositionKeyBySummary = new WeakMap<UnifiedConversationSummary, string>();

export function tagCompositionSessionKey(
  summary: UnifiedConversationSummary,
  sessionKey: string,
): UnifiedConversationSummary {
  compositionKeyBySummary.set(summary, sessionKey);
  return summary;
}

export function getCompositionSessionKey(
  summary: UnifiedConversationSummary | null | undefined,
): string | null {
  if (!summary) return null;
  return compositionKeyBySummary.get(summary) ?? summary.id;
}

export function focusComposerTextarea(): void {
  if (typeof document === "undefined") return;
  const el = document.querySelector<HTMLTextAreaElement>(
    'textarea.composer-textarea:not(:disabled), textarea[aria-label="Message composer"]:not(:disabled)',
  );
  el?.focus();
}

export function preparePendingRetry(
  entry: PendingDirectComposition,
  mintId: () => string,
): PendingDirectComposition {
  const paramsChanged =
    entry.model !== entry.boundModel ||
    entry.reasoningEffort !== entry.boundReasoningEffort;
  if (!paramsChanged) {
    return { ...entry, status: "creating" };
  }
  return {
    ...entry,
    intentId: mintId(),
    boundModel: entry.model,
    boundReasoningEffort: entry.reasoningEffort,
    configDirty: false,
    status: "creating",
  };
}

function matchesRequestedGateway(
  gateways: GatewayView[],
  requestedGatewayId: string,
  actualGatewayId: string,
): boolean {
  if (actualGatewayId === requestedGatewayId) return true;
  const reqCanon = resolveCanonicalGateway(gateways, requestedGatewayId);
  const actCanon = resolveCanonicalGateway(gateways, actualGatewayId);
  if (!reqCanon || !actCanon) return false;
  if (reqCanon.gateway_id === actCanon.gateway_id) return true;
  return Boolean(reqCanon.instance_id && reqCanon.instance_id === actCanon.instance_id);
}

export async function confirmCreatedDirectConversation(
  bridge: CoreBridge,
  intentId: string,
  requestedGatewayId: string,
  getLatestSnapshot: () => AppStateSnapshot | null,
  onRefreshedSnapshot: (snap: AppStateSnapshot) => void,
): Promise<string> {
  const cleanIntentId = intentId.trim();
  if (!cleanIntentId || !bridge.resolveSessionCreate) {
    throw new Error("Direct session creation was not confirmed.");
  }
  const rawResolved = await bridge.resolveSessionCreate(cleanIntentId);
  const resolvedId = rawResolved?.trim() ?? "";
  if (!resolvedId || resolvedId.startsWith("pending:") || resolvedId.startsWith("room:")) {
    throw new Error("Direct session creation was not confirmed.");
  }

  let snap = getLatestSnapshot();
  let created = snap?.conversations.find((c) => c.id === resolvedId) ?? null;
  if (!created) {
    snap = await bridge.getSnapshot();
    onRefreshedSnapshot(snap);
    created = snap.conversations.find((c) => c.id === resolvedId) ?? null;
  }
  if (!created || created.kind !== "direct") {
    throw new Error("Direct session confirmation did not match a direct conversation.");
  }
  if (!matchesRequestedGateway(snap?.gateways ?? [], requestedGatewayId, created.gateway_id)) {
    throw new Error("Confirmed direct session belongs to an unexpected gateway.");
  }
  return created.id;
}

export function buildPendingConversationSummary(
  pending: PendingDirectComposition,
): UnifiedConversationSummary {
  return tagCompositionSessionKey(
    {
      id: pending.tempId,
      kind: "direct",
      title: pending.displayTitle,
      gateway_id: pending.gatewayId,
      gateway_labels: [pending.gatewayLabel],
      participating_gateway_ids: [pending.gatewayId],
      profile: pending.profile,
      model: pending.model,
      provider: pending.provider,
      reasoning_effort: pending.reasoningEffort,
      session_id: null,
      is_own_fleet: true,
      member_count: 1,
      members: [],
      working: false,
      blocked: false,
      last_message_preview: null,
      last_message_date: null,
      unread_count: 0,
      waiting_count: 0,
      is_pinned: false,
      is_archived: false,
      draft_text: pending.draftText || null,
      latest_seq: 0,
    },
    pending.tempId,
  );
}

export function applyCarryOverOverlay(
  conv: UnifiedConversationSummary | null,
  carry?: CarryOverOverlay,
): UnifiedConversationSummary | null {
  if (!conv || !carry) return conv;
  return {
    ...conv,
    draft_text: carry.draftText ?? conv.draft_text ?? null,
    model: carry.model !== undefined ? carry.model : conv.model,
    provider: carry.provider !== undefined ? carry.provider : conv.provider,
    reasoning_effort:
      carry.reasoningEffort !== undefined ? carry.reasoningEffort : conv.reasoning_effort,
  };
}
