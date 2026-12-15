import type { CoreCommand, GatewayView } from "../../types/core";
import { isLoopbackGateway } from "../../utils/gateways";

interface GatewayDetailsDrawerProps {
  gateway: GatewayView;
  busy: boolean;
  busyOp: string | null;
  onRunAction: (label: string, cmd: CoreCommand) => Promise<void>;
}

export function GatewayDetailsDrawer({
  gateway: gw,
  busy,
  busyOp,
  onRunAction,
}: GatewayDetailsDrawerProps) {
  return (
    <div className="settings-gw-drawer">
      <div className="settings-kv-grid">
        <div className="settings-kv-item">
          <span className="settings-kv-label">Gateway ID</span>
          <span className="settings-kv-value">{gw.gateway_id}</span>
        </div>
        <div className="settings-kv-item">
          <span className="settings-kv-label">Transport</span>
          <span className="settings-kv-value">
            {isLoopbackGateway(gw) ? "Local Loopback" : "Remote HTTP/WSS"}
          </span>
        </div>
        <div className="settings-kv-item">
          <span className="settings-kv-label">Authentication & Keystore</span>
          <span className="settings-kv-value">
            {gw.auth_mode} · {gw.has_stored_secret ? "Secret stored" : "No stored secret"}
            {gw.cf_access_client_id
              ? ` · CF (${gw.has_cf_access_secret ? "Secret stored" : "No CF secret"})`
              : ""}
          </span>
        </div>
        <div className="settings-kv-item">
          <span className="settings-kv-label">Sessions & Profiles</span>
          <span className="settings-kv-value">
            {gw.direct_chat_count} chats · {gw.group_count} groups · {gw.profiles.length} profiles
          </span>
        </div>
        {gw.instance_id && (
          <div className="settings-kv-item">
            <span className="settings-kv-label">Backend Instance</span>
            <span className="settings-kv-value">{gw.instance_id}</span>
          </div>
        )}
        {gw.identity_words.length > 0 && (
          <div className="settings-kv-item">
            <span className="settings-kv-label">Conduit Identity Words</span>
            <span className="settings-kv-value">{gw.identity_words.join(" ")}</span>
          </div>
        )}
      </div>

      {gw.connected && !gw.rooms_setup_ready && (
        <div className="row-between">
          <span className="meta-text">Multiplayer rooms are not initialized on this node.</span>
          <button
            type="button"
            className="btn"
            disabled={busy}
            onClick={() =>
              void onRunAction("setup-rooms", {
                command: "setup_gateway_multiplayer",
                gateway_id: gw.gateway_id,
              })
            }
          >
            {busyOp === "setup-rooms" ? "Setting up..." : "Setup Rooms"}
          </button>
        </div>
      )}

      {gw.links.length > 0 && (
        <div className="stack" style={{ gap: 6 }}>
          <span className="settings-kv-label">Paired Multiplayer Links</span>
          <div className="row-wrap" style={{ gap: 6 }}>
            {gw.links.map((lk) => (
              <div key={lk.id} className="row" style={{ gap: 4 }}>
                <button
                  type="button"
                  className="btn-subtle-action"
                  disabled={busy}
                  title="Toggle Own Fleet auto-join"
                  onClick={() =>
                    void onRunAction("link-own", {
                      command: "set_gateway_link_own",
                      gateway_id: gw.gateway_id,
                      link_id: lk.id,
                      own: !lk.own_link,
                    })
                  }
                >
                  {lk.name} ({lk.own_link ? "Own Fleet" : lk.status})
                </button>
                <button
                  type="button"
                  className="btn-subtle-action"
                  disabled={busy}
                  aria-label={`Unlink ${lk.name} from ${gw.display_name}`}
                  onClick={() =>
                    void onRunAction("unlink", {
                      command: "unlink_gateway",
                      gateway_id: gw.gateway_id,
                      link_id: lk.id,
                    })
                  }
                >
                  Unlink
                </button>
              </div>
            ))}
          </div>
        </div>
      )}
    </div>
  );
}
