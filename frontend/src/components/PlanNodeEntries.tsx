import { type ChangeEvent, type FormEvent, useCallback, useMemo, useState } from "react";

import { addPlanEntry, editPlanEntry, retirePlanEntry } from "../api/client";
import type {
  BoundaryAttribution,
  CreatePlanEntryInput,
  EditPlanEntryInput,
  EntryKind,
  PlanAncestor,
  PlanEntryView,
} from "../api/types";
import { Icon } from "../icons";
import { FileRefText } from "./common/FileRefText";

const ENTRY_KINDS: readonly EntryKind[] = [
  "requirement",
  "boundary",
  "decision",
  "question",
  "assumption",
];

const ATTRIBUTIONS: Record<BoundaryAttribution, string> = {
  user_requirement: "User requirement",
  user_correction: "User correction",
  agent_proposal: "Agent proposal",
};

function isInheritedEntry(entry: PlanEntryView): boolean {
  if (entry.retired_at) return false;
  if (entry.kind === "boundary" || entry.kind === "decision") return true;
  return entry.kind === "question" && !entry.answer_entry_id;
}

export function InheritedAncestorContext({
  ancestors,
  repo,
  onOpenNode,
}: {
  ancestors: PlanAncestor[];
  repo: string;
  onOpenNode: (id: string) => void;
}) {
  const groups = useMemo(
    () =>
      ancestors
        .map((ancestor) => ({
          ancestor,
          entries: ancestor.entries.filter(isInheritedEntry),
        }))
        .filter((group) => group.entries.length > 0),
    [ancestors],
  );
  if (groups.length === 0) return null;
  const totalCount = groups.reduce((acc, group) => acc + group.entries.length, 0);

  return (
    <details className="plan-node__inherited" open>
      <summary>
        Inherited context · <span className="tabular">{totalCount}</span>
      </summary>
      <div className="plan-node__inherited-groups">
        {groups.map(({ ancestor, entries }) => (
          <InheritedAncestorGroup
            key={ancestor.id}
            ancestor={ancestor}
            entries={entries}
            repo={repo}
            onOpenNode={onOpenNode}
          />
        ))}
      </div>
    </details>
  );
}

function InheritedAncestorGroup({
  ancestor,
  entries,
  repo,
  onOpenNode,
}: {
  ancestor: PlanAncestor;
  entries: PlanEntryView[];
  repo: string;
  onOpenNode: (id: string) => void;
}) {
  const open = useCallback(() => onOpenNode(ancestor.id), [ancestor.id, onOpenNode]);
  return (
    <section
      className="plan-node__inherited-group"
      aria-label={`Inherited from ${ancestor.title}`}
    >
      <div className="plan-node__inherited-head">
        {ancestor.kind === "capability" ? (
          <span className="plan-kind plan-kind--capability plan-kind--compact">
            cap
          </span>
        ) : null}
        <button type="button" className="plan-modal__crumb" onClick={open}>
          {ancestor.title}
        </button>
        <span className="plan-modal__revision">rev {ancestor.revision}</span>
      </div>
      <ul className="plan-entry-list">
        {entries.map((entry) => (
          <li key={entry.id} className={`plan-entry plan-entry--${entry.kind}`}>
            <EntryBadges entry={entry} />
            <span className="plan-entry__text">
              <FileRefText text={entry.text} repo={repo} />
            </span>
          </li>
        ))}
      </ul>
    </section>
  );
}

