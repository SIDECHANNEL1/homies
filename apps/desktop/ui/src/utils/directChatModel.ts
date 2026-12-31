import type {
  DirectContactTarget,
  GatewayView,
  UnifiedConversationSummary,
} from "../types/core";

export interface GatewayModelOption {
  model: string;
  providerSlug: string;
  providerName: string;
  isCurrentProvider: boolean;
  reasoning: boolean;
  fast: boolean;
}

export interface DirectChatCreationSpec {
  gatewayId: string;
  gatewayLabel: string;
  profile: string;
  displayTitle: string;
  model: string | null;
  provider: string | null;
  reasoningEffort: string | null;
}

export function listGatewayModels(gateway?: GatewayView | null): GatewayModelOption[] {
  if (!gateway?.model_providers) return [];
  const seen = new Set<string>();
  const out: GatewayModelOption[] = [];

  for (const gp of gateway.model_providers) {
    const hasCapabilitiesMap = Boolean(gp.capabilities && Object.keys(gp.capabilities).length > 0);
    for (const rawId of gp.models) {
      const model = rawId.trim();
      if (!model) continue;
      const key = `${gp.slug}::${model}`;
      if (seen.has(key)) continue;
      seen.add(key);

      const explicitCap =
        gp.capabilities && Object.prototype.hasOwnProperty.call(gp.capabilities, model)
          ? gp.capabilities[model]
          : undefined;
      const reasoning = explicitCap
        ? Boolean(explicitCap.reasoning)
        : !hasCapabilitiesMap;

      out.push({
        model,
        providerSlug: gp.slug,
        providerName: gp.name || gp.slug,
        isCurrentProvider: Boolean(gp.is_current),
        reasoning,
        fast: Boolean(explicitCap?.fast),
      });
    }
  }
  return out;
}

export function hasKnownModelCatalog(gateway?: GatewayView | null): boolean {
  return listGatewayModels(gateway).length > 0;
}

export function isModelAvailableOnGateway(
  model: string | null | undefined,
  gateway?: GatewayView | null,
): boolean {
  const clean = model?.trim();
  if (!clean || !gateway) return false;
  const catalog = listGatewayModels(gateway);
  if (catalog.length === 0) {
    return true;
  }
  return catalog.some((entry) => entry.model === clean);
}

export function supportsModelReasoning(
  model: string | null | undefined,
  gateway?: GatewayView | null,
): boolean {
  const clean = model?.trim();
  if (!gateway) {
    return true;
  }
  const catalog = listGatewayModels(gateway);
  if (catalog.length === 0) {
    return true;
  }
  if (!clean) {
    const fallback = resolveDefaultProfileModel(gateway, "default");
    if (!fallback) return false;
    const match = catalog.find((entry) => entry.model === fallback);
    return match ? match.reasoning : true;
  }
  const match = catalog.find((entry) => entry.model === clean);
  return match ? match.reasoning : false;
}

export function resolveProviderForModel(
  model: string | null | undefined,
  preferredProvider: string | null | undefined,
  gateway?: GatewayView | null,
): string | null {
  const cleanModel = model?.trim();
  const cleanPref = preferredProvider?.trim();
  if (!gateway) return cleanPref || null;

  const catalog = listGatewayModels(gateway);
  if (cleanModel && catalog.length > 0) {
    if (cleanPref) {
      const exact = catalog.find(
        (entry) => entry.model === cleanModel && entry.providerSlug === cleanPref,
      );
      if (exact) return exact.providerSlug;
    }
    const first = catalog.find((entry) => entry.model === cleanModel);
    if (first) return first.providerSlug;
  }

  return cleanPref || gateway.current_provider?.trim() || null;
}

