import {
  useCallback,
  useEffect,
  useMemo,
  useState,
  type ReactNode,
} from "react";

import { getAuthRuntimeConfig } from "./config";
import {
  getSessionSnapshot,
  isAuthConfigured,
  signOut,
} from "./cognito";
import {
  beginHostedSignIn,
  completeHostedSignIn,
  endHostedSession,
  isHostedSignInAvailable,
  isHostedSignInCallback,
} from "./hosted";
import {
  AuthContext,
  type AuthContextValue,
  type AuthState,
  useAuth,
} from "./context";
import "./AuthProvider.css";
import { revokeBrowserSessions } from "../api/client";
import { useAppCommand } from "../state/AppCommands";
import { AuthenticationRequiredError, getAuthGeneration } from "./session";

export function AuthProvider({ children }: { children: ReactNode }) {
  const [state, setState] = useState<AuthState>({ kind: "loading" });
  const [logoutError, setLogoutError] = useState<string | null>(null);
  const [logoutPending, setLogoutPending] = useState(false);

  useAppCommand("authentication-required", () => {
    if (state.kind !== "authenticated") return;
    signOut();
    setLogoutError(null);
    setState({ kind: "anonymous", error: new AuthenticationRequiredError().message });
  });

  useEffect(() => {
    let cancelled = false;
    let retry: ReturnType<typeof setTimeout> | null = null;
    let delay = 1000;
    let generation = getAuthGeneration();
    if (!isAuthConfigured()) {
      setState({ kind: "disabled" });
      return;
    }
    const start = async () => {
      if (isHostedSignInCallback()) {
        try {
          await completeHostedSignIn();
        } catch (err) {
          if (cancelled) return;
          setState({ kind: "anonymous", error: err instanceof Error ? err.message : "sign-in failed" });
          return;
        }
        generation = getAuthGeneration();
      }
      await checkSession();
    };
    const checkSession = async () => {
      if (cancelled || generation !== getAuthGeneration()) return;
      try {
        const session = await getSessionSnapshot();
        if (cancelled || generation !== getAuthGeneration()) return;
        if (session) setState({ kind: "authenticated", session });
        else setState({ kind: "anonymous", error: null });
      } catch (err) {
        if (cancelled || generation !== getAuthGeneration()) return;
        if (err instanceof AuthenticationRequiredError) {
          signOut();
          setState({ kind: "anonymous", error: err.message });
        } else {
          setState({ kind: "recovering" });
          retry = setTimeout(() => { void checkSession(); }, delay);
          delay = Math.min(delay * 2, 30000);
        }
      }
    };
    void start();
    return () => {
      cancelled = true;
      if (retry !== null) clearTimeout(retry);
    };
  }, []);

  const value = useMemo<AuthContextValue>(() => ({
    state,
    logout() {
      signOut();
      setLogoutError(null);
      setState({ kind: "anonymous", error: null });
      endHostedSession();
    },
    logoutPending,
    async logoutAllDevices() {
      const generation = getAuthGeneration();
      setLogoutPending(true);
      setLogoutError(null);
      try {
        await revokeBrowserSessions();
        if (generation !== getAuthGeneration()) return;
        signOut();
        setState({ kind: "anonymous", error: null });
        endHostedSession();
      } catch (error) {
        if (generation === getAuthGeneration()) {
          setLogoutError(error instanceof Error ? error.message : "Sign-out failed. Try again.");
        }
      } finally {
        setLogoutPending(false);
      }
    },
  }), [state, logoutPending]);

  return <AuthContext.Provider value={value}>
    {logoutError && <div role="alert">{logoutError}</div>}
    {children}
  </AuthContext.Provider>;
}

export function AuthGate({ children }: { children: ReactNode }) {
  const { state, logout, logoutAllDevices, logoutPending } = useAuth();
  const runtime = getAuthRuntimeConfig();

  if (state.kind === "loading") {
    return <div className="auth-shell auth-shell--loading">checking session…</div>;
  }

  if (state.kind === "disabled") {
    return <>{children}</>;
  }

  if (state.kind === "recovering") {
    return <div className="auth-shell auth-shell--loading">
      <p role="status">Authentication is temporarily unavailable. Retrying…</p>
      <button type="button" onClick={logout}>sign out (this device)</button>
    </div>;
  }

  if (state.kind === "authenticated") {
    return (
      <div className="auth-app">
        <div className="auth-app__status">
          <span className="auth-app__user">
            {state.session.email ?? state.session.username ?? "signed in"}
          </span>
          <button type="button" className="auth-app__logout" onClick={logout} disabled={logoutPending}>
            sign out (this device)
          </button>
          <button type="button" className="auth-app__logout" onClick={logoutAllDevices} disabled={logoutPending}>
            sign out (all devices)
          </button>
        </div>
        {children}
      </div>
    );
  }

  return (
    <LoginScreen
      configured={runtime != null}
      error={state.error}
    />
  );
}

function LoginScreen({
  configured,
  error,
}: {
  configured: boolean;
  error: string | null;
}) {
  const [submitting, setSubmitting] = useState(false);
  const [hostedError, setHostedError] = useState<string | null>(null);
  const hosted = configured && isHostedSignInAvailable();

  const startHosted = useCallback(() => {
    setSubmitting(true);
    setHostedError(null);
    beginHostedSignIn().catch((err: unknown) => {
      setHostedError(err instanceof Error ? err.message : "sign-in failed");
      setSubmitting(false);
    });
  }, []);

  return (
    <div className="auth-shell">
      <div className="auth-card">
        <div className="auth-card__eyebrow">sulion</div>
        <h1 className="auth-card__title">Authenticate to continue</h1>
        <p className="auth-card__copy">
          The frontend, REST API, and PTY websocket require a shared Ahara session.
        </p>
        {!hosted && (
          <div className="auth-card__error">
            Ahara sign-in is not configured. Set `cognitoUserPoolId`, `cognitoClientId`, and `cognitoDomain`.
          </div>
        )}
        {error && <div className="auth-card__error">{error}</div>}
        {hostedError && <div className="auth-card__error">{hostedError}</div>}
        <button
          type="button"
          className="auth-card__submit"
          onClick={startHosted}
          disabled={!hosted || submitting}
        >
          {submitting ? "redirecting…" : "sign in with Ahara"}
        </button>
      </div>
    </div>
  );
}
