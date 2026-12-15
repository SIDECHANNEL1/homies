import { useMemo, useState, type FormEvent } from "react";
import type { CoreCommand } from "../../types/core";
import {
  previewConduitConnectUri,
  redactUiError,
  slugifyGatewayId,
} from "../../utils/gatewayValidation";

interface GatewayImportPanelProps {
  initialUri?: string;
  existingIds: string[];
  onCancel: () => void;
  onSuccess: () => void;
  onDispatchLocal: (command: CoreCommand) => Promise<void>;
}

export function GatewayImportPanel({
  initialUri = "",
  existingIds,
  onCancel,
  onSuccess,
  onDispatchLocal,
}: GatewayImportPanelProps) {
  const [conduitUri, setConduitUri] = useState(initialUri);
  const [revealUri, setRevealUri] = useState(false);
  const [displayName, setDisplayName] = useState("");
  const [gatewayId, setGatewayId] = useState("");
  const [customIdTouched, setCustomIdTouched] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const uriPreview = useMemo(
    () => (conduitUri.trim() ? previewConduitConnectUri(conduitUri) : null),
    [conduitUri],
  );

  const handleSubmit = async (e: FormEvent) => {
    e.preventDefault();
    const preview = previewConduitConnectUri(conduitUri);
    if (!preview.ok) {
      setError(preview.error);
      return;
    }
    const explicitId = customIdTouched ? gatewayId.trim() : "";
    if (explicitId && existingIds.includes(explicitId)) {
      setError(`Gateway ID '${explicitId}' already exists.`);
      return;
    }
    setError(null);
    setBusy(true);
    try {
      await onDispatchLocal({
        command: "import_conduit_uri",
        uri: conduitUri.trim(),
        gateway_id: explicitId || undefined,
        display_name: displayName.trim() || undefined,
      });
      setConduitUri("");
      onSuccess();
    } catch (err) {
      const raw = err instanceof Error ? err.message : String(err);
      setError(redactUiError(raw, [conduitUri]));
    } finally {
      setBusy(false);
    }
  };

  return (
    <form
      className="settings-form-panel"
      aria-label="Import Conduit Deep Link"
      onSubmit={(e) => void handleSubmit(e)}
    >
      <div className="row-between">
        <strong>Import Conduit Deep Link</strong>
        <span className="status-tag">conduit://connect</span>
      </div>

      {error && (
        <div className="settings-notice error" role="alert">
          <span>{error}</span>
        </div>
      )}

      <label className="settings-field">
        <span className="settings-field-label">Conduit Connect Link</span>
        <div className="row" style={{ gap: 6 }}>
          <input
            autoFocus
            aria-label="Conduit connect URI"
            className="input"
            type={revealUri ? "text" : "password"}
            autoComplete="off"
            spellCheck={false}
            placeholder="conduit://connect?url=https://..."
            value={conduitUri}
            onChange={(e) => {
              setConduitUri(e.target.value);
              setError(null);
            }}
          />
          <button type="button" className="btn" onClick={() => setRevealUri((v) => !v)}>
            {revealUri ? "Hide" : "Show"}
          </button>
        </div>
        <span className="settings-field-hint">
          Embedded link credentials remain masked and are stored only after connection succeeds.
        </span>
      </label>

      {uriPreview && uriPreview.ok && (
        <div className="settings-notice" role="status">
          <span>
            Target: <code>{uriPreview.baseHttpUrl}</code> · Auth: {uriPreview.authMode}
            {uriPreview.username ? ` (${uriPreview.username})` : ""}
            {uriPreview.hasSecret ? " · Credentials included" : ""}
          </span>
        </div>
      )}

      <div className="settings-form-grid">
        <label className="settings-field">
          <span className="settings-field-label">Display Name (optional)</span>
          <input
            aria-label="Import display name"
            className="input"
            placeholder="Auto-derived from host"
            value={displayName}
            onChange={(e) => setDisplayName(e.target.value)}
          />
        </label>
        <label className="settings-field">
          <span className="settings-field-label">Gateway ID (optional)</span>
          <input
            aria-label="Import gateway ID"
            className="input"
            placeholder="Auto-unique slug"
            value={gatewayId}
            onChange={(e) => {
              setCustomIdTouched(true);
              setGatewayId(slugifyGatewayId(e.target.value));
            }}
          />
        </label>
      </div>

      <div className="row" style={{ justifyContent: "flex-end", gap: 8 }}>
        <button type="button" className="btn" disabled={busy} onClick={onCancel}>
          Cancel
        </button>
        <button
          type="submit"
          className="btn btn-accent"
          disabled={busy || !conduitUri.trim()}
        >
          {busy ? "Importing & Connecting..." : "Import & Connect"}
        </button>
      </div>
    </form>
  );
}
