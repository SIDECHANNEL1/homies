import { useState, type FormEvent } from "react";
import type { CoreCommand } from "../../types/core";
import { redactUiError } from "../../utils/gatewayValidation";

interface SecuritySectionProps {
  searchQuery: string;
  onCloseSettings: () => void;
  onDispatchLocal: (command: CoreCommand) => Promise<void>;
}

const MIN_PASSCODE_LENGTH = 6;

export function SecuritySection({
  searchQuery,
  onCloseSettings,
  onDispatchLocal,
}: SecuritySectionProps) {
  const [passcode, setPasscode] = useState("");
  const [confirmPasscode, setConfirmPasscode] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [statusMessage, setStatusMessage] = useState<string | null>(null);

  const q = searchQuery.trim().toLowerCase();
  const matches = (text: string) => !q || text.toLowerCase().includes(q);
  const showLock = matches("lock passcode argon2 encryption security vault keychain keystore");

  if (!showLock) {
    return (
      <div className="settings-notice">
        <span>No Security settings match &ldquo;{searchQuery.trim()}&rdquo;.</span>
      </div>
    );
  }

  const handleSavePasscode = async (e: FormEvent) => {
    e.preventDefault();
    setStatusMessage(null);
    if (passcode.length < MIN_PASSCODE_LENGTH) {
      setError(`Passcode must be at least ${MIN_PASSCODE_LENGTH} characters.`);
      return;
    }
    if (passcode !== confirmPasscode) {
      setError("Passcode confirmation does not match.");
      return;
    }
    setError(null);
    setBusy(true);
    try {
      await onDispatchLocal({ command: "set_passcode", passcode });
      setPasscode("");
      setConfirmPasscode("");
      setStatusMessage("Workspace passcode updated.");
    } catch (err) {
      const raw = err instanceof Error ? err.message : String(err);
      setError(redactUiError(raw, [passcode, confirmPasscode]));
    } finally {
      setBusy(false);
    }
  };

  const handleLockNow = async () => {
    setBusy(true);
    setError(null);
    try {
      await onDispatchLocal({ command: "lock_app" });
      onCloseSettings();
    } catch (err) {
      const raw = err instanceof Error ? err.message : String(err);
      setError(redactUiError(raw));
    } finally {
      setBusy(false);
    }
  };

  return (
    <>
      <section className="settings-group" aria-label="Workspace Lock">
        <div className="settings-group-header">
          <h3 className="settings-group-title">Workspace Lock & Keystore</h3>
        </div>
        <div className="settings-card">
          <div className="settings-row">
            <div className="settings-row-copy">
              <span className="settings-row-title">Lock Homies Immediately</span>
              <span className="settings-row-desc">
                Suspends UI access to conversations and gateway controls until unlocked.
              </span>
            </div>
            <div className="settings-row-control">
              <button
                type="button"
                className="btn"
                disabled={busy}
                onClick={() => void handleLockNow()}
              >
                Lock Workspace
              </button>
            </div>
          </div>

          <div className="settings-row">
            <div className="settings-row-copy">
              <span className="settings-row-title">Credential Storage Isolation</span>
              <span className="settings-row-desc">
                Gateway passwords, bearer tokens, and Cloudflare Access secrets are stored only in
                the OS keystore after verified handshakes and never enter UI snapshots or browser
                storage.
              </span>
            </div>
            <div className="settings-row-control">
              <span className="status-tag ok">KEYSTORE ONLY</span>
            </div>
          </div>
        </div>
      </section>

      <section className="settings-group" aria-label="App Passcode">
        <div className="settings-group-header">
          <h3 className="settings-group-title">Passcode Protection</h3>
        </div>
        <form className="settings-form-panel" onSubmit={(e) => void handleSavePasscode(e)}>
          {error && (
            <div className="settings-notice error" role="alert">
              <span>{error}</span>
            </div>
          )}
          {statusMessage && (
            <div className="settings-notice ok" role="status">
              <span>{statusMessage}</span>
            </div>
          )}
          <div className="settings-form-grid">
            <label className="settings-field">
              <span className="settings-field-label">New Passcode</span>
              <input
                aria-label="New passcode"
                className="input"
                type="password"
                autoComplete="new-password"
                placeholder={`At least ${MIN_PASSCODE_LENGTH} characters`}
                value={passcode}
                onChange={(e) => setPasscode(e.target.value)}
              />
            </label>
            <label className="settings-field">
              <span className="settings-field-label">Confirm Passcode</span>
              <input
                aria-label="Confirm passcode"
                className="input"
                type="password"
                autoComplete="new-password"
                placeholder="Re-enter passcode"
                value={confirmPasscode}
                onChange={(e) => setConfirmPasscode(e.target.value)}
              />
            </label>
          </div>
          <div className="row" style={{ justifyContent: "flex-end" }}>
            <button
              type="submit"
              className="btn btn-accent"
              disabled={busy || !passcode || !confirmPasscode}
            >
              {busy ? "Updating..." : "Save Passcode"}
            </button>
          </div>
        </form>
      </section>
    </>
  );
}
