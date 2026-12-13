interface GatewayAdvancedFieldsProps {
  isEdit: boolean;
  gatewayIdValue: string;
  roleTag: string;
  defaultProfile: string;
  cfId: string;
  cfSecret: string;
  hasStoredCfSecret: boolean;
  destinationChanged: boolean;
  onChangeGatewayId: (val: string) => void;
  onChangeRoleTag: (val: string) => void;
  onChangeDefaultProfile: (val: string) => void;
  onChangeCfId: (val: string) => void;
  onChangeCfSecret: (val: string) => void;
}

export function GatewayAdvancedFields({
  isEdit,
  gatewayIdValue,
  roleTag,
  defaultProfile,
  cfId,
  cfSecret,
  hasStoredCfSecret,
  destinationChanged,
  onChangeGatewayId,
  onChangeRoleTag,
  onChangeDefaultProfile,
  onChangeCfId,
  onChangeCfSecret,
}: GatewayAdvancedFieldsProps) {
  return (
    <div className="settings-form-grid">
      <label className="settings-field">
        <span className="settings-field-label">Gateway ID</span>
        <input
          aria-label="Gateway ID"
          className="input"
          disabled={isEdit}
          value={gatewayIdValue}
          onChange={(e) => onChangeGatewayId(e.target.value)}
        />
      </label>
      <label className="settings-field">
        <span className="settings-field-label">Role Tag (optional)</span>
        <input
          aria-label="Role Tag"
          className="input"
          placeholder="e.g. macOS Host, Cloud VPS"
          value={roleTag}
          onChange={(e) => onChangeRoleTag(e.target.value)}
        />
      </label>
      <label className="settings-field">
        <span className="settings-field-label">Default Profile (optional)</span>
        <input
          aria-label="Default Profile"
          className="input"
          placeholder="default"
          value={defaultProfile}
          onChange={(e) => onChangeDefaultProfile(e.target.value)}
        />
      </label>
      <label className="settings-field">
        <span className="settings-field-label">CF Access Client ID</span>
        <input
          aria-label="CF Access Client ID"
          className="input"
          autoComplete="off"
          placeholder="Optional CF-Access-Client-Id"
          value={cfId}
          onChange={(e) => onChangeCfId(e.target.value)}
        />
      </label>
      <label className="settings-field">
        <span className="settings-field-label">CF Access Client Secret</span>
        <input
          aria-label="CF Access Client Secret"
          className="input"
          type="password"
          autoComplete="new-password"
          placeholder={
            isEdit && hasStoredCfSecret && !destinationChanged
              ? "Stored in keystore — leave blank to keep"
              : "Optional CF-Access-Client-Secret"
          }
          value={cfSecret}
          onChange={(e) => onChangeCfSecret(e.target.value)}
        />
      </label>
    </div>
  );
}
