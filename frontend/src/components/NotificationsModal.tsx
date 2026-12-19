import { useCallback, useEffect, useState } from "react";

import {
  getMaintenanceStatus,
  listNotifications,
  retryNotificationBot,
  setMaintenanceRepoMute,
  updateMaintenanceRolloutStatus,
  updateNotificationState,
} from "../api/client";
import type {
  MaintenanceStatusView,
  NotificationState,
  NotificationView,
} from "../api/types";
import { Icon } from "../icons";
import { appCommands } from "../state/AppCommands";
import { useSessions } from "../state/SessionStore";
import { Overlay } from "./ui";
import "./NotificationsModal.css";

type ModalTab = "attention" | "maintenance";

function isRetryableNotification(item: NotificationView): boolean {
  if (!item.repo_name) return false;
  if (item.state !== "open" && item.state !== "acknowledged") return false;
  const botKind = item.details_json?.bot_kind;
  if (
    botKind === "ci_heal" ||
    botKind === "package_updates" ||
    botKind === "ecosystem_port"
  ) {
    return true;
  }
  return (
    item.kind.startsWith("ci_heal") ||
    item.kind.startsWith("package_update") ||
    item.kind.startsWith("ecosystem_port") ||
    item.kind === "ci_regression" ||
    item.kind === "maintenance_ci_regression"
  );
}

