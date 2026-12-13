import type {
  AgentEndpoint,
  AppStateSnapshot,
  CoreCommand,
  CoreEvent,
  GatewaySaveOutcome,
} from "../types/core";
import {
  canonicalDestinationOrNull,
  deriveUniqueGatewayIdentity,
  ensureUniqueSlug,
  previewConduitConnectUri,
  redactUiError,
  sameGatewayDestination,
} from "../utils/gatewayValidation";
import {
  executeMockGatewayAction,
  normalizeMockEndpoint,
  type StoredMockSecretEntry,
} from "./mockGatewayActions";
import { createRegisteredGateway } from "./mockHelpers";

export class MockGatewayRuntime {
  private keystore = new Map<string, StoredMockSecretEntry>();
  private simulatedErrors = new Map<string, string>();
  public readonly handshakeLog: Array<{
    url: string;
    hasSecret: boolean;
    hasCfSecret: boolean;
  }> = [];

  constructor(initialSnapshot: AppStateSnapshot) {
    for (const gw of initialSnapshot.gateways) {
      if (gw.has_stored_secret || gw.has_cf_access_secret) {
        this.keystore.set(gw.gateway_id, {
          secret: gw.has_stored_secret ? `seed-secret-${gw.gateway_id}` : undefined,
          cfSecret: gw.has_cf_access_secret ? `seed-cf-${gw.gateway_id}` : undefined,
        });
      }
    }
  }

  public setSimulatedError(urlOrGatewayId: string, message: string | null): void {
    const key = canonicalDestinationOrNull(urlOrGatewayId) ?? urlOrGatewayId.trim();
    if (message === null) this.simulatedErrors.delete(key);
    else this.simulatedErrors.set(key, message);
  }

  public getStoredSecretForTest(gatewayId: string): StoredMockSecretEntry | undefined {
    const entry = this.keystore.get(gatewayId);
    return entry ? { ...entry } : undefined;
  }

  private checkHandshake(
    endpoint: AgentEndpoint,
    secret: string | undefined,
    cfSecret: string | undefined,
  ): void {
    const dest = canonicalDestinationOrNull(endpoint.base_http_url) ?? endpoint.base_http_url;
    this.handshakeLog.push({
      url: endpoint.base_http_url,
      hasSecret: Boolean(secret),
      hasCfSecret: Boolean(cfSecret),
    });
    const simErr =
      this.simulatedErrors.get(dest) ??
      this.simulatedErrors.get(endpoint.id) ??
      this.simulatedErrors.get("*");
    if (simErr) {
      throw new Error(redactUiError(simErr, [secret, cfSecret]));
    }
  }

  private emitSaved(emit: (ev: CoreEvent) => void, outcome: GatewaySaveOutcome): void {
    emit({ event: "gateway_saved", outcome });
  }

