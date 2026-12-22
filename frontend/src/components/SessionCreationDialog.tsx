import { useCallback, useMemo, useState, type FormEvent } from "react";

import type {
  AgentLaunchType,
  CreateSessionRequest,
  MetaRepoView,
  RepoView,
  SessionView,
} from "../api/types";
import { Icon } from "../icons";
import { Overlay, Tooltip } from "./ui";

export type NewSessionFormValue = {
  working_dir: string;
  launch_agent: AgentLaunchType | "";
  workspace_mode: "isolated" | "main";
};

type SessionTarget = {
  name: string;
  repoName: string;
  metaRepoId?: string;
  available: boolean;
};

type CollectionSection = {
  target: SessionTarget;
  members: SessionTarget[];
};

const RECENT_TARGET_LIMIT = 5;

const targetKey = (target: SessionTarget) =>
  target.metaRepoId ? `meta:${target.metaRepoId}` : `repo:${target.repoName}`;

const byName = (a: SessionTarget, b: SessionTarget) =>
  a.name.localeCompare(b.name);

export function SessionCreationDialog({
  repos,
  metaRepos,
  sessions,
  initialMetaRepoId,
  createSession,
  onCreated,
  onClose,
}: {
  repos: RepoView[];
  metaRepos: MetaRepoView[];
  sessions: SessionView[];
  initialMetaRepoId?: string;
  createSession: (request: CreateSessionRequest) => Promise<SessionView>;
  onCreated: (id: string) => void;
  onClose: () => void;
}) {
  // Same shape as the Full view: collections at the top level holding
  // their member repos, then repos that belong to no collection.
  const { collections, ungrouped } = useMemo(() => {
    const repoByName = new Map(repos.map((repo) => [repo.name, repo]));
    const repoTarget = (name: string, memberExists = true): SessionTarget => {
      const repo = repoByName.get(name);
      return {
        name,
        repoName: name,
        available: memberExists && repo !== undefined && repo.exists !== false,
      };
    };
    const memberNames = new Set(
      metaRepos.flatMap((meta) => meta.members.map((m) => m.repo_name)),
    );
    return {
      collections: metaRepos
        .map<CollectionSection>((meta) => ({
          target: {
            name: meta.name,
            repoName: meta.primary_repo_name ?? meta.name,
            metaRepoId: meta.id,
            available:
              Boolean(meta.primary_repo_name) &&
              meta.members.length > 0 &&
              meta.members.every((member) => member.exists),
          },
          members: meta.members
            .map((member) => repoTarget(member.repo_name, member.exists))
            .sort(byName),
        }))
        .sort((a, b) => byName(a.target, b.target)),
      ungrouped: repos
        .filter((repo) => !memberNames.has(repo.name))
        .map((repo) => repoTarget(repo.name))
        .sort(byName),
    };
  }, [metaRepos, repos]);
  const targetsByKey = useMemo(
    () =>
      new Map(
        [
          ...collections.flatMap((section) => [
            section.target,
            ...section.members,
          ]),
          ...ungrouped,
        ].map((candidate) => [targetKey(candidate), candidate]),
      ),
    [collections, ungrouped],
  );
  // Ordered by launch rather than activity so the list holds still while
  // agents are working.
  const recent = useMemo(() => {
    const newestFirst = [...sessions].sort((a, b) =>
      b.created_at.localeCompare(a.created_at),
    );
    const keys = new Set(
      newestFirst.map((session) =>
        session.meta_repo
          ? `meta:${session.meta_repo.id}`
          : `repo:${session.repo}`,
      ),
    );
    return [...keys]
      .flatMap((key) => targetsByKey.get(key) ?? [])
      .filter((candidate) => candidate.available)
      .slice(0, RECENT_TARGET_LIMIT);
  }, [sessions, targetsByKey]);
  const [target, setTarget] = useState<SessionTarget | null>(() => {
    if (initialMetaRepoId === undefined) return null;
    const initial = targetsByKey.get(`meta:${initialMetaRepoId}`);
    return initial?.available ? initial : null;
  });
  const [query, setQuery] = useState("");
  const [expandedById, setExpandedById] = useState<Record<string, boolean>>({});
  const [error, setError] = useState<string | null>(null);
  const [pending, setPending] = useState(false);
  const onQueryChange = useCallback(
    (event: React.ChangeEvent<HTMLInputElement>) =>
      setQuery(event.target.value),
    [],
  );
  const chooseTarget = useCallback(
    (event: React.MouseEvent<HTMLButtonElement>) => {
      const chosen = targetsByKey.get(event.currentTarget.dataset.target ?? "");
      if (chosen?.available) setTarget(chosen);
    },
    [targetsByKey],
  );
  const toggleCollection = useCallback(
    (event: React.MouseEvent<HTMLButtonElement>) => {
      const id = event.currentTarget.dataset.metaRepoId;
      if (id) setExpandedById((prev) => ({ ...prev, [id]: !prev[id] }));
    },
    [],
  );
  const back = useCallback(() => {
    setTarget(null);
    setError(null);
  }, []);
  const close = useCallback(() => {
    if (!pending) onClose();
  }, [pending, onClose]);
  const submit = useCallback(
    async (form: NewSessionFormValue) => {
      if (!target?.available || pending) return;
      setPending(true);
      setError(null);
      try {
        const session = await createSession({
          ...(target.metaRepoId
            ? { meta_repo_id: target.metaRepoId }
            : { repo: target.repoName }),
          workspace_mode: target.metaRepoId ? "main" : form.workspace_mode,
          working_dir: form.working_dir.trim() || undefined,
          launch_agent: form.launch_agent || undefined,
        });
        onClose();
        onCreated(session.id);
      } catch (err) {
        setError(
          err instanceof Error ? err.message : "Could not start session.",
        );
      } finally {
        setPending(false);
      }
    },
    [target, pending, createSession, onClose, onCreated],
  );
  const needle = query.trim().toLowerCase();
  const matches = (candidate: SessionTarget) =>
    candidate.name.toLowerCase().includes(needle);
  const visibleCollections = collections.flatMap((section) => {
    if (!needle || matches(section.target)) return [section];
    const members = section.members.filter(matches);
    return members.length > 0 ? [{ ...section, members }] : [];
  });
  const visibleUngrouped = ungrouped.filter(matches);
  const showRecent = !needle && recent.length > 0;
  const renderTarget = (candidate: SessionTarget) => (
    <button
      type="button"
      className="sidebar__target"
      data-target={targetKey(candidate)}
      onClick={chooseTarget}
      disabled={!candidate.available}
    >
      <Icon name={candidate.metaRepoId ? "layers" : "folder"} size={14} />
      <span>{candidate.name}</span>
      <span className="sidebar__target-kind">
        {candidate.metaRepoId ? "Collection" : "Repository"}
        {!candidate.available ? " · unavailable" : ""}
      </span>
    </button>
  );

  return (
    <Overlay
      open
      modal
      title="New session"
      aria-label="New session"
      onClose={close}
      className="session-creation-dialog"
    >
      {target ? (
        <>
          <button
            type="button"
            className="sidebar__text-button"
            onClick={back}
            disabled={pending}
          >
            Change repository
          </button>
          <div className="sidebar__creation-target">{target.name}</div>
          {error && (
            <div className="sidebar__error" role="alert">
              {error}
            </div>
          )}
          <NewSessionForm
            repoName={target.repoName}
            mainOnly={Boolean(target.metaRepoId)}
            onSubmit={submit}
            onCancel={close}
            cancelOnEscape={false}
            pending={pending}
          />
        </>
      ) : (
        <>
          <input
            className="sidebar__search"
            type="search"
            aria-label="Search repositories"
            placeholder="Search repositories…"
            value={query}
            onChange={onQueryChange}
            autoFocus
          />
          <ul className="sidebar__tree session-creation-dialog__tree">
            {showRecent && (
              <li className="sidebar__ungrouped">
                <div className="sidebar__ungrouped-label">Recent</div>
                <ul
                  className="sidebar__tree sidebar__tree--nested"
                  aria-label="Recent"
                >
                  {recent.map((candidate) => (
                    <li key={targetKey(candidate)}>
                      {renderTarget(candidate)}
                    </li>
                  ))}
                </ul>
              </li>
            )}
            {visibleCollections.map((section) => {
              const id = section.target.metaRepoId ?? "";
              const expanded = Boolean(needle) || expandedById[id] === true;
              return (
                <li key={id} className="sidebar__meta-group">
                  <div className="sidebar__meta-header">
                    <button
                      type="button"
                      className="sidebar__meta-toggle"
                      aria-expanded={expanded}
                      data-meta-repo-id={id}
                      onClick={toggleCollection}
                      disabled={Boolean(needle)}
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
                      <span className="sidebar__meta-name">
                        {section.target.name}
                      </span>
                      <span className="sidebar__group-count">
                        {section.members.length}
                      </span>
                    </button>
                    <Tooltip
                      label={`New session in ${section.target.name}${
                        section.target.available ? "" : " (unavailable)"
                      }`}
                    >
                      <button
                        type="button"
                        className="sidebar__icon-button sidebar__meta-action"
                        aria-label={`New session in ${section.target.name}`}
                        data-target={targetKey(section.target)}
                        onClick={chooseTarget}
                        disabled={!section.target.available}
                      >
                        <Icon name="plus" size={12} />
                      </button>
                    </Tooltip>
                  </div>
                  {expanded && (
                    <ul className="sidebar__tree sidebar__meta-body">
                      {section.members.map((member) => (
                        <li key={member.repoName}>{renderTarget(member)}</li>
                      ))}
                    </ul>
                  )}
                </li>
              );
            })}
            {visibleUngrouped.length > 0 && (
              <li className="sidebar__ungrouped">
                {(collections.length > 0 || showRecent) && (
                  <div className="sidebar__ungrouped-label">
                    {collections.length > 0 ? "Ungrouped" : "All repositories"}
                  </div>
                )}
                <ul className="sidebar__tree sidebar__tree--nested">
                  {visibleUngrouped.map((candidate) => (
                    <li key={candidate.repoName}>{renderTarget(candidate)}</li>
                  ))}
                </ul>
              </li>
            )}
            {visibleCollections.length === 0 &&
              visibleUngrouped.length === 0 && (
                <li className="sidebar__muted">No matching repositories.</li>
              )}
          </ul>
        </>
      )}
    </Overlay>
  );
}