export function NotificationsModal({
  open,
  onClose,
}: {
  open: boolean;
  onClose: () => void;
}) {
  const [tab, setTab] = useState<ModalTab>("attention");
  const [includeClosed, setIncludeClosed] = useState(false);
  const [notifications, setNotifications] = useState<NotificationView[]>([]);
  const [maintenance, setMaintenance] = useState<MaintenanceStatusView | null>(null);
  const [busyId, setBusyId] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const createSession = useSessions((store) => store.createSession);
  const refreshAppState = useSessions((store) => store.refresh);

  const load = useCallback(async () => {
    if (!open) return;
    try {
      const [items, status] = await Promise.all([
        listNotifications({ includeClosed, limit: 100 }),
        getMaintenanceStatus(),
      ]);
      setNotifications(items);
      setMaintenance(status);
      setError(null);
    } catch (err) {
      setError(err instanceof Error ? err.message : "failed to load notifications");
    }
  }, [open, includeClosed]);

  useEffect(() => {
    if (!open) {
      setBusyId(null);
      setError(null);
      setNotice(null);
      return;
    }
    void load();
  }, [open, load]);

  const setNotificationState = useCallback(
    async (id: string, state: NotificationState) => {
      setBusyId(id);
      setNotice(null);
      try {
        await updateNotificationState(id, state);
        await Promise.all([load(), refreshAppState()]);
      } catch (err) {
        setError(err instanceof Error ? err.message : "update failed");
      } finally {
        setBusyId(null);
      }
    },
    [load, refreshAppState],
  );

  const retryBot = useCallback(
    async (item: NotificationView) => {
      setBusyId(item.id);
      setNotice(null);
      try {
        const res = await retryNotificationBot(item.id);
        setNotice(
          `Queued ${res.retry_request.bot_kind} retry for ${res.retry_request.repo_name}${
            res.workspace_cleaned ? " (cleaned old worktree)" : ""
          }.`,
        );
        await Promise.all([load(), refreshAppState()]);
      } catch (err) {
        setError(err instanceof Error ? err.message : "retry failed");
      } finally {
        setBusyId(null);
      }
    },
    [load, refreshAppState],
  );

  const openDiff = useCallback(
    (item: NotificationView) => {
      if (!item.repo_name) return;
      appCommands.openDiff({
        repo: item.repo_name,
        workspaceId: item.workspace_id ?? undefined,
      });
      onClose();
    },
    [onClose],
  );

  const openInWorktree = useCallback(
    async (item: NotificationView) => {
      if (!item.repo_name) return;
      setBusyId(item.id);
      try {
        await createSession({
          repo: item.repo_name,
          workspace_id: item.workspace_id ?? undefined,
          launch_agent: item.session_uuid ? undefined : "claude",
          resume_session_uuid: item.session_uuid ?? undefined,
          resume_agent: item.session_uuid ? "claude-code" : undefined,
        });
        onClose();
      } catch (err) {
        setError(err instanceof Error ? err.message : "could not launch session");
      } finally {
        setBusyId(null);
      }
    },
    [createSession, onClose],
  );

  const toggleMute = useCallback(
    async (repoName: string, currentlyMuted: boolean) => {
      setBusyId(`mute:${repoName}`);
      try {
        const next = await setMaintenanceRepoMute(
          repoName,
          !currentlyMuted,
          !currentlyMuted ? "muted from Sulion UI" : undefined,
        );
        setMaintenance(next);
        setError(null);
      } catch (err) {
        setError(err instanceof Error ? err.message : "mute update failed");
      } finally {
        setBusyId(null);
      }
    },
    [],
  );

  const setRolloutStatus = useCallback(
    async (id: string, status: "active" | "paused" | "canceled") => {
      setBusyId(`rollout:${id}`);
      try {
        const next = await updateMaintenanceRolloutStatus(
          id,
          status,
          status === "paused" ? "paused from Sulion UI" : undefined,
        );
        setMaintenance(next);
        setError(null);
      } catch (err) {
        setError(err instanceof Error ? err.message : "rollout update failed");
      } finally {
        setBusyId(null);
      }
    },
    [],
  );

  const openCount = notifications.filter((n) => n.state === "open").length;

  return (
    <Overlay
      open={open}
      onClose={onClose}
      modal
      title="Attention & Maintenance"
      subtitle={
        maintenance
          ? `${openCount} open · ${maintenance.daily_pushes_24h}/${maintenance.daily_push_cap} bot pushes (24h)`
          : `${openCount} open`
      }
      width="min(92vw, 900px)"
      maxWidth="min(92vw, 900px)"
      maxHeight="82vh"
    >
      <div className="nm">
        <div className="nm__tabs" role="tablist">
          <button
            type="button"
            role="tab"
            aria-selected={tab === "attention"}
            className={`nm__tab ${tab === "attention" ? "nm__tab--active" : ""}`}
            onClick={() => setTab("attention")}
          >
            Attention ({openCount})
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={tab === "maintenance"}
            className={`nm__tab ${tab === "maintenance" ? "nm__tab--active" : ""}`}
            onClick={() => setTab("maintenance")}
          >
            Maintenance Bots
          </button>
          <div className="nm__tabs-spacer" />
          {tab === "attention" && (
            <label className="nm__toggle">
              <input
                type="checkbox"
                checked={includeClosed}
                onChange={(e) => setIncludeClosed(e.target.checked)}
              />
              <span>Show resolved</span>
            </label>
          )}
        </div>

        {error && <div className="nm__error">{error}</div>}
        {notice && <div className="nm__notice">{notice}</div>}

        {tab === "attention" ? (
          notifications.length === 0 ? (
            <div className="nm__empty">No notifications need attention right now.</div>
          ) : (
            <ul className="nm__list">
              {notifications.map((item) => (
                <li
                  key={item.id}
                  className="nm__card"
                  data-severity={item.severity}
                  data-state={item.state}
                >
                  <div className="nm__card-head">
                    <span className={`nm__badge nm__badge--${item.severity}`}>
                      {item.severity.replace("_", " ")}
                    </span>
                    <span className="nm__kind">{item.kind}</span>
                    {item.repo_name && <span className="nm__repo">{item.repo_name}</span>}
                    <span className="nm__time">
                      {new Date(item.updated_at).toLocaleString()}
                    </span>
                  </div>
                  <div className="nm__title">{item.title}</div>
                  <p className="nm__summary">{item.summary}</p>
                  <div className="nm__actions">
                    {item.repo_name && item.workspace_id && (
                      <>
                        <button
                          type="button"
                          className="nm__btn"
                          disabled={busyId === item.id}
                          onClick={() => openDiff(item)}
                        >
                          <Icon name="diff" size={12} />
                          <span>View Diff</span>
                        </button>
                        <button
                          type="button"
                          className="nm__btn"
                          disabled={busyId === item.id}
                          onClick={() => void openInWorktree(item)}
                        >
                          <Icon name="terminal" size={12} />
                          <span>Open Worktree Session</span>
                        </button>
                      </>
                    )}
                    {item.run_url && (
                      <a
                        className="nm__btn"
                        href={item.run_url}
                        target="_blank"
                        rel="noreferrer"
                      >
                        <Icon name="link" size={12} />
                        <span>Actions Run</span>
                      </a>
                    )}
                    {isRetryableNotification(item) && (
                      <button
                        type="button"
                        className="nm__btn"
                        disabled={busyId === item.id}
                        onClick={() => void retryBot(item)}
                      >
                        <Icon name="refresh-cw" size={12} />
                        <span>Retry Bot</span>
                      </button>
                    )}
                    {item.state === "open" && (
                      <button
                        type="button"
                        className="nm__btn"
                        disabled={busyId === item.id}
                        onClick={() => void setNotificationState(item.id, "acknowledged")}
                      >
                        Acknowledge
                      </button>
                    )}
                    {(item.state === "open" || item.state === "acknowledged") && (
                      <>
                        <button
                          type="button"
                          className="nm__btn nm__btn--primary"
                          disabled={busyId === item.id}
                          onClick={() => void setNotificationState(item.id, "resolved")}
                        >
                          Resolve
                        </button>
                        <button
                          type="button"
                          className="nm__btn"
                          disabled={busyId === item.id}
                          onClick={() => void setNotificationState(item.id, "dismissed")}
                        >
                          Dismiss
                        </button>
                      </>
                    )}
                  </div>
                </li>
              ))}
            </ul>
          )
        ) : !maintenance ? (
          <div className="nm__empty">Loading maintenance status...</div>
        ) : (
          <div className="nm__sections">
            <section className="nm__section">
              <h3 className="nm__section-title">
                Brain Ecosystem Rollouts ({maintenance.rollouts.length})
              </h3>
              {maintenance.rollouts.length === 0 ? (
                <div className="nm__empty">No ecosystem rollouts queued yet.</div>
              ) : (
                <ul className="nm__list">
                  {maintenance.rollouts.map((r) => (
                    <li key={r.id} className="nm__card">
                      <div className="nm__card-head">
                        <span className="nm__badge">{r.status}</span>
                        <span className="nm__repo">from {r.source_repo}</span>
                        {r.canary_repo && (
                          <span className="nm__kind">canary: {r.canary_repo}</span>
                        )}
                      </div>
                      <div className="nm__title">{r.title}</div>
                      <p className="nm__summary">{r.summary}</p>
                      <div className="nm__actions">
                        {r.status === "paused" && (
                          <button
                            type="button"
                            className="nm__btn nm__btn--primary"
                            disabled={busyId === `rollout:${r.id}`}
                            onClick={() => void setRolloutStatus(r.id, "active")}
                          >
                            Resume Rollout
                          </button>
                        )}
                        {(r.status === "canary" || r.status === "active") && (
                          <button
                            type="button"
                            className="nm__btn"
                            disabled={busyId === `rollout:${r.id}`}
                            onClick={() => void setRolloutStatus(r.id, "paused")}
                          >
                            Pause
                          </button>
                        )}
                        {r.status !== "canceled" && r.status !== "completed" && (
                          <button
                            type="button"
                            className="nm__btn"
                            disabled={busyId === `rollout:${r.id}`}
                            onClick={() => void setRolloutStatus(r.id, "canceled")}
                          >
                            Cancel
                          </button>
                        )}
                      </div>
                    </li>
                  ))}
                </ul>
              )}
            </section>

            <section className="nm__section">
              <h3 className="nm__section-title">
                Managed Repositories (
                {maintenance.repos.filter((r) => r.eligible).length}/
                {maintenance.repos.length} active)
              </h3>
              <ul className="nm__repo-list">
                {maintenance.repos.map((r) => (
                  <li key={r.repo_name} className="nm__repo-row">
                    <span className="nm__repo">{r.repo_name}</span>
                    <span
                      className={`nm__badge ${r.eligible ? "nm__badge--info" : ""}`}
                    >
                      {r.eligible ? "managed" : r.muted ? "muted" : "excluded"}
                    </span>
                    {r.breaker_tripped && (
                      <span className="nm__badge nm__badge--action_required">
                        breaker open
                      </span>
                    )}
                    <span className="nm__reason">{r.reason}</span>
                    <button
                      type="button"
                      className="nm__btn"
                      disabled={busyId === `mute:${r.repo_name}`}
                      onClick={() => void toggleMute(r.repo_name, r.muted)}
                    >
                      {r.muted ? "Unmute" : "Mute"}
                    </button>
                  </li>
                ))}
              </ul>
            </section>

            <section className="nm__section">
              <h3 className="nm__section-title">
                Recent Runs ({maintenance.recent_runs.length})
              </h3>
              {maintenance.recent_runs.length === 0 ? (
                <div className="nm__empty">No maintenance bot runs yet.</div>
              ) : (
                <ul className="nm__repo-list">
                  {maintenance.recent_runs.map((run) => (
                    <li key={run.id} className="nm__repo-row">
                      <span className="nm__repo">{run.repo_name}</span>
                      <span className="nm__kind">{run.bot_kind}</span>
                      <span className="nm__badge">{run.status}</span>
                      <span className="nm__reason">
                        {run.blocked_reason ?? run.summary ?? run.trigger_reason}
                      </span>
                    </li>
                  ))}
                </ul>
              )}
            </section>
          </div>
        )}
      </div>
    </Overlay>
  );
}
