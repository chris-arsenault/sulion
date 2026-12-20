import {
  CognitoUser,
  CognitoUserPool,
  type CognitoUserSession,
} from "amazon-cognito-identity-js";

import { getAuthRuntimeConfig } from "./config";
import { advanceAuthGeneration, AuthenticationRequiredError, getAuthGeneration } from "./session";
import { storageForGeneration } from "./storage";

export type SessionSnapshot = {
  accessToken: string;
  email: string | null;
  username: string | null;
};

let cachedPool: CognitoUserPool | null = null;
let cachedPoolKey: string | null = null;
let pending: { generation: number; rejectedToken?: string; promise: Promise<CognitoUserSession | null> } | null = null;
const REFRESH_MARGIN_SECONDS = 60;

function getPool(): CognitoUserPool | null {
  const config = getAuthRuntimeConfig();
  if (!config) return null;
  const key = `${config.cognitoUserPoolId}:${config.cognitoClientId}:${getAuthGeneration()}`;
  if (!cachedPool || cachedPoolKey !== key) {
    cachedPool = new CognitoUserPool({
      UserPoolId: config.cognitoUserPoolId,
      ClientId: config.cognitoClientId,
      Storage: storageForGeneration(getAuthGeneration()),
    });
    cachedPoolKey = key;
  }
  return cachedPool;
}

export function isAuthConfigured(): boolean {
  return getPool() != null;
}

export function getCurrentUser(): CognitoUser | null {
  return getPool()?.getCurrentUser() ?? null;
}

function sessionError(err: Error): Error {
  const code = (err as Error & { code?: string }).code ?? err.name;
  const missingCredentials = [
    "Username is null. Cannot retrieve a new session",
    "Cannot retrieve a new session. Please authenticate.",
    "Local storage is missing an ID Token, Please authenticate",
  ].includes(err.message);
  return missingCredentials || code === "NotAuthorizedException" || code === "UserNotFoundException"
    ? new AuthenticationRequiredError() : err;
}

async function loadSession(rejectedToken?: string): Promise<CognitoUserSession | null> {
  const user = getCurrentUser();
  if (!user) return null;
  const session = await new Promise<CognitoUserSession | null>((resolve, reject) => {
    user.getSession((err: Error | null, session: CognitoUserSession | null) => {
      if (err) {
        reject(sessionError(err));
        return;
      }
      if (!session?.isValid()) {
        reject(new Error("Token refresh returned no usable session"));
        return;
      }
      resolve(session);
    });
  });
  if (!session) return null;
  const token = session.getAccessToken();
  // Leave time before the SDK's drift-adjusted expiry for requests and ticket
  // handshakes that may still be in flight when the server checks the token.
  const clockDrift = (session as CognitoUserSession & { getClockDrift(): number }).getClockDrift();
  const nearExpiry = token.getExpiration() <= Date.now() / 1000 - clockDrift + REFRESH_MARGIN_SECONDS;
  if (!nearExpiry && token.getJwtToken() !== rejectedToken) return session;
  return new Promise((resolve, reject) => {
    user.refreshSession(session.getRefreshToken(), (err, refreshed) => {
      if (err) reject(sessionError(err));
      else if (!refreshed?.isValid()) reject(new Error("Token refresh returned no usable session"));
      else resolve(refreshed);
    });
  });
}

export async function getCurrentSession(rejectedToken?: string): Promise<CognitoUserSession | null> {
  const generation = getAuthGeneration();
  if (pending?.generation === generation) {
    const operation = pending;
    const session = await operation.promise;
    if (generation !== getAuthGeneration()) throw new AuthenticationRequiredError();
    if (!rejectedToken || operation.rejectedToken || session?.getAccessToken().getJwtToken() !== rejectedToken) return session;
    return getCurrentSession(rejectedToken);
  }
  const operation = { generation, rejectedToken, promise: loadSession(rejectedToken) };
  pending = operation;
  try {
    const session = await operation.promise;
    if (generation !== getAuthGeneration()) throw new AuthenticationRequiredError();
    return session;
  } finally {
    if (pending === operation) pending = null;
  }
}

export async function getAccessToken(options?: { rejectedToken?: string }): Promise<string | null> {
  if (import.meta.env.VITE_SULION_E2E === "1") {
    const token = import.meta.env.VITE_SULION_E2E_ACCESS_TOKEN;
    if (typeof token === "string" && token.length > 0) return token;
  }
  const session = await getCurrentSession(options?.rejectedToken);
  return session?.getAccessToken().getJwtToken() ?? null;
}

export async function getSessionSnapshot(): Promise<SessionSnapshot | null> {
  const session = await getCurrentSession();
  if (!session) return null;
  const accessToken = session.getAccessToken().getJwtToken();
  const idPayload = session.getIdToken().decodePayload() as Record<string, unknown>;
  return {
    accessToken,
    email: readString(idPayload.email),
    username:
      readString(idPayload["cognito:username"]) ??
      readString(idPayload.username) ??
      readString(idPayload.email),
  };
}

export function signOut(): void {
  advanceAuthGeneration();
  getCurrentUser()?.signOut();
}

function readString(value: unknown): string | null {
  return typeof value === "string" && value.length > 0 ? value : null;
}