export function PlanNodeEntries({
  nodeId,
  repo,
  entries,
  disabled,
  onChanged,
  onError,
}: {
  nodeId: string;
  repo: string;
  entries: PlanEntryView[];
  disabled: boolean;
  onChanged: () => Promise<void>;
  onError: (message: string) => void;
}) {
  const [showAdd, setShowAdd] = useState(false);
  const activeEntries = useMemo(
    () => entries.filter((entry) => !entry.retired_at),
    [entries],
  );
  const retiredEntries = useMemo(
    () => entries.filter((entry) => Boolean(entry.retired_at)),
    [entries],
  );
  const activeDecisions = useMemo(
    () =>
      activeEntries.filter(
        (entry) => entry.kind === "decision" && !entry.provisional,
      ),
    [activeEntries],
  );
  const entryById = useMemo(
    () => new Map(entries.map((entry) => [entry.id, entry])),
    [entries],
  );
  const toggleAdd = useCallback(() => setShowAdd((open) => !open), []);
  const closeAdd = useCallback(() => setShowAdd(false), []);

  return (
    <section className="plan-modal__section" aria-label="Entries">
      <div className="plan-modal__section-head-row">
        <div className="plan-modal__section-heading">
          <Icon name="list" size={12} />
          <span>
            Entries · <span className="tabular">{activeEntries.length}</span>
          </span>
        </div>
        <button
          type="button"
          onClick={toggleAdd}
          disabled={disabled}
          aria-expanded={showAdd}
        >
          <Icon name="plus" size={12} /> Add entry
        </button>
      </div>

      {showAdd ? (
        <AddEntryForm
          nodeId={nodeId}
          disabled={disabled}
          onAdded={onChanged}
          onCancel={closeAdd}
          onError={onError}
        />
      ) : null}

      {activeEntries.length === 0 ? (
        <div className="plan-modal__muted">No active entries on this node.</div>
      ) : (
        <ul className="plan-entry-list">
          {activeEntries.map((entry) => (
            <EntryRow
              key={entry.id}
              nodeId={nodeId}
              entry={entry}
              answerEntry={
                entry.answer_entry_id
                  ? entryById.get(entry.answer_entry_id) ?? null
                  : null
              }
              activeDecisions={activeDecisions}
              repo={repo}
              disabled={disabled}
              onChanged={onChanged}
              onError={onError}
            />
          ))}
        </ul>
      )}

      {retiredEntries.length > 0 ? (
        <details className="plan-entry-retired">
          <summary>Retired entries · {retiredEntries.length}</summary>
          <ul className="plan-entry-list">
            {retiredEntries.map((entry) => (
              <li
                key={entry.id}
                className="plan-entry plan-entry--retired"
              >
                <EntryBadges entry={entry} />
                <span className="plan-entry__text">
                  <FileRefText text={entry.text} repo={repo} />
                </span>
              </li>
            ))}
          </ul>
        </details>
      ) : null}
    </section>
  );
}

function EntryBadges({ entry }: { entry: PlanEntryView }) {
  return (
    <span className="plan-entry__badges">
      <span className={`plan-entry__kind plan-entry__kind--${entry.kind}`}>
        {entry.kind}
      </span>
      {entry.kind === "boundary" && entry.attribution ? (
        <span className="plan-entry__tag">
          {ATTRIBUTIONS[entry.attribution]}
        </span>
      ) : null}
      {entry.kind === "decision" && entry.provisional ? (
        <span className="plan-entry__tag plan-entry__tag--warn">
          provisional
        </span>
      ) : null}
      {entry.kind === "question" && entry.blocking ? (
        <span className="plan-entry__tag plan-entry__tag--crit">blocking</span>
      ) : null}
      {entry.kind === "question" ? (
        <span
          className={`plan-entry__tag ${
            entry.answer_entry_id
              ? "plan-entry__tag--ok"
              : "plan-entry__tag--warn"
          }`}
        >
          {entry.answer_entry_id ? "answered" : "open"}
        </span>
      ) : null}
      {entry.retired_at ? (
        <span className="plan-entry__tag">retired</span>
      ) : null}
    </span>
  );
}

