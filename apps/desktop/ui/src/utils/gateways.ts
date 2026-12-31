import type { DirectContactTarget, GatewayView, ProfileInfo } from "../types/core";

export interface HomieAgentContact {
  key: string;
  target: DirectContactTarget;
  instanceKey: string;
  displayName: string;
  profileName: string;
  botTitle: string | null;
  description: string | null;
  model: string | null;
  active: boolean;
  avatarUrl: string | null;
  endpointHost: string | null;
  disambiguator: string | null;
}

export function isLoopbackGateway(gateway: GatewayView): boolean {
  if (typeof gateway.loopback === "boolean") {
    return gateway.loopback;
  }
  return /(^|\/\/)(localhost|127\.0\.0\.1|\[::1\])(:|\/|$)/i.test(gateway.base_http_url);
}

function gatewayPreference(gateway: GatewayView): number {
  return (
    (gateway.connected ? 4 : 0) +
    (gateway.conduit_plugin_available ? 2 : 0) +
    (isLoopbackGateway(gateway) ? 0 : 1)
  );
}

/**
 * Collapse gateway aliases that point at one Hermes backend (`instance_id`).
 * The representative prefers a connected, Conduit-capable, non-loopback alias so a
 * remote `willow` endpoint is shown instead of its `localhost` twin.
 */
export function dedupeGateways(gateways: GatewayView[]): GatewayView[] {
  const byIdentity = new Map<string, GatewayView>();
  for (const gateway of gateways) {
    const key = gateway.instance_id || gateway.gateway_id;
    const existing = byIdentity.get(key);
    if (!existing || gatewayPreference(gateway) > gatewayPreference(existing)) {
      byIdentity.set(key, gateway);
    }
  }
  const deduped = Array.from(byIdentity.values());

  // A loopback endpoint is the local transport for the machine's own Hermes; a single remote
  // endpoint is its public surface. When only the loopback is reachable, show that one public
  // name instead of a separate "Local Hermes" and an "offline" twin pointing at the same chats.
  if (deduped.length === 2) {
    const local = deduped.find(isLoopbackGateway);
    const remote = deduped.find((gateway) => !isLoopbackGateway(gateway));
    if (local?.connected && remote && !remote.connected && !remote.instance_id) {
      return [
        {
          ...local,
          display_name: `${remote.display_name} · local`,
          instance_id: local.instance_id || remote.instance_id,
        },
      ];
    }
  }
  return deduped;
}

/**
 * Resolve a gateway ID to its deduplicated representative by instance when aliases exist.
 */
export function resolveCanonicalGateway(
  gateways: GatewayView[],
  gatewayId?: string | null,
): GatewayView | null {
  if (!gatewayId) return null;
  const deduped = dedupeGateways(gateways);
  const direct = deduped.find((gw) => gw.gateway_id === gatewayId);
  if (direct) return direct;

  const raw = gateways.find((gw) => gw.gateway_id === gatewayId);
  if (raw?.instance_id) {
    const byInstance = deduped.find((gw) => gw.instance_id === raw.instance_id);
    if (byInstance) return byInstance;
  }
  if (raw && gateways.length === 2 && deduped.length === 1) {
    return deduped[0];
  }
  return raw ?? null;
}

function extractEndpointHost(baseHttpUrl: string): string | null {
  try {
    return new URL(baseHttpUrl).host || null;
  } catch {
    return baseHttpUrl.trim() || null;
  }
}

function fallbackProfileName(profileName: string): string {
  const clean = profileName.trim();
  if (!clean || clean === "default") return "Default";
  return clean;
}

function extractConnectedProfiles(gateway: GatewayView): ProfileInfo[] {
  if (Array.isArray(gateway.profiles) && gateway.profiles.length > 0) {
    return gateway.profiles;
  }
  if (Array.isArray(gateway.seatable_profiles) && gateway.seatable_profiles.length > 0) {
    return gateway.seatable_profiles.map((name, idx) => ({
      name,
      display_name: null,
      active: idx === 0,
    }));
  }
  return [];
}

function resolveAvatarAcrossAliases(
  aliases: GatewayView[],
  primaryGatewayId: string,
  profileName: string,
): string | null {
  const primary = aliases.find((gw) => gw.gateway_id === primaryGatewayId);
  if (primary?.profile_avatars?.[profileName]) {
    return primary.profile_avatars[profileName];
  }
  for (const gw of aliases) {
    if (gw.profile_avatars?.[profileName]) {
      return gw.profile_avatars[profileName];
    }
  }
  return primary?.profile_avatars?.default ?? null;
}

