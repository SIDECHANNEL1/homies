import { useState } from "react";
import type { CoreCommand, GatewayView, SettingsSection } from "../types/core";
import { SettingsView } from "./SettingsView";

interface GatewayManagerModalProps {
  open: boolean;
  gateways: GatewayView[];
  onClose: () => void;
  onDispatch: (command: CoreCommand) => Promise<void>;
}

/**
 * Compatibility adapter delegating legacy `GatewayManagerModal` callers to `SettingsView`.
 */
export function GatewayManagerModal({
  open,
  gateways,
  onClose,
  onDispatch,
}: GatewayManagerModalProps) {
  const [section, setSection] = useState<SettingsSection>("gateways");

  return (
    <SettingsView
      open={open}
      section={section}
      onSelectSection={setSection}
      gateways={gateways}
      theme="dark"
      renderMode="standard"
      supportsLiquidGlass={false}
      motionPreference="system"
      transparencyPreference="system"
      lastGatewayTest={null}
      lastGatewaySave={null}
      onClearGatewayTest={() => {}}
      onClearGatewaySave={() => {}}
      onSelectTheme={() => {}}
      onToggleRenderMode={() => {}}
      onChangeMotionPreference={() => {}}
      onChangeTransparencyPreference={() => {}}
      onClose={onClose}
      onDispatchLocal={onDispatch}
    />
  );
}
