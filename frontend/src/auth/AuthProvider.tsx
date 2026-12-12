import {
  type ChangeEvent,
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
  signIn,
  signOut,
  type SignInResult,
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

  const value = useMemo<AuthContextValue>(() => {
    const applyResult = (result: SignInResult) => {
      if (result.kind === "authenticated") {
        setState({ kind: "authenticated", session: result.session });
      } else {
        setState({ kind: "mfa", challenge: result.challenge, error: null, pending: false });
      }
    };
    return {
      state,
      async login(username: string, password: string) {
        setState({ kind: "loading" });
        const attempt = signIn(username, password);
        const generation = getAuthGeneration();
        try {
          const result = await attempt;
          if (generation !== getAuthGeneration()) return;
          applyResult(result);
        } catch (err) {
          if (generation !== getAuthGeneration()) return;
          setState({
            kind: "anonymous",
            error: err instanceof Error ? err.message : "login failed",
          });
        }
      },
      async submitMfaCode(code: string) {
        if (state.kind !== "mfa") return;
        const { challenge } = state;
        const generation = getAuthGeneration();
        setState({ kind: "mfa", challenge, error: null, pending: true });
        try {
          const result = await challenge.submitCode(code);
          if (generation !== getAuthGeneration()) return;
          applyResult(result);
        } catch (err) {
          if (generation !== getAuthGeneration()) return;
          setState({
            kind: "mfa",
            challenge,
            error: err instanceof Error ? err.message : "verification failed",
            pending: false,
          });
        }
      },
      cancelMfa() {
        signOut();
        setState({ kind: "anonymous", error: null });
      },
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
    };
  }, [state, logoutPending]);

  return <AuthContext.Provider value={value}>
    {logoutError && <div role="alert">{logoutError}</div>}
    {children}
  </AuthContext.Provider>;
}

export function AuthGate({ children }: { children: ReactNode }) {
  const { state, login, submitMfaCode, cancelMfa, logout, logoutAllDevices, logoutPending } = useAuth();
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

  if (state.kind === "mfa") {
    return (
      <MfaScreen
        error={state.error}
        pending={state.pending}
        onSubmit={submitMfaCode}
        onCancel={cancelMfa}
      />
    );
  }

  if (state.kind === "authenticated") {
    return (
      <div className="auth-app">
        <div className="auth-app__status">
          <span className="auth-app__user">
            {state.session.username ?? state.session.email ?? "signed in"}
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
      onLogin={login}
    />
  );
}

function LoginScreen({
  configured,
  error,
  onLogin,
}: {
  configured: boolean;
  error: string | null;
  onLogin: (username: string, password: string) => Promise<void>;
}) {
  const [username, setUsername] = useState("");
  const [password, setPassword] = useState("");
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

  const submit = useCallback(
    async (ev: React.FormEvent<HTMLFormElement>) => {
      ev.preventDefault();
      setSubmitting(true);
      try {
        await onLogin(username, password);
      } finally {
        setSubmitting(false);
      }
    },
    [onLogin, password, username],
  );
  const onUsernameChange = useCallback(
    (event: ChangeEvent<HTMLInputElement>) => setUsername(event.target.value),
    [],
  );
  const onPasswordChange = useCallback(
    (event: ChangeEvent<HTMLInputElement>) => setPassword(event.target.value),
    [],
  );

  return (
    <div className="auth-shell">
      <form className="auth-card" onSubmit={submit}>
        <div className="auth-card__eyebrow">sulion</div>
        <h1 className="auth-card__title">Authenticate to continue</h1>
        <p className="auth-card__copy">
          The frontend, REST API, and PTY websocket require a shared Ahara Cognito session.
        </p>
        {!configured && (
          <div className="auth-card__error">
            Cognito runtime config is missing. Set `cognitoUserPoolId` and `cognitoClientId`.
          </div>
        )}
        {error && <div className="auth-card__error">{error}</div>}
        {hostedError && <div className="auth-card__error">{hostedError}</div>}
        {hosted && <>
          <button
            type="button"
            className="auth-card__submit"
            onClick={startHosted}
            disabled={submitting}
          >
            sign in with Ahara
          </button>
          <p className="auth-card__copy">Or, if Ahara sign-in is unavailable, use your password:</p>
        </>}
        <label className="auth-card__field">
          <span>Username or email</span>
          <input
            type="text"
            autoComplete="username"
            value={username}
            onChange={onUsernameChange}
            disabled={!configured || submitting}
          />
        </label>
        <label className="auth-card__field">
          <span>Password</span>
          <input
            type="password"
            autoComplete="current-password"
            value={password}
            onChange={onPasswordChange}
            disabled={!configured || submitting}
          />
        </label>
        <button
          type="submit"
          className="auth-card__submit"
          disabled={!configured || submitting || username.trim() === "" || password === ""}
        >
          {submitting ? "signing in…" : "sign in"}
        </button>
      </form>
    </div>
  );
}

function MfaScreen({
  error,
  pending,
  onSubmit,
  onCancel,
}: {
  error: string | null;
  pending: boolean;
  onSubmit: (code: string) => Promise<void>;
  onCancel: () => void;
}) {
  const [code, setCode] = useState("");

  const submit = useCallback(
    async (ev: React.FormEvent<HTMLFormElement>) => {
      ev.preventDefault();
      await onSubmit(code);
      setCode("");
    },
    [code, onSubmit],
  );
  const onCodeChange = useCallback(
    (event: ChangeEvent<HTMLInputElement>) =>
      setCode(event.target.value.replace(/\D/g, "")),
    [],
  );

  return (
    <div className="auth-shell">
      <form className="auth-card" onSubmit={submit}>
        <div className="auth-card__eyebrow">sulion</div>
        <h1 className="auth-card__title">Two-factor authentication</h1>
        <p className="auth-card__copy">
          Enter the current 6-digit code from your authenticator app. Don't have one
          enrolled yet? Set it up in the Ahara account portal, then sign in here.
        </p>
        {error && <div className="auth-card__error">{error}</div>}
        <label className="auth-card__field">
          <span>Authenticator code</span>
          <input
            type="text"
            inputMode="numeric"
            autoComplete="one-time-code"
            pattern="[0-9]*"
            maxLength={6}
            value={code}
            onChange={onCodeChange}
            disabled={pending}
            autoFocus
          />
        </label>
        <button
          type="submit"
          className="auth-card__submit"
          disabled={pending || code.length < 6}
        >
          {pending ? "verifying…" : "verify"}
        </button>
        <button
          type="button"
          className="auth-card__link auth-card__link--button"
          onClick={onCancel}
          disabled={pending}
        >
          back to sign in
        </button>
      </form>
    </div>
  );
}
