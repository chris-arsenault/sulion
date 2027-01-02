import { type ChangeEvent, type FormEvent, useCallback, useMemo, useState } from "react";

import {
  attachPlanNode,
  detachPlanNode,
  dispatchPlanNode,
  integratePlanNode,
  interruptPlanWorker,
  recordPlanEvidence,
} from "../api/client";
import type {
  ActiveWorkerSummary,
  DispatchAgent,
  PlanAttachmentView,
  PlanEventView,
  PlanNodeView,
  SessionView,
} from "../api/types";
import { Icon } from "../icons";
import { sessionName as sessionLabel } from "../lib/sessionIdentity";
import { FileRefText } from "./common/FileRefText";

const DISPATCH_AGENTS: readonly DispatchAgent[] = [
  "claude",
  "codex",
  "antigravity",
];

export function PlanNodeExecution({
  node,
  activeWorker,
  events,
  sessions,
  disabled,
  onChanged,
  onError,
}: {
  node: PlanNodeView;
  activeWorker: ActiveWorkerSummary | null;
  events: PlanEventView[];
  sessions: SessionView[];
  disabled: boolean;
  onChanged: () => Promise<void>;
  onError: (message: string) => void;
}) {
  const [busy, setBusy] = useState(false);
  const [attachPty, setAttachPty] = useState("");
  const [showDispatch, setShowDispatch] = useState(false);
  const [agent, setAgent] = useState<DispatchAgent>("claude");
  const [role, setRole] = useState(node.assigned_role ?? "");
  const [instructions, setInstructions] = useState("");
  const [integrateNote, setIntegrateNote] = useState("");
  const [showIntegrate, setShowIntegrate] = useState(false);
  const [observation, setObservation] = useState("");
  const [reference, setReference] = useState("");

  const activeAttachments = useMemo(
    () => node.attachments.filter((att) => !att.detached_at),
    [node.attachments],
  );
  const liveRepoSessions = useMemo(
    () =>
      sessions.filter(
        (session) =>
          session.repo === node.repo_name &&
          session.state === "live" &&
          !activeAttachments.some((att) => att.pty_session_id === session.id),
      ),
    [activeAttachments, node.repo_name, sessions],
  );
  const liveActiveWorker = useMemo(() => {
    if (!activeWorker || activeWorker.state !== "live") return null;
    const session = sessions.find((s) => s.id === activeWorker.pty_id);
    if (session && session.state !== "live") return null;
    return activeWorker;
  }, [activeWorker, sessions]);
  const liveClaimedAttachment = useMemo(
    () =>
      activeAttachments.find((att) => {
        if (!att.claimed) return false;
        const session = sessions.find((s) => s.id === att.pty_session_id);
        return !session || session.state === "live";
      }) ?? null,
    [activeAttachments, sessions],
  );
  const isCapability = node.kind === "capability";
  const workerPtyId = isCapability
    ? null
    : (liveActiveWorker?.pty_id ?? liveClaimedAttachment?.pty_session_id ?? null);
  const hasLiveWorker = Boolean(workerPtyId);
  const canIntegrate = !isCapability && Boolean(node.worktree) && !hasLiveWorker;

  const onAttachPtyChange = useCallback(
    (event: ChangeEvent<HTMLSelectElement>) => setAttachPty(event.target.value),
    [],
  );
  const onAgentChange = useCallback(
    (event: ChangeEvent<HTMLSelectElement>) =>
      setAgent(event.target.value as DispatchAgent),
    [],
  );
  const onRoleChange = useCallback(
    (event: ChangeEvent<HTMLInputElement>) => setRole(event.target.value),
    [],
  );
  const onInstructionsChange = useCallback(
    (event: ChangeEvent<HTMLTextAreaElement>) =>
      setInstructions(event.target.value),
    [],
  );
  const onIntegrateNoteChange = useCallback(
    (event: ChangeEvent<HTMLInputElement>) =>
      setIntegrateNote(event.target.value),
    [],
  );
  const onObservationChange = useCallback(
    (event: ChangeEvent<HTMLInputElement>) =>
      setObservation(event.target.value),
    [],
  );
  const onReferenceChange = useCallback(
    (event: ChangeEvent<HTMLInputElement>) => setReference(event.target.value),
    [],
  );
  const toggleDispatch = useCallback(() => setShowDispatch((v) => !v), []);
  const toggleIntegrate = useCallback(() => setShowIntegrate((v) => !v), []);

  const attach = useCallback(async () => {
    if (!attachPty) return;
    setBusy(true);
    try {
      await attachPlanNode(node.id, attachPty);
      setAttachPty("");
      await onChanged();
    } catch (err) {
      onError(err instanceof Error ? err.message : "Failed to attach terminal.");
    } finally {
      setBusy(false);
    }
  }, [attachPty, node.id, onChanged, onError]);

  const dispatch = useCallback(
    async (event: FormEvent) => {
      event.preventDefault();
      setBusy(true);
      try {
        await dispatchPlanNode(node.id, {
          agent,
          role: role.trim() || undefined,
          instructions: instructions.trim() || undefined,
        });
        setShowDispatch(false);
        setInstructions("");
        await onChanged();
      } catch (err) {
        onError(
          err instanceof Error ? err.message : "Failed to dispatch worker.",
        );
      } finally {
        setBusy(false);
      }
    },
    [agent, instructions, node.id, onChanged, onError, role],
  );

  const integrate = useCallback(
    async (event: FormEvent) => {
      event.preventDefault();
      setBusy(true);
      try {
        await integratePlanNode(node.id, {
          note: integrateNote.trim() || undefined,
        });
        setShowIntegrate(false);
        setIntegrateNote("");
        await onChanged();
      } catch (err) {
        onError(
          err instanceof Error ? err.message : "Failed to integrate worktree.",
        );
      } finally {
        setBusy(false);
      }
    },
    [integrateNote, node.id, onChanged, onError],
  );

  const interrupt = useCallback(async () => {
    if (!workerPtyId) return;
    setBusy(true);
    try {
      await interruptPlanWorker(workerPtyId);
      await onChanged();
    } catch (err) {
      onError(
        err instanceof Error ? err.message : "Failed to interrupt worker.",
      );
    } finally {
      setBusy(false);
    }
  }, [onChanged, onError, workerPtyId]);

  const submitEvidence = useCallback(
    async (event: FormEvent) => {
      event.preventDefault();
      if (!observation.trim()) return;
      setBusy(true);
      try {
        await recordPlanEvidence(node.id, {
          observation: observation.trim(),
          reference: reference.trim() || undefined,
        });
        setObservation("");
        setReference("");
        await onChanged();
      } catch (err) {
        onError(
          err instanceof Error ? err.message : "Failed to record evidence.",
        );
      } finally {
        setBusy(false);
      }
    },
    [node.id, observation, onChanged, onError, reference],
  );

  return (
    <>
      <section
        className="plan-modal__section"
        aria-label={isCapability ? "Attached terminals" : "Execution and workers"}
      >
        <div className="plan-modal__section-head-row">
          <div className="plan-modal__section-heading">
            <Icon name="terminal" size={12} />
            <span>
              {isCapability ? "Attached terminals" : "Execution & workers"}
            </span>
          </div>
          {!isCapability ? (
            <div className="plan-modal__actions">
              {node.dispatchable ? (
                <button
                  type="button"
                  className="plan-modal__primary"
                  onClick={toggleDispatch}
                  disabled={disabled || busy}
                  aria-expanded={showDispatch}
                >
                  Dispatch
                </button>
              ) : null}
              {canIntegrate ? (
                <button
                  type="button"
                  className="plan-modal__primary"
                  onClick={toggleIntegrate}
                  disabled={disabled || busy}
                  aria-expanded={showIntegrate}
                >
                  Integrate
                </button>
              ) : null}
              {workerPtyId ? (
                <button
                  type="button"
                  className="plan-modal__danger"
                  onClick={interrupt}
                  disabled={disabled || busy}
                >
                  Interrupt worker
                </button>
              ) : null}
            </div>
          ) : null}
        </div>

        {!isCapability ? (
          <WorkerStatusBanners
            liveActiveWorker={liveActiveWorker}
            worktree={node.worktree}
          />
        ) : null}

        {!isCapability && showDispatch ? (
          <form className="plan-entry-form" onSubmit={dispatch}>
            <div className="plan-entry-form__row">
              <label>
                Agent
                <select
                  aria-label="Dispatch agent"
                  value={agent}
                  onChange={onAgentChange}
                  disabled={disabled || busy}
                >
                  {DISPATCH_AGENTS.map((item) => (
                    <option key={item} value={item}>
                      {item}
                    </option>
                  ))}
                </select>
              </label>
              <label>
                Role
                <input
                  aria-label="Dispatch role"
                  value={role}
                  onChange={onRoleChange}
                  placeholder="Optional role"
                  disabled={disabled || busy}
                />
              </label>
            </div>
            <label>
              Instructions
              <textarea
                aria-label="Dispatch instructions"
                value={instructions}
                onChange={onInstructionsChange}
                rows={2}
                placeholder="Optional extra instructions for the worker"
                disabled={disabled || busy}
              />
            </label>
            <div className="plan-modal__actions">
              <button
                type="submit"
                className="plan-modal__primary"
                disabled={disabled || busy}
              >
                Launch worker
              </button>
              <button type="button" onClick={toggleDispatch} disabled={busy}>
                Cancel
              </button>
            </div>
          </form>
        ) : null}

        {!isCapability && showIntegrate ? (
          <form className="plan-entry-form" onSubmit={integrate}>
            <label>
              Integration note
              <input
                aria-label="Integration note"
                value={integrateNote}
                onChange={onIntegrateNoteChange}
                placeholder="Optional merge note"
                disabled={disabled || busy}
              />
            </label>
            <div className="plan-modal__actions">
              <button
                type="submit"
                className="plan-modal__primary"
                disabled={disabled || busy}
              >
                Confirm integrate
              </button>
              <button type="button" onClick={toggleIntegrate} disabled={busy}>
                Cancel
              </button>
            </div>
          </form>
        ) : null}

        {!isCapability ? (
          <div className="plan-modal__subsection-label">Attached terminals</div>
        ) : null}
        {activeAttachments.length === 0 ? (
          <div className="plan-modal__muted">No terminals attached.</div>
        ) : (
          <div className="plan-modal__attachments">
            {activeAttachments.map((attachment) => (
              <AttachmentRow
                key={attachment.id}
                attachment={attachment}
                sessions={sessions}
                nodeId={node.id}
                disabled={disabled || busy}
                onChanged={onChanged}
                onError={onError}
              />
            ))}
          </div>
        )}
        <div className="plan-modal__attach">
          <select
            value={attachPty}
            onChange={onAttachPtyChange}
            aria-label="Terminal to attach"
            disabled={disabled || busy}
          >
            <option value="">Choose terminal</option>
            {liveRepoSessions.map((session) => (
              <option key={session.id} value={session.id}>
                {sessionLabel(session)}
              </option>
            ))}
          </select>
          <button
            type="button"
            disabled={disabled || busy || !attachPty}
            onClick={attach}
          >
            Attach
          </button>
        </div>
      </section>

      <section className="plan-modal__section" aria-label="Evidence">
        <div className="plan-modal__section-heading">
          <Icon name="check" size={12} />
          <span>
            Evidence · <span className="tabular">{node.evidence.length}</span>
          </span>
        </div>
        {node.evidence.length === 0 ? (
          <div className="plan-modal__muted">No evidence recorded yet.</div>
        ) : (
          <ul className="plan-evidence-list">
            {node.evidence.map((item) => (
              <li key={item.id} className="plan-evidence">
                <span className="plan-evidence__obs">
                  <FileRefText text={item.observation} repo={node.repo_name} />
                </span>
                <span className="plan-evidence__meta">
                  rev {item.node_revision} · {item.actor_kind}
                  {item.reference ? ` · ${item.reference}` : ""}
                </span>
              </li>
            ))}
          </ul>
        )}
        <form className="plan-modal__add-evidence" onSubmit={submitEvidence}>
          <input
            aria-label="Evidence observation"
            value={observation}
            onChange={onObservationChange}
            placeholder="Record verification observation"
            disabled={disabled || busy}
          />
          <input
            aria-label="Evidence reference"
            value={reference}
            onChange={onReferenceChange}
            placeholder="Reference (commit, test, URL)"
            disabled={disabled || busy}
          />
          <button
            type="submit"
            disabled={disabled || busy || !observation.trim()}
          >
            Record
          </button>
        </form>
      </section>

      <details className="plan-modal__history">
        <summary>History · {events.length}</summary>
        <ol>
          {events.map((event) => (
            <li key={event.id}>
              <strong>{humanEvent(event.event_type)}</strong>
              <span>
                {event.note || stateChange(event) || event.actor_kind}
                {event.node_revision != null
                  ? ` (rev ${event.node_revision})`
                  : ""}
              </span>
              <time dateTime={event.created_at}>
                {relativeAge(event.created_at)}
              </time>
              {event.from_title && event.to_title ? (
                <span>
                  Renamed “{event.from_title}” → “{event.to_title}”
                </span>
              ) : null}
            </li>
          ))}
        </ol>
      </details>
    </>
  );
}

