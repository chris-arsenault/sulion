import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { getSessionSnapshot } from "./cognito";
import { completeHostedSignIn, hostedAuthorizeUrl, isHostedSignInCallback } from "./hosted";

const CLIENT_ID = "sulionclient";
const DOMAIN = "auth.example.test";

function jwt(claims: Record<string, unknown>): string {
  const encode = (value: unknown) =>
    btoa(JSON.stringify(value)).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
  return `${encode({ alg: "none" })}.${encode(claims)}.sig`;
}

function tokens() {
  const now = Math.floor(Date.now() / 1000);
  return {
    access_token: jwt({ username: "owner", client_id: CLIENT_ID, token_use: "access", iat: now, exp: now + 300 }),
    id_token: jwt({ "cognito:username": "owner", email: "owner@example.test", aud: CLIENT_ID, iat: now, exp: now + 300 }),
    refresh_token: "refresh-fixture",
  };
}

async function sha256Url(text: string): Promise<string> {
  const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text)));
  let raw = "";
  for (const byte of digest) raw += String.fromCharCode(byte);
  return btoa(raw).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

async function startAndReturn(path: string) {
  window.history.replaceState(null, "", path);
  const authorize = new URL(await hostedAuthorizeUrl());
  const state = authorize.searchParams.get("state") ?? "";
  window.history.replaceState(null, "", `/?code=the-code&state=${state}`);
  return authorize;
}

describe("managed login", () => {
  beforeEach(() => {
    sessionStorage.clear();
    window.__APP_CONFIG__ = { cognitoUserPoolId: "us-east-1_fixture", cognitoClientId: CLIENT_ID, cognitoDomain: DOMAIN };
  });

  afterEach(() => { vi.unstubAllGlobals(); });

  it("sends the browser to the pool with an S256 challenge for its stored verifier", async () => {
    const authorize = await startAndReturn("/");
    expect(authorize.origin).toBe(`https://${DOMAIN}`);
    expect(authorize.pathname).toBe("/oauth2/authorize");
    expect(authorize.searchParams.get("client_id")).toBe(CLIENT_ID);
    expect(authorize.searchParams.get("redirect_uri")).toBe(`${window.location.origin}/`);
    expect(authorize.searchParams.get("code_challenge_method")).toBe("S256");
    const pending = JSON.parse(sessionStorage.getItem("sulion.hostedSignIn") ?? "{}") as { verifier: string };
    expect(authorize.searchParams.get("code_challenge")).toBe(await sha256Url(pending.verifier));
  });

  it("exchanges the code and leaves a session the Cognito SDK reads", async () => {
    await startAndReturn("/repos?tab=plans");
    const verifier = (JSON.parse(sessionStorage.getItem("sulion.hostedSignIn") ?? "{}") as { verifier: string }).verifier;
    const fetchMock = vi.fn().mockResolvedValue(new Response(JSON.stringify(tokens()), { status: 200 }));
    vi.stubGlobal("fetch", fetchMock);

    expect(isHostedSignInCallback()).toBe(true);
    await completeHostedSignIn();

    const [url, init] = fetchMock.mock.calls[0] as [string, RequestInit];
    expect(url).toBe(`https://${DOMAIN}/oauth2/token`);
    const body = new URLSearchParams(String(init.body));
    expect(body.get("grant_type")).toBe("authorization_code");
    expect(body.get("code")).toBe("the-code");
    expect(body.get("code_verifier")).toBe(verifier);
    expect(`${window.location.pathname}${window.location.search}`).toBe("/repos?tab=plans");
    await expect(getSessionSnapshot()).resolves.toMatchObject({ username: "owner", email: "owner@example.test" });
  });

  it("refuses a response whose state this browser did not issue", async () => {
    await startAndReturn("/");
    window.history.replaceState(null, "", "/?code=the-code&state=forged");
    const fetchMock = vi.fn();
    vi.stubGlobal("fetch", fetchMock);

    await expect(completeHostedSignIn()).rejects.toThrow("does not match");
    expect(fetchMock).not.toHaveBeenCalled();
    expect(window.location.search).toBe("");
  });
});
