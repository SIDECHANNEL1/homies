import { describe, expect, it } from "vitest";
import type { GatewayView } from "../types/core";
import {
  dedupeGateways,
  resolveCanonicalGateway,
  resolveHomieAgents,
} from "../utils/gateways";

function gateway(overrides: Partial<GatewayView> & { gateway_id: string }): GatewayView {
  return {
    display_name: overrides.gateway_id,
    base_http_url: "https://example.test",
    auth_mode: "auto",
    connected: false,
    connecting: false,
    profile_avatars: {},
    rooms_setup_ready: false,
    identity_words: [],
    links: [],
    profiles: [],
    seatable_profiles: [],
    ...overrides,
  } as GatewayView;
}

describe("dedupeGateways", () => {
  it("keeps the remote alias when both aliases of one instance are connected", () => {
    const result = dedupeGateways([
      gateway({
        gateway_id: "local",
        instance_id: "inst-1",
        connected: true,
        base_http_url: "http://127.0.0.1:9120",
      }),
      gateway({ gateway_id: "willow", instance_id: "inst-1", connected: true }),
    ]);
    expect(result).toHaveLength(1);
    expect(result[0].gateway_id).toBe("willow");
  });

  it("presents one local-backed remote name while the remote is offline", () => {
    const result = dedupeGateways([
      gateway({
        gateway_id: "local",
        instance_id: "inst-1",
        connected: true,
        base_http_url: "http://127.0.0.1:9120",
      }),
      gateway({ gateway_id: "willow", display_name: "Willow", connected: false }),
    ]);
    expect(result).toHaveLength(1);
    expect(result[0].gateway_id).toBe("local");
    expect(result[0].display_name).toBe("Willow · local");
    expect(result[0].connected).toBe(true);
  });

  it("does not merge two unrelated instances", () => {
    const result = dedupeGateways([
      gateway({
        gateway_id: "local",
        instance_id: "inst-1",
        connected: true,
        base_http_url: "http://127.0.0.1:9120",
      }),
      gateway({ gateway_id: "other", instance_id: "inst-2", connected: false }),
    ]);
    expect(result.map((gw) => gw.gateway_id)).toEqual(["local", "other"]);
  });
});

describe("resolveCanonicalGateway", () => {
  it("maps a loopback alias gateway ID to the preferred remote instance representative", () => {
    const gateways = [
      gateway({
        gateway_id: "local-alias",
        display_name: "Local Loopback",
        instance_id: "inst-shared",
        connected: true,
        base_http_url: "http://127.0.0.1:9120",
      }),
      gateway({
        gateway_id: "remote-primary",
        display_name: "Willow Cloud",
        instance_id: "inst-shared",
        connected: true,
        base_http_url: "https://willow.example.test",
      }),
    ];
    const resolved = resolveCanonicalGateway(gateways, "local-alias");
    expect(resolved?.gateway_id).toBe("remote-primary");
    expect(resolved?.display_name).toBe("Willow Cloud");
  });
});

describe("resolveHomieAgents", () => {
  it("deduplicates same-instance aliases while keeping distinct profiles and distinct endpoints", () => {
    const agents = resolveHomieAgents([
      gateway({
        gateway_id: "local",
        display_name: "Loopback Wrapper Label",
        instance_id: "inst-1",
        connected: true,
        base_http_url: "http://127.0.0.1:9120",
        profiles: [
          { name: "default", display_name: "Willow", active: true, model: "group/swift" },
          { name: "research", display_name: "Scholar", active: false, model: "gemini-2.5-pro" },
        ],
      }),
      gateway({
        gateway_id: "willow-remote",
        display_name: "Remote Tunnel Label",
        instance_id: "inst-1",
        connected: true,
        conduit_plugin_available: true,
        base_http_url: "https://willow.example.test",
        profiles: [
          { name: "default", display_name: "Willow", active: true, model: "group/swift" },
        ],
      }),
      gateway({
        gateway_id: "vps-east",
        display_name: "VPS Transport Label",
        instance_id: "inst-2",
        connected: true,
        base_http_url: "https://vps.example.test",
        profiles: [
          { name: "default", display_name: "Sentinel", active: true, model: "claude-sonnet-4" },
        ],
      }),
      gateway({
        gateway_id: "offline-node",
        display_name: "Offline Label",
        instance_id: "inst-3",
        connected: false,
        profiles: [
          { name: "default", display_name: "Dormant Agent", active: true },
        ],
      }),
    ]);

    expect(agents.map((a) => ({ name: a.displayName, target: a.target }))).toEqual([
      { name: "Willow", target: { gatewayId: "willow-remote", profile: "default" } },
      { name: "Scholar", target: { gatewayId: "local", profile: "research" } },
      { name: "Sentinel", target: { gatewayId: "vps-east", profile: "default" } },
    ]);
  });

  it("never uses gateway display labels as agent identities", () => {
    const agents = resolveHomieAgents([
      gateway({
        gateway_id: "proxy-1",
        display_name: "Mac-Studio-Gateway-Label",
        connected: true,
        profiles: [{ name: "analyst", display_name: null, bot_title: null, active: true }],
      }),
      gateway({
        gateway_id: "empty-relay",
        display_name: "Empty-Relay-Gateway-Label",
        connected: true,
        profiles: [],
        seatable_profiles: [],
      }),
    ]);

    expect(agents).toHaveLength(1);
    expect(agents[0].displayName).toBe("analyst");
    expect(agents[0].displayName).not.toContain("Mac-Studio-Gateway-Label");
  });
});
