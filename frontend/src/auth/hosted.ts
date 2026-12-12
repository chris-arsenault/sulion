// Sign-in on the shared Ahara pool's managed login pages, so one Ahara session
// covers every Ahara app. The authorization code is exchanged here, and the
// tokens are stored where amazon-cognito-identity-js keeps a signed-in user:
// refresh, revocation and sign-out then work exactly as after a password
// sign-in, which stays available as the fallback.

import { postOAuthTokenForm } from "../api/client";
import { getAuthRuntimeConfig } from "./config";
import { advanceAuthGeneration, getAuthGeneration } from "./session";
import { storageForGeneration } from "./storage";

const PENDING_KEY = "sulion.hostedSignIn";

type PendingSignIn = { verifier: string; state: string; returnTo: string };

type TokenResponse = { id_token?: string; access_token?: string; refresh_token?: string };

function base64Url(bytes: Uint8Array): string {
  let text = "";
  for (const byte of bytes) text += String.fromCharCode(byte);
  return btoa(text).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

function randomToken(length: number): string {
  return base64Url(crypto.getRandomValues(new Uint8Array(length)));
}

function redirectUri(): string {
  return `${window.location.origin}/`;
}

function hostedConfig() {
  const config = getAuthRuntimeConfig();
  if (!config?.cognitoDomain) return null;
  return { domain: config.cognitoDomain, clientId: config.cognitoClientId };
}

export function isHostedSignInAvailable(): boolean {
  return hostedConfig() != null;
}

export async function beginHostedSignIn(): Promise<void> {
  window.location.assign(await hostedAuthorizeUrl());
}

// Records this browser's PKCE verifier and state, and returns the sign-in page address.
export async function hostedAuthorizeUrl(): Promise<string> {
  const config = hostedConfig();
  if (!config) throw new Error("Ahara sign-in is not configured");
  const verifier = randomToken(32);
  const state = randomToken(16);
  const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(verifier));
  const pending: PendingSignIn = {
    verifier,
    state,
    returnTo: `${window.location.pathname}${window.location.search}${window.location.hash}`,
  };
  sessionStorage.setItem(PENDING_KEY, JSON.stringify(pending));
  const url = new URL(`https://${config.domain}/oauth2/authorize`);
  url.search = new URLSearchParams({
    client_id: config.clientId,
    response_type: "code",
    scope: "openid email profile",
    redirect_uri: redirectUri(),
    state,
    code_challenge: base64Url(new Uint8Array(digest)),
    code_challenge_method: "S256",
  }).toString();
  return url.toString();
}

export function isHostedSignInCallback(): boolean {
  const params = new URLSearchParams(window.location.search);
  return params.has("state") && (params.has("code") || params.has("error"));
}

function takePending(): PendingSignIn | null {
  const saved = sessionStorage.getItem(PENDING_KEY);
  sessionStorage.removeItem(PENDING_KEY);
  if (!saved) return null;
  try {
    return JSON.parse(saved) as PendingSignIn;
  } catch {
    return null;
  }
}

function jwtPayload(token: string): Record<string, unknown> {
  const part = token.split(".")[1] ?? "";
  const json = atob(part.replace(/-/g, "+").replace(/_/g, "/"));
  return JSON.parse(json) as Record<string, unknown>;
}

function storeSession(clientId: string, tokens: Required<TokenResponse>): void {
  const access = jwtPayload(tokens.access_token);
  const username = access.username;
  if (typeof username !== "string" || username === "") {
    throw new Error("Sign-in returned a token without a username");
  }
  const issuedAt = Math.min(Number(access.iat), Number(jwtPayload(tokens.id_token).iat));
  advanceAuthGeneration();
  const storage = storageForGeneration(getAuthGeneration());
  const prefix = `CognitoIdentityServiceProvider.${clientId}`;
  storage.setItem(`${prefix}.${username}.idToken`, tokens.id_token);
  storage.setItem(`${prefix}.${username}.accessToken`, tokens.access_token);
  storage.setItem(`${prefix}.${username}.refreshToken`, tokens.refresh_token);
  storage.setItem(`${prefix}.${username}.clockDrift`, String(Math.floor(Date.now() / 1000) - issuedAt));
  storage.setItem(`${prefix}.LastAuthUser`, username);
}

// Completes the redirect back from the sign-in page. The address bar returns
// to the page the sign-in started from before anything can fail.
export async function completeHostedSignIn(): Promise<void> {
  const params = new URLSearchParams(window.location.search);
  const pending = takePending();
  const returnTo = pending?.returnTo.startsWith("/") ? pending.returnTo : "/";
  window.history.replaceState(null, "", returnTo);
  const config = hostedConfig();
  const code = params.get("code");
  if (!config || !pending || !code || params.get("state") !== pending.state) {
    throw new Error("This sign-in response does not match a sign-in started here. Sign in again.");
  }
  const response = await postOAuthTokenForm(
    `https://${config.domain}/oauth2/token`,
    new URLSearchParams({
      grant_type: "authorization_code",
      client_id: config.clientId,
      code,
      redirect_uri: redirectUri(),
      code_verifier: pending.verifier,
    }),
  );
  if (!response.ok) throw new Error(`Sign-in failed (${response.status}). Sign in again.`);
  const tokens = (await response.json()) as TokenResponse;
  if (!tokens.id_token || !tokens.access_token || !tokens.refresh_token) {
    throw new Error("Sign-in returned incomplete tokens. Sign in again.");
  }
  storeSession(config.clientId, tokens as Required<TokenResponse>);
}

// Ends the Ahara session in this browser as well, so the next sign-in asks
// for credentials again. Call after the local sign-out.
export function endHostedSession(): void {
  const config = hostedConfig();
  if (!config) return;
  const url = new URL(`https://${config.domain}/logout`);
  url.search = new URLSearchParams({ client_id: config.clientId, logout_uri: redirectUri() }).toString();
  window.location.assign(url.toString());
}
