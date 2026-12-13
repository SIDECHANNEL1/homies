interface ActionIconProps {
  size?: number;
  className?: string;
}

export function IconPhone({ size = 15, className }: ActionIconProps) {
  return (
    <svg width={size} height={size} viewBox="0 0 20 20" fill="none" className={className} aria-hidden="true">
      <path
        d="M4.6 3.5h2.7l1.2 3.3-1.6 1.4a10.4 10.4 0 0 0 4.9 4.9l1.4-1.6 3.3 1.2v2.7a1.5 1.5 0 0 1-1.6 1.5A12.3 12.3 0 0 1 3.1 5.1 1.5 1.5 0 0 1 4.6 3.5Z"
        stroke="currentColor"
        strokeWidth="1.55"
        strokeLinejoin="round"
      />
    </svg>
  );
}

export function IconPhoneOff({ size = 16, className }: ActionIconProps) {
  return (
    <svg width={size} height={size} viewBox="0 0 20 20" fill="none" className={className} aria-hidden="true">
      <path
        d="M3.2 12.6c3.8-3.4 9.8-3.4 13.6 0l.8.8a1.4 1.4 0 0 1 0 2l-1.5 1.3a1.4 1.4 0 0 1-1.9-.1l-1.5-1.5a1 1 0 0 0-1-.2c-1.1.3-2.3.3-3.4 0a1 1 0 0 0-1 .2l-1.5 1.5a1.4 1.4 0 0 1-1.9.1L2.4 15.4a1.4 1.4 0 0 1 0-2l.8-.8Z"
        stroke="currentColor"
        strokeWidth="1.55"
        strokeLinejoin="round"
      />
    </svg>
  );
}

export function IconMic({ size = 16, className }: ActionIconProps) {
  return (
    <svg width={size} height={size} viewBox="0 0 20 20" fill="none" className={className} aria-hidden="true">
      <rect x="7.5" y="3" width="5" height="8.5" rx="2.5" stroke="currentColor" strokeWidth="1.55" />
      <path d="M5 9.8a5 5 0 0 0 10 0M10 14.8V17.2M7.5 17.2h5" stroke="currentColor" strokeWidth="1.55" strokeLinecap="round" />
    </svg>
  );
}

export function IconMicOff({ size = 16, className }: ActionIconProps) {
  return (
    <svg width={size} height={size} viewBox="0 0 20 20" fill="none" className={className} aria-hidden="true">
      <path d="M7.5 7.2V5.5a2.5 2.5 0 0 1 5 0v3.3M5 9.8a5 5 0 0 0 8.2 3.8M10 14.8v2.4M3.5 3.5l13 13" stroke="currentColor" strokeWidth="1.55" strokeLinecap="round" />
    </svg>
  );
}

export function IconVolume({ size = 16, className }: ActionIconProps) {
  return (
    <svg width={size} height={size} viewBox="0 0 20 20" fill="none" className={className} aria-hidden="true">
      <path d="M3.5 8.2h3l4-3.4v10.4l-4-3.4h-3V8.2Z" stroke="currentColor" strokeWidth="1.55" strokeLinejoin="round" />
      <path d="M13.5 7.3a4 4 0 0 1 0 5.4M15.6 5.3a6.8 6.8 0 0 1 0 9.4" stroke="currentColor" strokeWidth="1.55" strokeLinecap="round" />
    </svg>
  );
}

export function IconActivity({ size = 15, className }: ActionIconProps) {
  return (
    <svg width={size} height={size} viewBox="0 0 20 20" fill="none" className={className} aria-hidden="true">
      <path d="M2.5 10.5h3.2l2.1-5.2 3.4 9.4 2.3-4.2h4" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" />
    </svg>
  );
}

export function IconEdit({ size = 14, className }: ActionIconProps) {
  return (
    <svg width={size} height={size} viewBox="0 0 20 20" fill="none" className={className} aria-hidden="true">
      <path d="M13.6 3.9l2.5 2.5-8.9 8.9-3.3.8.8-3.3 8.9-8.9Z" stroke="currentColor" strokeWidth="1.5" strokeLinejoin="round" />
    </svg>
  );
}