  public execute(
    snapshot: AppStateSnapshot,
    command: CoreCommand,
    emit: (ev: CoreEvent) => void,
    emitState: () => void,
  ): boolean {
    switch (command.command) {
      case "register_gateway": {
        const ep = normalizeMockEndpoint(command.endpoint);
        if (snapshot.gateways.some((g) => g.gateway_id === ep.id)) {
          throw new Error(`gateway '${ep.id}' already exists`);
        }
        const sec = command.secret.trim() || undefined;
        const cfSec = command.cf_access_client_secret?.trim() || undefined;
        if (Boolean(ep.cf_access_client_id) !== Boolean(cfSec)) {
          throw new Error("Cloudflare Access requires both Client ID and Client Secret");
        }
        if (ep.auth_mode === "password" && (!ep.username || !sec)) {
          throw new Error("Username and password are required for password authentication");
        }
        if (ep.enabled || sec || cfSec) {
          this.checkHandshake(ep, sec, cfSec);
        }
        if (sec || cfSec) {
          this.keystore.set(ep.id, { secret: sec, cfSecret: cfSec });
        } else {
          this.keystore.delete(ep.id);
        }
        snapshot.gateways.push(createRegisteredGateway(ep, Boolean(sec), Boolean(cfSec)));
        this.emitSaved(emit, {
          gateway_id: ep.id,
          saved: true,
          connection_attempted: ep.enabled,
          connected: ep.enabled,
          connection_error: null,
        });
        emitState();
        return true;
      }

      case "import_conduit_uri": {
        const preview = previewConduitConnectUri(command.uri);
        if (!preview.ok) throw new Error(preview.error);
        const parsed = new URL(command.uri.trim().replace(/^conduit:\/\//i, "http://"));
        const rawSecret =
          parsed.searchParams.get("password") ??
          parsed.searchParams.get("pass") ??
          (parsed.searchParams.get("token") ?? "").trim();
        const existingIds = snapshot.gateways.map((g) => g.gateway_id);
        const existingLabels = snapshot.gateways.map((g) => g.display_name);
        const explicitId = command.gateway_id?.trim();
        if (explicitId && existingIds.includes(explicitId)) {
          throw new Error(`gateway '${explicitId}' already exists`);
        }
        const derived = deriveUniqueGatewayIdentity(
          preview.baseHttpUrl,
          existingIds,
          existingLabels,
        );
        const id = explicitId || ensureUniqueSlug(derived.id, existingIds);
        const label = command.display_name?.trim() || derived.label;
        return this.execute(
          snapshot,
          {
            command: "register_gateway",
            endpoint: {
              id,
              display_name: label,
              base_http_url: preview.baseHttpUrl,
              enabled: true,
              auth_mode: preview.authMode,
              username: preview.username,
            },
            secret: rawSecret,
          },
          emit,
          emitState,
        );
      }

      case "update_gateway": {
        const ep = normalizeMockEndpoint(command.endpoint);
        const idx = snapshot.gateways.findIndex((g) => g.gateway_id === ep.id);
        if (idx < 0) throw new Error(`gateway '${ep.id}' not found`);
        const prev = snapshot.gateways[idx];
        const prevKeys = this.keystore.get(ep.id) ?? {};
        const sameDest = sameGatewayDestination(prev.base_http_url, ep.base_http_url);

        const suppliedSec = command.secret?.trim() || undefined;
        const suppliedCf = command.cf_access_client_secret?.trim() || undefined;
        let nextSec: string | undefined;
        if (suppliedSec) {
          nextSec = suppliedSec;
        } else if (command.clear_secret) {
          if (ep.auth_mode === "password") {
            throw new Error("Password authentication requires a password");
          }
          nextSec = undefined;
        } else if (!sameDest) {
          if (prevKeys.secret && (ep.auth_mode === "password" || ep.auth_mode === "token")) {
            throw new Error("Gateway URL changed; re-enter credentials for the new destination");
          }
          if (ep.auth_mode === "password") {
            throw new Error("Username and password are required for password authentication");
          }
          nextSec = undefined;
        } else {
          if (
            ep.auth_mode === "password" &&
            (!ep.username || !prevKeys.secret || (prev.username ?? null) !== ep.username)
          ) {
            throw new Error("Username and matching password are required");
          }
          nextSec = prevKeys.secret;
        }

        let nextCf: string | undefined;
        if (!ep.cf_access_client_id) {
          if (suppliedCf) {
            throw new Error("CF Access Client ID is required when Client Secret is provided");
          }
          nextCf = undefined;
        } else if (suppliedCf) {
          nextCf = suppliedCf;
        } else if (
          !sameDest ||
          prev.cf_access_client_id !== ep.cf_access_client_id ||
          !prevKeys.cfSecret
        ) {
          throw new Error("CF Access Client Secret is required for this destination and Client ID");
        } else {
          nextCf = prevKeys.cfSecret;
        }

        if (suppliedSec || suppliedCf) {
          this.checkHandshake(ep, nextSec, nextCf);
        }

        if (nextSec || nextCf) {
          this.keystore.set(ep.id, { secret: nextSec, cfSecret: nextCf });
        } else {
          this.keystore.delete(ep.id);
        }

        let connected = false;
        let connAttempted = false;
        let connError: string | null = null;
        if (ep.enabled) {
          if (suppliedSec || suppliedCf) {
            connAttempted = true;
            connected = true;
          } else {
            const transportChanged =
              !sameDest ||
              prev.auth_mode !== ep.auth_mode ||
              (prev.username ?? null) !== (ep.username ?? null) ||
              (prev.cf_access_client_id ?? null) !== (ep.cf_access_client_id ?? null) ||
              Boolean(command.clear_secret);
            if (prev.connected && !transportChanged) {
              connected = true;
            } else {
              connAttempted = true;
              try {
                this.checkHandshake(ep, nextSec, nextCf);
                connected = true;
              } catch (err) {
                connected = false;
                connError = err instanceof Error ? err.message : String(err);
              }
            }
          }
        }

        snapshot.gateways[idx] = {
          ...(sameDest ? prev : createRegisteredGateway(ep, Boolean(nextSec), Boolean(nextCf))),
          display_name: ep.display_name,
          base_http_url: ep.base_http_url,
          default_profile: ep.profile ?? null,
          auth_mode: ep.auth_mode,
          username: ep.username ?? null,
          role_tag: ep.role_tag ?? null,
          cf_access_client_id: ep.cf_access_client_id ?? null,
          awaitingImportCredentials: false,
          has_stored_secret: Boolean(nextSec),
          has_cf_access_secret: Boolean(nextCf),
          enabled: ep.enabled,
          connected,
          connecting: false,
          last_error: connError,
        };
        this.emitSaved(emit, {
          gateway_id: ep.id,
          saved: true,
          connection_attempted: connAttempted,
          connected,
          connection_error: connError,
        });
        emitState();
        return true;
      }

      default:
        return executeMockGatewayAction(
          {
            snapshot,
            keystore: this.keystore,
            checkHandshake: (ep, s, cf) => this.checkHandshake(ep, s, cf),
            emit,
            emitState,
          },
          command,
        );
    }
  }
}