function WorkerStatusBanners({
  liveActiveWorker,
  worktree,
}: {
  liveActiveWorker: ActiveWorkerSummary | null;
  worktree: PlanNodeView["worktree"];
}) {
  return (
    <>
      {liveActiveWorker ? (
        <div className="plan-modal__worktree">
          <Icon name="activity" size={12} />
          <span>
            Worker{" "}
            <strong>
              {liveActiveWorker.role ?? liveActiveWorker.agent ?? "active"}
            </strong>{" "}
            ({liveActiveWorker.state})
            {liveActiveWorker.branch_name
              ? ` · ${liveActiveWorker.branch_name}`
              : ""}
          </span>
        </div>
      ) : null}
      {worktree ? (
        <div className="plan-modal__worktree">
          <Icon name="git-branch" size={12} />
          <span>
            Worktree <code>{worktree.branch_name ?? worktree.path}</code> ·{" "}
            {worktree.state}
            {worktree.merge_target ? ` → ${worktree.merge_target}` : ""}
          </span>
        </div>
      ) : null}
    </>
  );
}

function AttachmentRow({
  attachment,
  sessions,
  nodeId,
  disabled,
  onChanged,
  onError,
}: {
  attachment: PlanAttachmentView;
  sessions: SessionView[];
  nodeId: string;
  disabled: boolean;
  onChanged: () => Promise<void>;
  onError: (message: string) => void;
}) {
  const [detaching, setDetaching] = useState(false);
  const session = sessions.find(
    (candidate) => candidate.id === attachment.pty_session_id,
  );
  const detach = useCallback(async () => {
    setDetaching(true);
    try {
      await detachPlanNode(nodeId, attachment.pty_session_id);
      await onChanged();
    } catch (err) {
      onError(err instanceof Error ? err.message : "Failed to detach terminal.");
    } finally {
      setDetaching(false);
    }
  }, [attachment.pty_session_id, nodeId, onChanged, onError]);

  return (
    <div className="plan-modal__attachment">
      <span>
        {session ? sessionLabel(session) : attachment.pty_session_id.slice(0, 8)}
        {attachment.claimed ? (
          <span className="plan-entry__tag plan-entry__tag--ok">claimed</span>
        ) : null}
      </span>
      <button
        type="button"
        disabled={disabled || detaching}
        aria-label={`Detach ${attachment.pty_session_id}`}
        onClick={detach}
      >
        Detach
      </button>
    </div>
  );
}

function humanEvent(value: string): string {
  return value.replaceAll("_", " ");
}

function stateChange(event: PlanEventView): string | null {
  if (!event.to_state) return null;
  return event.from_state
    ? `${event.from_state} → ${event.to_state}`
    : event.to_state;
}

function relativeAge(iso: string): string {
  const delta = Date.now() - new Date(iso).getTime();
  if (!Number.isFinite(delta)) return iso;
  const minutes = Math.max(0, Math.floor(delta / 60_000));
  if (minutes < 1) return "now";
  if (minutes < 60) return `${minutes}m ago`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return `${hours}h ago`;
  return `${Math.floor(hours / 24)}d ago`;
}