function AddEntryForm({
  nodeId,
  disabled,
  onAdded,
  onCancel,
  onError,
}: {
  nodeId: string;
  disabled: boolean;
  onAdded: () => Promise<void>;
  onCancel: () => void;
  onError: (message: string) => void;
}) {
  const [kind, setKind] = useState<EntryKind>("requirement");
  const [text, setText] = useState("");
  const [rationale, setRationale] = useState("");
  const [source, setSource] = useState("");
  const [attribution, setAttribution] =
    useState<BoundaryAttribution>("user_requirement");
  const [provisional, setProvisional] = useState(false);
  const [blocking, setBlocking] = useState(true);
  const [saving, setSaving] = useState(false);

  const onKindChange = useCallback(
    (event: ChangeEvent<HTMLSelectElement>) =>
      setKind(event.target.value as EntryKind),
    [],
  );
  const onTextChange = useCallback(
    (event: ChangeEvent<HTMLTextAreaElement>) => setText(event.target.value),
    [],
  );
  const onRationaleChange = useCallback(
    (event: ChangeEvent<HTMLInputElement>) => setRationale(event.target.value),
    [],
  );
  const onSourceChange = useCallback(
    (event: ChangeEvent<HTMLInputElement>) => setSource(event.target.value),
    [],
  );
  const onAttributionChange = useCallback(
    (event: ChangeEvent<HTMLSelectElement>) =>
      setAttribution(event.target.value as BoundaryAttribution),
    [],
  );
  const onProvisionalChange = useCallback(
    (event: ChangeEvent<HTMLInputElement>) =>
      setProvisional(event.target.checked),
    [],
  );
  const onBlockingChange = useCallback(
    (event: ChangeEvent<HTMLInputElement>) => setBlocking(event.target.checked),
    [],
  );

  const submit = useCallback(
    async (event: FormEvent) => {
      event.preventDefault();
      if (!text.trim()) return;
      setSaving(true);
      try {
        const payload: CreatePlanEntryInput = {
          kind,
          text: text.trim(),
          rationale: rationale.trim() || undefined,
          source: source.trim() || undefined,
          attribution: kind === "boundary" ? attribution : undefined,
          provisional: kind === "decision" ? provisional : undefined,
          blocking: kind === "question" ? blocking : undefined,
        };
        await addPlanEntry(nodeId, payload);
        setText("");
        setRationale("");
        setSource("");
        await onAdded();
        onCancel();
      } catch (err) {
        onError(err instanceof Error ? err.message : "Failed to add entry.");
      } finally {
        setSaving(false);
      }
    },
    [
      attribution,
      blocking,
      kind,
      nodeId,
      onAdded,
      onCancel,
      onError,
      provisional,
      rationale,
      source,
      text,
    ],
  );

  return (
    <form className="plan-entry-form" onSubmit={submit}>
      <div className="plan-entry-form__row">
        <label>
          Kind
          <select
            aria-label="Entry kind"
            value={kind}
            onChange={onKindChange}
            disabled={disabled || saving}
          >
            {ENTRY_KINDS.map((item) => (
              <option key={item} value={item}>
                {item}
              </option>
            ))}
          </select>
        </label>
        {kind === "boundary" ? (
          <label>
            Attribution
            <select
              aria-label="Boundary attribution"
              value={attribution}
              onChange={onAttributionChange}
              disabled={disabled || saving}
            >
              {(
                Object.entries(ATTRIBUTIONS) as Array<
                  [BoundaryAttribution, string]
                >
              ).map(([value, label]) => (
                <option key={value} value={value}>
                  {label}
                </option>
              ))}
            </select>
          </label>
        ) : null}
        {kind === "decision" ? (
          <label className="plan-entry-form__check">
            <input
              type="checkbox"
              checked={provisional}
              onChange={onProvisionalChange}
              disabled={disabled || saving}
            />
            Provisional
          </label>
        ) : null}
        {kind === "question" ? (
          <label className="plan-entry-form__check">
            <input
              type="checkbox"
              checked={blocking}
              onChange={onBlockingChange}
              disabled={disabled || saving}
            />
            Blocking
          </label>
        ) : null}
      </div>
      <label>
        Entry text
        <textarea
          aria-label="Entry text"
          value={text}
          onChange={onTextChange}
          rows={2}
          placeholder="Describe the requirement, boundary, decision, question, or assumption"
          disabled={disabled || saving}
        />
      </label>
      <div className="plan-entry-form__row">
        <label>
          Rationale
          <input
            aria-label="Entry rationale"
            value={rationale}
            onChange={onRationaleChange}
            placeholder="Optional reason"
            disabled={disabled || saving}
          />
        </label>
        <label>
          Source
          <input
            aria-label="Entry source"
            value={source}
            onChange={onSourceChange}
            placeholder="Optional reference or origin"
            disabled={disabled || saving}
          />
        </label>
      </div>
      <div className="plan-modal__actions">
        <button
          type="submit"
          className="plan-modal__primary"
          disabled={disabled || saving || !text.trim()}
        >
          {saving ? "Adding…" : "Save entry"}
        </button>
        <button type="button" onClick={onCancel} disabled={saving}>
          Cancel
        </button>
      </div>
    </form>
  );
}

