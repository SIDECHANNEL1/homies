import { describe, expect, it } from "vitest";
import type { GatewayView, UnifiedConversationSummary } from "../types/core";
import {
  hasKnownModelCatalog,
  isModelAvailableOnGateway,
  resolveDefaultProfileModel,
  resolveDirectChatInheritance,
  supportsModelReasoning,
} from "../utils/directChatModel";

function buildGateway(overrides: Partial<GatewayView> = {}): GatewayView {
  return {
    gateway_id: "atlas",
    display_name: "atlas",
    base_http_url: "http://127.0.0.1:9120",
    auth_mode: "token",
    enabled: true,
    connected: true,
    connecting: false,
    conduit_plugin_available: true,
    rooms_supported: true,
    rooms_setup_ready: true,
    identity_words: [],
    profiles: [
      {
        name: "default",
        display_name: "atlas Main",
        active: true,
        model: "group/swift",
      },
      {
        name: "research",
        display_name: "Research",
        active: false,
        model: "gemini-2.5-pro",
      },
    ],
    current_model: "group/swift",
    current_provider: "cedar",
    seatable_profiles: ["default", "research"],
    links: [],
    direct_chat_count: 1,
    group_count: 0,
    waiting_count: 0,
    ...overrides,
  };
}

function buildConversation(
  overrides: Partial<UnifiedConversationSummary> = {},
): UnifiedConversationSummary {
  return {
    id: "dm:atlas:s1",
    kind: "direct",
    title: "Session 1",
    gateway_id: "atlas",
    gateway_labels: ["atlas"],
    participating_gateway_ids: ["atlas"],
    profile: "default",
    model: "claude-opus-4",
    provider: "anthropic",
    reasoning_effort: "high",
    session_id: "s1",
    is_own_fleet: true,
    member_count: 1,
    members: [],
    working: false,
    blocked: false,
    unread_count: 0,
    waiting_count: 0,
    is_pinned: false,
    is_archived: false,
    latest_seq: 1,
    ...overrides,
  };
}

describe("directChatModel catalog and session inheritance", () => {
  it("treats missing or empty model catalogs as unknown and inherits actual session model and provider", () => {
    const emptyArrayGw = buildGateway({ model_providers: [] });
    const undefinedCatalogGw = buildGateway({ model_providers: undefined });
    const emptyModelsProviderGw = buildGateway({
      model_providers: [
        { slug: "cedar", name: "Cedar Pool", is_current: true, models: [] },
      ],
    });

    for (const gw of [emptyArrayGw, undefinedCatalogGw, emptyModelsProviderGw]) {
      expect(hasKnownModelCatalog(gw)).toBe(false);
      expect(isModelAvailableOnGateway("claude-opus-4", gw)).toBe(true);
      expect(supportsModelReasoning("claude-opus-4", gw)).toBe(true);
      expect(resolveDefaultProfileModel(gw, "default")).toBe("group/swift");

      const inherited = resolveDirectChatInheritance(buildConversation(), gw);
      expect(inherited).toEqual({
        gatewayId: "atlas",
        gatewayLabel: "atlas",
        profile: "default",
        displayTitle: "atlas Main",
        model: "claude-opus-4",
        provider: "anthropic",
        reasoningEffort: "high",
      });
    }
  });

  it("does not attach an unrelated gateway provider or switch model when catalog is empty", () => {
    const gw = buildGateway({
      model_providers: [],
      current_model: "group/swift",
      current_provider: "cedar",
    });

    // Session has explicit model without explicit provider
    const modelOnly = resolveDirectChatInheritance(
      buildConversation({ model: "claude-opus-4", provider: null, reasoning_effort: "medium" }),
      gw,
    );
    expect(modelOnly.model).toBe("claude-opus-4");
    expect(modelOnly.provider).toBeNull();
    expect(modelOnly.reasoningEffort).toBe("medium");

    // Session has explicit provider without explicit model
    const providerOnly = resolveDirectChatInheritance(
      buildConversation({ model: null, provider: "anthropic", reasoning_effort: "low" }),
      gw,
    );
    expect(providerOnly.model).toBeNull();
    expect(providerOnly.provider).toBe("anthropic");
    expect(providerOnly.reasoningEffort).toBe("low");

    // Session has neither model nor provider -> falls back to profile/gateway default
    const unsetBoth = resolveDirectChatInheritance(
      buildConversation({ model: null, provider: null, reasoning_effort: null }),
      gw,
    );
    expect(unsetBoth.model).toBe("group/swift");
    expect(unsetBoth.provider).toBe("cedar");
    expect(unsetBoth.reasoningEffort).toBeNull();
  });

  it("keeps available/unavailable resolution and reasoning filtering when catalog is populated", () => {
    const gw = buildGateway({
      model_providers: [
        {
          slug: "cedar",
          name: "Cedar Pool",
          is_current: true,
          models: ["group/swift"],
          capabilities: { "group/swift": { reasoning: true, fast: true } },
        },
        {
          slug: "google",
          name: "Google Gemini",
          is_current: false,
          models: ["gemini-2.5-pro", "gemini-2.5-flash"],
          capabilities: {
            "gemini-2.5-pro": { reasoning: true, fast: false },
            "gemini-2.5-flash": { reasoning: false, fast: true },
          },
        },
      ],
    });

    expect(hasKnownModelCatalog(gw)).toBe(true);
    expect(isModelAvailableOnGateway("gemini-2.5-flash", gw)).toBe(true);
    expect(isModelAvailableOnGateway("claude-opus-4", gw)).toBe(false);

    // Non-reasoning available model keeps model/provider and strips stale effort
    const flashSpec = resolveDirectChatInheritance(
      buildConversation({
        model: "gemini-2.5-flash",
        provider: "google",
        reasoning_effort: "high",
      }),
      gw,
    );
    expect(flashSpec.model).toBe("gemini-2.5-flash");
    expect(flashSpec.provider).toBe("google");
    expect(flashSpec.reasoningEffort).toBeNull();

    // Unavailable per-chat model falls back to available profile model and its provider
    const retiredSpec = resolveDirectChatInheritance(
      buildConversation({
        profile: "research",
        model: "claude-opus-4",
        provider: "anthropic",
        reasoning_effort: "high",
      }),
      gw,
    );
    expect(retiredSpec.model).toBe("gemini-2.5-pro");
    expect(retiredSpec.provider).toBe("google");
    expect(retiredSpec.reasoningEffort).toBe("high");
  });
});
