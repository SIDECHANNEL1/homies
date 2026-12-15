import type { AppStateSnapshot, IdentityFileId, IdentityFileReadResult, IdentityFileWriteResult } from "../types/core";

// Browser demo fixtures represent the IPC result after the native parser has run.
export class MockIdentityStore {
  readFile(snapshot: AppStateSnapshot, gatewayId: string, profile: string, file: IdentityFileId): IdentityFileReadResult {
    const gateway = snapshot.gateways.find(g => g.gateway_id === gatewayId);
    const agent = gateway?.profiles.find(p => p.name === profile);
    if (gateway?.connected && agent) {
      if (file === "SOUL.md") return { available: true, writable: true, content: agent.soul ?? "" };
      if (gatewayId === "atlas" && profile === "default") {
        if (file === "MEMORY.md") return { available: true, writable: false, content: "Homies desktop runs on Tauri v2 + React 19." };
        if (file === "USER.md") return { available: true, writable: false, content: "Prefers concise summaries." };
      }
    }
    return { available: false, writable: false };
  }

  writeFile(snapshot: AppStateSnapshot, emitState: () => void, gatewayId: string, profile: string, file: IdentityFileId, content: string): IdentityFileWriteResult {
    const gateway = snapshot.gateways.find(g => g.gateway_id === gatewayId);
    const agent = gateway?.profiles.find(p => p.name === profile);
    if (!gateway?.connected || !agent || file !== "SOUL.md") throw new Error(`${file} is unavailable for editing`);
    agent.soul = content;
    emitState();
    return { ok: true, content };
  }
}