/**
 * List actual connected agents across profiles, collapsing gateway aliases by instance
 * via `dedupeGateways` while preserving distinct profiles and distinct endpoints.
 * Gateway labels are never used as agent identities.
 */
export function resolveHomieAgents(gateways: GatewayView[]): HomieAgentContact[] {
  const connected = gateways.filter((gw) => gw.connected);
  if (connected.length === 0) return [];

  const groupsByInstance = new Map<string, GatewayView[]>();
  for (const gw of connected) {
    const instanceKey =
      gw.instance_id?.trim() || gw.authority_gateway_id?.trim() || gw.gateway_id;
    const list = groupsByInstance.get(instanceKey) ?? [];
    list.push(gw);
    groupsByInstance.set(instanceKey, list);
  }

  const contacts: HomieAgentContact[] = [];

  for (const [instanceKey, group] of groupsByInstance.entries()) {
    const preferred = dedupeGateways(group)[0] ?? group[0];
    const orderedAliases = [
      preferred,
      ...group
        .filter((gw) => gw.gateway_id !== preferred.gateway_id)
        .sort((a, b) => gatewayPreference(b) - gatewayPreference(a)),
    ];

    const byProfile = new Map<string, HomieAgentContact>();
    const explicitNamedProfiles = new Set<string>();

    for (const gw of orderedAliases) {
      const profiles = extractConnectedProfiles(gw);
      for (const prof of profiles) {
        const profileName = prof.name?.trim() || "default";
        const explicitName = prof.display_name?.trim() || prof.bot_title?.trim() || "";
        const displayName = explicitName || fallbackProfileName(profileName);
        const existing = byProfile.get(profileName);

        if (!existing) {
          if (explicitName) {
            explicitNamedProfiles.add(profileName);
          }
          byProfile.set(profileName, {
            key: `${instanceKey}::${profileName}`,
            target: { gatewayId: gw.gateway_id, profile: profileName },
            instanceKey,
            displayName,
            profileName,
            botTitle: prof.bot_title?.trim() || null,
            description: prof.description?.trim() || null,
            model: prof.model?.trim() || gw.current_model?.trim() || null,
            active: Boolean(prof.active),
            avatarUrl: resolveAvatarAcrossAliases(orderedAliases, gw.gateway_id, profileName),
            endpointHost: extractEndpointHost(gw.base_http_url),
            disambiguator: null,
          });
        } else {
          if (!explicitNamedProfiles.has(profileName) && explicitName) {
            existing.displayName = explicitName;
            explicitNamedProfiles.add(profileName);
          }
          if (!existing.botTitle && prof.bot_title?.trim()) {
            existing.botTitle = prof.bot_title.trim();
          }
          if (!existing.description && prof.description?.trim()) {
            existing.description = prof.description.trim();
          }
          if (!existing.model && (prof.model?.trim() || gw.current_model?.trim())) {
            existing.model = prof.model?.trim() || gw.current_model?.trim() || null;
          }
          if (!existing.avatarUrl) {
            existing.avatarUrl = resolveAvatarAcrossAliases(
              orderedAliases,
              existing.target.gatewayId,
              profileName,
            );
          }
        }
      }
    }

    for (const item of byProfile.values()) {
      contacts.push(item);
    }
  }

  const countsByName = new Map<string, number>();
  for (const item of contacts) {
    const k = item.displayName.toLowerCase();
    countsByName.set(k, (countsByName.get(k) ?? 0) + 1);
  }

  return contacts.map((item) => {
    if ((countsByName.get(item.displayName.toLowerCase()) ?? 0) <= 1) {
      return item;
    }
    const sameName = contacts.filter(
      (c) => c.displayName.toLowerCase() === item.displayName.toLowerCase(),
    );
    const uniqueHosts = new Set(sameName.map((c) => c.endpointHost).filter(Boolean));
    const disambiguator =
      item.endpointHost && uniqueHosts.size === sameName.length
        ? item.endpointHost
        : `@${item.profileName} · ${item.target.gatewayId}`;
    return { ...item, disambiguator };
  });
}