function EntryRow({
  nodeId,
  entry,
  answerEntry,
  activeDecisions,
  repo,
  disabled,
  onChanged,
  onError,
}: {
  nodeId: string;
  entry: PlanEntryView;
  answerEntry: PlanEntryView | null;
  activeDecisions: PlanEntryView[];
  repo: string;
  disabled: boolean;
  onChanged: () => Promise<void>;
  onError: (message: string) => void;
}) {
  const [editing, setEditing] = useState(false);
  const [answering, setAnswering] = useState(false);
  const [busy, setBusy] = useState(false);

  const openEdit = useCallback(() => {
    setEditing(true);
    setAnswering(false);
  }, []);
  const closeEdit = useCallback(() => setEditing(false), []);
  const openAnswer = useCallback(() => {
    setAnswering(true);
    setEditing(false);
  }, []);
  const closeAnswer = useCallback(() => setAnswering(false), []);

  const retire = useCallback(async () => {
    setBusy(true);
    try {
      await retirePlanEntry(entry.id);
      await onChanged();
    } catch (err) {
      onError(err instanceof Error ? err.message : "Failed to retire entry.");
    } finally {
      setBusy(false);
    }
  }, [entry.id, onChanged, onError]);

  const reopen = useCallback(async () => {
    setBusy(true);
    try {
      await editPlanEntry(entry.id, { reopen: true });
      await onChanged();
    } catch (err) {
      onError(err instanceof Error ? err.message : "Failed to reopen question.");
    } finally {
      setBusy(false);
    }
  }, [entry.id, onChanged, onError]);

  if (editing) {
    return (
      <li className={`plan-entry plan-entry--${entry.kind}`}>
        <EditEntryForm
          entry={entry}
          disabled={disabled || busy}
          onSaved={onChanged}
          onCancel={closeEdit}
          onError={onError}
        />
      </li>
    );
  }

  return (
    <li className={`plan-entry plan-entry--${entry.kind}`}>
      <div className="plan-entry__head">
        <EntryBadges entry={entry} />
        <span className="plan-entry__actions">
          {entry.kind === "question" && !entry.answer_entry_id ? (
            <button
              type="button"
              onClick={openAnswer}
              disabled={disabled || busy}
            >
              Answer
            </button>
          ) : null}
          {entry.kind === "question" && entry.answer_entry_id ? (
            <button
              type="button"
              onClick={reopen}
              disabled={disabled || busy}
            >
              Reopen
            </button>
          ) : null}
          <button
            type="button"
            onClick={openEdit}
            disabled={disabled || busy}
            aria-label={`Edit ${entry.kind}`}
          >
            Edit
          </button>
          <button
            type="button"
            onClick={retire}
            disabled={disabled || busy}
            aria-label={`Retire ${entry.kind}`}
          >
            Retire
          </button>
        </span>
      </div>
      <div className="plan-entry__text">
        <FileRefText text={entry.text} repo={repo} />
      </div>
      {entry.rationale ? (
        <div className="plan-entry__meta">
          Rationale: <FileRefText text={entry.rationale} repo={repo} />
        </div>
      ) : null}
      {entry.source ? (
        <div className="plan-entry__meta">Source: {entry.source}</div>
      ) : null}
      {answerEntry ? (
        <div className="plan-entry__answer">
          Answered by decision: {answerEntry.text}
        </div>
      ) : null}
      {answering ? (
        <AnswerQuestionForm
          nodeId={nodeId}
          questionId={entry.id}
          activeDecisions={activeDecisions}
          disabled={disabled || busy}
          onAnswered={onChanged}
          onCancel={closeAnswer}
          onError={onError}
        />
      ) : null}
    </li>
  );
}

