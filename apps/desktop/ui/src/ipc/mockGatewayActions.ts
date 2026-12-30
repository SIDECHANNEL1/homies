import type {
  AgentEndpoint,
  AppStateSnapshot,
  CoreCommand,
  CoreEvent,
} from "../types/core";
import { sameGatewayDestination, validateGatewayBaseUrl } from "../utils/gatewayValidation";
import { createImportedWillowGateway } from "./mockHelpers";

export interface StoredMockSecretEntry {
  secret?: string;
  cfSecret?: string;
}

export interface MockGatewayActionContext {
  snapshot: AppStateSnapshot;
  keystore: Map<string, StoredMockSecretEntry>;
  checkHandshake: (
    endpoint: AgentEndpoint,
    secret: string | undefined,
    cfSecret: string | undefined,
  ) => void;
  emit: (ev: CoreEvent) => void;
  emitState: () => void;
}

export function normalizeMockEndpoint(raw: AgentEndpoint): AgentEndpoint {
  const id = raw.id.trim();
  const displayName = raw.display_name.trim();
  if (!id || /\s/.test(id)) throw new Error("endpoint id must not be empty or contain whitespace");
  if (!displayName) throw new Error("endpoint display_name must not be empty");
  const urlCheck = validateGatewayBaseUrl(raw.base_http_url);
  if (!urlCheck.ok) throw new Error(urlCheck.error);
  return {
    ...raw,
    id,
    display_name: displayName,
    base_http_url: urlCheck.normalizedUrl,
    profile: raw.profile?.trim() || null,
    role_tag: raw.role_tag?.trim() || null,
    username: raw.auth_mode === "token" ? null : raw.username?.trim() || null,
    cf_access_client_id: raw.cf_access_client_id?.trim() || null,
  };
}

export function gatewayViewToEndpoint(
  gw: AppStateSnapshot["gateways"][number],
  enabled: boolean,
): AgentEndpoint {
  return {
    id: gw.gateway_id,
    display_name: gw.display_name,
    base_http_url: gw.base_http_url,
    profile: gw.default_profile ?? null,
    enabled,
    role_tag: gw.role_tag ?? null,
    auth_mode: gw.auth_mode,
    username: gw.username ?? null,
    accent_color: gw.accent_color ?? null,
    cf_access_client_id: gw.cf_access_client_id ?? null,
  };
}

