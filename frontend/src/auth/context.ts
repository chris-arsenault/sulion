import { createContext, useContext } from "react";

import type { SessionSnapshot } from "./cognito";

export type AuthState =
  | { kind: "loading" }
  | { kind: "recovering" }
  | { kind: "disabled" }
  | { kind: "anonymous"; error: string | null }
  | { kind: "authenticated"; session: SessionSnapshot };

export interface AuthContextValue {
  state: AuthState;
  logout: () => void;
  logoutAllDevices: () => Promise<void>;
  logoutPending: boolean;
}

export const AuthContext = createContext<AuthContextValue | null>(null);

export function useAuth(): AuthContextValue {
  const value = useContext(AuthContext);
  if (!value) throw new Error("useAuth must be used inside AuthProvider");
  return value;
}