function EditEntryForm({
  entry,
  disabled,
  onSaved,
  onCancel,
  onError,
}: {
  entry: PlanEntryView;
  disabled: boolean;
  onSaved: () => Promise<void>;
  onCancel: () => void;
  onError: (message: string) => void;
}) {
  const [text, setText] = useState(entry.text);
  const [rationale, setRationale] = useState(entry.rationale ?? "");
  const [source, setSource] = useState(entry.source ?? "");
  const [attribution, setAttribution] = useState<BoundaryAttribution>(
    entry.attribution ?? "agent_proposal",
  );
  const [provisional, setProvisional] = useState(entry.provisional);
  const [blocking, setBlocking] = useState(entry.blocking);
  const [saving, setSaving] = useState(false);

  const onTextChange = useCallback(
    (event: ChangeEvent<HTMLTextAreaElement>) => setText(event.target.value),
    [],
  );
  const onRationaleChange = useCallback(
    (event: ChangeEvent<HTMLInputElement>) => setRationale(event.target.value),
    [],
  );
  const onSourceChange = useCallback(
    (event: ChangeEvent<HTMLInputElement>) => setSource(event.target.value),
    [],
  );
  const onAttributionChange = useCallback(
    (event: ChangeEvent<HTMLSelectElement>) =>
      setAttribution(event.target.value as BoundaryAttribution),
    [],
  );
  const onProvisionalChange = useCallback(
    (event: ChangeEvent<HTMLInputElement>) =>
      setProvisional(event.target.checked),
    [],
  );
  const onBlockingChange = useCallback(
    (event: ChangeEvent<HTMLInputElement>) => setBlocking(event.target.checked),
    [],
  );

  const submit = useCallback(
    async (event: FormEvent) => {
      event.preventDefault();
      if (!text.trim()) return;
      setSaving(true);
      try {
        const patch: EditPlanEntryInput = {
          text: text.trim(),
          rationale: rationale.trim(),
          source: source.trim(),
          ...(entry.kind === "boundary" ? { attribution } : {}),
          ...(entry.kind === "decision" ? { provisional } : {}),
          ...(entry.kind === "question" ? { blocking } : {}),
        };
        await editPlanEntry(entry.id, patch);
        await onSaved();
        onCancel();
      } catch (err) {
        onError(err instanceof Error ? err.message : "Failed to update entry.");
      } finally {
        setSaving(false);
      }
    },
    [
      attribution,
      blocking,
      entry.id,
      entry.kind,
      onCancel,
      onError,
      onSaved,
      provisional,
      rationale,
      source,
      text,
    ],
  );

  return (
    <form className="plan-entry-form" onSubmit={submit}>
      <label>
        Text
        <textarea
          aria-label="Edit entry text"
          value={text}
          onChange={onTextChange}
          rows={2}
          disabled={disabled || saving}
        />
      </label>
      <div className="plan-entry-form__row">
        <label>
          Rationale
          <input
            aria-label="Edit entry rationale"
            value={rationale}
            onChange={onRationaleChange}
            disabled={disabled || saving}
          />
        </label>
        <label>
          Source
          <input
            aria-label="Edit entry source"
            value={source}
            onChange={onSourceChange}
            disabled={disabled || saving}
          />
        </label>
      </div>
      {entry.kind === "boundary" ? (
        <label>
          Attribution
          <select
            aria-label="Edit boundary attribution"
            value={attribution}
            onChange={onAttributionChange}
            disabled={disabled || saving}
          >
            {(
              Object.entries(ATTRIBUTIONS) as Array<
                [BoundaryAttribution, string]
              >
            ).map(([value, label]) => (
              <option key={value} value={value}>
                {label}
              </option>
            ))}
          </select>
        </label>
      ) : null}
      {entry.kind === "decision" ? (
        <label className="plan-entry-form__check">
          <input
            type="checkbox"
            checked={provisional}
            onChange={onProvisionalChange}
            disabled={disabled || saving}
          />
          Provisional
        </label>
      ) : null}
      {entry.kind === "question" ? (
        <label className="plan-entry-form__check">
          <input
            type="checkbox"
            checked={blocking}
            onChange={onBlockingChange}
            disabled={disabled || saving}
          />
          Blocking
        </label>
      ) : null}
      <div className="plan-modal__actions">
        <button
          type="submit"
          className="plan-modal__primary"
          disabled={disabled || saving || !text.trim()}
        >
          Save
        </button>
        <button type="button" onClick={onCancel} disabled={saving}>
          Cancel
        </button>
      </div>
    </form>
  );
}