export function executeMockGatewayAction(
  ctx: MockGatewayActionContext,
  command: CoreCommand,
): boolean {
  const { snapshot, keystore, checkHandshake, emit, emitState } = ctx;

  switch (command.command) {
    case "set_gateway_enabled": {
      const idx = snapshot.gateways.findIndex((g) => g.gateway_id === command.gateway_id);
      if (idx < 0) throw new Error(`gateway '${command.gateway_id}' not found`);
      const gw = snapshot.gateways[idx];
      const keys = keystore.get(gw.gateway_id) ?? {};
      if (!command.enabled) {
        snapshot.gateways[idx] = { ...gw, awaitingImportCredentials: false, enabled: false, connected: false, last_error: null };
        emit({
          event: "gateway_saved",
          outcome: {
            gateway_id: gw.gateway_id,
            saved: true,
            connection_attempted: false,
            connected: false,
            connection_error: null,
          },
        });
        emitState();
        return true;
      }
      let connected = false;
      let connError: string | null = null;
      try {
        checkHandshake(gatewayViewToEndpoint(gw, true), keys.secret, keys.cfSecret);
        connected = true;
      } catch (err) {
        connError = err instanceof Error ? err.message : String(err);
      }
      snapshot.gateways[idx] = { ...gw, awaitingImportCredentials: false, enabled: true, connected, last_error: connError };
      emit({
        event: "gateway_saved",
        outcome: {
          gateway_id: gw.gateway_id,
          saved: true,
          connection_attempted: true,
          connected,
          connection_error: connError,
        },
      });
      emitState();
      return true;
    }

    case "test_gateway": {
      const ep = normalizeMockEndpoint(command.endpoint);
      const existing = command.existing_gateway_id
        ? snapshot.gateways.find((g) => g.gateway_id === command.existing_gateway_id)
        : undefined;
      if (command.existing_gateway_id && !existing) {
        throw new Error(`gateway '${command.existing_gateway_id}' not found`);
      }
      const stored = existing ? (keystore.get(existing.gateway_id) ?? {}) : {};
      const sameDest = existing
        ? sameGatewayDestination(existing.base_http_url, ep.base_http_url)
        : false;

      let sec = command.secret.trim() || undefined;
      if (!sec && existing) {
        if (!sameDest && stored.secret && (ep.auth_mode === "password" || ep.auth_mode === "token")) {
          throw new Error("Destination URL changed; enter credentials for the new URL to test");
        }
        if (sameDest) sec = stored.secret;
      }
      if (ep.auth_mode === "password" && (!ep.username || !sec)) {
        throw new Error("Username and password are required for password authentication");
      }

      let cfSec = command.cf_access_client_secret?.trim() || undefined;
      if (!ep.cf_access_client_id && cfSec) {
        throw new Error("CF Access Client ID is required when Client Secret is provided");
      }
      if (ep.cf_access_client_id && !cfSec) {
        if (
          !existing ||
          !sameDest ||
          existing.cf_access_client_id !== ep.cf_access_client_id ||
          !stored.cfSecret
        ) {
          throw new Error("CF Access Client Secret is required for this destination and Client ID");
        }
        cfSec = stored.cfSecret;
      }

      checkHandshake(ep, sec, cfSec);
      emit({
        event: "gateway_tested",
        result: {
          endpoint_id: ep.id,
          base_http_url: ep.base_http_url,
          ok: true,
          server_version: "0.24.0",
          authenticated_user: ep.username ?? "operator",
          conduit_plugin_available: true,
          instance_id: `inst-${ep.id}`,
          latency_ms: 12,
          message: `Verified in 12 ms · Hermes 0.24.0 · as ${ep.username ?? "operator"}`,
        },
      });
      return true;
    }

    case "update_gateway_secret": {
      const clean = command.secret.trim();
      if (!clean) throw new Error("password or token cannot be empty");
      const idx = snapshot.gateways.findIndex((g) => g.gateway_id === command.gateway_id);
      if (idx < 0) throw new Error(`gateway '${command.gateway_id}' not found`);
      const gw = snapshot.gateways[idx];
      const prev = keystore.get(gw.gateway_id) ?? {};
      const nextCf = gw.cf_access_client_id
        ? (command.cf_access_client_secret?.trim() || prev.cfSecret)
        : undefined;
      if (gw.cf_access_client_id && !nextCf) {
        throw new Error("CF Access Client Secret is required when Client ID is set");
      }
      const enabled = gw.enabled || Boolean(gw.awaitingImportCredentials);
      checkHandshake(gatewayViewToEndpoint(gw, enabled), clean, nextCf);
      keystore.set(gw.gateway_id, { secret: clean, cfSecret: nextCf });
      snapshot.gateways[idx] = {
        ...gw, enabled, awaitingImportCredentials: false,
        has_stored_secret: true,
        has_cf_access_secret: Boolean(nextCf),
        connected: enabled,
        last_error: null,
        server_version: enabled ? (gw.server_version ?? "0.24.0") : gw.server_version,
        authenticated_user: enabled ? (gw.username ?? "local") : gw.authenticated_user,
      };
      emit({
        event: "gateway_saved",
        outcome: {
          gateway_id: gw.gateway_id,
          saved: true,
          connection_attempted: enabled,
          connected: enabled,
          connection_error: null,
        },
      });
      emitState();
      return true;
    }

    case "remove_gateway": {
      if (!snapshot.gateways.some((g) => g.gateway_id === command.gateway_id)) {
        throw new Error(`gateway '${command.gateway_id}' not found`);
      }
      snapshot.gateways = snapshot.gateways.filter((g) => g.gateway_id !== command.gateway_id);
      keystore.delete(command.gateway_id);
      emitState();
      return true;
    }

    case "connect_gateway": {
      const idx = snapshot.gateways.findIndex((g) => g.gateway_id === command.gateway_id);
      if (idx < 0) throw new Error(`gateway '${command.gateway_id}' not found`);
      const gw = snapshot.gateways[idx];
      if (!gw.enabled) {
        throw new Error(`gateway '${gw.gateway_id}' is disabled; enable it before connecting`);
      }
      const keys = keystore.get(gw.gateway_id) ?? {};
      try {
        checkHandshake(gatewayViewToEndpoint(gw, true), keys.secret, keys.cfSecret);
        snapshot.gateways[idx] = { ...gw, connected: true, connecting: false, last_error: null };
        emitState();
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        snapshot.gateways[idx] = { ...gw, connected: false, connecting: false, last_error: msg };
        emitState();
        throw err;
      }
      return true;
    }

    case "disconnect_gateway": {
      snapshot.gateways = snapshot.gateways.map((g) =>
        g.gateway_id === command.gateway_id ? { ...g, connected: false, connecting: false } : g,
      );
      emitState();
      return true;
    }

    case "auto_import_local": {
      if (!snapshot.gateways.some((g) => g.gateway_id === "willow")) {
        snapshot.gateways.push(createImportedWillowGateway());
      }
      emitState();
      return true;
    }

    case "setup_gateway_multiplayer": {
      snapshot.gateways = snapshot.gateways.map((g) =>
        g.gateway_id === command.gateway_id ? { ...g, rooms_setup_ready: true } : g,
      );
      emitState();
      return true;
    }

    case "link_gateways": {
      const target = snapshot.gateways.find((g) => g.gateway_id === command.target_gateway_id);
      snapshot.gateways = snapshot.gateways.map((g) =>
        g.gateway_id === command.host_gateway_id && target
          ? {
              ...g,
              links: [
                ...g.links.filter((l) => l.name !== target.display_name),
                {
                  id: `link-${target.gateway_id}`,
                  name: target.display_name,
                  status: "linked",
                  words: target.identity_words,
                  created_at: Math.floor(Date.now() / 1000),
                  kinds: ["room.bring", "room.bots"],
                  own_link: Boolean(command.mark_own),
                },
              ],
            }
          : g,
      );
      emitState();
      return true;
    }

    case "set_gateway_link_own": {
      snapshot.gateways = snapshot.gateways.map((g) =>
        g.gateway_id === command.gateway_id
          ? {
              ...g,
              links: g.links.map((l) =>
                l.id === command.link_id ? { ...l, own_link: command.own } : l,
              ),
            }
          : g,
      );
      emitState();
      return true;
    }

    case "unlink_gateway": {
      snapshot.gateways = snapshot.gateways.map((g) =>
        g.gateway_id === command.gateway_id
          ? { ...g, links: g.links.filter((l) => l.id !== command.link_id) }
          : g,
      );
      emitState();
      return true;
    }

    default:
      return false;
  }
}
