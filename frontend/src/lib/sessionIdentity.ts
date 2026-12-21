import type { SessionView } from "../api/types";

type SessionNames = Pick<
  SessionView,
  "id" | "label" | "agent_label" | "agent_task"
>;

/** `primary` says what the session is for and stays put while the agent works;
 * `secondary` is its current task, or its focus beneath a user name. */
export function sessionIdentity(session: SessionNames) {
  const userName = session.label?.trim();
  const focus = session.agent_label?.trim();
  const task = session.agent_task?.trim();
  const primary = userName || focus || session.id.slice(0, 8);
  const secondary = task || focus || null;
  return { primary, secondary: secondary === primary ? null : secondary };
}

export function sessionName(session: SessionNames): string {
  return sessionIdentity(session).primary;
}