export function resolveDefaultProfileModel(
  gateway: GatewayView | null | undefined,
  profileName?: string | null,
): string | null {
  if (!gateway) return null;
  const targetProfile =
    profileName?.trim() ||
    gateway.profiles.find((p) => p.active)?.name ||
    gateway.profiles[0]?.name ||
    "default";
  const profileInfo = gateway.profiles.find((p) => p.name === targetProfile);

  const candidates = [
    profileInfo?.model?.trim(),
    gateway.current_model?.trim(),
  ].filter((m): m is string => Boolean(m));

  const catalog = listGatewayModels(gateway);
  if (catalog.length === 0) {
    return candidates[0] ?? null;
  }

  for (const candidate of candidates) {
    if (catalog.some((entry) => entry.model === candidate)) {
      return candidate;
    }
  }

  const currentProviderModel = catalog.find((entry) => entry.isCurrentProvider)?.model;
  return currentProviderModel ?? catalog[0]?.model ?? null;
}

export function resolveApplicableReasoningEffort(
  effort: string | null | undefined,
  model: string | null | undefined,
  gateway?: GatewayView | null,
): string | null {
  const cleanEffort = effort?.trim();
  if (!cleanEffort) return null;
  if (!supportsModelReasoning(model, gateway)) return null;
  return cleanEffort;
}

/**
 * Resolve exact gateway, profile, model/provider, and applicable reasoning effort when
 * pressing Cmd/Ctrl+N from a direct conversation. Treats an empty model catalog as unknown
 * and inherits the current session's actual model/provider rather than silently switching.
 */
export function resolveDirectChatInheritance(
  conversation: UnifiedConversationSummary,
  gateway: GatewayView,
): DirectChatCreationSpec {
  const profile =
    conversation.profile?.trim() ||
    gateway.profiles.find((p) => p.active)?.name ||
    gateway.profiles[0]?.name ||
    "default";
  const profileInfo = gateway.profiles.find((p) => p.name === profile);

  const perChatModel = conversation.model?.trim() || null;
  const perChatProvider = conversation.provider?.trim() || null;
  const gatewayModel = gateway.current_model?.trim() || null;
  const gatewayProvider = gateway.current_provider?.trim() || null;
  const catalogKnown = hasKnownModelCatalog(gateway);

  let resolvedModel: string | null = null;
  let provider: string | null = null;

  if (!catalogKnown) {
    if (perChatModel || perChatProvider) {
      resolvedModel = perChatModel;
      provider =
        perChatProvider ??
        (perChatModel && perChatModel === gatewayModel ? gatewayProvider : null);
    } else {
      resolvedModel = resolveDefaultProfileModel(gateway, profile);
      provider =
        !resolvedModel || resolvedModel === gatewayModel ? gatewayProvider : null;
    }
  } else if (perChatModel && isModelAvailableOnGateway(perChatModel, gateway)) {
    resolvedModel = perChatModel;
    provider = resolveProviderForModel(resolvedModel, perChatProvider, gateway);
  } else {
    resolvedModel = resolveDefaultProfileModel(gateway, profile);
    provider = resolveProviderForModel(resolvedModel, null, gateway);
  }

  const reasoningEffort = resolveApplicableReasoningEffort(
    conversation.reasoning_effort,
    resolvedModel,
    gateway,
  );

  const displayTitle =
    profileInfo?.display_name?.trim() ||
    `${gateway.display_name || gateway.gateway_id} Chat`;

  return {
    gatewayId: gateway.gateway_id,
    gatewayLabel: gateway.display_name || gateway.gateway_id,
    profile,
    displayTitle,
    model: resolvedModel,
    provider,
    reasoningEffort,
  };
}

/**
 * Resolve creation spec for the typed explicit contact route (`DirectContactTarget`).
 */
export function resolveContactChatSpec(
  target: DirectContactTarget,
  gateway: GatewayView,
): DirectChatCreationSpec {
  const profile = target.profile.trim() || "default";
  const profileInfo = gateway.profiles.find((p) => p.name === profile);
  const model = resolveDefaultProfileModel(gateway, profile);
  const provider = resolveProviderForModel(model, null, gateway);
  const displayTitle =
    profileInfo?.display_name?.trim() ||
    profileInfo?.bot_title?.trim() ||
    (profile === "default" ? "Default" : profile);

  return {
    gatewayId: target.gatewayId,
    gatewayLabel: gateway.display_name || target.gatewayId,
    profile,
    displayTitle,
    model,
    provider,
    reasoningEffort: null,
  };
}
