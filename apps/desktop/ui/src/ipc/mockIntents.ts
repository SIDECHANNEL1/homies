import type { CoreCommand } from "../types/core";

type MockIntentRecord =
  | {
      intentId: string;
      kind: "session_create";
      status: "completed";
      conversationId: string;
      gatewayId: string;
      profile: string | null;
      title: string;
      model: string | null;
      reasoningEffort: string | null;
    }
  | {
      intentId: string;
      kind: "direct_send" | "group_send";
      status: "completed";
      conversationId: string;
      text: string;
    };

function normOpt(raw?: string | null): string | null {
  const clean = raw?.trim();
  return clean ? clean : null;
}

export class MockIntentJournal {
  private records = new Map<string, MockIntentRecord>();

  /**
   * Validate binding for `create_direct_chat`. Returns `true` when already completed
   * idempotently for the exact same parameters; throws on parameter or kind mismatch.
   */
  checkExistingSessionCreate(
    cmd: Extract<CoreCommand, { command: "create_direct_chat" }>,
  ): boolean {
    const intentId = normOpt(cmd.intent_id);
    if (!intentId) return false;
    const existing = this.records.get(intentId);
    if (!existing) return false;

    const profile = normOpt(cmd.profile);
    const title = normOpt(cmd.title) ?? "";
    const model = normOpt(cmd.model);
    const reasoningEffort = normOpt(cmd.reasoning_effort);

    if (
      existing.kind !== "session_create" ||
      existing.gatewayId !== cmd.gateway_id ||
      existing.profile !== profile ||
      existing.title !== title ||
      existing.model !== model ||
      existing.reasoningEffort !== reasoningEffort
    ) {
      throw new Error("intent_id is already bound to different session.create parameters");
    }
    return existing.status === "completed";
  }

  recordCompletedSessionCreate(
    cmd: Extract<CoreCommand, { command: "create_direct_chat" }>,
    conversationId: string,
  ): void {
    const intentId = normOpt(cmd.intent_id);
    if (!intentId) return;
    this.records.set(intentId, {
      intentId,
      kind: "session_create",
      status: "completed",
      conversationId,
      gatewayId: cmd.gateway_id,
      profile: normOpt(cmd.profile),
      title: normOpt(cmd.title) ?? "",
      model: normOpt(cmd.model),
      reasoningEffort: normOpt(cmd.reasoning_effort),
    });
  }

  checkAndRecordMessageSend(
    cmd: Extract<CoreCommand, { command: "send_message" }>,
  ): boolean {
    const intentId = normOpt(cmd.intent_id);
    if (!intentId) return false;
    const expectedKind = cmd.conversation_id.startsWith("room:")
      ? "group_send"
      : "direct_send";
    const cleanText = cmd.text.trim();
    const existing = this.records.get(intentId);
    if (existing) {
      if (
        existing.kind !== expectedKind ||
        existing.conversationId !== cmd.conversation_id ||
        existing.text !== cleanText
      ) {
        throw new Error("intent_id is already bound to a different target or message");
      }
      return existing.status === "completed";
    }
    this.records.set(intentId, {
      intentId,
      kind: expectedKind,
      status: "completed",
      conversationId: cmd.conversation_id,
      text: cleanText,
    });
    return false;
  }

  resolveCompletedSessionCreate(intentId: string): string | null {
    const clean = normOpt(intentId);
    if (!clean) return null;
    const record = this.records.get(clean);
    if (!record || record.kind !== "session_create" || record.status !== "completed") {
      return null;
    }
    const convId = record.conversationId.trim();
    if (!convId || convId.startsWith("pending:") || convId.startsWith("room:")) {
      return null;
    }
    return convId;
  }
}
