import {
  type ChangeEvent,
  type FormEvent,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { useShallow } from "zustand/react/shallow";

import {
  ApiError,
  addPlanDependency,
  createPlanNode,
  editPlanNode,
  getPlanNode,
  getPlanNodeEvents,
  getRepoPlanTree,
  removePlanDependency,
  setPlanBasis,
} from "../api/client";
import {
  CAPABILITY_STATES,
  TASK_STATES,
  type ActiveWorkerSummary,
  type EditPlanNodeInput,
  type NodeKind,
  type NodeState,
  type PlanAncestor,
  type PlanDependencyView,
  type PlanEventView,
  type PlanNodeSummary,
  type PlanNodeView,
  type PlanTreeNode,
  type SessionView,
} from "../api/types";
import { useIsMobileLayout } from "../hooks/useSessionNavigation";
import { Icon } from "../icons";
import { sessionName as sessionLabel } from "../lib/sessionIdentity";
import type { Maybe } from "../lib/types";
import { useSessions } from "../state/SessionStore";
import { InheritedAncestorContext, PlanNodeEntries } from "./PlanNodeEntries";
import { PlanNodeExecution } from "./PlanNodeExecution";
import { PlanTree } from "./PlanTree";
import { Markdown } from "./timeline/Markdown";
import { Overlay } from "./ui";
import "./PlanModal.css";

interface PlanModalProps {
  open: boolean;
  repo: string | null;
  nodeId?: string;
  onClose: () => void;
}

type NodeHeading = Pick<PlanNodeView, "title" | "repo_name">;

const NODE_SIZES = ["", "s", "m", "l"] as const;

function statesForKind(kind: NodeKind): readonly NodeState[] {
  return kind === "capability" ? CAPABILITY_STATES : TASK_STATES;
}

function coerceStateForKind(state: NodeState, nextKind: NodeKind): NodeState {
  const valid = statesForKind(nextKind);
  if (valid.includes(state)) return state;
  if (nextKind === "capability") {
    return state === "ready" ||
      state === "in_progress" ||
      state === "blocked" ||
      state === "done"
      ? "active"
      : "draft";
  }
  return state === "active" ? "ready" : "draft";
}

function NodeKindToggle({
  value,
  onChange,
  disabled = false,
  capabilityDisabled = false,
  label = "Node kind",
}: {
  value: NodeKind;
  onChange: (kind: NodeKind) => void;
  disabled?: boolean;
  capabilityDisabled?: boolean;
  label?: string;
}) {
  const selectCapability = useCallback(() => onChange("capability"), [onChange]);
  const selectTask = useCallback(() => onChange("task"), [onChange]);
  return (
    <div className="plan-kind-field">
      <div className="plan-kind-toggle" role="radiogroup" aria-label={label}>
        <button
          type="button"
          role="radio"
          aria-checked={value === "capability"}
          className={value === "capability" ? "is-selected" : undefined}
          disabled={disabled || capabilityDisabled}
          onClick={selectCapability}
        >
          <Icon name="layers" size={12} />
          Capability
        </button>
        <button
          type="button"
          role="radio"
          aria-checked={value === "task"}
          className={value === "task" ? "is-selected" : undefined}
          disabled={disabled}
          onClick={selectTask}
        >
          <Icon name="list-checks" size={12} />
          Task
        </button>
      </div>
      {capabilityDisabled ? (
        <span className="plan-kind-field__hint">
          Capabilities cannot nest under tasks.
        </span>
      ) : null}
    </div>
  );
}

/** Tree navigation and fetched node detail stay local to the plan modal. */
export function PlanModal({ open, repo, nodeId, onClose }: PlanModalProps) {
  if (!open || (!repo && !nodeId)) return null;
  return (
    <PlanModalContent
      key={`${repo ?? ""}:${nodeId ?? ""}`}
      repo={repo}
      nodeId={nodeId}
      onClose={onClose}
    />
  );
}

function PlanModalContent({
  repo,
  nodeId,
  onClose,
}: {
  repo: string | null;
  nodeId?: string;
  onClose: () => void;
}) {
  const [selectedNodeId, setSelectedNodeId] = useState<Maybe<string>>(nodeId);
  const [heading, setHeading] = useState<NodeHeading | null>(null);
  const activeRepo = heading?.repo_name ?? repo;
  const [showTree, setShowTree] = useState(!nodeId);
  const [treeNodes, setTreeNodes] = useState<PlanTreeNode[]>([]);
  const [treeVersion, setTreeVersion] = useState(0);
  const browserRef = useRef<HTMLDivElement>(null);
  const isMobile = useIsMobileLayout();

  const backToIndex = useCallback(() => {
    setShowTree(true);
  }, []);

  const openDetail = useCallback(
    (nextNodeId: string) => {
      setSelectedNodeId(nextNodeId);
      if (nextNodeId !== selectedNodeId && activeRepo !== null) {
        setHeading({ repo_name: activeRepo, title: "Plan" });
      }
      setShowTree(false);
    },
    [activeRepo, selectedNodeId],
  );

  const bumpTree = useCallback(() => {
    setTreeVersion((version) => version + 1);
  }, []);

  useEffect(() => {
    if (!isMobile) return;
    const target = showTree
      ? (browserRef.current?.querySelector<HTMLElement>(
          '[aria-selected="true"]',
        ) ??
        browserRef.current?.querySelector<HTMLElement>('[role="treeitem"]'))
      : browserRef.current?.querySelector<HTMLElement>(".plan-modal__reader");
    target?.focus();
  }, [isMobile, selectedNodeId, showTree]);

  const selectedTreeNode = useMemo(
    () => treeNodes.find((item) => item.id === selectedNodeId) ?? null,
    [selectedNodeId, treeNodes],
  );

  const inDetail = Boolean(selectedNodeId) && !showTree;

  return (
    <Overlay
      open
      onClose={onClose}
      modal
      className={`plan-modal ${inDetail ? "plan-modal--reading" : "plan-modal--browsing"}`}
      width={1120}
      maxWidth="94vw"
      maxHeight="90dvh"
      leading={
        inDetail ? (
          <button
            type="button"
            className="plan-modal__back plan-modal__mobile-back"
            onClick={backToIndex}
            aria-label="Back to plans"
          >
            <Icon name="chevron-right" size={16} />
          </button>
        ) : (
          <Icon name="list-checks" size={16} />
        )
      }
      title={inDetail ? (heading?.title ?? "Plan") : "Plans"}
      subtitle={
        activeRepo ? (inDetail ? `${activeRepo} · plan` : activeRepo) : undefined
      }
    >
      <div ref={browserRef} className="plan-modal__browser">
        {activeRepo ? (
          <PlanIndex
            key={activeRepo}
            repo={activeRepo}
            selectedNodeId={selectedNodeId}
            treeVersion={treeVersion}
            onTreeLoaded={setTreeNodes}
            onOpenNode={openDetail}
          />
        ) : null}
        <div
          className="plan-modal__reader"
          tabIndex={-1}
          aria-label="Selected plan"
        >
          {selectedNodeId ? (
            <PlanNodeDetail
              key={selectedNodeId}
              nodeId={selectedNodeId}
              treeNodes={treeNodes}
              activeWorker={selectedTreeNode?.active_worker ?? null}
              onHeading={setHeading}
              onOpenNode={openDetail}
              onTreeChanged={bumpTree}
            />
          ) : (
            <div className="plan-modal__empty-detail">
              <Icon name="git-branch" size={20} />
              <p>Select a plan node to read its details, entries, and sub-nodes.</p>
            </div>
          )}
        </div>
      </div>
    </Overlay>
  );
}

function PlanIndex({
  repo,
  selectedNodeId,
  treeVersion,
  onTreeLoaded,
  onOpenNode,
}: {
  repo: string;
  selectedNodeId: Maybe<string>;
  treeVersion: number;
  onTreeLoaded: (nodes: PlanTreeNode[]) => void;
  onOpenNode: (nodeId: string) => void;
}) {
  const [nodes, setNodes] = useState<PlanTreeNode[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [showClosed, setShowClosed] = useState(false);
  const [showCreate, setShowCreate] = useState(false);
  const [kind, setKind] = useState<NodeKind>("capability");
  const [title, setTitle] = useState("");
  const [body, setBody] = useState("");
  const [acceptance, setAcceptance] = useState("");
  const [size, setSize] = useState("");
  const [attachPty, setAttachPty] = useState("");
  const [creating, setCreating] = useState(false);

  const { sessions, refresh, planRefreshKey } = useSessions(
    useShallow((store) => ({
      sessions: store.sessions,
      refresh: store.refresh,
      planRefreshKey: repoPlanRefreshKey(store.plans, store.sessions, repo),
    })),
  );
  const mountedRef = useRef(true);
  const requestSeqRef = useRef(0);
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);
  const repoSessions = useMemo(
    () =>
      sessions.filter(
        (session) => session.repo === repo && session.state === "live",
      ),
    [repo, sessions],
  );

  const onShowClosedChange = useCallback(
    (event: ChangeEvent<HTMLInputElement>) =>
      setShowClosed(event.target.checked),
    [],
  );
  const toggleCreate = useCallback(() => setShowCreate((open) => !open), []);
  const onTitleChange = useCallback(
    (event: ChangeEvent<HTMLInputElement>) => setTitle(event.target.value),
    [],
  );
  const onBodyChange = useCallback(
    (event: ChangeEvent<HTMLTextAreaElement>) => setBody(event.target.value),
    [],
  );
  const onAcceptanceChange = useCallback(
    (event: ChangeEvent<HTMLTextAreaElement>) =>
      setAcceptance(event.target.value),
    [],
  );
  const onSizeChange = useCallback(
    (event: ChangeEvent<HTMLSelectElement>) => setSize(event.target.value),
    [],
  );
  const onAttachPtyChange = useCallback(
    (event: ChangeEvent<HTMLSelectElement>) => setAttachPty(event.target.value),
    [],
  );

  const load = useCallback(async () => {
    const seq = ++requestSeqRef.current;
    setLoading(true);
    try {
      const next = await getRepoPlanTree(repo, { includeClosed: true });
      if (!mountedRef.current || seq !== requestSeqRef.current) return;
      setNodes(next);
      onTreeLoaded(next);
      setError(null);
    } catch (err) {
      if (!mountedRef.current || seq !== requestSeqRef.current) return;
      setError(messageOf(err));
    } finally {
      if (mountedRef.current && seq === requestSeqRef.current) {
        setLoading(false);
      }
    }
  }, [onTreeLoaded, repo]);

  useEffect(() => {
    void load();
  }, [load, planRefreshKey, treeVersion]);

  const onCreate = useCallback(
    async (event: FormEvent) => {
      event.preventDefault();
      if (!title.trim()) {
        setError("Plan title is required.");
        return;
      }
      setCreating(true);
      try {
        const created = await createPlanNode(repo, {
          kind,
          title: title.trim(),
          body: body.trim(),
          ...(kind === "task"
            ? {
                acceptance: acceptance.trim(),
                size: size || undefined,
              }
            : {}),
          attach_pty_id: attachPty || undefined,
        });
        setKind("capability");
        setTitle("");
        setBody("");
        setAcceptance("");
        setSize("");
        setAttachPty("");
        setShowCreate(false);
        setError(null);
        await Promise.all([load(), refresh()]);
        onOpenNode(created.id);
      } catch (err) {
        setError(messageOf(err));
      } finally {
        setCreating(false);
      }
    },
    [
      acceptance,
      attachPty,
      body,
      kind,
      load,
      onOpenNode,
      refresh,
      repo,
      size,
      title,
    ],
  );

  const formOpen = showCreate || (!loading && nodes.length === 0);

  return (
    <nav className="plan-modal__index" aria-label="Plan browser">
      <div className="plan-modal__toolbar">
        <button
          type="button"
          className="plan-modal__primary"
          onClick={toggleCreate}
          aria-expanded={formOpen}
        >
          <Icon name="plus" size={12} /> New plan
        </button>
        <label className="plan-modal__closed-toggle">
          <input
            type="checkbox"
            checked={showClosed}
            onChange={onShowClosedChange}
          />
          Show closed
        </label>
      </div>

      {error ? <div className="plan-modal__error">{error}</div> : null}

      {formOpen ? (
        <form className="plan-modal__create" onSubmit={onCreate}>
          <NodeKindToggle
            value={kind}
            onChange={setKind}
            disabled={creating}
            label="Plan kind"
          />
          <label>
            Title
            <input
              value={title}
              onChange={onTitleChange}
              placeholder={
                kind === "capability"
                  ? "Living capability name"
                  : "Task title"
              }
              maxLength={160}
            />
          </label>
          <label>
            {kind === "capability"
              ? "Living spec (Markdown)"
              : "Body (Markdown)"}
            <textarea
              value={body}
              onChange={onBodyChange}
              placeholder={
                kind === "capability"
                  ? "Living specification, boundaries, and architecture"
                  : "Outcome, scope, and implementation details"
              }
              rows={3}
            />
          </label>
          {kind === "task" ? (
            <label>
              Acceptance criteria
              <textarea
                value={acceptance}
                onChange={onAcceptanceChange}
                placeholder="How completion is verified"
                rows={2}
              />
            </label>
          ) : null}
          <div className="plan-entry-form__row">
            {kind === "task" ? (
              <label>
                Size
                <select value={size} onChange={onSizeChange}>
                  <option value="">Unspecified</option>
                  <option value="s">s</option>
                  <option value="m">m</option>
                  <option value="l">l</option>
                </select>
              </label>
            ) : null}
            <label>
              Attach to terminal
              <select value={attachPty} onChange={onAttachPtyChange}>
                <option value="">No terminal yet</option>
                {repoSessions.map((session) => (
                  <option key={session.id} value={session.id}>
                    {sessionLabel(session)}
                  </option>
                ))}
              </select>
            </label>
          </div>
          <div className="plan-modal__create-actions">
            <button
              type="submit"
              className="plan-modal__primary"
              disabled={creating}
            >
              {creating
                ? "Creating…"
                : kind === "capability"
                  ? "Create capability"
                  : "Create task"}
            </button>
          </div>
        </form>
      ) : null}

      <div className="plan-modal__list" aria-label="Plans">
        {loading && nodes.length === 0 ? (
          <div className="plan-modal__muted">Loading plans…</div>
        ) : null}
        {!loading && nodes.length === 0 ? (
          <div className="plan-modal__empty">No plans in this repo yet.</div>
        ) : null}
        <PlanTree
          nodes={nodes}
          selectedNodeId={selectedNodeId}
          showClosed={showClosed}
          onOpenNode={onOpenNode}
        />
      </div>
    </nav>
  );
}

function PlanNodeDetail({
  nodeId,
  treeNodes,
  activeWorker,
  onHeading,
  onOpenNode,
  onTreeChanged,
}: {
  nodeId: string;
  treeNodes: PlanTreeNode[];
  activeWorker: ActiveWorkerSummary | null;
  onHeading: (heading: NodeHeading) => void;
  onOpenNode: (nodeId: string) => void;
  onTreeChanged: () => void;
}) {
  const [node, setNode] = useState<PlanNodeView | null>(null);
  const [events, setEvents] = useState<PlanEventView[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  // Edit metadata form state
  const [editing, setEditing] = useState(false);
  const [editRevision, setEditRevision] = useState<number | null>(null);
  const [kind, setKind] = useState<NodeKind>("task");
  const [title, setTitle] = useState("");
  const [state, setState] = useState<NodeState>("draft");
  const [size, setSize] = useState("");
  const [assignedRole, setAssignedRole] = useState("");
  const [blockedReason, setBlockedReason] = useState("");
  const [body, setBody] = useState("");
  const [acceptance, setAcceptance] = useState("");
  const [editNote, setEditNote] = useState("");

  const { sessions, refresh, ambientRefreshKey } = useSessions(
    useShallow((store) => ({
      sessions: store.sessions,
      refresh: store.refresh,
      ambientRefreshKey: nodeAmbientRefreshKey(
        store.plans,
        store.sessions,
        nodeId,
        node,
        activeWorker,
      ),
    })),
  );
  const mountedRef = useRef(true);
  const requestSeqRef = useRef(0);
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const load = useCallback(async () => {
    const seq = ++requestSeqRef.current;
    try {
      const [nextNode, nextEvents] = await Promise.all([
        getPlanNode(nodeId),
        getPlanNodeEvents(nodeId),
      ]);
      if (!mountedRef.current || seq !== requestSeqRef.current) return;
      setNode(nextNode);
      setEvents(nextEvents);
      onHeading({ title: nextNode.title, repo_name: nextNode.repo_name });
      setError(null);
    } catch (err) {
      if (!mountedRef.current || seq !== requestSeqRef.current) return;
      setError(messageOf(err));
    }
  }, [nodeId, onHeading]);

  useEffect(() => {
    void load();
  }, [ambientRefreshKey, load]);

  const reloadAll = useCallback(async () => {
    await load();
    onTreeChanged();
    await refresh();
  }, [load, onTreeChanged, refresh]);

  const beginEdit = useCallback(() => {
    if (!node) return;
    setKind(node.kind);
    setTitle(node.title);
    setState(node.state);
    setSize(node.size ?? "");
    setAssignedRole(node.assigned_role ?? "");
    setBlockedReason(node.blocked_reason ?? "");
    setBody(node.body);
    setAcceptance(node.acceptance);
    setEditNote("");
    setEditRevision(node.revision);
    setEditing(true);
  }, [node]);

  const cancelEdit = useCallback(() => setEditing(false), []);

  const onEditKindChange = useCallback((nextKind: NodeKind) => {
    setKind(nextKind);
    setState((previous) => coerceStateForKind(previous, nextKind));
  }, []);

  const saveEdit = useCallback(
    async (event: FormEvent) => {
      event.preventDefault();
      if (!node || !title.trim()) return;
      setBusy(true);
      try {
        const patch: EditPlanNodeInput = {
          title: title.trim(),
          kind,
          state,
          body: body.trim(),
          revision: editRevision ?? undefined,
          note: editNote.trim() || undefined,
          ...(kind === "task"
            ? {
                size: size.trim(),
                assigned_role: assignedRole.trim(),
                blocked_reason: state === "blocked" ? blockedReason.trim() : "",
                acceptance: acceptance.trim(),
              }
            : {}),
        };
        const updated = await editPlanNode(node.id, patch);
        setNode(updated);
        onHeading({ title: updated.title, repo_name: updated.repo_name });
        setEvents(await getPlanNodeEvents(node.id));
        setEditing(false);
        setError(null);
        onTreeChanged();
        await refresh();
      } catch (err) {
        const message = messageOf(err);
        if (err instanceof ApiError && err.status === 409) {
          try {
            const [latestNode, latestEvents] = await Promise.all([
              getPlanNode(node.id),
              getPlanNodeEvents(node.id),
            ]);
            if (mountedRef.current) {
              setNode(latestNode);
              setEvents(latestEvents);
              setEditRevision(latestNode.revision);
              onHeading({
                title: latestNode.title,
                repo_name: latestNode.repo_name,
              });
              onTreeChanged();
            }
          } catch {
            // Preserve the original 409 error if the refresh fails.
          }
          setError(`${message} (reloaded latest revision; save again to apply)`);
        } else {
          setError(message);
        }
      } finally {
        setBusy(false);
      }
    },
    [
      acceptance,
      assignedRole,
      blockedReason,
      body,
      editNote,
      editRevision,
      kind,
      node,
      onHeading,
      onTreeChanged,
      refresh,
      size,
      state,
      title,
    ],
  );

  const onTitleChange = useCallback(
    (event: ChangeEvent<HTMLInputElement>) => setTitle(event.target.value),
    [],
  );
  const onStateChange = useCallback(
    (event: ChangeEvent<HTMLSelectElement>) =>
      setState(event.target.value as NodeState),
    [],
  );
  const onSizeChange = useCallback(
    (event: ChangeEvent<HTMLSelectElement>) => setSize(event.target.value),
    [],
  );
  const onAssignedRoleChange = useCallback(
    (event: ChangeEvent<HTMLInputElement>) =>
      setAssignedRole(event.target.value),
    [],
  );
  const onBlockedReasonChange = useCallback(
    (event: ChangeEvent<HTMLInputElement>) =>
      setBlockedReason(event.target.value),
    [],
  );
  const onBodyChange = useCallback(
    (event: ChangeEvent<HTMLTextAreaElement>) => setBody(event.target.value),
    [],
  );
  const onAcceptanceChange = useCallback(
    (event: ChangeEvent<HTMLTextAreaElement>) =>
      setAcceptance(event.target.value),
    [],
  );
  const onEditNoteChange = useCallback(
    (event: ChangeEvent<HTMLInputElement>) => setEditNote(event.target.value),
    [],
  );

  const editDraft = useMemo<NodeEditDraft>(
    () => ({
      kind,
      title,
      state,
      size,
      assignedRole,
      blockedReason,
      body,
      acceptance,
      editNote,
    }),
    [
      acceptance,
      assignedRole,
      blockedReason,
      body,
      editNote,
      kind,
      size,
      state,
      title,
    ],
  );
  const editHandlers = useMemo<NodeEditHandlers>(
    () => ({
      onKindChange: onEditKindChange,
      onTitleChange,
      onStateChange,
      onSizeChange,
      onAssignedRoleChange,
      onBlockedReasonChange,
      onBodyChange,
      onAcceptanceChange,
      onEditNoteChange,
      onSubmit: saveEdit,
      onCancel: cancelEdit,
    }),
    [
      cancelEdit,
      onAcceptanceChange,
      onAssignedRoleChange,
      onBlockedReasonChange,
      onBodyChange,
      onEditKindChange,
      onEditNoteChange,
      onSizeChange,
      onStateChange,
      onTitleChange,
      saveEdit,
    ],
  );

  const fileTarget = useMemo(
    () => (node ? { repo: node.repo_name } : null),
    [node],
  );

  if (!node) {
    return (
      <div className="plan-modal__loading">
        {error ? <div className="plan-modal__error">{error}</div> : "Loading plan…"}
      </div>
    );
  }

  const isCapability = node.kind === "capability";
  const parentIsTask = node.ancestors.at(-1)?.kind === "task";
  const showDepsAndBasis =
    !isCapability ||
    node.dependencies.length > 0 ||
    node.dependents.length > 0 ||
    node.basis.length > 0;

  return (
    <div className="plan-modal__detail">
      {error ? <div className="plan-modal__error">{error}</div> : null}

      {node.ancestors.length > 0 ? (
        <nav className="plan-modal__breadcrumb" aria-label="Plan ancestry">
          {node.ancestors.map((ancestor) => (
            <NodeCrumb
              key={ancestor.id}
              ancestor={ancestor}
              onOpen={onOpenNode}
            />
          ))}
          <span className="plan-modal__crumb plan-modal__crumb--current">
            {node.title}
          </span>
        </nav>
      ) : null}

      <InheritedAncestorContext
        ancestors={node.ancestors}
        repo={node.repo_name}
        onOpenNode={onOpenNode}
      />

      <div className="plan-modal__meta">
        <NodeStatusBar
          node={node}
          editing={editing}
          busy={busy}
          onBeginEdit={beginEdit}
        />

        {editing ? (
          <NodeEditForm
            draft={editDraft}
            handlers={editHandlers}
            parentIsTask={parentIsTask}
            busy={busy}
          />
        ) : (
          <NodeProse node={node} fileTarget={fileTarget} />
        )}
      </div>

      <NodeDiagramsSection diagrams={node.diagrams} />

      <PlanNodeEntries
        nodeId={node.id}
        repo={node.repo_name}
        entries={node.entries}
        disabled={busy}
        onChanged={reloadAll}
        onError={setError}
      />

      {isCapability ? (
        <NodeChildrenSection
          node={node}
          disabled={busy}
          onOpenNode={onOpenNode}
          onChanged={reloadAll}
          onError={setError}
        />
      ) : null}

      {showDepsAndBasis ? (
        <NodeDependenciesAndBasis
          node={node}
          treeNodes={treeNodes}
          disabled={busy}
          onOpenNode={onOpenNode}
          onNodeUpdated={setNode}
          onChanged={reloadAll}
          onError={setError}
        />
      ) : null}

      {!isCapability ? (
        <NodeChildrenSection
          node={node}
          disabled={busy}
          onOpenNode={onOpenNode}
          onChanged={reloadAll}
          onError={setError}
        />
      ) : null}

      <PlanNodeExecution
        node={node}
        activeWorker={activeWorker}
        events={events}
        sessions={sessions}
        disabled={busy}
        onChanged={reloadAll}
        onError={setError}
      />
    </div>
  );
}

function NodeStatusBar({
  node,
  editing,
  busy,
  onBeginEdit,
}: {
  node: PlanNodeView;
  editing: boolean;
  busy: boolean;
  onBeginEdit: () => void;
}) {
  const isCapability = node.kind === "capability";
  return (
    <>
      <div className="plan-modal__status-row">
        <span className={`plan-kind plan-kind--${node.kind}`}>
          <Icon name={isCapability ? "layers" : "list-checks"} size={12} />
          {node.kind}
        </span>
        <span className={`plan-status plan-status--${node.state}`}>
          {node.state.replace("_", " ")}
        </span>
        <span className="plan-modal__revision">revision {node.revision}</span>
        {!isCapability && node.size ? (
          <span className="plan-entry__tag">size {node.size}</span>
        ) : null}
        {!isCapability && node.assigned_role ? (
          <span className="plan-entry__tag">role: {node.assigned_role}</span>
        ) : null}
        {!isCapability && node.needs_review ? (
          <span className="plan-entry__tag plan-entry__tag--warn">
            needs review
          </span>
        ) : null}
        <span className="plan-modal__status-actions">
          {!editing ? (
            <button type="button" onClick={onBeginEdit} disabled={busy}>
              Edit
            </button>
          ) : null}
        </span>
      </div>
      {!isCapability &&
      node.state === "blocked" &&
      node.blocked_reason &&
      !editing ? (
        <div className="plan-modal__blocked-banner" role="status">
          <strong>Blocked:</strong> {node.blocked_reason}
        </div>
      ) : null}
    </>
  );
}

interface NodeEditDraft {
  kind: NodeKind;
  title: string;
  state: NodeState;
  size: string;
  assignedRole: string;
  blockedReason: string;
  body: string;
  acceptance: string;
  editNote: string;
}

interface NodeEditHandlers {
  onKindChange: (kind: NodeKind) => void;
  onTitleChange: (event: ChangeEvent<HTMLInputElement>) => void;
  onStateChange: (event: ChangeEvent<HTMLSelectElement>) => void;
  onSizeChange: (event: ChangeEvent<HTMLSelectElement>) => void;
  onAssignedRoleChange: (event: ChangeEvent<HTMLInputElement>) => void;
  onBlockedReasonChange: (event: ChangeEvent<HTMLInputElement>) => void;
  onBodyChange: (event: ChangeEvent<HTMLTextAreaElement>) => void;
  onAcceptanceChange: (event: ChangeEvent<HTMLTextAreaElement>) => void;
  onEditNoteChange: (event: ChangeEvent<HTMLInputElement>) => void;
  onSubmit: (event: FormEvent) => void;
  onCancel: () => void;
}

function NodeEditForm({
  draft,
  handlers,
  parentIsTask,
  busy,
}: {
  draft: NodeEditDraft;
  handlers: NodeEditHandlers;
  parentIsTask: boolean;
  busy: boolean;
}) {
  const {
    kind,
    title,
    state,
    size,
    assignedRole,
    blockedReason,
    body,
    acceptance,
    editNote,
  } = draft;
  const {
    onKindChange,
    onTitleChange,
    onStateChange,
    onSizeChange,
    onAssignedRoleChange,
    onBlockedReasonChange,
    onBodyChange,
    onAcceptanceChange,
    onEditNoteChange,
    onSubmit,
    onCancel,
  } = handlers;
  const editStates = statesForKind(kind);
  return (
    <form className="plan-modal__meta-form" onSubmit={onSubmit}>
      <NodeKindToggle
        value={kind}
        onChange={onKindChange}
        disabled={busy}
        capabilityDisabled={parentIsTask}
        label="Node kind"
      />
      <label>
        Title
        <input
          aria-label="Node title"
          value={title}
          onChange={onTitleChange}
          maxLength={160}
          disabled={busy}
        />
      </label>
      <div className="plan-entry-form__row">
        <label>
          State
          <select
            aria-label="Node state"
            value={state}
            onChange={onStateChange}
            disabled={busy}
          >
            {editStates.map((item) => (
              <option key={item} value={item}>
                {item.replace("_", " ")}
              </option>
            ))}
          </select>
        </label>
        {kind === "task" ? (
          <>
            <label>
              Size
              <select
                aria-label="Node size"
                value={size}
                onChange={onSizeChange}
                disabled={busy}
              >
                {NODE_SIZES.map((item) => (
                  <option key={item || "none"} value={item}>
                    {item || "Unspecified"}
                  </option>
                ))}
              </select>
            </label>
            <label>
              Assigned role
              <input
                aria-label="Assigned role"
                value={assignedRole}
                onChange={onAssignedRoleChange}
                placeholder="Optional role"
                disabled={busy}
              />
            </label>
          </>
        ) : null}
      </div>
      {kind === "task" && state === "blocked" ? (
        <label>
          Blocked reason
          <input
            aria-label="Blocked reason"
            value={blockedReason}
            onChange={onBlockedReasonChange}
            placeholder="Why this node is blocked"
            disabled={busy}
          />
        </label>
      ) : null}
      <label>
        {kind === "capability" ? "Living spec (Markdown)" : "Body (Markdown)"}
        <textarea
          aria-label="Node body"
          value={body}
          onChange={onBodyChange}
          rows={kind === "capability" ? 6 : 4}
          disabled={busy}
        />
      </label>
      {kind === "task" ? (
        <label>
          Acceptance criteria
          <textarea
            aria-label="Acceptance criteria"
            value={acceptance}
            onChange={onAcceptanceChange}
            rows={2}
            disabled={busy}
          />
        </label>
      ) : null}
      <label>
        Change note
        <input
          aria-label="Change note"
          value={editNote}
          onChange={onEditNoteChange}
          placeholder="Optional note for history"
          disabled={busy}
        />
      </label>
      <div className="plan-modal__actions">
        <button
          type="submit"
          className="plan-modal__primary"
          disabled={busy || !title.trim()}
        >
          Save
        </button>
        <button type="button" onClick={onCancel} disabled={busy}>
          Cancel
        </button>
      </div>
    </form>
  );
}

function NodeProse({
  node,
  fileTarget,
}: {
  node: PlanNodeView;
  fileTarget: { repo: string } | null;
}) {
  if (node.kind === "capability") {
    return (
      <div className="plan-modal__prose">
        <div className="plan-modal__spec">
          <h4>Living spec</h4>
          {node.body ? (
            <Markdown source={node.body} compact fileTarget={fileTarget} />
          ) : (
            <p className="plan-modal__muted">No specification written yet.</p>
          )}
        </div>
      </div>
    );
  }
  return (
    <div className="plan-modal__prose">
      {node.body ? (
        <Markdown source={node.body} compact fileTarget={fileTarget} />
      ) : (
        <p className="plan-modal__muted">No body details yet.</p>
      )}
      {node.acceptance ? (
        <div className="plan-modal__acceptance">
          <h4>Acceptance</h4>
          <Markdown source={node.acceptance} compact fileTarget={fileTarget} />
        </div>
      ) : null}
    </div>
  );
}

function NodeDiagramsSection({
  diagrams,
}: {
  diagrams: PlanNodeView["diagrams"];
}) {
  if (!diagrams || diagrams.length === 0) return null;
  return (
    <section
      className="plan-modal__diagram-links"
      aria-label="Arconis diagrams"
    >
      <div className="plan-modal__section-heading">
        <Icon name="layers" size={12} />
        <span>Arconis diagrams</span>
      </div>
      <ul>
        {diagrams.map((diagram) => (
          <li key={`${diagram.workspace_id}:${diagram.object_id}`}>
            <a href={diagram.url} target="_blank" rel="noreferrer">
              {diagram.object_id
                ? `${diagram.title} · ${diagram.object_id}`
                : diagram.title}
            </a>
          </li>
        ))}
      </ul>
    </section>
  );
}

function NodeDependenciesAndBasis({
  node,
  treeNodes,
  disabled,
  onOpenNode,
  onNodeUpdated,
  onChanged,
  onError,
}: {
  node: PlanNodeView;
  treeNodes: PlanTreeNode[];
  disabled: boolean;
  onOpenNode: (id: string) => void;
  onNodeUpdated: (node: PlanNodeView) => void;
  onChanged: () => Promise<void>;
  onError: (message: string) => void;
}) {
  const [busy, setBusy] = useState(false);
  const [selectedDepId, setSelectedDepId] = useState("");
  const onDepSelectChange = useCallback(
    (event: ChangeEvent<HTMLSelectElement>) =>
      setSelectedDepId(event.target.value),
    [],
  );

  const availableDeps = useMemo(() => {
    const existing = new Set(node.dependencies.map((dep) => dep.node_id));
    return treeNodes.filter(
      (candidate) => candidate.id !== node.id && !existing.has(candidate.id),
    );
  }, [node.dependencies, node.id, treeNodes]);

  const addDependency = useCallback(async () => {
    if (!selectedDepId) return;
    setBusy(true);
    try {
      const updated = await addPlanDependency(node.id, selectedDepId);
      onNodeUpdated(updated);
      setSelectedDepId("");
      await onChanged();
    } catch (err) {
      onError(messageOf(err));
    } finally {
      setBusy(false);
    }
  }, [node.id, onChanged, onError, onNodeUpdated, selectedDepId]);

  const removeDependency = useCallback(
    async (depId: string) => {
      setBusy(true);
      try {
        const updated = await removePlanDependency(node.id, depId);
        onNodeUpdated(updated);
        await onChanged();
      } catch (err) {
        onError(messageOf(err));
      } finally {
        setBusy(false);
      }
    },
    [node.id, onChanged, onError, onNodeUpdated],
  );

  const acknowledgeBasis = useCallback(async () => {
    setBusy(true);
    try {
      const keepIds = node.basis
        .filter((item) => !item.retired)
        .map((item) => item.entry_id);
      const updated = await setPlanBasis(node.id, keepIds);
      onNodeUpdated(updated);
      await onChanged();
    } catch (err) {
      onError(messageOf(err));
    } finally {
      setBusy(false);
    }
  }, [node.basis, node.id, onChanged, onError, onNodeUpdated]);

  const hasStaleBasis =
    node.needs_review || node.basis.some((item) => item.stale);

  return (
    <section
      className="plan-modal__section"
      aria-label="Dependencies and basis"
    >
      <div className="plan-modal__section-heading">
        <Icon name="link" size={12} />
        <span>Dependencies & basis</span>
      </div>

      <div className="plan-modal__subsection-label">Depends on</div>
      {node.dependencies.length === 0 ? (
        <div className="plan-modal__muted">No dependencies.</div>
      ) : (
        <ul className="plan-dep-list">
          {node.dependencies.map((dep) => (
            <DependencyRow
              key={dep.node_id}
              dep={dep}
              disabled={disabled || busy}
              onOpen={onOpenNode}
              onRemove={removeDependency}
            />
          ))}
        </ul>
      )}
      {availableDeps.length > 0 ? (
        <div className="plan-modal__attach">
          <select
            aria-label="Add dependency"
            value={selectedDepId}
            onChange={onDepSelectChange}
            disabled={disabled || busy}
          >
            <option value="">Choose dependency node</option>
            {availableDeps.map((candidate) => (
              <option key={candidate.id} value={candidate.id}>
                {candidate.title} ({candidate.state.replace("_", " ")})
              </option>
            ))}
          </select>
          <button
            type="button"
            onClick={addDependency}
            disabled={disabled || busy || !selectedDepId}
          >
            Add dependency
          </button>
        </div>
      ) : null}

      {node.dependents.length > 0 ? (
        <>
          <div className="plan-modal__subsection-label">Required by</div>
          <ul className="plan-dep-list">
            {node.dependents.map((dep) => (
              <DependentRow key={dep.node_id} dep={dep} onOpen={onOpenNode} />
            ))}
          </ul>
        </>
      ) : null}

      {node.basis.length > 0 ? (
        <div className="plan-basis">
          <div className="plan-modal__section-head-row">
            <div className="plan-modal__subsection-label">Basis</div>
            {hasStaleBasis ? (
              <button
                type="button"
                onClick={acknowledgeBasis}
                disabled={disabled || busy}
              >
                Mark basis reviewed
              </button>
            ) : null}
          </div>
          <ul className="plan-entry-list">
            {node.basis.map((item) => (
              <li
                key={item.entry_id}
                className={`plan-entry ${item.stale ? "plan-entry--stale" : ""}`}
              >
                <span className="plan-entry__badges">
                  <span
                    className={`plan-entry__kind plan-entry__kind--${item.kind}`}
                  >
                    {item.kind}
                  </span>
                  <span className="plan-modal__revision tabular">
                    rev {item.recorded_revision}/{item.current_revision}
                  </span>
                  {item.stale ? (
                    <span className="plan-entry__tag plan-entry__tag--warn">
                      stale · needs review
                    </span>
                  ) : null}
                  {item.retired ? (
                    <span className="plan-entry__tag plan-entry__tag--crit">
                      retired
                    </span>
                  ) : null}
                </span>
                <span className="plan-entry__text">{item.text}</span>
              </li>
            ))}
          </ul>
        </div>
      ) : null}
    </section>
  );
}

function NodeChildrenSection({
  node,
  disabled,
  onOpenNode,
  onChanged,
  onError,
}: {
  node: PlanNodeView;
  disabled: boolean;
  onOpenNode: (id: string) => void;
  onChanged: () => Promise<void>;
  onError: (message: string) => void;
}) {
  const [busy, setBusy] = useState(false);
  const [showAddChild, setShowAddChild] = useState(false);
  const [childKind, setChildKind] = useState<NodeKind>("task");
  const [childTitle, setChildTitle] = useState("");
  const [childBody, setChildBody] = useState("");
  const [childAcceptance, setChildAcceptance] = useState("");
  const [childSize, setChildSize] = useState("");
  const [childRole, setChildRole] = useState("");

  const isCapability = node.kind === "capability";
  const effectiveChildKind: NodeKind = isCapability ? childKind : "task";

  const toggleAddChild = useCallback(() => setShowAddChild((v) => !v), []);
  const onChildTitleChange = useCallback(
    (event: ChangeEvent<HTMLInputElement>) => setChildTitle(event.target.value),
    [],
  );
  const onChildBodyChange = useCallback(
    (event: ChangeEvent<HTMLTextAreaElement>) =>
      setChildBody(event.target.value),
    [],
  );
  const onChildAcceptanceChange = useCallback(
    (event: ChangeEvent<HTMLTextAreaElement>) =>
      setChildAcceptance(event.target.value),
    [],
  );
  const onChildSizeChange = useCallback(
    (event: ChangeEvent<HTMLSelectElement>) => setChildSize(event.target.value),
    [],
  );
  const onChildRoleChange = useCallback(
    (event: ChangeEvent<HTMLInputElement>) => setChildRole(event.target.value),
    [],
  );

  const createChild = useCallback(
    async (event: FormEvent) => {
      event.preventDefault();
      if (!childTitle.trim()) return;
      setBusy(true);
      try {
        await createPlanNode(node.repo_name, {
          parent_id: node.id,
          kind: effectiveChildKind,
          title: childTitle.trim(),
          body: childBody.trim(),
          ...(effectiveChildKind === "task"
            ? {
                acceptance: childAcceptance.trim(),
                size: childSize || undefined,
                assigned_role: childRole.trim() || undefined,
              }
            : {}),
        });
        setChildKind("task");
        setChildTitle("");
        setChildBody("");
        setChildAcceptance("");
        setChildSize("");
        setChildRole("");
        setShowAddChild(false);
        await onChanged();
      } catch (err) {
        onError(messageOf(err));
      } finally {
        setBusy(false);
      }
    },
    [
      childAcceptance,
      childBody,
      childRole,
      childSize,
      childTitle,
      effectiveChildKind,
      node.id,
      node.repo_name,
      onChanged,
      onError,
    ],
  );

  return (
    <section className="plan-modal__section" aria-label="Children">
      <div className="plan-modal__section-head-row">
        <div className="plan-modal__section-heading">
          <Icon name="git-branch" size={12} />
          <span>
            {isCapability ? "Sub-capabilities & tasks" : "Children"} ·{" "}
            <span className="tabular">{node.children.length}</span>
          </span>
        </div>
        <button
          type="button"
          onClick={toggleAddChild}
          disabled={disabled || busy}
          aria-expanded={showAddChild}
        >
          <Icon name="plus" size={12} /> Add child
        </button>
      </div>

      {showAddChild ? (
        <form className="plan-entry-form" onSubmit={createChild}>
          <NodeKindToggle
            value={effectiveChildKind}
            onChange={setChildKind}
            disabled={disabled || busy}
            capabilityDisabled={!isCapability}
            label="Child kind"
          />
          <label>
            Child title
            <input
              aria-label="Child title"
              value={childTitle}
              onChange={onChildTitleChange}
              placeholder={
                effectiveChildKind === "capability"
                  ? "Sub-capability name"
                  : "Task title"
              }
              maxLength={160}
              disabled={disabled || busy}
            />
          </label>
          <label>
            {effectiveChildKind === "capability"
              ? "Living spec (Markdown)"
              : "Body (Markdown)"}
            <textarea
              aria-label="Child body"
              value={childBody}
              onChange={onChildBodyChange}
              rows={2}
              placeholder={
                effectiveChildKind === "capability"
                  ? "Optional specification notes"
                  : "Optional implementation notes"
              }
              disabled={disabled || busy}
            />
          </label>
          {effectiveChildKind === "task" ? (
            <>
              <label>
                Acceptance criteria
                <textarea
                  aria-label="Child acceptance"
                  value={childAcceptance}
                  onChange={onChildAcceptanceChange}
                  rows={2}
                  placeholder="Optional acceptance criteria"
                  disabled={disabled || busy}
                />
              </label>
              <div className="plan-entry-form__row">
                <label>
                  Size
                  <select
                    aria-label="Child size"
                    value={childSize}
                    onChange={onChildSizeChange}
                    disabled={disabled || busy}
                  >
                    {NODE_SIZES.map((item) => (
                      <option key={item || "none"} value={item}>
                        {item || "Unspecified"}
                      </option>
                    ))}
                  </select>
                </label>
                <label>
                  Assigned role
                  <input
                    aria-label="Child assigned role"
                    value={childRole}
                    onChange={onChildRoleChange}
                    placeholder="Optional role"
                    disabled={disabled || busy}
                  />
                </label>
              </div>
            </>
          ) : null}
          <div className="plan-modal__actions">
            <button
              type="submit"
              className="plan-modal__primary"
              disabled={disabled || busy || !childTitle.trim()}
            >
              Create child
            </button>
            <button type="button" onClick={toggleAddChild} disabled={busy}>
              Cancel
            </button>
          </div>
        </form>
      ) : null}

      {isCapability ? (
        <CapabilityChildrenLists
          childrenNodes={node.children}
          onOpenNode={onOpenNode}
        />
      ) : node.children.length === 0 ? (
        <div className="plan-modal__muted">Leaf node (no child nodes yet).</div>
      ) : (
        <ul className="plan-child-list">
          {node.children.map((child) => (
            <ChildRow key={child.id} child={child} onOpen={onOpenNode} />
          ))}
        </ul>
      )}
    </section>
  );
}

function CapabilityChildrenLists({
  childrenNodes,
  onOpenNode,
}: {
  childrenNodes: PlanNodeSummary[];
  onOpenNode: (id: string) => void;
}) {
  const subCapabilities = useMemo(
    () => childrenNodes.filter((child) => child.kind === "capability"),
    [childrenNodes],
  );
  const openTasks = useMemo(
    () =>
      childrenNodes.filter(
        (child) =>
          child.kind === "task" &&
          child.state !== "done" &&
          child.state !== "canceled",
      ),
    [childrenNodes],
  );
  const deliveredTasks = useMemo(
    () =>
      childrenNodes.filter(
        (child) => child.kind === "task" && child.state === "done",
      ),
    [childrenNodes],
  );
  const canceledTasks = useMemo(
    () =>
      childrenNodes.filter(
        (child) => child.kind === "task" && child.state === "canceled",
      ),
    [childrenNodes],
  );

  if (childrenNodes.length === 0) {
    return (
      <div className="plan-modal__muted">No sub-capabilities or tasks yet.</div>
    );
  }

  return (
    <>
      {subCapabilities.length > 0 ? (
        <>
          <div className="plan-modal__subsection-label">
            Sub-capabilities ·{" "}
            <span className="tabular">{subCapabilities.length}</span>
          </div>
          <ul className="plan-child-list">
            {subCapabilities.map((child) => (
              <ChildRow key={child.id} child={child} onOpen={onOpenNode} />
            ))}
          </ul>
        </>
      ) : null}

      <div className="plan-modal__subsection-label">
        Open tasks · <span className="tabular">{openTasks.length}</span>
      </div>
      {openTasks.length === 0 ? (
        <div className="plan-modal__muted">No open tasks.</div>
      ) : (
        <ul className="plan-child-list">
          {openTasks.map((child) => (
            <ChildRow key={child.id} child={child} onOpen={onOpenNode} />
          ))}
        </ul>
      )}

      {deliveredTasks.length > 0 ? (
        <details className="plan-modal__delivered">
          <summary>Delivered tasks ({deliveredTasks.length})</summary>
          <ul className="plan-child-list">
            {deliveredTasks.map((child) => (
              <ChildRow key={child.id} child={child} onOpen={onOpenNode} />
            ))}
          </ul>
        </details>
      ) : null}

      {canceledTasks.length > 0 ? (
        <details className="plan-modal__delivered">
          <summary>Canceled tasks ({canceledTasks.length})</summary>
          <ul className="plan-child-list">
            {canceledTasks.map((child) => (
              <ChildRow key={child.id} child={child} onOpen={onOpenNode} />
            ))}
          </ul>
        </details>
      ) : null}
    </>
  );
}

function NodeCrumb({
  ancestor,
  onOpen,
}: {
  ancestor: PlanAncestor;
  onOpen: (nodeId: string) => void;
}) {
  const open = useCallback(() => onOpen(ancestor.id), [ancestor.id, onOpen]);
  return (
    <button type="button" className="plan-modal__crumb" onClick={open}>
      {ancestor.kind === "capability" ? (
        <Icon name="layers" size={12} />
      ) : null}
      {ancestor.title}
    </button>
  );
}

function DependencyRow({
  dep,
  disabled,
  onOpen,
  onRemove,
}: {
  dep: PlanDependencyView;
  disabled: boolean;
  onOpen: (id: string) => void;
  onRemove: (id: string) => Promise<void>;
}) {
  const open = useCallback(() => onOpen(dep.node_id), [dep.node_id, onOpen]);
  const remove = useCallback(
    () => void onRemove(dep.node_id),
    [dep.node_id, onRemove],
  );
  return (
    <li className="plan-dep-row">
      <button type="button" className="plan-dep-row__link" onClick={open}>
        {dep.kind === "capability" ? (
          <span className="plan-kind plan-kind--capability plan-kind--compact">
            cap
          </span>
        ) : null}
        <span className={`plan-status plan-status--${dep.state}`}>
          {dep.state.replace("_", " ")}
        </span>
        <span>{dep.title}</span>
      </button>
      <button
        type="button"
        disabled={disabled}
        aria-label={`Remove dependency ${dep.title}`}
        onClick={remove}
      >
        Remove
      </button>
    </li>
  );
}

function DependentRow({
  dep,
  onOpen,
}: {
  dep: PlanDependencyView;
  onOpen: (id: string) => void;
}) {
  const open = useCallback(() => onOpen(dep.node_id), [dep.node_id, onOpen]);
  return (
    <li className="plan-dep-row">
      <button type="button" className="plan-dep-row__link" onClick={open}>
        {dep.kind === "capability" ? (
          <span className="plan-kind plan-kind--capability plan-kind--compact">
            cap
          </span>
        ) : null}
        <span className={`plan-status plan-status--${dep.state}`}>
          {dep.state.replace("_", " ")}
        </span>
        <span>{dep.title}</span>
      </button>
    </li>
  );
}

function ChildRow({
  child,
  onOpen,
}: {
  child: PlanNodeSummary;
  onOpen: (id: string) => void;
}) {
  const open = useCallback(() => onOpen(child.id), [child.id, onOpen]);
  return (
    <li>
      <button type="button" className="plan-child-chip" onClick={open}>
        {child.kind === "capability" ? (
          <span className="plan-kind plan-kind--capability plan-kind--compact">
            cap
          </span>
        ) : null}
        <span className={`plan-status plan-status--${child.state}`}>
          {child.state.replace("_", " ")}
        </span>
        <strong>{child.title}</strong>
        {child.total_leaves > 0 ? (
          <span className="plan-modal__muted tabular">
            {child.done_leaves}/{child.total_leaves}
          </span>
        ) : null}
        {child.open_questions > 0 ? (
          <span className="plan-entry__tag plan-entry__tag--warn tabular">
            {child.open_questions}Q
          </span>
        ) : null}
        {child.active_worker ? (
          <span className="plan-entry__tag plan-entry__tag--ok">
            {child.active_worker.role ?? child.active_worker.agent ?? "worker"}
          </span>
        ) : null}
      </button>
    </li>
  );
}

function planRollupSignature(plan: PlanNodeSummary): string {
  return [
    plan.id,
    plan.kind,
    plan.revision,
    plan.state,
    plan.done_leaves,
    plan.blocked_leaves,
    plan.ready_leaves,
    plan.open_questions,
    plan.active_worker?.pty_id ?? "",
    plan.active_worker?.state ?? "",
  ].join(":");
}

function repoPlanRefreshKey(
  plans: PlanNodeSummary[],
  sessions: SessionView[],
  repo: string,
): string {
  const planPart = plans
    .filter((plan) => plan.repo_name === repo)
    .map(planRollupSignature)
    .join(",");
  const sessionPart = sessions
    .filter((session) => session.repo === repo)
    .map(
      (session) =>
        `${session.id}:${session.state}:${session.current_plan?.node_id ?? ""}:${session.current_plan?.revision ?? ""}`,
    )
    .join(",");
  return `${planPart}|${sessionPart}`;
}

function nodeAmbientRefreshKey(
  plans: PlanNodeSummary[],
  sessions: SessionView[],
  nodeId: string,
  node: PlanNodeView | null,
  activeWorker: ActiveWorkerSummary | null,
): string {
  const planPart = plans
    .filter(
      (candidate) =>
        candidate.id === nodeId ||
        candidate.id === node?.root_id ||
        node?.ancestors.some((ancestor) => ancestor.id === candidate.id),
    )
    .map(planRollupSignature)
    .join(",");
  const watchedPtys = new Set<string>();
  if (activeWorker) watchedPtys.add(activeWorker.pty_id);
  for (const att of node?.attachments ?? []) {
    if (!att.detached_at) watchedPtys.add(att.pty_session_id);
  }
  const sessionPart = sessions
    .filter(
      (session) =>
        watchedPtys.has(session.id) ||
        session.current_plan?.node_id === nodeId ||
        (node != null && session.current_plan?.root_id === node.root_id),
    )
    .map(
      (session) =>
        `${session.id}:${session.state}:${session.current_plan?.node_id ?? ""}:${session.current_plan?.revision ?? ""}`,
    )
    .join(",");
  return `${planPart}|${sessionPart}`;
}

function messageOf(error: unknown): string {
  return error instanceof Error ? error.message : "Plan operation failed.";
}