export function IconSparkles({ size = 13, className }: ActionIconProps) {
  return (
    <svg width={size} height={size} viewBox="0 0 20 20" fill="none" className={className} aria-hidden="true">
      <path d="M10 2.8l1.4 4.1 4.1 1.4-4.1 1.4L10 13.8l-1.4-4.1-4.1-1.4 4.1-1.4L10 2.8Z" stroke="currentColor" strokeWidth="1.45" strokeLinejoin="round" />
      <path d="M15.5 13l.7 1.8 1.8.7-1.8.7-.7 1.8-.7-1.8-1.8-.7 1.8-.7.7-1.8Z" stroke="currentColor" strokeWidth="1.25" strokeLinejoin="round" />
    </svg>
  );
}

export function IconTerminal({ size = 13, className }: ActionIconProps) {
  return (
    <svg width={size} height={size} viewBox="0 0 20 20" fill="none" className={className} aria-hidden="true">
      <rect x="3" y="4" width="14" height="12" rx="2.2" stroke="currentColor" strokeWidth="1.5" />
      <path d="M6.5 8l2.5 2-2.5 2M10.5 12h3" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" />
    </svg>
  );
}

export function IconSettings({ size = 16, className }: ActionIconProps) {
  return (
    <svg width={size} height={size} viewBox="0 0 20 20" fill="none" className={className} aria-hidden="true">
      <path d="M3.5 6h13M3.5 10h13M3.5 14h13" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" />
      <circle cx="7.2" cy="6" r="1.8" fill="var(--bg-elevated, currentColor)" stroke="currentColor" strokeWidth="1.5" />
      <circle cx="13" cy="10" r="1.8" fill="var(--bg-elevated, currentColor)" stroke="currentColor" strokeWidth="1.5" />
      <circle cx="8.8" cy="14" r="1.8" fill="var(--bg-elevated, currentColor)" stroke="currentColor" strokeWidth="1.5" />
    </svg>
  );
}

export function IconRefresh({ size = 14, className }: ActionIconProps) {
  return (
    <svg width={size} height={size} viewBox="0 0 20 20" fill="none" className={className} aria-hidden="true">
      <path
        d="M15.8 8.2A6 6 0 0 0 5.1 6.4L3.8 7.8M4.2 11.8a6 6 0 0 0 10.7 1.8l1.3-1.4"
        stroke="currentColor"
        strokeWidth="1.55"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
      <path d="M3.6 4.6v3.3h3.3M16.4 15.4v-3.3h-3.3" stroke="currentColor" strokeWidth="1.55" strokeLinecap="round" strokeLinejoin="round" />
    </svg>
  );
}

export function IconLink({ size = 14, className }: ActionIconProps) {
  return (
    <svg width={size} height={size} viewBox="0 0 20 20" fill="none" className={className} aria-hidden="true">
      <path
        d="M8.4 11.6a3.4 3.4 0 0 0 4.8 0l2.1-2.1a3.4 3.4 0 0 0-4.8-4.8L9.3 5.9M11.6 8.4a3.4 3.4 0 0 0-4.8 0l-2.1 2.1a3.4 3.4 0 1 0 4.8 4.8l1.2-1.2"
        stroke="currentColor"
        strokeWidth="1.55"
        strokeLinecap="round"
      />
    </svg>
  );
}

export function IconTrash({ size = 14, className }: ActionIconProps) {
  return (
    <svg width={size} height={size} viewBox="0 0 20 20" fill="none" className={className} aria-hidden="true">
      <path d="M4.2 5.8h11.6M7.6 5.8V4.4c0-.6.5-1.1 1.1-1.1h2.6c.6 0 1.1.5 1.1 1.1v1.4M6 5.8l.7 9.6c.05.7.65 1.2 1.35 1.2h3.9c.7 0 1.3-.5 1.35-1.2L14 5.8" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" />
    </svg>
  );
}
