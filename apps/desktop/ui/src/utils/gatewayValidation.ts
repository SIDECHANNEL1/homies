import type { GatewayAuthMode } from "../types/core";

export type BaseUrlValidation =
  | { ok: true; normalizedUrl: string; canonicalDestination: string; isLoopback: boolean }
  | { ok: false; error: string; isConduitLink?: boolean };

export type ConduitUriPreview =
  | {
      ok: true;
      baseHttpUrl: string;
      canonicalDestination: string;
      username: string | null;
      authMode: GatewayAuthMode;
      hasSecret: boolean;
    }
  | { ok: false; error: string };

function hasControlChars(value: string): boolean {
  for (let i = 0; i < value.length; i += 1) {
    const code = value.charCodeAt(i);
    if (code < 32 || code === 127) return true;
  }
  return false;
}

function authorityHasUserinfo(trimmed: string): boolean {
  const schemeSep = trimmed.indexOf("://");
  if (schemeSep < 0) return false;
  const rest = trimmed.slice(schemeSep + 3);
  const authority = rest.split(/[/?#]/)[0] ?? "";
  return authority.includes("@");
}

function isLoopbackHost(hostname: string): boolean {
  const clean = hostname.replace(/^\[|\]$/g, "").toLowerCase();
  return clean === "localhost" || clean === "127.0.0.1" || clean === "::1" || clean.startsWith("127.");
}

/**
 * Validate a gateway base HTTP(S) URL using the same strict rules as `homies-hermes`,
 * never echoing the raw input string or any embedded secrets in error messages.
 */
export function validateGatewayBaseUrl(raw: string): BaseUrlValidation {
  const trimmed = raw.trim();
  if (!trimmed) {
    return {
      ok: false,
      error: "Enter a gateway URL (for example, https://node.example.com or http://127.0.0.1:9120).",
    };
  }
  if (/^conduit:\/\//i.test(trimmed)) {
    return {
      ok: false,
      isConduitLink: true,
      error: "This looks like a Conduit deep link. Use Import Link instead of Base URL.",
    };
  }
  if (hasControlChars(trimmed)) {
    return { ok: false, error: "Gateway URL must not contain control characters." };
  }
  if (authorityHasUserinfo(trimmed)) {
    return {
      ok: false,
      error: "Gateway URL must not embed credentials (user:password@). Use the authentication fields below.",
    };
  }

  let parsed: URL;
  try {
    parsed = new URL(trimmed);
  } catch {
    return {
      ok: false,
      error: "Enter a valid HTTP or HTTPS gateway URL including the scheme (http:// or https://).",
    };
  }

  if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
    return { ok: false, error: "Gateway URL must use http:// or https://." };
  }
  if (!parsed.hostname) {
    return { ok: false, error: "Gateway URL must include a hostname." };
  }
  if (parsed.username || parsed.password) {
    return {
      ok: false,
      error: "Gateway URL must not embed credentials. Use the authentication fields below.",
    };
  }
  if (parsed.search || parsed.hash || trimmed.includes("?") || trimmed.includes("#")) {
    return {
      ok: false,
      error: "Gateway URL must not include query parameters (?) or fragments (#).",
    };
  }

  const scheme = parsed.protocol === "https:" ? "https" : "http";
  const host = parsed.hostname.toLowerCase();
  const port = parsed.port || (scheme === "https" ? "443" : "80");
  const path = parsed.pathname.replace(/\/+$/, "");
  const canonicalDestination = `${scheme}://${host}:${port}${path}`;

  return {
    ok: true,
    normalizedUrl: trimmed,
    canonicalDestination,
    isLoopback: isLoopbackHost(host),
  };
}

export function canonicalDestinationOrNull(raw: string): string | null {
  const res = validateGatewayBaseUrl(raw);
  return res.ok ? res.canonicalDestination : null;
}

export function sameGatewayDestination(urlA: string, urlB: string): boolean {
  const a = canonicalDestinationOrNull(urlA);
  const b = canonicalDestinationOrNull(urlB);
  return a !== null && b !== null && a === b;
}

export function slugifyGatewayId(raw: string): string {
  const slug = raw
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9-]+/g, "-")
    .replace(/-+/g, "-")
    .replace(/^-|-$/g, "");
  return slug || "gateway";
}

export function ensureUniqueSlug(base: string, existingIds: Iterable<string>): string {
  const taken = new Set(Array.from(existingIds, (s) => s.toLowerCase()));
  const cleanBase = slugifyGatewayId(base);
  if (!taken.has(cleanBase)) return cleanBase;
  for (let i = 2; i <= 500; i += 1) {
    const candidate = `${cleanBase}-${i}`;
    if (!taken.has(candidate)) return candidate;
  }
  return `${cleanBase}-${taken.size + 1}`;
}

function ensureUniqueLabel(base: string, existingLabels: Iterable<string>): string {
  const taken = new Set(Array.from(existingLabels, (s) => s.trim().toLowerCase()));
  const trimmed = base.trim() || "Gateway";
  if (!taken.has(trimmed.toLowerCase())) return trimmed;
  for (let i = 2; i <= 500; i += 1) {
    const candidate = `${trimmed} ${i}`;
    if (!taken.has(candidate.toLowerCase())) return candidate;
  }
  return `${trimmed} ${taken.size + 1}`;
}

