/** Generates an offline geometric SVG avatar data URL for mock Hermes profiles. */
export function createSvgAvatarDataUrl(
  label: string,
  bgTop: string,
  bgBottom: string,
  stroke: string,
): string {
  const safe = label.trim().slice(0, 2).toUpperCase() || "HM";
  const svg = [
    '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 96 96">',
    "<defs>",
    `<linearGradient id="g" x1="0" y1="0" x2="0" y2="1">`,
    `<stop offset="0%" stop-color="${bgTop}"/>`,
    `<stop offset="100%" stop-color="${bgBottom}"/>`,
    "</linearGradient>",
    "</defs>",
    `<rect width="96" height="96" rx="48" fill="url(#g)"/>`,
    `<circle cx="48" cy="48" r="44" fill="none" stroke="${stroke}" stroke-opacity="0.35" stroke-width="2"/>`,
    `<text x="48" y="56" text-anchor="middle" font-family="system-ui,sans-serif" font-size="30" font-weight="650" fill="#eef1f6">${safe}</text>`,
    "</svg>",
  ].join("");
  return `data:image/svg+xml;utf8,${encodeURIComponent(svg)}`;
}

export const MOCK_PROFILE_AVATARS: Record<string, Record<string, string>> = {
  atlas: {
    default: createSvgAvatarDataUrl("M1", "#2b3344", "#1b202b", "#7aaef8"),
    research: createSvgAvatarDataUrl("RS", "#27383a", "#192527", "#6ee7b7"),
  },
  maple: {
    default: createSvgAvatarDataUrl("MR", "#2b3b34", "#1b2621", "#34d399"),
  },
  boreal: {
    default: createSvgAvatarDataUrl("BT", "#362f46", "#231e2e", "#a78bfa"),
  },
};