function AnswerQuestionForm({
  nodeId,
  questionId,
  activeDecisions,
  disabled,
  onAnswered,
  onCancel,
  onError,
}: {
  nodeId: string;
  questionId: string;
  activeDecisions: PlanEntryView[];
  disabled: boolean;
  onAnswered: () => Promise<void>;
  onCancel: () => void;
  onError: (message: string) => void;
}) {
  const [selectedDecisionId, setSelectedDecisionId] = useState("");
  const [decisionText, setDecisionText] = useState("");
  const [saving, setSaving] = useState(false);

  const onDecisionSelect = useCallback(
    (event: ChangeEvent<HTMLSelectElement>) =>
      setSelectedDecisionId(event.target.value),
    [],
  );
  const onDecisionTextChange = useCallback(
    (event: ChangeEvent<HTMLTextAreaElement>) =>
      setDecisionText(event.target.value),
    [],
  );

  const submit = useCallback(
    async (event: FormEvent) => {
      event.preventDefault();
      if (!selectedDecisionId && !decisionText.trim()) return;
      setSaving(true);
      try {
        let answerId = selectedDecisionId;
        if (!answerId) {
          const created = await addPlanEntry(nodeId, {
            kind: "decision",
            text: decisionText.trim(),
            provisional: false,
          });
          answerId = created.id;
        }
        await editPlanEntry(questionId, { answer_entry_id: answerId });
        await onAnswered();
        onCancel();
      } catch (err) {
        onError(
          err instanceof Error ? err.message : "Failed to answer question.",
        );
      } finally {
        setSaving(false);
      }
    },
    [
      decisionText,
      nodeId,
      onAnswered,
      onCancel,
      onError,
      questionId,
      selectedDecisionId,
    ],
  );

  return (
    <form className="plan-entry-form" onSubmit={submit}>
      {activeDecisions.length > 0 ? (
        <label>
          Link existing decision
          <select
            aria-label="Existing decision"
            value={selectedDecisionId}
            onChange={onDecisionSelect}
            disabled={disabled || saving}
          >
            <option value="">Create a new decision below</option>
            {activeDecisions.map((decision) => (
              <option key={decision.id} value={decision.id}>
                {decision.text}
              </option>
            ))}
          </select>
        </label>
      ) : null}
      {!selectedDecisionId ? (
        <label>
          Settled decision
          <textarea
            aria-label="Settled decision"
            value={decisionText}
            onChange={onDecisionTextChange}
            rows={2}
            placeholder="Record the decision that resolves this question"
            disabled={disabled || saving}
          />
        </label>
      ) : null}
      <div className="plan-modal__actions">
        <button
          type="submit"
          className="plan-modal__primary"
          disabled={
            disabled || saving || (!selectedDecisionId && !decisionText.trim())
          }
        >
          {saving ? "Saving…" : "Record answer"}
        </button>
        <button type="button" onClick={onCancel} disabled={saving}>
          Cancel
        </button>
      </div>
    </form>
  );
}
