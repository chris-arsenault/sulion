// Sidebar: repo-centric navigation (Sessions / Files / Git) scrolls in
// the middle; the cross-repo Library (References / Prompts) is pinned
// to the bottom so it stays reachable regardless of how far the user
// has scrolled the repo list. StatsStrip sits beneath Library.

import {
  type FormEvent,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { useShallow } from "zustand/react/shallow";

import type {
  DirEntryView,
  GitCommit,
  MetaRepoView,
  PlanNodeSummary,
  RepoGitSummary,
  RepoView,
  SecretGrantMetadata,
  SessionColor,
  SessionView,
  WorkspaceView,
} from "../api/types";
import { SESSION_COLORS } from "../api/types";
import { ApiError, stageRepoPath, uploadFile } from "../api/client";
import { appCommands, useAppCommand } from "../state/AppCommands";
import {
  useIsMobileLayout,
  useSessionNavigation,
} from "../hooks/useSessionNavigation";
import { useSessions } from "../state/SessionStore";
import { dirtyAncestors, stalenessFor, useRepos } from "../state/RepoStore";
import { useSecretStore } from "../state/SecretStore";
import type { TabStore } from "../state/TabStore";
import { useTabs } from "../state/TabStore";
import { Icon } from "../icons";
import { sessionIdentity } from "../lib/sessionIdentity";
import { Tooltip } from "./ui";
import { useDisplay, type SidebarView } from "../state/DisplayStore";
import {
  NewSessionForm,
  SessionCreationDialog,
  type NewSessionFormValue,
} from "./SessionCreationDialog";
import type { MenuItem } from "./common/contextMenuStore";
import {
  contextMenuHandler,
  contextMenuTriggerProps,
  useContextMenu,
} from "./common/contextMenuStore";
import { buildSecretContextMenu } from "./common/secretContextMenu";
import { ConfirmDialog } from "./common/ConfirmDialog";
import { LibraryPanel } from "./LibraryPanel";
import { ReindexButton } from "./ReindexButton";
import { RepoCiChip } from "./RepoCiChip";
import { StatsStrip } from "./StatsStrip";
import { PlanTree } from "./PlanTree";
import "./Sidebar.css";
import "./LibrarySection.css";

const EMPTY_SECRET_GRANTS: SecretGrantMetadata[] = [];
const EMPTY_SESSIONS: SessionView[] = [];
const SESSION_STATE_STYLES = {
  live: { icon: "session-live", tone: "ok" },
  dead: { icon: "session-dead", tone: "crit" },
  orphaned: { icon: "session-orphan", tone: "atn" },
  deleted: { icon: "session-dead", tone: "mute" },
} as const;

type MetaRepoFormValue = {
  name: string;
  members: string[];
  primary_repo_name: string;
};

type CreationTarget = string | null | undefined;

export function Sidebar() {
  const isMobile = useIsMobileLayout();
  const layout = isMobile ? "mobile" : "desktop";
  const view = useDisplay((store) =>
    isMobile ? store.mobileSidebarView : store.desktopSidebarView,
  );
  const setSidebarView = useDisplay((store) => store.setSidebarView);
  const compact = view !== "full";
  const [query, setQuery] = useState("");
  const [creationTarget, setCreationTarget] =
    useState<CreationTarget>(undefined);
  const changeView = useCallback(
    (event: React.MouseEvent<HTMLButtonElement>) => {
      setSidebarView(layout, event.currentTarget.dataset.view as SidebarView);
    },
    [layout, setSidebarView],
  );
  const changeQuery = useCallback(
    (event: React.ChangeEvent<HTMLInputElement>) =>
      setQuery(event.target.value),
    [],
  );
  const openCreation = useCallback(() => setCreationTarget(null), []);
  const closeCreation = useCallback(() => setCreationTarget(undefined), []);
  const {
    sessions,
    repos,
    metaRepos,
    plans,
    selectedSessionId,
    workspaces,
    createSession,
    deleteSession,
    deleteRepo,
    deleteWorkspace,
    updateSession,
    createRepo,
    createMetaRepo,
    saveMetaRepo,
    deleteMetaRepo,
    renameRepo,
    isUnread,
    repoExpansion,
    metaRepoExpansion,
    setRepoExpanded,
    setMetaRepoExpanded,
    collapseRepos,
  } = useSessions(
    useShallow((store) => ({
      sessions: store.sessions,
      repos: store.repos,
      metaRepos: store.metaRepos,
      plans: store.plans,
      selectedSessionId: store.selectedSessionId,
      workspaces: store.workspaces,
      createSession: store.createSession,
      deleteSession: store.deleteSession,
      deleteRepo: store.deleteRepo,
      deleteWorkspace: store.deleteWorkspace,
      updateSession: store.updateSession,
      createRepo: store.createRepo,
      createMetaRepo: store.createMetaRepo,
      saveMetaRepo: store.saveMetaRepo,
      deleteMetaRepo: store.deleteMetaRepo,
      renameRepo: store.renameRepo,
      isUnread: store.isUnread,
      repoExpansion: store.repoExpansion,
      metaRepoExpansion: store.metaRepoExpansion,
      setRepoExpanded: store.setRepoExpanded,
      setMetaRepoExpanded: store.setMetaRepoExpanded,
      collapseRepos: store.collapseRepos,
    })),
  );

  const openSession = useSessionNavigation();

  const filteredSessions = useMemo(() => {
    if (!compact) return sessions;
    const parentNames = new Map(
      metaRepos.flatMap((meta) =>
        meta.members.map((member) => [member.repo_name, meta.name] as const),
      ),
    );
    return sessions.filter((session) =>
      matchesSession(session, query, parentNames.get(session.repo)),
    );
  }, [compact, sessions, query, metaRepos]);
  const openSessions = useMemo(
    () =>
      filteredSessions
        .filter((session) => session.state === "live" && !session.headless)
        .sort(sessionCompare),
    [filteredSessions],
  );
  const openSubagents = useMemo(
    () =>
      filteredSessions
        .filter((session) => session.state === "live" && Boolean(session.headless))
        .sort(sessionCompare),
    [filteredSessions],
  );
  const { openSubagentsByParent, unattachedOpenSubagents } = useMemo(() => {
    const parentIds = new Set(openSessions.map((session) => session.id));
    const byParent = new Map<string, SessionView[]>();
    const unattached: SessionView[] = [];
    for (const subagent of openSubagents) {
      const parentId = subagent.spawned_by_pty_id;
      if (parentId && parentIds.has(parentId)) {
        const list = byParent.get(parentId) ?? [];
        list.push(subagent);
        byParent.set(parentId, list);
      } else {
        unattached.push(subagent);
      }
    }
    return {
      openSubagentsByParent: byParent,
      unattachedOpenSubagents: unattached,
    };
  }, [openSessions, openSubagents]);
  const openGroups = useMemo(
    () => groupOpenSessions(openSessions, unattachedOpenSubagents),
    [openSessions, unattachedOpenSubagents],
  );
  const [collapsedOpenGroups, setCollapsedOpenGroups] = useState<
    ReadonlySet<string>
  >(() => new Set());
  const toggleOpenGroup = useCallback(
    (key: string) =>
      setCollapsedOpenGroups((current) => {
        const next = new Set(current);
        if (!next.delete(key)) next.add(key);
        return next;
      }),
    [],
  );

  const grouped = useMemo(
    () =>
      groupByRepo(filteredSessions, repos, workspaces, plans).filter(
        (group) =>
          !compact ||
          !query.trim() ||
          group.sessions.length > 0 ||
          group.name.toLowerCase().includes(query.trim().toLowerCase()),
      ),
    [filteredSessions, repos, workspaces, plans, compact, query],
  );
  const groupedByName = useMemo(
    () => new Map(grouped.map((group) => [group.name, group])),
    [grouped],
  );
  const repoParentByName = useMemo(() => {
    const parents = new Map<string, string>();
    for (const metaRepo of metaRepos) {
      for (const member of metaRepo.members) {
        parents.set(member.repo_name, metaRepo.id);
      }
    }
    return parents;
  }, [metaRepos]);
  const ungrouped = useMemo(
    () => grouped.filter((group) => !repoParentByName.has(group.name)),
    [grouped, repoParentByName],
  );
  const collectionSessionsByMetaRepo = useMemo(() => {
    const result = new Map<string, SessionView[]>();
    for (const session of filteredSessions) {
      if (session.headless) continue;
      const id = session.meta_repo?.id;
      if (!id) continue;
      const group = result.get(id) ?? [];
      group.push(session);
      result.set(id, group);
    }
    for (const group of result.values()) group.sort(sessionCompare);
    return result;
  }, [filteredSessions]);

  const visibleMetaRepos = useMemo(
    () =>
      metaRepos.filter(
        (metaRepo) =>
          !compact ||
          !query.trim() ||
          (collectionSessionsByMetaRepo.get(metaRepo.id)?.length ?? 0) > 0 ||
          metaRepo.name.toLowerCase().includes(query.trim().toLowerCase()) ||
          metaRepo.members.some((member) =>
            groupedByName.has(member.repo_name),
          ),
      ),
    [metaRepos, compact, query, collectionSessionsByMetaRepo, groupedByName],
  );

  // Called directly from the click handler so sidebar interaction does
  // not fight file/tab activation through the global tab state.
  const openSessionTabs = useCallback(
    (id: string) => {
      openSession(id);
      appCommands.closeDrawer();
    },
    [openSession],
  );
  const expandedByRepo = useMemo(
    () =>
      Object.fromEntries(
        grouped.map((group) => [
          group.name,
          compact && query.trim()
            ? true
            : (repoExpansion[group.name] ??
              (compact
                ? group.sessions.length > 0
                : defaultRepoExpanded(group))),
        ]),
      ),
    [grouped, repoExpansion, compact, query],
  );
  const collapseTargetRepos = useMemo(() => {
    const emptyExpanded = grouped
      .filter(
        (group) => group.sessions.length === 0 && expandedByRepo[group.name],
      )
      .map((group) => group.name);
    if (emptyExpanded.length > 0) return emptyExpanded;
    return grouped
      .filter((group) => expandedByRepo[group.name])
      .map((group) => group.name);
  }, [expandedByRepo, grouped]);
  const collapseButtonLabel = useMemo(() => {
    if (view === "open") return "Collapse all repos";
    const hasExpandedEmptyRepo = grouped.some(
      (group) => group.sessions.length === 0 && expandedByRepo[group.name],
    );
    return hasExpandedEmptyRepo
      ? "Collapse repos without sessions"
      : "Collapse all repos";
  }, [expandedByRepo, grouped, view]);
  const collapseDisabled =
    view === "open"
      ? openGroups.every((group) => collapsedOpenGroups.has(group.key))
      : collapseTargetRepos.length === 0;
  const [newRepoOpen, setNewRepoOpen] = useState(false);
  const [metaRepoEditorId, setMetaRepoEditorId] = useState<
    "new" | string | null
  >(null);
  const [newSessionFor, setNewSessionFor] = useState<string | null>(null);
  const [newSessionForMetaRepo, setNewSessionForMetaRepo] = useState<
    string | null
  >(null);
  const [renamingRepoName, setRenamingRepoName] = useState<string | null>(null);
  const [formError, setFormError] = useState<string | null>(null);
  const [pendingRepoDelete, setPendingRepoDelete] = useState<{
    group: RepoGroupData;
    force: boolean;
  } | null>(null);
  const [pendingMetaRepoDelete, setPendingMetaRepoDelete] =
    useState<MetaRepoView | null>(null);
  const [pendingDeleteId, setPendingDeleteId] = useState<string | null>(null);
  const [pendingWorkspaceDelete, setPendingWorkspaceDelete] = useState<{
    workspace: WorkspaceView;
    force: boolean;
  } | null>(null);
  const [revealRequest, setRevealRequest] = useState<{
    repo: string;
    path: string;
    nonce: number;
  } | null>(null);

  useAppCommand("reveal-file", ({ repo, path }) => {
    setSidebarView(layout, "full");
    setRevealRequest({ repo, path, nonce: Date.now() });
  });

  const repoAnchorsRef = useRef<Map<string, HTMLLIElement>>(new Map());
  const metaRepoAnchorsRef = useRef<Map<string, HTMLLIElement>>(new Map());
  const registerRepoAnchor = useCallback(
    (name: string, el: HTMLLIElement | null) => {
      if (el) repoAnchorsRef.current.set(name, el);
      else repoAnchorsRef.current.delete(name);
    },
    [],
  );

  const registerMetaRepoAnchor = useCallback(
    (id: string, el: HTMLLIElement | null) => {
      if (el) metaRepoAnchorsRef.current.set(id, el);
      else metaRepoAnchorsRef.current.delete(id);
    },
    [],
  );

  const scrollAnchorIntoView = useCallback(
    (lookup: () => HTMLElement | null) => {
      requestAnimationFrame(() =>
        requestAnimationFrame(() =>
          lookup()?.scrollIntoView({ block: "start", behavior: "smooth" }),
        ),
      );
    },
    [],
  );

  useAppCommand("reveal-repo", ({ repo }) => {
    if (view === "open") setSidebarView(layout, "sessions");
    setQuery("");
    const parentId = repoParentByName.get(repo);
    if (parentId) setMetaRepoExpanded(parentId, true);
    scrollAnchorIntoView(() => repoAnchorsRef.current.get(repo) ?? null);
  });

  useAppCommand("reveal-meta-repo", ({ metaRepoId }) => {
    if (view === "open") setSidebarView(layout, "sessions");
    setQuery("");
    setMetaRepoExpanded(metaRepoId, true);
    scrollAnchorIntoView(
      () => metaRepoAnchorsRef.current.get(metaRepoId) ?? null,
    );
  });

  useAppCommand("new-meta-repo-session", ({ metaRepoId }) => {
    if (compact) {
      setCreationTarget(metaRepoId);
      return;
    }
    setMetaRepoExpanded(metaRepoId, true);
    setNewSessionFor(null);
    setNewSessionForMetaRepo(metaRepoId);
    scrollAnchorIntoView(
      () => metaRepoAnchorsRef.current.get(metaRepoId) ?? null,
    );
  });

  const toggleRepo = useCallback(
    (name: string, currentlyExpanded: boolean) =>
      setRepoExpanded(name, !currentlyExpanded),
    [setRepoExpanded],
  );
  const collapseRepoGroups = useCallback(() => {
    if (view === "open") {
      setCollapsedOpenGroups(
        (current) =>
          new Set([...current, ...openGroups.map((group) => group.key)]),
      );
      return;
    }
    collapseRepos(collapseTargetRepos);
  }, [collapseRepos, collapseTargetRepos, openGroups, view]);

  const onCreateRepo = useCallback(
    async (form: { name: string; git_url: string }) => {
      setFormError(null);
      try {
        await createRepo({
          name: form.name,
          git_url: form.git_url.trim() || undefined,
        });
        setNewRepoOpen(false);
      } catch (err) {
        setFormError(messageOf(err));
      }
    },
    [createRepo],
  );

  const onSaveMetaRepo = useCallback(
    async (form: MetaRepoFormValue) => {
      setFormError(null);
      try {
        if (metaRepoEditorId === "new") {
          await createMetaRepo(form);
        } else if (metaRepoEditorId) {
          await saveMetaRepo(metaRepoEditorId, form);
        }
        setMetaRepoEditorId(null);
      } catch (err) {
        setFormError(messageOf(err));
      }
    },
    [createMetaRepo, metaRepoEditorId, saveMetaRepo],
  );

  const confirmMetaRepoDelete = useCallback(async () => {
    const pending = pendingMetaRepoDelete;
    if (!pending) return;
    setPendingMetaRepoDelete(null);
    setFormError(null);
    try {
      await deleteMetaRepo(pending.id);
    } catch (err) {
      setFormError(messageOf(err));
    }
  }, [deleteMetaRepo, pendingMetaRepoDelete]);
  const cancelMetaRepoDelete = useCallback(
    () => setPendingMetaRepoDelete(null),
    [],
  );

  const requestRepoRename = useCallback((name: string) => {
    setFormError(null);
    setRenamingRepoName(name);
    setNewRepoOpen(false);
    setNewSessionFor(null);
  }, []);
  const cancelRepoRename = useCallback(() => setRenamingRepoName(null), []);
  const onRenameRepo = useCallback(
    async (name: string, nextName: string) => {
      const trimmed = nextName.trim();
      if (!trimmed || trimmed === name) {
        setRenamingRepoName(null);
        return;
      }
      setFormError(null);
      try {
        await renameRepo(name, trimmed);
        setRenamingRepoName(null);
      } catch (err) {
        setFormError(messageOf(err));
      }
    },
    [renameRepo],
  );
  const requestRepoDelete = useCallback(
    (group: RepoGroupData, force = false) =>
      setPendingRepoDelete({ group, force }),
    [],
  );
  const deletePendingRepo = useCallback(
    async (force?: boolean) => {
      const pending = pendingRepoDelete;
      if (!pending) return;
      setPendingRepoDelete(null);
      setFormError(null);
      try {
        await deleteRepo(pending.group.name, { force: force ?? pending.force });
      } catch (err) {
        setFormError(messageOf(err));
      }
    },
    [deleteRepo, pendingRepoDelete],
  );
  const confirmRepoDelete = useCallback(async () => {
    await deletePendingRepo();
  }, [deletePendingRepo]);
  const confirmRepoForceDelete = useCallback(async () => {
    await deletePendingRepo(true);
  }, [deletePendingRepo]);
  const cancelPendingRepoDelete = useCallback(
    () => setPendingRepoDelete(null),
    [],
  );

  const onCreateSession = useCallback(
    async (repoName: string, form: NewSessionFormValue) => {
      setFormError(null);
      try {
        const created = await createSession({
          repo: repoName,
          workspace_mode: form.workspace_mode,
          launch_agent: form.launch_agent || undefined,
        });
        setNewSessionFor(null);
        openSessionTabs(created.id);
      } catch (err) {
        setFormError(messageOf(err));
      }
    },
    [createSession, openSessionTabs],
  );

  const onCreateMetaRepoSession = useCallback(
    async (metaRepoId: string, form: NewSessionFormValue) => {
      setFormError(null);
      try {
        const created = await createSession({
          meta_repo_id: metaRepoId,
          workspace_mode: form.workspace_mode,
          launch_agent: form.launch_agent || undefined,
        });
        setNewSessionForMetaRepo(null);
        openSessionTabs(created.id);
      } catch (err) {
        setFormError(messageOf(err));
      }
    },
    [createSession, openSessionTabs],
  );

  const requestDelete = useCallback((id: string) => setPendingDeleteId(id), []);
  const confirmDelete = useCallback(async () => {
    const id = pendingDeleteId;
    if (!id) return;
    setPendingDeleteId(null);
    try {
      await deleteSession(id);
    } catch (err) {
      setFormError(messageOf(err));
    }
  }, [deleteSession, pendingDeleteId]);

  const resumeWorkspace = useCallback(
    async (workspace: WorkspaceView) => {
      setFormError(null);
      try {
        const created = await createSession({
          repo: workspace.repo_name,
          workspace_id: workspace.id,
        });
        openSession(created.id);
        appCommands.closeDrawer();
      } catch (err) {
        setFormError(messageOf(err));
      }
    },
    [createSession, openSession],
  );

  const requestWorkspaceDelete = useCallback(
    (workspace: WorkspaceView, force = false) =>
      setPendingWorkspaceDelete({ workspace, force }),
    [],
  );

  const deletePendingWorkspace = useCallback(
    async (force?: boolean) => {
      const pending = pendingWorkspaceDelete;
      if (!pending) return;
      setPendingWorkspaceDelete(null);
      try {
        await deleteWorkspace(pending.workspace.id, {
          force: force ?? pending.force,
          deleteBranch: true,
        });
      } catch (err) {
        setFormError(messageOf(err));
      }
    },
    [deleteWorkspace, pendingWorkspaceDelete],
  );
  const confirmWorkspaceDelete = useCallback(async () => {
    await deletePendingWorkspace();
  }, [deletePendingWorkspace]);
  const confirmWorkspaceForceDelete = useCallback(async () => {
    await deletePendingWorkspace(true);
  }, [deletePendingWorkspace]);

  const onUpdateSession = useCallback(
    async (id: string, patch: Parameters<typeof updateSession>[1]) => {
      setFormError(null);
      try {
        await updateSession(id, patch);
      } catch (err) {
        setFormError(messageOf(err));
      }
    },
    [updateSession],
  );

  const cancelPendingDelete = useCallback(() => setPendingDeleteId(null), []);
  const cancelPendingWorkspaceDelete = useCallback(
    () => setPendingWorkspaceDelete(null),
    [],
  );

  const toggleNewRepoOpen = useCallback(() => {
    setNewRepoOpen((v) => !v);
    setMetaRepoEditorId(null);
    setNewSessionFor(null);
    setNewSessionForMetaRepo(null);
    setRenamingRepoName(null);
  }, []);
  const closeNewRepo = useCallback(() => setNewRepoOpen(false), []);
  const openNewMetaRepo = useCallback(() => {
    setMetaRepoEditorId("new");
    setNewRepoOpen(false);
    setNewSessionFor(null);
    setNewSessionForMetaRepo(null);
    setRenamingRepoName(null);
  }, []);
  const closeMetaRepoEditor = useCallback(() => setMetaRepoEditorId(null), []);

  const setNewSessionForFn = useCallback(
    (next: (prev: string | null) => string | null) => setNewSessionFor(next),
    [],
  );
  const repoGroupHandlers = useMemo<RepoGroupBaseHandlers>(
    () => ({
      toggleRepo,
      setNewSessionFor: setNewSessionForFn,
      createSession: onCreateSession,
      registerAnchor: registerRepoAnchor,
    }),
    [toggleRepo, setNewSessionForFn, onCreateSession, registerRepoAnchor],
  );
  const repoGroupSelection = useMemo<RepoGroupSelection>(
    () => ({
      selectedSessionId,
      onSelectSession: openSessionTabs,
    }),
    [selectedSessionId, openSessionTabs],
  );
  const repoGroupSessionOps = useMemo<RepoGroupSessionOps>(
    () => ({
      onRequestDelete: requestDelete,
      onUpdateSession,
    }),
    [requestDelete, onUpdateSession],
  );
  const repoGroupWorkspaceOps = useMemo<RepoGroupWorkspaceOps>(
    () => ({
      onResumeWorkspace: resumeWorkspace,
      onRequestDeleteWorkspace: requestWorkspaceDelete,
    }),
    [requestWorkspaceDelete, resumeWorkspace],
  );
  const repoGroupRepoOps = useMemo<RepoGroupRepoOps>(
    () => ({
      onRequestRenameRepo: requestRepoRename,
      onRenameRepo,
      onCancelRenameRepo: cancelRepoRename,
      onRequestDeleteRepo: requestRepoDelete,
    }),
    [cancelRepoRename, onRenameRepo, requestRepoDelete, requestRepoRename],
  );

  return (
    <div
      className={compact ? "sidebar sidebar--compact" : "sidebar"}
      data-sidebar-view={view}
    >
      <div className="sidebar__header">
        <span className="sidebar__logo">sulion</span>
        <div className="sidebar__header-actions">
          <Tooltip label={collapseButtonLabel}>
            <button
              type="button"
              className="sidebar__icon-button"
              onClick={collapseRepoGroups}
              aria-label={collapseButtonLabel}
              disabled={collapseDisabled}
            >
              <Icon name="panel-left-close" size={14} />
            </button>
          </Tooltip>
          <Tooltip label="New repo">
            <button
              type="button"
              className="sidebar__icon-button"
              onClick={toggleNewRepoOpen}
              aria-label="New repo"
            >
              <Icon name="plus" size={14} />
            </button>
          </Tooltip>
          <Tooltip label="New meta-repository">
            <button
              type="button"
              className="sidebar__icon-button"
              onClick={openNewMetaRepo}
              aria-label="New meta-repository"
            >
              <Icon name="layers" size={14} />
            </button>
          </Tooltip>
        </div>
      </div>

      <div className="sidebar__views" role="group" aria-label="Sidebar view">
        <button
          type="button"
          data-view="open"
          aria-pressed={view === "open"}
          onClick={changeView}
        >
          Open
        </button>
        <button
          type="button"
          data-view="sessions"
          aria-pressed={view === "sessions"}
          onClick={changeView}
        >
          Sessions
        </button>
        <button
          type="button"
          data-view="full"
          aria-pressed={view === "full"}
          onClick={changeView}
        >
          Full
        </button>
      </div>
      {compact && (
        <input
          className="sidebar__search"
          type="search"
          aria-label="Search sessions"
          placeholder="Search sessions…"
          value={query}
          onChange={changeQuery}
        />
      )}
      <button
        type="button"
        className="sidebar__new-session"
        onClick={openCreation}
      >
        <Icon name="plus" size={14} />
        New session
      </button>
      {creationTarget !== undefined && (
        <SessionCreationDialog
          repos={repos}
          metaRepos={metaRepos}
          sessions={sessions}
          initialMetaRepoId={creationTarget ?? undefined}
          createSession={createSession}
          onCreated={openSessionTabs}
          onClose={closeCreation}
        />
      )}

      {newRepoOpen && (
        <NewRepoForm onSubmit={onCreateRepo} onCancel={closeNewRepo} />
      )}
      {metaRepoEditorId && (
        <MetaRepoForm
          key={metaRepoEditorId}
          repos={repos}
          metaRepo={
            metaRepoEditorId === "new"
              ? null
              : (metaRepos.find(
                  (metaRepo) => metaRepo.id === metaRepoEditorId,
                ) ?? null)
          }
          onSubmit={onSaveMetaRepo}
          onCancel={closeMetaRepoEditor}
        />
      )}

      {formError && <div className="sidebar__error">{formError}</div>}

      <div className="sidebar__scroll">
        {view === "open" ? (
          <>
            {openGroups.map((group) => (
              <OpenSessionGroup
                key={group.key}
                group={group}
                subagentsByParent={openSubagentsByParent}
                expanded={
                  query.trim() !== "" || !collapsedOpenGroups.has(group.key)
                }
                onToggle={toggleOpenGroup}
                selection={repoGroupSelection}
                sessionOps={repoGroupSessionOps}
                isUnread={isUnread}
              />
            ))}
            {openSessions.length === 0 && openSubagents.length === 0 && (
              <div className="sidebar__muted">
                {query.trim()
                  ? "No matching open sessions."
                  : "No open sessions. Start a session or switch to Sessions to browse history."}
              </div>
            )}
          </>
        ) : (
          <>
            {grouped.length === 0 && visibleMetaRepos.length === 0 && (
              <div className="sidebar__muted">
                {compact && query.trim()
                  ? "No matching sessions."
                  : "No repos yet."}
              </div>
            )}

            <ul className="sidebar__tree">
              {visibleMetaRepos.map((metaRepo) => (
                <MetaRepoGroup
                  key={metaRepo.id}
                  metaRepo={metaRepo}
                  compact={compact}
                  sessions={
                    collectionSessionsByMetaRepo.get(metaRepo.id) ??
                    EMPTY_SESSIONS
                  }
                  expanded={
                    compact && query.trim()
                      ? true
                      : (metaRepoExpansion[metaRepo.id] ?? true)
                  }
                  newSessionOpen={newSessionForMetaRepo === metaRepo.id}
                  onToggle={setMetaRepoExpanded}
                  onSetNewSession={setNewSessionForMetaRepo}
                  onCreateSession={onCreateMetaRepoSession}
                  onEdit={setMetaRepoEditorId}
                  onDelete={setPendingMetaRepoDelete}
                  registerAnchor={registerMetaRepoAnchor}
                  selection={repoGroupSelection}
                  sessionOps={repoGroupSessionOps}
                  isUnread={isUnread}
                >
                  <ul className="sidebar__tree sidebar__tree--nested">
                    {metaRepo.members
                      .slice()
                      .sort((a, b) => a.repo_name.localeCompare(b.repo_name))
                      .map((member) => {
                        const group = groupedByName.get(member.repo_name);
                        return group ? (
                          <RepoGroup
                            key={group.name}
                            group={group}
                            compact={compact}
                            expanded={
                              expandedByRepo[group.name] ??
                              defaultRepoExpanded(group)
                            }
                            newSessionRepoName={newSessionFor}
                            renamingRepoName={renamingRepoName}
                            handlers={repoGroupHandlers}
                            selection={repoGroupSelection}
                            repoOps={repoGroupRepoOps}
                            sessionOps={repoGroupSessionOps}
                            workspaceOps={repoGroupWorkspaceOps}
                            isUnread={isUnread}
                            onError={setFormError}
                            revealRequest={
                              revealRequest?.repo === group.name
                                ? revealRequest
                                : null
                            }
                          />
                        ) : compact ? null : (
                          <li
                            key={member.repo_name}
                            className="sidebar__missing-repo"
                          >
                            {member.repo_name} (missing)
                          </li>
                        );
                      })}
                  </ul>
                </MetaRepoGroup>
              ))}
              {ungrouped.length > 0 && (
                <li className="sidebar__ungrouped">
                  {metaRepos.length > 0 && (
                    <div className="sidebar__ungrouped-label">Ungrouped</div>
                  )}
                  <ul className="sidebar__tree sidebar__tree--nested">
                    {ungrouped.map((group) => (
                      <RepoGroup
                        key={group.name}
                        group={group}
                        compact={compact}
                        expanded={
                          expandedByRepo[group.name] ??
                          defaultRepoExpanded(group)
                        }
                        newSessionRepoName={newSessionFor}
                        renamingRepoName={renamingRepoName}
                        handlers={repoGroupHandlers}
                        selection={repoGroupSelection}
                        repoOps={repoGroupRepoOps}
                        sessionOps={repoGroupSessionOps}
                        workspaceOps={repoGroupWorkspaceOps}
                        isUnread={isUnread}
                        onError={setFormError}
                        revealRequest={
                          revealRequest?.repo === group.name
                            ? revealRequest
                            : null
                        }
                      />
                    ))}
                  </ul>
                </li>
              )}
            </ul>
          </>
        )}
      </div>
      {pendingMetaRepoDelete && (
        <ConfirmDialog
          title="Delete meta-repository?"
          message="This removes only the saved grouping. Repositories and session history remain unchanged."
          confirmLabel="Delete"
          destructive
          requireText={pendingMetaRepoDelete.name}
          onConfirm={confirmMetaRepoDelete}
          onCancel={cancelMetaRepoDelete}
        />
      )}
      {pendingRepoDelete && (
        <ConfirmDialog
          title={
            pendingRepoDelete.force ? "Force delete repo?" : "Delete repo?"
          }
          message={
            pendingRepoDelete.force
              ? "This removes the checkout directory and discards uncommitted changes. Existing ended sessions stay in history."
              : "This removes the checkout directory. Existing ended sessions stay in history; live sessions and active isolated workspaces must be cleared first."
          }
          confirmLabel={pendingRepoDelete.force ? "Force delete" : "Delete"}
          secondaryConfirmLabel={
            pendingRepoDelete.force ? undefined : "Force delete"
          }
          destructive={pendingRepoDelete.force}
          secondaryDestructive
          requireText={pendingRepoDelete.group.name}
          onConfirm={confirmRepoDelete}
          onSecondaryConfirm={
            pendingRepoDelete.force ? undefined : confirmRepoForceDelete
          }
          onCancel={cancelPendingRepoDelete}
        />
      )}
      {pendingDeleteId && (
        <ConfirmDialog
          title="Delete session?"
          message="This terminates the shell and marks the session deleted. Any running command loses its process."
          confirmLabel="Delete"
          destructive
          onConfirm={confirmDelete}
          onCancel={cancelPendingDelete}
        />
      )}
      {pendingWorkspaceDelete && (
        <ConfirmDialog
          title={
            pendingWorkspaceDelete.force
              ? "Force delete workspace?"
              : "Delete workspace?"
          }
          message={
            pendingWorkspaceDelete.force
              ? "This removes the Git worktree, deletes the Sulion branch, and discards uncommitted changes and unmerged commits."
              : "This removes the Git worktree and deletes the Sulion branch if Git can verify the branch is merged."
          }
          confirmLabel={
            pendingWorkspaceDelete.force ? "Force delete" : "Delete"
          }
          secondaryConfirmLabel={
            pendingWorkspaceDelete.force ? undefined : "Force delete"
          }
          destructive={pendingWorkspaceDelete.force}
          secondaryDestructive
          onConfirm={confirmWorkspaceDelete}
          onSecondaryConfirm={
            pendingWorkspaceDelete.force
              ? undefined
              : confirmWorkspaceForceDelete
          }
          onCancel={cancelPendingWorkspaceDelete}
        />
      )}
      <LibraryPanel compact={compact} />
      {!compact && (
        <>
          <StatsStrip />
          <div className="sidebar__admin">
            <ReindexButton />
          </div>
        </>
      )}
    </div>
  );
}

interface RepoGroupData {
  name: string;
  path: string | null;
  exists: boolean;
  git: RepoGitSummary | null;
  timelineRevision: number;
  sessions: SessionView[];
  subagents: SessionView[];
  workspaces: WorkspaceView[];
  plans: PlanNodeSummary[];
}

function groupByRepo(
  sessions: SessionView[],
  repos: RepoView[],
  workspaces: WorkspaceView[],
  plans: PlanNodeSummary[],
): RepoGroupData[] {
  const byName = new Map<string, RepoGroupData>();
  for (const r of repos) {
    byName.set(r.name, {
      name: r.name,
      path: r.path,
      exists: r.exists ?? true,
      git: r.git ?? null,
      timelineRevision: r.timeline_revision ?? 0,
      sessions: [],
      subagents: [],
      workspaces: [],
      plans: [],
    });
  }
  for (const s of sessions) {
    if (s.meta_repo) continue;
    if (!byName.has(s.repo)) {
      byName.set(s.repo, {
        name: s.repo,
        path: null,
        exists: false,
        git: null,
        timelineRevision: 0,
        sessions: [],
        subagents: [],
        workspaces: [],
        plans: [],
      });
    }
    const target = byName.get(s.repo)!;
    if (s.headless) {
      target.subagents.push(s);
    } else {
      target.sessions.push(s);
    }
  }
  for (const workspace of workspaces) {
    if (workspace.kind === "main" || workspace.state === "deleted") continue;
    if (!byName.has(workspace.repo_name)) {
      byName.set(workspace.repo_name, {
        name: workspace.repo_name,
        path: null,
        exists: false,
        git: null,
        timelineRevision: 0,
        sessions: [],
        subagents: [],
        workspaces: [],
        plans: [],
      });
    }
    byName.get(workspace.repo_name)!.workspaces.push(workspace);
  }
  for (const plan of plans) {
    if (!byName.has(plan.repo_name)) {
      byName.set(plan.repo_name, {
        name: plan.repo_name,
        path: null,
        exists: false,
        git: null,
        timelineRevision: 0,
        sessions: [],
        subagents: [],
        workspaces: [],
        plans: [],
      });
    }
    byName.get(plan.repo_name)!.plans.push(plan);
  }
  for (const g of byName.values()) {
    g.sessions.sort(sessionCompare);
    g.subagents.sort(
      (a, b) =>
        Number(b.state === "live") - Number(a.state === "live") ||
        sessionCompare(a, b),
    );
    g.workspaces.sort(workspaceCompare);
    g.plans.sort(
      (a, b) =>
        new Date(b.updated_at).getTime() - new Date(a.updated_at).getTime(),
    );
  }
  return Array.from(byName.values()).sort((a, b) =>
    a.name.localeCompare(b.name),
  );
}

interface OpenSessionGroupData {
  key: string;
  name: string;
  collection: boolean;
  sessions: SessionView[];
  orphanSubagents: SessionView[];
}

/** Groups running sessions by meta-repo or repo, collections first, in name
 * order so activity never moves a group. Session order is preserved. */
function groupOpenSessions(
  sessions: SessionView[],
  orphanSubagents: SessionView[] = [],
): OpenSessionGroupData[] {
  const groups = new Map<string, OpenSessionGroupData>();
  const ensureGroup = (session: SessionView): OpenSessionGroupData => {
    const meta = session.meta_repo;
    const key = meta ? `meta:${meta.id}` : `repo:${session.repo}`;
    let group = groups.get(key);
    if (!group) {
      group = {
        key,
        name: meta?.name ?? session.repo,
        collection: Boolean(meta),
        sessions: [],
        orphanSubagents: [],
      };
      groups.set(key, group);
    }
    return group;
  };
  for (const session of sessions) {
    ensureGroup(session).sessions.push(session);
  }
  for (const subagent of orphanSubagents) {
    ensureGroup(subagent).orphanSubagents.push(subagent);
  }
  return Array.from(groups.values()).sort(
    (a, b) =>
      Number(b.collection) - Number(a.collection) ||
      a.name.localeCompare(b.name),
  );
}

function defaultRepoExpanded(group: RepoGroupData): boolean {
  return (
    group.sessions.length > 0 ||
    group.subagents.length > 0 ||
    group.workspaces.length > 0 ||
    group.plans.length > 0
  );
}

function sessionCompare(a: SessionView, b: SessionView): number {
  const ap = a.pinned ? 1 : 0;
  const bp = b.pinned ? 1 : 0;
  if (ap !== bp) return bp - ap;
  return (
    new Date(b.created_at).getTime() - new Date(a.created_at).getTime() ||
    a.id.localeCompare(b.id)
  );
}

function matchesSession(
  session: SessionView,
  query: string,
  parentName?: string,
): boolean {
  const terms = query.trim().toLowerCase().split(/\s+/);
  const text = [
    session.label,
    session.agent_label,
    session.agent_task,
    session.repo,
    session.meta_repo?.name,
    parentName,
    session.workspace?.branch_name,
    session.current_session_agent,
    session.agent_runtime?.agent,
    session.current_plan?.title,
    session.dispatch_prompt,
    session.id,
  ]
    .filter(Boolean)
    .join(" ")
    .toLowerCase();
  return terms.every((term) => text.includes(term));
}

function workspaceCompare(a: WorkspaceView, b: WorkspaceView): number {
  const dirtyA = a.git.uncommitted_count > 0 ? 1 : 0;
  const dirtyB = b.git.uncommitted_count > 0 ? 1 : 0;
  if (dirtyA !== dirtyB) return dirtyB - dirtyA;
  return new Date(b.updated_at).getTime() - new Date(a.updated_at).getTime();
}

interface MetaRepoGroupProps {
  compact?: boolean;
  metaRepo: MetaRepoView;
  sessions: SessionView[];
  expanded: boolean;
  newSessionOpen: boolean;
  onToggle: (id: string, expanded: boolean) => void;
  onSetNewSession: (id: string | null) => void;
  onCreateSession: (
    id: string,
    form: NewSessionFormValue,
  ) => void | Promise<void>;
  onEdit: (id: string) => void;
  onDelete: (metaRepo: MetaRepoView) => void;
  registerAnchor: (id: string, el: HTMLLIElement | null) => void;
  selection: RepoGroupSelection;
  sessionOps: RepoGroupSessionOps;
  isUnread: (sessionId: string, lastEventAt: string | null) => boolean;
  children: React.ReactNode;
}

function MetaRepoGroup({
  compact = false,
  metaRepo,
  sessions,
  expanded,
  newSessionOpen,
  onToggle,
  onSetNewSession,
  onCreateSession,
  onEdit,
  onDelete,
  registerAnchor,
  selection,
  sessionOps,
  isUnread,
  children,
}: MetaRepoGroupProps) {
  const anchorRef = useCallback(
    (el: HTMLLIElement | null) => registerAnchor(metaRepo.id, el),
    [metaRepo.id, registerAnchor],
  );
  const toggle = useCallback(
    () => onToggle(metaRepo.id, !expanded),
    [expanded, metaRepo.id, onToggle],
  );
  const toggleNewSession = useCallback(() => {
    if (!expanded) onToggle(metaRepo.id, true);
    onSetNewSession(newSessionOpen ? null : metaRepo.id);
  }, [expanded, metaRepo.id, newSessionOpen, onSetNewSession, onToggle]);
  const cancelNewSession = useCallback(
    () => onSetNewSession(null),
    [onSetNewSession],
  );
  const submitNewSession = useCallback(
    (form: NewSessionFormValue) => onCreateSession(metaRepo.id, form),
    [metaRepo.id, onCreateSession],
  );
  const edit = useCallback(() => onEdit(metaRepo.id), [metaRepo.id, onEdit]);
  const requestDelete = useCallback(
    () => onDelete(metaRepo),
    [metaRepo, onDelete],
  );

  return (
    <li
      className="sidebar__meta-group"
      ref={anchorRef}
      data-meta-repo-id={metaRepo.id}
    >
      <div className="sidebar__meta-header">
        <button
          type="button"
          className="sidebar__meta-toggle"
          onClick={toggle}
          aria-expanded={expanded}
        >
          <span
            className={
              expanded
                ? "sidebar__chevron sidebar__chevron--open"
                : "sidebar__chevron"
            }
          >
            <Icon name="chevron-right" size={12} />
          </span>
          <Icon name="layers" size={12} />
          <span className="sidebar__meta-name">{metaRepo.name}</span>
          <span className="sidebar__group-count">
            {metaRepo.members.length}
          </span>
        </button>
        <Tooltip label={`New session in ${metaRepo.name}`}>
          <button
            type="button"
            className="sidebar__icon-button sidebar__meta-action"
            aria-label={`New session in ${metaRepo.name}`}
            onClick={toggleNewSession}
            disabled={metaRepo.members.length === 0}
          >
            <Icon name="plus" size={12} />
          </button>
        </Tooltip>
        {!compact && (
          <>
            <Tooltip label={`Edit ${metaRepo.name}`}>
              <button
                type="button"
                className="sidebar__icon-button sidebar__meta-action"
                aria-label={`Edit ${metaRepo.name}`}
                onClick={edit}
              >
                <Icon name="settings" size={12} />
              </button>
            </Tooltip>
            <Tooltip label={`Delete ${metaRepo.name}`}>
              <button
                type="button"
                className="sidebar__icon-button sidebar__icon-button--danger sidebar__meta-action"
                aria-label={`Delete ${metaRepo.name}`}
                onClick={requestDelete}
              >
                <Icon name="trash-2" size={12} />
              </button>
            </Tooltip>
          </>
        )}
      </div>
      {expanded && (
        <div className="sidebar__meta-body">
          {(newSessionOpen || sessions.length > 0) && (
            <div className="sidebar__meta-sessions">
              {!compact && (
                <div className="sidebar__ungrouped-label">
                  Collection sessions
                </div>
              )}
              {newSessionOpen && (
                <NewSessionForm
                  mainOnly
                  onSubmit={submitNewSession}
                  onCancel={cancelNewSession}
                />
              )}
              {sessions.map((session) => (
                <SessionRow
                  key={session.id}
                  session={session}
                  compact={compact}
                  selected={session.id === selection.selectedSessionId}
                  unread={isUnread(session.id, session.last_event_at)}
                  onSelect={selection.onSelectSession}
                  onDelete={sessionOps.onRequestDelete}
                  onUpdate={sessionOps.onUpdateSession}
                />
              ))}
            </div>
          )}
          {children}
        </div>
      )}
    </li>
  );
}

const MAX_SUBAGENT_TOOLTIP_CHARS = 1_600;

function subagentPromptTooltip(session: SessionView): string {
  const raw = session.dispatch_prompt?.trim();
  if (raw) {
    if (raw.length <= MAX_SUBAGENT_TOOLTIP_CHARS) return raw;
    return `${raw.slice(0, MAX_SUBAGENT_TOOLTIP_CHARS - 1).trimEnd()}…`;
  }
  if (session.current_plan?.title) {
    return session.current_plan.title;
  }
  return "Dispatched headless subagent";
}

function subagentLineTitle(session: SessionView): string {
  return (
    session.current_plan?.title?.trim() ||
    session.label?.trim() ||
    session.agent_label?.trim() ||
    session.workspace?.branch_name?.trim() ||
    `${session.agent_runtime?.agent ?? session.current_session_agent ?? "subagent"} worker`
  );
}

function HeadlessSubagentLine({
  session,
  nested = false,
}: {
  session: SessionView;
  nested?: boolean;
}) {
  const agent =
    session.agent_runtime?.agent ?? session.current_session_agent ?? null;
  const live = session.state === "live";
  const title = subagentLineTitle(session);
  const prompt = subagentPromptTooltip(session);
  return (
    <Tooltip label={prompt} placement="right">
      <div
        className={`sidebar__subagent${nested ? " sidebar__subagent--nested" : ""}${live ? " sidebar__subagent--live" : ""}`}
        data-headless-subagent={session.id}
        data-spawned-by={session.spawned_by_pty_id ?? undefined}
      >
        <span
          className={`sidebar__subagent-dot${live ? " sidebar__subagent-dot--live" : ""}`}
          aria-hidden="true"
        />
        <span className="sidebar__subagent-title">{title}</span>
        {agent ? (
          <span className="sidebar__subagent-agent">{agent}</span>
        ) : null}
      </div>
    </Tooltip>
  );
}

function OpenSessionGroup({
  group,
  subagentsByParent,
  expanded,
  onToggle,
  selection,
  sessionOps,
  isUnread,
}: {
  group: OpenSessionGroupData;
  subagentsByParent: ReadonlyMap<string, SessionView[]>;
  expanded: boolean;
  onToggle: (key: string) => void;
  selection: RepoGroupSelection;
  sessionOps: RepoGroupSessionOps;
  isUnread: (sessionId: string, lastEventAt: string | null) => boolean;
}) {
  const toggle = useCallback(() => onToggle(group.key), [group.key, onToggle]);
  return (
    <section data-open-group={group.name} aria-label={group.name}>
      <button
        type="button"
        className="sidebar__open-header"
        onClick={toggle}
        aria-expanded={expanded}
      >
        <span
          className={
            expanded
              ? "sidebar__chevron sidebar__chevron--open"
              : "sidebar__chevron"
          }
        >
          <Icon name="chevron-right" size={12} />
        </span>
        {group.collection && <Icon name="layers" size={12} />}
        <span className="sidebar__open-name">{group.name}</span>
        <span className="sidebar__group-count">
          {group.sessions.length || group.orphanSubagents.length}
        </span>
      </button>
      {expanded && (
        <>
          {group.sessions.map((session) => {
            const spawned = subagentsByParent.get(session.id);
            return (
              <div key={session.id} className="sidebar__open-entry">
                <SessionRow
                  session={session}
                  compact
                  selected={session.id === selection.selectedSessionId}
                  unread={isUnread(session.id, session.last_event_at)}
                  onSelect={selection.onSelectSession}
                  onDelete={sessionOps.onRequestDelete}
                  onUpdate={sessionOps.onUpdateSession}
                />
                {spawned && spawned.length > 0 && (
                  <div
                    className="sidebar__subagent-list"
                    aria-label="Spawned subagents"
                  >
                    {spawned.map((subagent) => (
                      <HeadlessSubagentLine
                        key={subagent.id}
                        session={subagent}
                        nested
                      />
                    ))}
                  </div>
                )}
              </div>
            );
          })}
          {group.orphanSubagents.map((subagent) => (
            <HeadlessSubagentLine key={subagent.id} session={subagent} />
          ))}
        </>
      )}
    </section>
  );
}

// ─── Repo group ─────────────────────────────────────────────────────

interface RepoGroupSelection {
  selectedSessionId: string | null;
  onSelectSession: (id: string) => void;
}

interface RepoGroupSessionOps {
  onRequestDelete: (id: string) => void;
  onUpdateSession: (
    id: string,
    patch: {
      label?: string | null;
      pinned?: boolean;
      color?: SessionColor | null;
    },
  ) => void | Promise<void>;
}

interface RepoGroupRepoOps {
  onRequestRenameRepo: (name: string) => void;
  onRenameRepo: (name: string, nextName: string) => void | Promise<void>;
  onCancelRenameRepo: () => void;
  onRequestDeleteRepo: (group: RepoGroupData, force?: boolean) => void;
}

interface RepoGroupWorkspaceOps {
  onResumeWorkspace: (workspace: WorkspaceView) => void | Promise<void>;
  onRequestDeleteWorkspace: (workspace: WorkspaceView, force?: boolean) => void;
}

/** Base handlers — stable at the parent level and curried per-repo by
 * RepoGroup itself. Keeping the curry inside the group avoids creating
 * new closure/object literals in the parent map body on every render. */
interface RepoGroupBaseHandlers {
  toggleRepo: (name: string, currentlyExpanded: boolean) => void;
  setNewSessionFor: (next: (prev: string | null) => string | null) => void;
  createSession: (
    repoName: string,
    form: NewSessionFormValue,
  ) => void | Promise<void>;
  registerAnchor: (name: string, el: HTMLLIElement | null) => void;
}

interface RepoGroupProps {
  compact?: boolean;
  group: RepoGroupData;
  expanded: boolean;
  newSessionRepoName: string | null;
  renamingRepoName: string | null;
  handlers: RepoGroupBaseHandlers;
  selection: RepoGroupSelection;
  repoOps: RepoGroupRepoOps;
  sessionOps: RepoGroupSessionOps;
  workspaceOps: RepoGroupWorkspaceOps;
  isUnread: (sessionId: string, lastEventAt: string | null) => boolean;
  onError: (message: string | null) => void;
  revealRequest: { repo: string; path: string; nonce: number } | null;
}

function RepoGroup({
  compact = false,
  group,
  expanded,
  newSessionRepoName,
  renamingRepoName,
  handlers,
  selection,
  repoOps,
  sessionOps,
  workspaceOps,
  isUnread,
  onError,
  revealRequest,
}: RepoGroupProps) {
  const openTab = useTabs((store) => store.openTab);
  const openCtx = useContextMenu((store) => store.open);
  const { selectedSessionId, onSelectSession } = selection;
  const {
    onRequestRenameRepo,
    onRenameRepo,
    onCancelRenameRepo,
    onRequestDeleteRepo,
  } = repoOps;
  const { onRequestDelete, onUpdateSession } = sessionOps;
  const { onResumeWorkspace, onRequestDeleteWorkspace } = workspaceOps;
  const { toggleRepo, setNewSessionFor, createSession, registerAnchor } =
    handlers;
  const anchorRef = useCallback(
    (el: HTMLLIElement | null) => registerAnchor(group.name, el),
    [registerAnchor, group.name],
  );

  const onToggle = useCallback(
    () => toggleRepo(group.name, expanded),
    [toggleRepo, group.name, expanded],
  );
  const newSessionOpen = newSessionRepoName === group.name;
  const newSessionOnStart = useCallback(() => {
    if (!expanded) toggleRepo(group.name, false);
    setNewSessionFor((prev) => (prev === group.name ? null : group.name));
  }, [expanded, toggleRepo, setNewSessionFor, group.name]);
  const newSessionOnSubmit = useCallback(
    (form: NewSessionFormValue) => createSession(group.name, form),
    [createSession, group.name],
  );
  const newSessionOnCancel = useCallback(
    () => setNewSessionFor(() => null),
    [setNewSessionFor],
  );
  const repoRenameOpen = renamingRepoName === group.name;
  const startRepoRename = useCallback(
    () => onRequestRenameRepo(group.name),
    [group.name, onRequestRenameRepo],
  );
  const submitRepoRename = useCallback(
    (value: string) => onRenameRepo(group.name, value),
    [group.name, onRenameRepo],
  );
  const requestRepoDelete = useCallback(
    () => onRequestDeleteRepo(group, false),
    [group, onRequestDeleteRepo],
  );
  const newSessionOnStartClick = useCallback(
    (e: React.MouseEvent) => {
      e.stopPropagation();
      newSessionOnStart();
    },
    [newSessionOnStart],
  );
  const openPlans = useCallback(
    (nodeId?: string) => {
      appCommands.openPlan({ repo: group.name, nodeId });
      appCommands.closeDrawer();
    },
    [group.name],
  );
  const openPlansClick = useCallback(() => openPlans(), [openPlans]);
  const openPlansButtonClick = useCallback(
    (event: React.MouseEvent) => {
      event.stopPropagation();
      openPlans();
    },
    [openPlans],
  );

  const toggleSessionsSub = useCallback(
    () => setSubOpen((p) => ({ ...p, sessions: !p.sessions })),
    [],
  );
  const toggleSubagentsSub = useCallback(
    () => setSubOpen((p) => ({ ...p, subagents: !p.subagents })),
    [],
  );
  const togglePlansSub = useCallback(
    () => setSubOpen((p) => ({ ...p, plans: !p.plans })),
    [],
  );
  const toggleFilesSub = useCallback(
    () => setSubOpen((p) => ({ ...p, files: !p.files })),
    [],
  );
  const toggleGitSub = useCallback(
    () => setSubOpen((p) => ({ ...p, gitSection: !p.gitSection })),
    [],
  );
  const git = group.git;
  const [subOpen, setSubOpen] = useState({
    plans: true,
    sessions: true,
    subagents: true,
    workspaces: true,
    files: false,
    gitSection: true,
  });
  const toggleWorkspacesSub = useCallback(
    () => setSubOpen((p) => ({ ...p, workspaces: !p.workspaces })),
    [],
  );

  // Reveal requests (agent file-touches, "Reveal in file tree" menu,
  // etc.) should respect the Files subsection's current toggle: if
  // the user has it collapsed, stay collapsed. The tree itself still
  // auto-expands ancestor directories when Files is open — that's
  // gated by the subOpen.files render check below.

  // Compute staleness colour: needs the max event age across sessions
  // in this repo versus the last-commit time.
  const latestEventAt = useMemo(() => {
    let max = 0;
    for (const s of group.sessions) {
      if (s.last_event_at) {
        const t = new Date(s.last_event_at).getTime();
        if (t > max) max = t;
      }
    }
    return max > 0 ? max : null;
  }, [group.sessions]);
  const staleness = stalenessFor(git, latestEventAt);
  const webUrl = git?.web_url ?? null;
  const ciRunUrl = git?.ci?.run_url ?? null;
  const onRepoContextMenu = useMemo(
    () =>
      contextMenuHandler(openCtx, () => [
        {
          kind: "item" as const,
          id: "open-repo-plans",
          label: "Open published plans",
          onSelect: () => {
            appCommands.openPlan({ repo: group.name });
            appCommands.closeDrawer();
          },
        },
        {
          kind: "item" as const,
          id: "open-repo-timeline",
          label: "Open repo timeline",
          onSelect: () => {
            openTab({ kind: "timeline", repo: group.name }, "bottom");
            appCommands.closeDrawer();
          },
        },
        {
          kind: "item" as const,
          id: "open-repo-diff",
          label: "Open repo diff",
          onSelect: () => {
            openTab({ kind: "diff", repo: group.name });
            appCommands.closeDrawer();
          },
        },
        { kind: "separator" as const },
        {
          kind: "item" as const,
          id: "go-to-repo",
          label: "Go to repo",
          disabled: !webUrl,
          onSelect: () => openExternal(webUrl),
        },
        ...(ciRunUrl
          ? [
              {
                kind: "item" as const,
                id: "open-ci-run",
                label: "Open latest CI run",
                onSelect: () => openExternal(ciRunUrl),
              },
            ]
          : []),
        { kind: "separator" as const },
        {
          kind: "item" as const,
          id: "rename-repo",
          label: "Rename repo",
          disabled: !group.exists,
          onSelect: startRepoRename,
        },
        {
          kind: "item" as const,
          id: "delete-repo",
          label: "Delete repo",
          disabled: !group.exists,
          destructive: true,
          onSelect: requestRepoDelete,
        },
      ]),
    [
      openCtx,
      openTab,
      group.name,
      group.exists,
      requestRepoDelete,
      startRepoRename,
      webUrl,
      ciRunUrl,
    ],
  );

  return (
    <li className="sidebar__group" ref={anchorRef} data-repo-name={group.name}>
      <div className="sidebar__group-header">
        {repoRenameOpen ? (
          <RenameInput
            initial={group.name}
            onSubmit={submitRepoRename}
            onCancel={onCancelRenameRepo}
            placeholder="Repo name"
            ariaLabel="Repo name"
          />
        ) : (
          <button
            type="button"
            className="sidebar__group-toggle"
            onClick={onToggle}
            aria-expanded={expanded}
            onContextMenu={onRepoContextMenu}
          >
            <span
              className={
                expanded
                  ? "sidebar__chevron sidebar__chevron--open"
                  : "sidebar__chevron"
              }
            >
              <Icon name="chevron-right" size={12} />
            </span>
            <span className="sidebar__group-name">{group.name}</span>
            {!compact && git?.ci && (
              <RepoCiChip ci={git.ci} branch={git.branch} age={relativeAge} />
            )}
            {!compact && git && <RepoBadge git={git} staleness={staleness} />}
          </button>
        )}
        {compact && (
          <button
            type="button"
            className="sidebar__icon-button"
            aria-label={`New session in ${group.name}`}
            onClick={newSessionOnStartClick}
            disabled={!group.exists}
          >
            <Icon name="plus" size={14} />
          </button>
        )}
      </div>

      {expanded && (
        <div className="sidebar__repo-body">
          {!compact && (
            <Subsection
              label="Plans"
              open={subOpen.plans}
              onToggle={togglePlansSub}
              count={group.plans.length}
              rightSlot={
                <Tooltip label={`Open plans for ${group.name}`}>
                  <button
                    type="button"
                    className="sidebar__icon-button"
                    aria-label={`Open plans for ${group.name}`}
                    onClick={openPlansButtonClick}
                  >
                    <Icon name="plus" size={14} />
                  </button>
                </Tooltip>
              }
            >
              {group.plans.length === 0 ? (
                <button
                  type="button"
                  className="sidebar__plan-empty"
                  onClick={openPlansClick}
                >
                  — start a published plan —
                </button>
              ) : null}
              {group.plans.length > 0 ? (
                <PlanTree
                  nodes={group.plans}
                  variant="sidebar"
                  label={`Plans for ${group.name}`}
                  onOpenNode={openPlans}
                />
              ) : null}
            </Subsection>
          )}

          <Subsection
            label="Sessions"
            plain={compact}
            open={subOpen.sessions}
            onToggle={toggleSessionsSub}
            count={group.sessions.length}
            rightSlot={
              <Tooltip label={`New session in ${group.name}`}>
                <button
                  type="button"
                  className="sidebar__icon-button"
                  aria-label={`New session in ${group.name}`}
                  onClick={newSessionOnStartClick}
                  disabled={!group.exists}
                >
                  <Icon name="plus" size={14} />
                </button>
              </Tooltip>
            }
          >
            {newSessionOpen && (
              <NewSessionForm
                onSubmit={newSessionOnSubmit}
                onCancel={newSessionOnCancel}
              />
            )}
            {group.sessions.length === 0 && (
              <div className="sidebar__muted">— no sessions —</div>
            )}
            {group.sessions.map((s) => (
              <SessionRow
                key={s.id}
                session={s}
                compact={compact}
                selected={s.id === selectedSessionId}
                unread={isUnread(s.id, s.last_event_at)}
                onSelect={onSelectSession}
                onDelete={onRequestDelete}
                onUpdate={onUpdateSession}
              />
            ))}
          </Subsection>

          {!compact && (
            <>
              <Subsection
                label="Subagents"
                open={subOpen.subagents}
                onToggle={toggleSubagentsSub}
                count={group.subagents.length}
              >
                {group.subagents.length === 0 && (
                  <div className="sidebar__muted">— no subagents —</div>
                )}
                {group.subagents.map((subagent) => (
                  <HeadlessSubagentLine key={subagent.id} session={subagent} />
                ))}
              </Subsection>

              <Subsection
                label="Workspaces"
                open={subOpen.workspaces}
                onToggle={toggleWorkspacesSub}
                count={group.workspaces.length}
              >
                {group.workspaces.length === 0 && (
                  <div className="sidebar__muted">
                    — no isolated workspaces —
                  </div>
                )}
                {group.workspaces.map((workspace) => (
                  <WorkspaceRow
                    key={workspace.id}
                    workspace={workspace}
                    sessions={group.sessions}
                    onResume={onResumeWorkspace}
                    onRequestDelete={onRequestDeleteWorkspace}
                  />
                ))}
              </Subsection>

              <Subsection
                label="Files"
                open={subOpen.files}
                onToggle={toggleFilesSub}
              >
                {subOpen.files && (
                  <FileTree
                    repoName={group.name}
                    gitSummary={git}
                    onError={onError}
                    revealRequest={revealRequest}
                  />
                )}
              </Subsection>

              <Subsection
                label="Git"
                open={subOpen.gitSection}
                onToggle={toggleGitSub}
              >
                <GitPanel git={git} />
              </Subsection>
            </>
          )}
        </div>
      )}
    </li>
  );
}

function Subsection({
  plain = false,
  label,
  open,
  onToggle,
  count,
  rightSlot,
  children,
}: {
  plain?: boolean;
  label: string;
  open: boolean;
  onToggle: () => void;
  count?: number;
  rightSlot?: React.ReactNode;
  children: React.ReactNode;
}) {
  if (plain) return <div className="sidebar__compact-sessions">{children}</div>;
  return (
    <div className="sidebar__sub">
      <div className="sidebar__sub-header">
        <button
          type="button"
          className="sidebar__sub-toggle"
          onClick={onToggle}
        >
          <span
            className={
              open
                ? "sidebar__chevron sidebar__chevron--open"
                : "sidebar__chevron"
            }
          >
            <Icon name="chevron-right" size={12} />
          </span>
          <span className="sidebar__sub-label">{label}</span>
          {count != null && <span className="sidebar__sub-count">{count}</span>}
        </button>
        {rightSlot}
      </div>
      {open && <div className="sidebar__sub-body">{children}</div>}
    </div>
  );
}

function RepoBadge({
  git,
  staleness,
}: {
  git: RepoGitSummary;
  staleness: "green" | "amber" | "red";
}) {
  const age = git.last_commit ? relativeAge(git.last_commit.committed_at) : "—";
  const tooltip = git.last_commit
    ? `${git.branch ?? "detached"} · ${git.uncommitted_count} uncommitted · last ${age}\n“${git.last_commit.subject}”`
    : `${git.branch ?? "detached"} · no commits`;
  return (
    <Tooltip label={tooltip}>
      <span
        className={`sidebar__repo-badge sidebar__repo-badge--${staleness}`}
        data-staleness={staleness}
      >
        <span className="sidebar__repo-branch">
          <Icon name="git-branch" size={12} />
          <span>{git.branch ?? "—"}</span>
        </span>
        {git.uncommitted_count > 0 && (
          <span className="sidebar__repo-dot">
            <Icon name="dirty" size={12} />
            <span className="tabular">{git.uncommitted_count}</span>
          </span>
        )}
        <span className="sidebar__repo-age tabular">{age}</span>
      </span>
    </Tooltip>
  );
}

// ─── Workspace row ─────────────────────────────────────────────────

interface WorkspaceRowProps {
  workspace: WorkspaceView;
  sessions: SessionView[];
  onResume: (workspace: WorkspaceView) => void | Promise<void>;
  onRequestDelete: (workspace: WorkspaceView, force?: boolean) => void;
}

function WorkspaceRow({
  workspace,
  sessions,
  onResume,
  onRequestDelete,
}: WorkspaceRowProps) {
  const openCtx = useContextMenu((store) => store.open);
  const openTab = useTabs((store) => store.openTab);
  const linkedSession = workspace.created_by_session_id
    ? sessions.find((session) => session.id === workspace.created_by_session_id)
    : null;
  const dirtyCount = workspace.git.uncommitted_count;
  const displayBranch = workspace.branch_name ?? "isolated";
  const displayName = displayBranch.replace(/^sulion\//, "");
  const meta = [
    workspace.state,
    dirtyCount > 0 ? `${dirtyCount} dirty` : "clean",
    linkedSession ? `session ${linkedSession.id.slice(0, 8)}` : "no session",
    ageSince(workspace.updated_at),
  ].join(" · ");

  const openDiff = useCallback(() => {
    openTab({
      kind: "diff",
      repo: workspace.repo_name,
      workspaceId: workspace.id,
    });
    appCommands.closeDrawer();
  }, [openTab, workspace.id, workspace.repo_name]);
  const resume = useCallback(() => {
    void onResume(workspace);
  }, [onResume, workspace]);
  const requestDelete = useCallback(
    () => onRequestDelete(workspace, false),
    [onRequestDelete, workspace],
  );
  const requestForceDelete = useCallback(
    () => onRequestDelete(workspace, true),
    [onRequestDelete, workspace],
  );
  const menuItems = useMemo<MenuItem[]>(
    () => [
      {
        kind: "item",
        id: "resume-workspace",
        label: "Resume workspace",
        onSelect: resume,
      },
      {
        kind: "item",
        id: "open-workspace-diff",
        label: "Open workspace diff",
        onSelect: openDiff,
      },
      { kind: "separator" },
      {
        kind: "item",
        id: "delete-workspace",
        label: "Delete workspace",
        destructive: true,
        onSelect: requestDelete,
      },
      {
        kind: "item",
        id: "force-delete-workspace",
        label: "Force delete workspace",
        destructive: true,
        onSelect: requestForceDelete,
      },
    ],
    [openDiff, requestDelete, requestForceDelete, resume],
  );
  const buildMenuItems = useCallback(() => menuItems, [menuItems]);
  const { onContextMenu, onKeyDown } = useMemo(
    () => contextMenuTriggerProps(openCtx, buildMenuItems),
    [buildMenuItems, openCtx],
  );

  return (
    <div className="sidebar__workspace-row">
      <Tooltip label="Open workspace diff">
        <button
          type="button"
          className="sidebar__workspace-main"
          onClick={openDiff}
          onContextMenu={onContextMenu}
          onKeyDown={onKeyDown}
        >
          <span className="sidebar__workspace-icon" aria-hidden>
            <Icon name="layers" size={14} />
          </span>
          <span className="sidebar__workspace-text">
            <span className="sidebar__workspace-name">{displayName}</span>
            <span className="sidebar__workspace-meta tabular">{meta}</span>
          </span>
        </button>
      </Tooltip>
      <div className="sidebar__workspace-actions">
        <Tooltip label="Resume workspace">
          <button
            type="button"
            className="sidebar__icon-button"
            aria-label={`Resume workspace ${displayName}`}
            onClick={resume}
          >
            <Icon name="terminal" size={14} />
          </button>
        </Tooltip>
        <Tooltip label="Open workspace diff">
          <button
            type="button"
            className="sidebar__icon-button"
            aria-label={`Open workspace diff ${displayName}`}
            onClick={openDiff}
          >
            <Icon name="diff" size={14} />
          </button>
        </Tooltip>
        <Tooltip label="Delete workspace">
          <button
            type="button"
            className="sidebar__icon-button sidebar__icon-button--danger"
            aria-label={`Delete workspace ${displayName}`}
            onClick={requestDelete}
          >
            <Icon name="trash-2" size={14} />
          </button>
        </Tooltip>
      </div>
    </div>
  );
}

// ─── File tree ──────────────────────────────────────────────────────

function FileTree({
  repoName,
  gitSummary,
  onError,
  revealRequest,
}: {
  repoName: string;
  gitSummary: RepoGitSummary | null;
  onError: (message: string | null) => void;
  revealRequest: { repo: string; path: string; nonce: number } | null;
}) {
  const { state, loadDir, hardRefresh, setShowAll, expandPath, loadDirty } =
    useRepos(
      useShallow((store) => ({
        state: store.repos[repoName],
        loadDir: store.loadDir,
        hardRefresh: store.hardRefresh,
        setShowAll: store.setShowAll,
        expandPath: store.expandPath,
        loadDirty: store.loadDirty,
      })),
    );

  useEffect(() => {
    if (state?.tree[""] === undefined) {
      loadDir(repoName, "");
    }
  }, [loadDir, repoName, state?.tree]);

  useEffect(() => {
    if (!revealRequest) return;
    expandPath(repoName, revealRequest.path);
  }, [expandPath, repoName, revealRequest]);

  useEffect(() => {
    loadDirty(repoName, gitSummary);
  }, [gitSummary, loadDirty, repoName]);

  const dirtyExpand = useMemo(
    () => dirtyAncestors(state?.git?.dirty_by_path ?? {}),
    [state?.git?.dirty_by_path],
  );

  const onShowAllChange = useCallback(
    (e: React.ChangeEvent<HTMLInputElement>) =>
      setShowAll(repoName, e.target.checked),
    [setShowAll, repoName],
  );

  const onHardRefresh = useCallback(() => {
    hardRefresh(repoName);
  }, [hardRefresh, repoName]);

  const root = state?.tree[""];
  if (root === undefined) {
    return <div className="sidebar__muted">loading…</div>;
  }
  if (root === null) {
    return <div className="sidebar__muted">loading…</div>;
  }

  return (
    <div className="sidebar__tree-body">
      <div className="sidebar__tree-toolbar">
        <Tooltip label={`Hard refresh ${repoName}`}>
          <button
            type="button"
            className="sidebar__icon-button"
            aria-label={`Hard refresh ${repoName}`}
            onClick={onHardRefresh}
          >
            <Icon name="refresh-cw" size={14} />
          </button>
        </Tooltip>
      </div>
      <TreeNodes
        repoName={repoName}
        path=""
        entries={root.entries}
        dirtyExpand={dirtyExpand}
        depth={0}
        onError={onError}
        revealRequest={revealRequest}
      />
      <label className="sidebar__tree-toggle">
        <input
          type="checkbox"
          checked={state?.showAll ?? false}
          onChange={onShowAllChange}
        />
        show all (incl. ignored)
      </label>
    </div>
  );
}

function TreeNodes({
  repoName,
  path,
  entries,
  dirtyExpand,
  depth,
  onError,
  revealRequest,
}: {
  repoName: string;
  path: string;
  entries: DirEntryView[];
  dirtyExpand: Set<string>;
  depth: number;
  onError: (message: string | null) => void;
  revealRequest: { repo: string; path: string; nonce: number } | null;
}) {
  return (
    <ul className="sidebar__tree-list">
      {entries.map((e) => {
        const childPath = path ? `${path}/${e.name}` : e.name;
        return (
          <TreeRow
            key={childPath}
            repoName={repoName}
            entry={e}
            fullPath={childPath}
            dirtyExpand={dirtyExpand}
            depth={depth}
            onError={onError}
            revealRequest={revealRequest}
          />
        );
      })}
    </ul>
  );
}

function TreeRow({
  repoName,
  entry,
  fullPath,
  dirtyExpand,
  depth,
  onError,
  revealRequest,
}: {
  repoName: string;
  entry: DirEntryView;
  fullPath: string;
  dirtyExpand: Set<string>;
  depth: number;
  onError: (message: string | null) => void;
  revealRequest: { repo: string; path: string; nonce: number } | null;
}) {
  const { state, loadDir, toggleDir, refresh } = useRepos(
    useShallow((store) => ({
      state: store.repos[repoName],
      loadDir: store.loadDir,
      toggleDir: store.toggleDir,
      refresh: store.refresh,
    })),
  );
  const [dragOver, setDragOver] = useState(false);
  const openCtx = useContextMenu((store) => store.open);
  const uploadInputRef = useRef<HTMLInputElement | null>(null);
  const rowRef = useRef<HTMLButtonElement | null>(null);

  const userExpanded = state?.expanded?.has(fullPath) ?? false;
  const userCollapsed = state?.collapsed?.has(fullPath) ?? false;
  const autoExpanded = dirtyExpand.has(fullPath);
  // User collapse wins over auto-expand-on-dirty. User expand wins
  // when set. Otherwise fall back to auto-expand.
  const isExpanded =
    entry.kind === "dir" &&
    (userCollapsed ? false : userExpanded || autoExpanded);

  useEffect(() => {
    if (entry.kind === "dir" && isExpanded) {
      loadDir(repoName, fullPath);
    }
  }, [entry.kind, fullPath, isExpanded, loadDir, repoName]);

  const isRevealTarget = revealRequest?.path === fullPath;
  const liveDirty =
    entry.kind === "file"
      ? (state?.git?.dirty_by_path[fullPath] ?? null)
      : entry.dirty;
  const liveDiff =
    entry.kind === "file"
      ? (state?.git?.diff_stats_by_path[fullPath] ?? entry.diff)
      : entry.diff;
  useEffect(() => {
    if (!isRevealTarget) return;
    rowRef.current?.scrollIntoView({ block: "center" });
  }, [isRevealTarget, revealRequest?.nonce]);

  const onClickRow = useCallback(() => {
    if (entry.kind === "dir") {
      toggleDir(repoName, fullPath, isExpanded);
    } else {
      appCommands.openFile({ repo: repoName, path: fullPath });
    }
  }, [entry.kind, toggleDir, repoName, fullPath, isExpanded]);

  const openFileTab = useCallback(
    () => appCommands.openFile({ repo: repoName, path: fullPath }),
    [repoName, fullPath],
  );

  const copyPath = useCallback(
    (variant: "absolute" | "relative") => {
      const text =
        variant === "absolute"
          ? `/home/dev/repos/${repoName}/${fullPath}`
          : fullPath;
      void navigator.clipboard?.writeText(text).catch(() => {
        /* ignore — HTTP deploys lack permission */
      });
    },
    [repoName, fullPath],
  );

  const onContextMenu = contextMenuHandler(openCtx, () => {
    const items: MenuItem[] = [];
    if (entry.kind === "file") {
      items.push({
        kind: "item",
        id: "open-file",
        label: "Open file",
        onSelect: openFileTab,
      });
      if (entry.dirty) {
        items.push({
          kind: "item",
          id: "open-diff",
          label: "Open diff",
          onSelect: () =>
            appCommands.openDiff({ repo: repoName, path: fullPath }),
        });
      }
      items.push({ kind: "separator" });
    } else {
      // dir
      items.push({
        kind: "item",
        id: "toggle",
        label: isExpanded ? "Collapse" : "Expand",
        onSelect: () => toggleDir(repoName, fullPath, isExpanded),
      });
      items.push({
        kind: "item",
        id: "upload",
        label: "Upload files here…",
        onSelect: () => uploadInputRef.current?.click(),
      });
      items.push({ kind: "separator" });
    }
    items.push({
      kind: "item",
      id: "copy-rel",
      label: "Copy relative path",
      onSelect: () => copyPath("relative"),
    });
    items.push({
      kind: "item",
      id: "copy-abs",
      label: "Copy absolute path",
      onSelect: () => copyPath("absolute"),
    });
    if (entry.dirty && entry.kind === "file") {
      items.push({ kind: "separator" });
      const staged = entry.dirty[0] !== " " && entry.dirty[0] !== "?";
      items.push({
        kind: "item",
        id: "stage",
        label: staged ? "Unstage" : "Stage",
        onSelect: async () => {
          try {
            await stageRepoPath(repoName, fullPath, !staged);
            refresh(repoName);
          } catch {
            /* swallowed; ref the error through the store next refresh */
          }
        },
      });
    }
    return items;
  });

  const onUploadChange = useCallback(
    async (e: React.ChangeEvent<HTMLInputElement>) => {
      const files = Array.from(e.target.files ?? []);
      for (const f of files) {
        try {
          await uploadFile({ repo: repoName }, fullPath, f);
        } catch (err) {
          onError(`Upload failed for ${f.name}: ${messageOf(err)}`);
        }
      }
      refresh(repoName);
      e.target.value = "";
    },
    [onError, refresh, repoName, fullPath],
  );

  const isDir = entry.kind === "dir";
  const onDirDragOver = useCallback((ev: React.DragEvent) => {
    if (ev.dataTransfer.types.includes("Files")) {
      ev.preventDefault();
      setDragOver(true);
    }
  }, []);
  const onDirDragLeave = useCallback(() => setDragOver(false), []);
  const onDirDrop = useCallback(
    async (ev: React.DragEvent) => {
      ev.preventDefault();
      setDragOver(false);
      const files = Array.from(ev.dataTransfer.files);
      for (const f of files) {
        try {
          await uploadFile({ repo: repoName }, fullPath, f);
        } catch (err) {
          onError(`Upload failed for ${f.name}: ${messageOf(err)}`);
        }
      }
      refresh(repoName);
    },
    [onError, refresh, repoName, fullPath],
  );
  const dropHandlers = useMemo(
    () =>
      isDir
        ? {
            onDragOver: onDirDragOver,
            onDragLeave: onDirDragLeave,
            onDrop: onDirDrop,
          }
        : {},
    [isDir, onDirDragOver, onDirDragLeave, onDirDrop],
  );

  const childEntries = state?.tree[fullPath];

  const rowStyle = useMemo(() => ({ paddingLeft: 4 + depth * 12 }), [depth]);
  const tooltip = liveDirty ? `${liveDirty.trim()} ${fullPath}` : fullPath;
  return (
    <li className="sidebar__tree-item">
      <Tooltip label={tooltip}>
        <button
          ref={rowRef}
          type="button"
          className={
            "sidebar__tree-row" +
            (entry.kind === "dir" ? " sidebar__tree-row--dir" : "") +
            (dragOver ? " sidebar__tree-row--drag-over" : "") +
            (liveDirty ? " sidebar__tree-row--dirty" : "") +
            (isRevealTarget ? " sidebar__tree-row--revealed" : "")
          }
          data-repo={repoName}
          data-path={fullPath}
          data-kind={entry.kind}
          // eslint-disable-next-line local/no-inline-styles -- depth is per-row; can't be expressed as a finite class set
          style={rowStyle}
          onClick={onClickRow}
          onContextMenu={onContextMenu}
          {...dropHandlers}
        >
          {entry.kind === "dir" && (
            <span
              className={
                isExpanded
                  ? "sidebar__chevron sidebar__chevron--open"
                  : "sidebar__chevron"
              }
            >
              <Icon name="chevron-right" size={12} />
            </span>
          )}
          {entry.kind === "file" && <span className="sidebar__tree-indent" />}
          {entry.kind === "dir" ? (
            <Icon
              name={isExpanded ? "folder-open" : "folder"}
              size={14}
              className="sidebar__tree-glyph"
            />
          ) : (
            <Icon name="file" size={14} className="sidebar__tree-glyph" />
          )}
          <span className="sidebar__tree-name">{entry.name}</span>
          {liveDirty && (
            <span className="sidebar__tree-dirty tabular">
              {liveDirty.trim() || liveDirty}
            </span>
          )}
          {liveDiff && (
            <span className="sidebar__tree-diff tabular">
              +{liveDiff.additions} -{liveDiff.deletions}
            </span>
          )}
        </button>
      </Tooltip>
      {entry.kind === "dir" && (
        <input
          ref={uploadInputRef}
          type="file"
          multiple
          className="sidebar__hidden-upload"
          onChange={onUploadChange}
          aria-hidden
        />
      )}
      {isExpanded &&
        entry.kind === "dir" &&
        childEntries !== undefined &&
        childEntries !== null && (
          <TreeNodes
            repoName={repoName}
            path={fullPath}
            entries={childEntries.entries}
            dirtyExpand={dirtyExpand}
            depth={depth + 1}
            onError={onError}
            revealRequest={revealRequest}
          />
        )}
    </li>
  );
}

// ─── Git panel ──────────────────────────────────────────────────────

function GitPanel({ git }: { git: RepoGitSummary | null }) {
  if (!git) {
    return <div className="sidebar__muted">no git info yet</div>;
  }
  if (!git.branch && !git.last_commit) {
    return <div className="sidebar__muted">not a git repo</div>;
  }
  return (
    <div className="sidebar__git">
      {git.last_commit ? (
        <div className="sidebar__git-last">
          <div className="sidebar__git-age">
            last commit · {relativeAge(git.last_commit.committed_at)}
          </div>
          <div className="sidebar__git-subject">
            "{git.last_commit.subject}"
          </div>
        </div>
      ) : (
        <div className="sidebar__muted">no commits yet</div>
      )}
      <div className="sidebar__git-counts">
        uncommitted: <strong>{git.uncommitted_count}</strong>
        {git.untracked_count > 0 && <> ({git.untracked_count} untracked)</>}
      </div>
      {git.recent_commits.length > 1 && (
        <div className="sidebar__git-recent">
          <div className="sidebar__git-recent-label">recent</div>
          <ul>
            {git.recent_commits.slice(1).map((c) => (
              <RecentCommit key={c.sha} commit={c} />
            ))}
          </ul>
        </div>
      )}
    </div>
  );
}

function RecentCommit({ commit }: { commit: GitCommit }) {
  return (
    <Tooltip label={commit.subject}>
      <li className="sidebar__git-recent-item">
        <span className="sidebar__git-recent-age tabular">
          {relativeAge(commit.committed_at)}
        </span>
        <span className="sidebar__git-recent-subject">{commit.subject}</span>
      </li>
    </Tooltip>
  );
}

// ─── Session row (unchanged behaviour; reshuffled for subsection) ───

function buildSessionMenuItems({
  session,
  openTab,
  isMobile,
  onRename,
  secretMenu,
  onUpdate,
  onUpgrade,
  onDelete,
}: {
  session: SessionView;
  openTab: TabStore["openTab"];
  isMobile: boolean;
  onRename: () => void;
  secretMenu: MenuItem;
  onUpdate: (patch: {
    label?: string | null;
    pinned?: boolean;
    color?: SessionColor | null;
  }) => void | Promise<void>;
  onUpgrade: () => void;
  onDelete: () => void;
}): MenuItem[] {
  const items: MenuItem[] = [];
  if (!isMobile) {
    items.push({
      kind: "item",
      id: "open-terminal",
      label: "Open terminal",
      onSelect: () => {
        openTab({ kind: "terminal", sessionId: session.id }, "top");
        appCommands.closeDrawer();
      },
    });
  }
  items.push(
    {
      kind: "item",
      id: "open-timeline",
      label: "Open timeline",
      onSelect: () => {
        openTab({ kind: "timeline", sessionId: session.id }, "bottom");
        appCommands.closeDrawer();
      },
    },
    {
      kind: "item",
      id: "future-prompts",
      label: "Future prompts",
      onSelect: () => appCommands.openFuturePrompts({ sessionId: session.id }),
    },
    secretMenu,
    {
      kind: "item",
      id: "open-repo-diff",
      label: session.workspace ? "Open workspace diff" : "Open repo diff",
      onSelect: () => {
        openTab({
          kind: "diff",
          repo: session.repo,
          workspaceId: session.workspace?.id,
        });
        appCommands.closeDrawer();
      },
    },
    { kind: "separator" },
    { kind: "item", id: "rename", label: "Rename", onSelect: onRename },
    {
      kind: "item",
      id: "pin",
      label: session.pinned ? "Unpin" : "Pin to top",
      onSelect: () => void onUpdate({ pinned: !session.pinned }),
    },
    {
      kind: "submenu",
      id: "colour",
      label: "Colour",
      items: [
        {
          kind: "item",
          id: "colour-none",
          label: "None",
          onSelect: () => void onUpdate({ color: null }),
        },
        ...SESSION_COLORS.map<MenuItem>((color) => ({
          kind: "item",
          id: `colour-${color}`,
          label: color,
          onSelect: () => void onUpdate({ color }),
        })),
      ],
    },
    { kind: "separator" },
    ...(session.state === "live"
      ? [
          {
            kind: "item",
            id: "upgrade",
            // Restarts the shell in place on the current toolset, resuming a
            // running agent; the node refuses with a plain error when there
            // is nothing newer.
            label: "Upgrade toolset (restarts shell)",
            onSelect: onUpgrade,
          } as MenuItem,
        ]
      : []),
    {
      kind: "item",
      id: "delete",
      label: "Delete session",
      destructive: true,
      onSelect: onDelete,
    },
  );
  return items;
}

interface SessionRowProps {
  compact?: boolean;
  session: SessionView;
  selected: boolean;
  unread: boolean;
  onSelect: (id: string) => void;
  onDelete: (id: string) => void;
  onUpdate: (
    id: string,
    patch: {
      label?: string | null;
      pinned?: boolean;
      color?: SessionColor | null;
    },
  ) => void | Promise<void>;
}

function SessionRow({
  compact = false,
  session: s,
  selected,
  unread,
  onSelect,
  onDelete,
  onUpdate,
}: SessionRowProps) {
  const [renaming, setRenaming] = useState(false);
  const isMobile = useIsMobileLayout();
  const openTab = useTabs((store) => store.openTab);
  const openCtx = useContextMenu((store) => store.open);
  const {
    secrets,
    grants,
    refreshSecrets,
    refreshGrants,
    enableGrant,
    revokeGrant,
  } = useSecretStore(
    useShallow((store) => ({
      secrets: store.secrets,
      grants: store.grantsBySession[s.id] ?? EMPTY_SECRET_GRANTS,
      refreshSecrets: store.refreshSecrets,
      refreshGrants: store.refreshGrants,
      enableGrant: store.enableGrant,
      revokeGrant: store.revokeGrant,
    })),
  );

  const selectThis = useCallback(() => onSelect(s.id), [onSelect, s.id]);
  const deleteThis = useCallback(() => onDelete(s.id), [onDelete, s.id]);
  const upgradeSession = useSessions((store) => store.upgradeSession);
  const upgradeThis = useCallback(() => {
    void upgradeSession(s.id).catch(() => undefined);
  }, [upgradeSession, s.id]);
  const updateThis = useCallback(
    (patch: Parameters<SessionRowProps["onUpdate"]>[1]) =>
      onUpdate(s.id, patch),
    [onUpdate, s.id],
  );
  const startRenaming = useCallback(() => setRenaming(true), []);
  const stopRenaming = useCallback(() => setRenaming(false), []);
  const openSecrets = useCallback(() => {
    openTab({ kind: "secrets", sessionId: s.id }, "top");
    appCommands.closeDrawer();
  }, [openTab, s.id]);
  useEffect(() => {
    void refreshSecrets().catch(() => undefined);
    void refreshGrants(s.id).catch(() => undefined);
  }, [refreshSecrets, refreshGrants, s.id]);
  const enableSecret = useCallback(
    (secretId: string, ttlSeconds: number | null) => {
      void enableGrant(s.id, secretId, ttlSeconds).catch(() => undefined);
    },
    [enableGrant, s.id],
  );
  const revokeSecret = useCallback(
    (secretId: string, repository?: boolean) => {
      void revokeGrant(s.id, secretId, repository).catch(() => undefined);
    },
    [revokeGrant, s.id],
  );
  const secretMenu = useMemo(
    () =>
      buildSecretContextMenu({
        secrets,
        grants,
        onEnable: enableSecret,
        onRevoke: revokeSecret,
        onOpenManager: openSecrets,
      }),
    [enableSecret, grants, openSecrets, revokeSecret, secrets],
  );

  const menuItems = useMemo(
    () =>
      buildSessionMenuItems({
        session: s,
        openTab,
        isMobile,
        onRename: startRenaming,
        secretMenu,
        onUpdate: updateThis,
        onUpgrade: upgradeThis,
        onDelete: deleteThis,
      }),
    [
      s,
      openTab,
      isMobile,
      startRenaming,
      secretMenu,
      updateThis,
      upgradeThis,
      deleteThis,
    ],
  );
  const buildMenuItems = useCallback(() => menuItems, [menuItems]);
  const openActions = useCallback(
    (event: React.MouseEvent<HTMLButtonElement>) => {
      const rect = event.currentTarget.getBoundingClientRect();
      openCtx({ clientX: rect.left, clientY: rect.bottom }, menuItems);
    },
    [openCtx, menuItems],
  );
  const { onContextMenu: onRowContextMenu, onKeyDown: onRowContextMenuKey } =
    useMemo(
      () => contextMenuTriggerProps(openCtx, buildMenuItems),
      [openCtx, buildMenuItems],
    );

  const sessionLabel = (() => {
    if (s.state === "dead") return "ended";
    if (s.state === "orphaned") return "orphaned";
    if (s.state === "deleted") return "—";
    if (!s.current_session_uuid) {
      return s.current_session_agent
        ? `${s.current_session_agent} starting`
        : "starting";
    }
    const agent = s.current_session_agent ?? "session";
    return `${agent} ${s.current_session_uuid.slice(0, 6)}`;
  })();

  const { primary: displayName, secondary: agentTask } = sessionIdentity(s);

  // Session working_dir relative to the repo root — displayed on the
  // row so you can tell "this session runs in src/" vs "this one at
  // the root" at a glance. Empty means the session runs at the repo
  // root (the common case).
  const cwdHint = (() => {
    if (s.workspace?.kind === "worktree") {
      return s.workspace.branch_name ?? "isolated";
    }
    const wd = s.working_dir;
    if (!wd) return null;
    const idx = wd.indexOf(`/${s.repo}/`);
    if (idx === -1) return null;
    const rel = wd.slice(idx + s.repo.length + 2).replace(/\/+$/, "");
    return rel.length > 0 ? rel : null;
  })();
  const workspaceTone = s.workspace?.kind === "worktree" ? "workspace" : null;

  const rowClass = [
    "sidebar__row",
    s.color ? `sidebar__row--color-${s.color}` : null,
  ]
    .filter(Boolean)
    .join(" ");

  const { icon: stateIcon, tone: stateTone } = SESSION_STATE_STYLES[s.state];

  const submitRename = useCallback(
    (value: string) => {
      const v = value.trim();
      void updateThis({ label: v.length === 0 ? null : v });
      setRenaming(false);
    },
    [updateThis],
  );

  return (
    <div className={rowClass}>
      {s.color && <span className="sidebar__color-accent" aria-hidden />}
      {renaming ? (
        <RenameInput
          initial={s.label ?? ""}
          onSubmit={submitRename}
          onCancel={stopRenaming}
        />
      ) : (
        <Tooltip
          label={
            compact
              ? (s.activity?.summary ?? s.activity?.reason ?? displayName)
              : "Right-click for session actions"
          }
        >
          <button
            type="button"
            className={
              selected
                ? "sidebar__session sidebar__session--active"
                : "sidebar__session"
            }
            data-session-id={s.id}
            data-session-name={displayName}
            data-session-repo={s.repo}
            onClick={selectThis}
            onDoubleClick={startRenaming}
            onContextMenu={onRowContextMenu}
            onKeyDown={onRowContextMenuKey}
          >
            <span
              className={`sidebar__dot sidebar__dot--${s.state} sidebar__dot--tone-${stateTone}`}
              aria-hidden
            >
              <Icon name={stateIcon} size={12} />
            </span>
            <span className="sidebar__session-main">
              <span className="sidebar__session-id">
                {s.pinned && (
                  <span className="sidebar__pin-indicator" aria-label="pinned">
                    <Icon name="pin" size={12} />
                  </span>
                )}
                <span className="sidebar__session-name">{displayName}</span>
              </span>
              {agentTask && (
                <span className="sidebar__session-agent-label">
                  {agentTask}
                </span>
              )}
              <span className="sidebar__session-meta tabular">
                {compact ? (
                  <>
                    <CompactSessionSummary
                      session={s}
                      fallback={sessionLabel}
                    />
                  </>
                ) : (
                  <>
                    {ageSince(s.created_at)} · {sessionLabel}
                  </>
                )}
                {cwdHint && (
                  <>
                    {" · "}
                    <span
                      className={
                        workspaceTone
                          ? "sidebar__cwd sidebar__cwd--workspace"
                          : "sidebar__cwd"
                      }
                    >
                      {cwdHint}
                    </span>
                  </>
                )}
              </span>
            </span>
            {s.future_prompts_pending_count > 0 && (
              <span
                className="sidebar__future-prompts"
                data-testid="session-future-prompts-badge"
                aria-label={`${s.future_prompts_pending_count} queued future prompt${s.future_prompts_pending_count === 1 ? "" : "s"}`}
              >
                <Icon name="list-checks" size={12} />
                <span className="tabular">
                  {s.future_prompts_pending_count}
                </span>
              </span>
            )}
            {unread && !selected && (
              <span
                className="sidebar__unread"
                aria-label="new activity since last view"
              >
                <Icon name="unread" size={12} />
              </span>
            )}
          </button>
        </Tooltip>
      )}
      {!renaming && (compact || isMobile) && (
        <button
          type="button"
          className="sidebar__session-actions"
          aria-label={`Actions for ${displayName}`}
          aria-haspopup="menu"
          onClick={openActions}
        >
          <Icon name="more-horizontal" size={16} />
        </button>
      )}
    </div>
  );
}

function CompactSessionSummary({
  session,
  fallback,
}: {
  session: SessionView;
  fallback: string;
}) {
  const state = session.state === "live" ? session.activity?.state : undefined;
  const labels = {
    shell: "Shell",
    starting: "Starting",
    working: "Working",
    awaiting_prompt: "Awaiting prompt",
    needs_input: "Needs input",
    blocked: "Blocked",
    unknown: "Unknown",
  };
  const label = state
    ? labels[state]
    : session.state === "live"
      ? "Open"
      : fallback;
  const agent = session.agent_runtime?.agent ?? session.current_session_agent;
  return (
    <>
      {agent && <>{agent} · </>}
      <span
        className={
          state === "needs_input" || state === "blocked"
            ? "sidebar__activity sidebar__activity--attention"
            : "sidebar__activity"
        }
      >
        {label}
      </span>
    </>
  );
}

function RenameInput({
  initial,
  onSubmit,
  onCancel,
  placeholder = "Session name (empty to clear)",
  ariaLabel = "Session name",
}: {
  initial: string;
  onSubmit: (value: string) => void;
  onCancel: () => void;
  placeholder?: string;
  ariaLabel?: string;
}) {
  const [value, setValue] = useState(initial);
  const onFormSubmit = useCallback(
    (e: FormEvent) => {
      e.preventDefault();
      onSubmit(value);
    },
    [onSubmit, value],
  );
  const onInputChange = useCallback(
    (e: React.ChangeEvent<HTMLInputElement>) => setValue(e.target.value),
    [],
  );
  const onInputKeyDown = useCallback(
    (e: React.KeyboardEvent<HTMLInputElement>) => {
      if (e.key === "Escape") {
        e.preventDefault();
        onCancel();
      }
    },
    [onCancel],
  );
  const onInputBlur = useCallback(() => onSubmit(value), [onSubmit, value]);
  return (
    <form className="sidebar__rename" onSubmit={onFormSubmit}>
      <input
        type="text"
        className="sidebar__rename-input"
        value={value}
        onChange={onInputChange}
        autoFocus
        maxLength={100}
        placeholder={placeholder}
        aria-label={ariaLabel}
        onKeyDown={onInputKeyDown}
        onBlur={onInputBlur}
      />
    </form>
  );
}

function MetaRepoForm({
  repos,
  metaRepo,
  onSubmit,
  onCancel,
}: {
  repos: RepoView[];
  metaRepo: MetaRepoView | null;
  onSubmit: (form: MetaRepoFormValue) => void;
  onCancel: () => void;
}) {
  const initialMembers = useMemo(
    () =>
      metaRepo?.members
        .slice()
        .sort((a, b) => a.repo_name.localeCompare(b.repo_name))
        .map((member) => member.repo_name) ?? [],
    [metaRepo],
  );
  const [name, setName] = useState(metaRepo?.name ?? "");
  const [members, setMembers] = useState(initialMembers);
  const [primary, setPrimary] = useState(
    metaRepo?.primary_repo_name ?? initialMembers[0] ?? "",
  );
  const availableRepos = useMemo(() => {
    return repos.slice().sort((a, b) => a.name.localeCompare(b.name));
  }, [repos]);
  const submit = useCallback(
    (event: FormEvent) => {
      event.preventDefault();
      const trimmed = name.trim();
      if (!trimmed || members.length === 0) return;
      onSubmit({
        name: trimmed,
        members,
        primary_repo_name: members.includes(primary) ? primary : members[0],
      });
    },
    [members, name, onSubmit, primary],
  );
  const changeName = useCallback(
    (event: React.ChangeEvent<HTMLInputElement>) => setName(event.target.value),
    [],
  );
  const toggleMember = useCallback((repoName: string, selected: boolean) => {
    setMembers((current) => {
      if (selected) {
        if (current.includes(repoName)) return current;
        if (current.length === 0) setPrimary(repoName);
        return [...current, repoName].sort((a, b) => a.localeCompare(b));
      }
      const next = current.filter((member) => member !== repoName);
      setPrimary((currentPrimary) =>
        currentPrimary === repoName ? (next[0] ?? "") : currentPrimary,
      );
      return next;
    });
  }, []);
  const selectPrimary = useCallback(
    (repoName: string) => setPrimary(repoName),
    [],
  );
  const cancelOnEscape = useCallback(
    (event: React.KeyboardEvent<HTMLInputElement>) => {
      if (event.key === "Escape") onCancel();
    },
    [onCancel],
  );

  return (
    <form className="sidebar__form sidebar__meta-form" onSubmit={submit}>
      <div className="sidebar__form-title">
        {metaRepo ? "Edit meta-repository" : "New meta-repository"}
      </div>
      <input
        type="text"
        value={name}
        onChange={changeName}
        onKeyDown={cancelOnEscape}
        placeholder="meta-repository name"
        aria-label="meta-repository name"
        autoFocus
      />
      <fieldset className="sidebar__meta-members">
        <legend>Repositories</legend>
        {availableRepos.map((repo) => {
          const selected = members.includes(repo.name);
          return (
            <MetaRepoMemberRow
              key={repo.name}
              repoName={repo.name}
              selected={selected}
              primary={primary === repo.name}
              onToggle={toggleMember}
              onPrimary={selectPrimary}
            />
          );
        })}
      </fieldset>
      <div className="sidebar__form-actions">
        <button type="button" onClick={onCancel}>
          Cancel
        </button>
        <button type="submit" disabled={!name.trim() || members.length === 0}>
          {metaRepo ? "Save" : "Create"}
        </button>
      </div>
    </form>
  );
}

function MetaRepoMemberRow({
  repoName,
  selected,
  primary,
  onToggle,
  onPrimary,
}: {
  repoName: string;
  selected: boolean;
  primary: boolean;
  onToggle: (repoName: string, selected: boolean) => void;
  onPrimary: (repoName: string) => void;
}) {
  const toggle = useCallback(
    (event: React.ChangeEvent<HTMLInputElement>) =>
      onToggle(repoName, event.target.checked),
    [onToggle, repoName],
  );
  const makePrimary = useCallback(
    () => onPrimary(repoName),
    [onPrimary, repoName],
  );
  return (
    <div className="sidebar__meta-member">
      <label>
        <input type="checkbox" checked={selected} onChange={toggle} />
        <span>{repoName}</span>
      </label>
      {selected && (
        <div className="sidebar__meta-member-actions">
          <label title="Primary repository">
            <input
              type="radio"
              name="meta-repo-primary"
              checked={primary}
              onChange={makePrimary}
              aria-label={`Use ${repoName} as primary repository`}
            />
            primary
          </label>
        </div>
      )}
    </div>
  );
}

function NewRepoForm({
  onSubmit,
  onCancel,
}: {
  onSubmit: (form: { name: string; git_url: string }) => void;
  onCancel: () => void;
}) {
  const [name, setName] = useState("");
  const [gitUrl, setGitUrl] = useState("");
  const submit = useCallback(
    (e: FormEvent) => {
      e.preventDefault();
      if (!name.trim()) return;
      onSubmit({ name: name.trim(), git_url: gitUrl });
    },
    [name, gitUrl, onSubmit],
  );
  const cancelOnEscape = useCallback(
    (e: React.KeyboardEvent<HTMLInputElement>) => {
      if (e.key === "Escape") onCancel();
    },
    [onCancel],
  );
  const onNameChange = useCallback(
    (e: React.ChangeEvent<HTMLInputElement>) => setName(e.target.value),
    [],
  );
  const onGitUrlChange = useCallback(
    (e: React.ChangeEvent<HTMLInputElement>) => setGitUrl(e.target.value),
    [],
  );
  return (
    <form className="sidebar__form" onSubmit={submit}>
      <input
        type="text"
        value={name}
        onChange={onNameChange}
        onKeyDown={cancelOnEscape}
        placeholder="repo name"
        autoFocus
        aria-label="repo name"
      />
      <input
        type="text"
        value={gitUrl}
        onChange={onGitUrlChange}
        onKeyDown={cancelOnEscape}
        placeholder="git url (optional)"
        aria-label="git url"
      />
      <div className="sidebar__form-actions">
        <button type="button" onClick={onCancel}>
          Cancel
        </button>
        <button type="submit">Create</button>
      </div>
    </form>
  );
}

function ageSince(iso: string): string {
  return relativeAge(iso);
}

function openExternal(url: string | null) {
  if (url) window.open(url, "_blank", "noopener,noreferrer");
}

function relativeAge(iso: string): string {
  const then = new Date(iso).getTime();
  if (!Number.isFinite(then)) return "—";
  const diff = Date.now() - then;
  const s = Math.round(diff / 1000);
  if (s < 60) return `${s}s`;
  const m = Math.round(s / 60);
  if (m < 60) return `${m}m`;
  const h = Math.round(m / 60);
  if (h < 24) return `${h}h`;
  const d = Math.round(h / 24);
  return `${d}d`;
}

function messageOf(err: unknown): string {
  if (err instanceof ApiError) return err.message;
  if (err instanceof Error) return err.message;
  return "unknown error";
}