export function NewSessionForm({
  repoName,
  mainOnly = false,
  onSubmit,
  onCancel,
  cancelOnEscape = true,
  pending = false,
}: {
  repoName: string;
  mainOnly?: boolean;
  onSubmit: (form: NewSessionFormValue) => void;
  onCancel: () => void;
  cancelOnEscape?: boolean;
  pending?: boolean;
}) {
  const [workingDir, setWorkingDir] = useState("");
  const [launchAgent, setLaunchAgent] = useState<AgentLaunchType | "">(
    "antigravity",
  );
  const [workspaceMode, setWorkspaceMode] = useState<
    NewSessionFormValue["workspace_mode"]
  >("main");
  const submit = useCallback(
    (event: FormEvent) => {
      event.preventDefault();
      if (!pending)
        onSubmit({
          working_dir: workspaceMode === "main" ? workingDir : "",
          launch_agent: launchAgent,
          workspace_mode: workspaceMode,
        });
    },
    [pending, onSubmit, workspaceMode, workingDir, launchAgent],
  );
  const onInputChange = useCallback(
    (event: React.ChangeEvent<HTMLInputElement>) =>
      setWorkingDir(event.target.value),
    [],
  );
  const onAgentChange = useCallback(
    (event: React.ChangeEvent<HTMLSelectElement>) =>
      setLaunchAgent(event.target.value as AgentLaunchType | ""),
    [],
  );
  const onWorkspaceModeChange = useCallback(
    (event: React.ChangeEvent<HTMLSelectElement>) =>
      setWorkspaceMode(
        event.target.value as NewSessionFormValue["workspace_mode"],
      ),
    [],
  );
  const onInputKeyDown = useCallback(
    (event: React.KeyboardEvent<HTMLInputElement>) => {
      if (event.key === "Escape") onCancel();
    },
    [onCancel],
  );
  return (
    <form className="sidebar__form" onSubmit={submit}>
      <input
        type="text"
        value={workingDir}
        onChange={onInputChange}
        onKeyDown={cancelOnEscape ? onInputKeyDown : undefined}
        placeholder={
          workspaceMode === "main"
            ? `working dir (default: repos/${repoName})`
            : "working dir is the isolated workspace root"
        }
        disabled={pending || workspaceMode !== "main"}
        autoFocus
        aria-label="working directory"
      />
      {!mainOnly && (
        <select
          value={workspaceMode}
          onChange={onWorkspaceModeChange}
          aria-label="workspace mode"
          disabled={pending}
          autoFocus
        >
          <option value="main">Main working tree</option>
          <option value="isolated">Isolated worktree</option>
        </select>
      )}
      <select
        value={launchAgent}
        onChange={onAgentChange}
        aria-label="launch agent"
        disabled={pending}
      >
        <option value="">Shell only</option>
        <option value="claude">Launch Claude</option>
        <option value="codex">Launch Codex</option>
        <option value="fugu">Launch Fugu</option>
        <option value="antigravity">Launch Antigravity</option>
      </select>
      <div className="sidebar__form-actions">
        <button type="button" onClick={onCancel} disabled={pending}>
          Cancel
        </button>
        <button type="submit" disabled={pending}>
          {pending ? "Starting…" : "Spawn"}
        </button>
      </div>
    </form>
  );
}