/**
 * Derive an automatic, collision-free Gateway ID and Display Name from a candidate URL.
 */
export function deriveUniqueGatewayIdentity(
  rawUrl: string,
  existingIds: Iterable<string>,
  existingLabels: Iterable<string>,
): { id: string; label: string } {
  const trimmed = rawUrl.trim();
  let parsed: URL | null = null;
  try {
    parsed = new URL(trimmed);
  } catch {
    parsed = null;
  }

  if (!parsed || !parsed.hostname) {
    return {
      id: ensureUniqueSlug("gateway", existingIds),
      label: ensureUniqueLabel("Hermes Gateway", existingLabels),
    };
  }

  const host = parsed.hostname.replace(/^\[|\]$/g, "");
  if (isLoopbackHost(host)) {
    const portSuffix = parsed.port ? `-${parsed.port}` : "";
    const labelSuffix = parsed.port ? ` (${parsed.port})` : "";
    return {
      id: ensureUniqueSlug(`local${portSuffix}`, existingIds),
      label: ensureUniqueLabel(`Local Hermes${labelSuffix}`, existingLabels),
    };
  }

  if (/^\d+\.\d+\.\d+\.\d+$/.test(host) || host.includes(":")) {
    const slug = slugifyGatewayId(`node-${host}`);
    return {
      id: ensureUniqueSlug(slug, existingIds),
      label: ensureUniqueLabel(`Node ${host}`, existingLabels),
    };
  }

  const primary = host.split(".")[0] || "gateway";
  const titled = primary.charAt(0).toUpperCase() + primary.slice(1);
  return {
    id: ensureUniqueSlug(primary, existingIds),
    label: ensureUniqueLabel(titled, existingLabels),
  };
}

/**
 * Parse a `conduit://connect?...` deep link into non-secret preview fields,
 * never echoing the raw URI or embedded secrets in error messages.
 */
export function previewConduitConnectUri(raw: string): ConduitUriPreview {
  const trimmed = raw.trim();
  if (!trimmed) {
    return { ok: false, error: "Paste a conduit://connect?... deep link." };
  }
  if (hasControlChars(trimmed)) {
    return { ok: false, error: "Deep link must not contain control characters." };
  }
  if (authorityHasUserinfo(trimmed)) {
    return { ok: false, error: "Deep link must not embed authority credentials." };
  }
  if (!/^conduit:\/\/connect(?:\?|$|\/)/i.test(trimmed)) {
    return { ok: false, error: "Expected a conduit://connect?... deep link." };
  }
  if (trimmed.includes("#")) {
    return { ok: false, error: "Deep link must not contain URL fragments (#)." };
  }

  const httpEquivalent = trimmed.replace(/^conduit:\/\//i, "http://");
  let parsed: URL;
  try {
    parsed = new URL(httpEquivalent);
  } catch {
    return { ok: false, error: "Malformed conduit://connect deep link." };
  }

  if (parsed.hostname.toLowerCase() !== "connect" || (parsed.pathname !== "/" && parsed.pathname !== "")) {
    return { ok: false, error: "Deep link must target conduit://connect?url=..." };
  }

  const rawTarget = (parsed.searchParams.get("url") ?? parsed.searchParams.get("address") ?? "").trim();
  if (!rawTarget) {
    return { ok: false, error: "Deep link is missing the required 'url' parameter." };
  }

  const urlCheck = validateGatewayBaseUrl(rawTarget);
  if (!urlCheck.ok) {
    return { ok: false, error: `Invalid target URL in deep link: ${urlCheck.error}` };
  }

  const username =
    (parsed.searchParams.get("username") ?? parsed.searchParams.get("user") ?? "").trim() || null;
  const password = parsed.searchParams.get("password") ?? parsed.searchParams.get("pass") ?? "";
  const token = (parsed.searchParams.get("token") ?? "").trim();
  const hasSecret = Boolean(password || token);
  const authMode: GatewayAuthMode = username ? "password" : !password && token ? "token" : "auto";

  return {
    ok: true,
    baseHttpUrl: urlCheck.normalizedUrl,
    canonicalDestination: urlCheck.canonicalDestination,
    username,
    authMode,
    hasSecret,
  };
}

/**
 * Scrub any candidate secrets, query tokens, socket tickets, and `conduit://` URIs from UI error strings.
 */
export function redactUiError(
  rawMessage: string,
  secrets: Array<string | null | undefined> = [],
): string {
  let out = rawMessage;
  for (const sec of secrets) {
    const clean = sec?.trim();
    if (clean) {
      out = out.split(clean).join("[REDACTED]");
    }
  }
  out = out.replace(/conduit:\/\/[^\s'")]+/gi, "conduit://[REDACTED]");
  out = out.replace(/hermes-gateway-ticket\.[^\s,'")]+/gi, "hermes-gateway-ticket.[REDACTED]");
  out = out.replace(
    /\b(ticket|token|password|pass|secret|cf_access_client_secret)=([^&\s'")#]+)/gi,
    "$1=[REDACTED]",
  );
  return out;
}
