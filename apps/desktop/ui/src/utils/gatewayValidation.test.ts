import { describe, expect, it } from "vitest";
import {
  deriveUniqueGatewayIdentity,
  previewConduitConnectUri,
  redactUiError,
  sameGatewayDestination,
  validateGatewayBaseUrl,
} from "./gatewayValidation";

describe("gatewayValidation", () => {
  it("rejects embedded credentials, query strings, fragments, and invalid schemes without echoing secrets", () => {
    const secret = "SuperSensitiveValue987";
    const invalidInputs = [
      `https://admin:${secret}@node.example.com`,
      `http://operator@127.0.0.1:9120`,
      `https://node.example.com?token=${secret}`,
      `https://node.example.com/api#${secret}`,
      `conduit://connect?url=https://node.example.com&password=${secret}`,
      `not a url ${secret}`,
      `ftp://node.example.com`,
    ];

    for (const raw of invalidInputs) {
      const res = validateGatewayBaseUrl(raw);
      expect(res.ok).toBe(false);
      if (!res.ok) {
        expect(res.error).not.toContain(secret);
        expect(res.error).not.toContain(raw);
      }
    }

    const valid = validateGatewayBaseUrl("https://Node.Example.com:443/gateway/");
    expect(valid.ok).toBe(true);
    if (valid.ok) {
      expect(valid.canonicalDestination).toBe("https://node.example.com:443/gateway");
      expect(valid.isLoopback).toBe(false);
    }
  });

  it("compares canonical destinations across schemes, ports, and paths", () => {
    expect(sameGatewayDestination("https://NODE.example.com/", "https://node.example.com:443")).toBe(
      true,
    );
    expect(sameGatewayDestination("https://node.example.com", "http://node.example.com")).toBe(
      false,
    );
    expect(
      sameGatewayDestination("https://node.example.com", "https://node.example.com:8443"),
    ).toBe(false);
    expect(
      sameGatewayDestination("https://node.example.com/a", "https://node.example.com/b"),
    ).toBe(false);
  });

  it("derives collision-free gateway IDs and labels", () => {
    const first = deriveUniqueGatewayIdentity(
      "https://maple.example",
      ["atlas", "maple"],
      ["atlas", "Maple"],
    );
    expect(first).toEqual({ id: "maple-2", label: "Maple 2" });

    const loopback = deriveUniqueGatewayIdentity("http://127.0.0.1:9120", ["local-9120"], []);
    expect(loopback.id).toBe("local-9120-2");
    expect(loopback.label).toBe("Local Hermes (9120)");
  });

  it("previews conduit://connect URIs safely and never echoes raw URIs on parse failure", () => {
    const secret = "HiddenDeepLinkSecret123";
    const badLinks = [
      `conduit://connect?password=${secret}`,
      `conduit://user:${secret}@connect?url=https://node.example.com`,
      `conduit://connect?url=https://u:${secret}@node.example.com`,
      `conduit://connect?url=https://node.example.com%3Ftok%3D${secret}`,
      `https://wrong.scheme/connect?password=${secret}`,
    ];

    for (const bad of badLinks) {
      const res = previewConduitConnectUri(bad);
      expect(res.ok).toBe(false);
      if (!res.ok) {
        expect(res.error).not.toContain(secret);
        expect(res.error).not.toContain(bad);
      }
    }

    const okPw = previewConduitConnectUri(
      `conduit://connect?url=https%3A%2F%2Falpha.example.com&username=ops&password=${secret}`,
    );
    expect(okPw.ok).toBe(true);
    if (okPw.ok) {
      expect(okPw.baseHttpUrl).toBe("https://alpha.example.com");
      expect(okPw.authMode).toBe("password");
      expect(okPw.username).toBe("ops");
      expect(okPw.hasSecret).toBe(true);
      expect(JSON.stringify(okPw)).not.toContain(secret);
    }

    const okTok = previewConduitConnectUri(
      `conduit://connect?url=https%3A%2F%2Falpha.example.com&token=${secret}`,
    );
    expect(okTok.ok).toBe(true);
    if (okTok.ok) {
      expect(okTok.authMode).toBe("token");
      expect(okTok.hasSecret).toBe(true);
    }
  });

  it("redacts secrets, query tokens, socket tickets, and conduit links from UI errors", () => {
    const msg = redactUiError(
      "failed ws://127.0.0.1:9/api/ws?token=TokA&ticket=TktB via conduit://connect?password=PwC and CustomSecD",
      ["CustomSecD"],
    );
    expect(msg).not.toContain("TokA");
    expect(msg).not.toContain("TktB");
    expect(msg).not.toContain("PwC");
    expect(msg).not.toContain("CustomSecD");
  });
});
