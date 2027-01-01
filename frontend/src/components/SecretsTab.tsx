import { type ChangeEvent, useCallback, useEffect, useState } from "react";

import { deleteSecret, getSecret, upsertSecret } from "../api/client";
import type { SecretEnvelope, SecretMetadata } from "../api/types";
import { Icon } from "../icons";
import { AllTerminalsPrograms } from "./AllTerminalsPrograms";
import { useSecretStore } from "../state/SecretStore";
import { AwsConnectionEditor } from "./AwsConnectionEditor";
import "./SecretsTab.css";

const AWS_KEYS = ["AWS_ACCESS_KEY_ID", "AWS_SECRET_ACCESS_KEY", "AWS_SESSION_TOKEN"];

const EMPTY_SECRET: SecretEnvelope = {
  description: "",
  scope: "global",
  repo: null,
  env: { EXAMPLE_KEY: "" },
};

export function SecretsTab() {
  const refreshSecretStore = useSecretStore((store) => store.refreshSecrets);
  const setAllTerminals = useSecretStore((store) => store.setAllTerminals);
  const secrets = useSecretStore((store) => store.secrets);
  const [editingAws, setEditingAws] = useState(false);
  const [connecting, setConnecting] = useState(false);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [draftId, setDraftId] = useState("");
  const [draft, setDraft] = useState<SecretEnvelope>(EMPTY_SECRET);
  const [loading, setLoading] = useState(true);
  const [loadingDetail, setLoadingDetail] = useState(false);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);

  const selected = secrets.find((item) => item.id === selectedId);
  const managed = !!selected?.aws;
  const showAws = connecting || (managed && !editingAws);
  const convertible = !managed && AWS_KEYS.every((key) => selected?.env_keys.includes(key));

  const loadSecrets = useCallback(async () => {
    setLoading(true);
    try {
      await refreshSecretStore();
      const items = useSecretStore.getState().secrets;
      const pending = items.find((item) => item.aws?.status === "reauthenticate");
      setSelectedId((prev) => prev ?? pending?.id ?? items[0]?.id ?? null);
      setError(null);
    } catch (err) {
      setError(err instanceof Error ? err.message : "secret load failed");
    } finally {
      setLoading(false);
    }
  }, [refreshSecretStore]);

  useEffect(() => {
    void loadSecrets();
  }, [loadSecrets]);

  useEffect(() => {
    if (!selectedId || showAws) {
      setLoadingDetail(false);
      setDraftId("");
      setDraft(EMPTY_SECRET);
      return;
    }
    setLoadingDetail(true);
    let stale = false;
    void getSecret(selectedId)
      .then((secret) => {
        if (stale) return;
        setDraftId(selectedId);
        if (secret.aws_version) {
          for (const key of AWS_KEYS) delete secret.env[key];
        }
        setDraft(secret);
        setError(null);
      })
      .catch((err) => {
        if (stale) return;
        setError(err instanceof Error ? err.message : "secret load failed");
      })
      .finally(() => {
        if (!stale) setLoadingDetail(false);
      });
    return () => {
      stale = true;
    };
  }, [showAws, selectedId]);

  const awsChanged = useCallback(
    async (id: string | null, message: string) => {
      const store = useSecretStore.getState();
      await refreshSecretStore();
      setSelectedId(id);
      setConnecting(false);
      setNotice(message);
      setError(null);
      await Promise.allSettled(Object.keys(store.grantsBySession).map(store.refreshGrants));
    },
    [refreshSecretStore],
  );
  const editAws = useCallback(() => {
    setNotice(null);
    setEditingAws(true);
  }, []);
  const doneEditing = useCallback(() => {
    setError(null);
    setEditingAws(false);
  }, []);
  const cancelAws = useCallback(() => setConnecting(false), []);
  const convertAws = useCallback(() => {
    setError(null);
    setNotice(null);
    setConnecting(true);
  }, []);

  const startNew = useCallback(() => {
    setConnecting(false);
    setEditingAws(false);
    setSelectedId(null);
    setDraftId("");
    setDraft(EMPTY_SECRET);
    setNotice(null);
    setError(null);
  }, []);

  const newAws = useCallback(() => {
    startNew();
    setConnecting(true);
  }, [startNew]);

  const saveSecret = useCallback(async () => {
    const id = draftId.trim();
    const env = trimEnvMap(draft.env);
    if (!id) {
      setError("secret id is required");
      return;
    }
    if (!managed && Object.keys(env).length === 0) {
      setError("at least one env entry is required");
      return;
    }
    if (!selectedId && Object.values(env).every((value) => value === "")) {
      setError("at least one secret value is required for a new bundle");
      return;
    }
    setSaving(true);
    try {
      await upsertSecret(id, {
        aws_version: draft.aws_version,
        description: draft.description.trim(),
        scope: draft.scope.trim() || "global",
        repo: draft.repo?.trim() || null,
        env,
      });
      await loadSecrets();
      setSelectedId(id);
      setEditingAws(false);
      setNotice(`Saved ${id}`);
      setError(null);
    } catch (err) {
      setError(err instanceof Error ? err.message : "secret save failed");
    } finally {
      setSaving(false);
    }
  }, [draft, draftId, loadSecrets, managed, selectedId]);

  const removeSecret = useCallback(async () => {
    if (!draftId) return;
    try {
      await deleteSecret(draftId);
      await loadSecrets();
      setNotice(`Deleted ${draftId}`);
      setSelectedId(null);
      setDraftId("");
      setDraft(EMPTY_SECRET);
      setError(null);
    } catch (err) {
      setError(err instanceof Error ? err.message : "secret delete failed");
    }
  }, [draftId, loadSecrets]);
  const allTerminalPrograms = selected?.all_terminal_programs ?? null;
  const applyAllTerminals = useCallback(
    async (programs: string[] | null) => {
      if (!selectedId) return;
      try {
        await setAllTerminals(selectedId, programs);
        setNotice(
          programs
            ? `${selectedId} is injected into ${programs.join(", ")} in every terminal`
            : `${selectedId} is no longer available to every terminal`,
        );
        setError(null);
      } catch (err) {
        setError(err instanceof Error ? err.message : "grant change failed");
      }
    },
    [selectedId, setAllTerminals],
  );
  const selectSecret = useCallback((id: string) => {
    setEditingAws(false);
    setSelectedId(id);
    setConnecting(false);
    setError(null);
    setNotice(null);
  }, []);
  const onDraftIdChange = useCallback(
    (event: ChangeEvent<HTMLInputElement>) => setDraftId(event.target.value),
    [],
  );
  const onDescriptionChange = useCallback(
    (event: ChangeEvent<HTMLInputElement>) =>
      setDraft((prev) => ({ ...prev, description: event.target.value })),
    [],
  );
  const onScopeChange = useCallback(
    (event: ChangeEvent<HTMLInputElement>) =>
      setDraft((prev) => ({ ...prev, scope: event.target.value })),
    [],
  );
  const onRepoChange = useCallback(
    (event: ChangeEvent<HTMLInputElement>) =>
      setDraft((prev) => ({
        ...prev,
        repo: event.target.value.trim() ? event.target.value : null,
      })),
    [],
  );
  const addEnvPair = useCallback(() => {
    setDraft((prev) => {
      const key = nextEnvKey(prev.env);
      return { ...prev, env: { ...prev.env, [key]: "" } };
    });
  }, []);
  const renameEnv = useCallback((key: string, nextKey: string) => {
    setDraft((prev) => ({
      ...prev,
      env: renameEnvKey(prev.env, key, nextKey),
    }));
  }, []);
  const updateEnv = useCallback((key: string, value: string) => {
    setDraft((prev) => ({ ...prev, env: { ...prev.env, [key]: value } }));
  }, []);
  const removeEnv = useCallback((key: string) => {
    setDraft((prev) => ({ ...prev, env: removeEnvKey(prev.env, key) }));
  }, []);

  const programsEditor =
    selectedId && selected?.aws?.status !== "disconnected" ? (
      <AllTerminalsPrograms
        key={`${selectedId}:${(allTerminalPrograms ?? []).join("\n")}`}
        programs={allTerminalPrograms}
        disabled={loadingDetail}
        onApply={applyAllTerminals}
      />
    ) : null;

  return (
    <div className="secrets-tab">
      <header className="secrets-tab__bar">
        <h2>Secrets</h2>
        {!loading ? (
          <span className="secrets-tab__bar-count tabular">
            {secrets.length} {secrets.length === 1 ? "bundle" : "bundles"}
          </span>
        ) : null}
        <div className="secrets-tab__bar-spacer" />
        <button type="button" className="secrets-tab__button" disabled={loading} onClick={newAws}>
          Connect AWS
        </button>
        <button type="button" className="secrets-tab__button" disabled={loading} onClick={startNew}>
          <Icon name="plus" size={14} />
          <span>New bundle</span>
        </button>
      </header>

      <div className="secrets-tab__body">
        <aside className="secrets-tab__nav">
          {loading ? (
            <div className="secrets-tab__empty">loading...</div>
          ) : secrets.length === 0 ? (
            <div className="secrets-tab__empty">No secrets yet.</div>
          ) : (
            <ul className="secrets-tab__list">
              {secrets.map((secret) => (
                <SecretListItem
                  key={secret.id}
                  secret={secret}
                  active={secret.id === selectedId}
                  onSelect={selectSecret}
                />
              ))}
            </ul>
          )}
        </aside>

        <section className="secrets-tab__editor">
          <div className="secrets-tab__editor-scroll">
            {showAws ? (
              <AwsConnectionEditor
                key={selectedId ?? ""}
                secret={selected}
                onCancel={cancelAws}
                onChanged={awsChanged}
              >
                <button type="button" className="secrets-tab__button" onClick={editAws}>
                  Edit metadata and additional variables
                </button>
                {programsEditor}
              </AwsConnectionEditor>
            ) : (
              <div className="secrets-tab__form">
                {convertible && !loadingDetail && (
                  <button
                    type="button"
                    className="secrets-tab__button aws-editor__convert"
                    onClick={convertAws}
                  >
                    Manage with AWS SSO
                  </button>
                )}
                <h3 className="secrets-tab__editor-title">{draftId || "New bundle"}</h3>
                <div className="secrets-tab__field-row secrets-tab__field-row--id">
                  <label className="secrets-tab__field">
                    <span>ID</span>
                    <input
                      className="secrets-tab__input--mono"
                      value={draftId}
                      onChange={onDraftIdChange}
                      placeholder="claude-api"
                      disabled={selectedId != null}
                    />
                  </label>
                  <label className="secrets-tab__field">
                    <span>Description</span>
                    <input
                      value={draft.description}
                      onChange={onDescriptionChange}
                      placeholder="Anthropic API key"
                    />
                  </label>
                </div>
                <div className="secrets-tab__field-row">
                  <label className="secrets-tab__field">
                    <span>Scope</span>
                    <input value={draft.scope} onChange={onScopeChange} placeholder="global" />
                  </label>
                  <label className="secrets-tab__field">
                    <span>Repo</span>
                    <input
                      value={draft.repo ?? ""}
                      onChange={onRepoChange}
                      placeholder="optional repo"
                    />
                  </label>
                </div>
                {!managed && programsEditor}
                <div className="secrets-tab__env-head">
                  <div>
                    <h3>{managed ? "Additional variables" : "Environment"}</h3>
                    {selectedId ? (
                      <span className="secrets-tab__field-hint">
                        Blank existing values are kept; enter a value to overwrite.
                      </span>
                    ) : null}
                  </div>
                  <button
                    type="button"
                    className="secrets-tab__button secrets-tab__button--ghost"
                    onClick={addEnvPair}
                  >
                    <Icon name="plus" size={14} />
                    <span>Add pair</span>
                  </button>
                </div>
                <div className="secrets-tab__env-list">
                  {Object.entries(draft.env).map(([key, value], index) => (
                    <EnvRow
                      key={index}
                      name={key}
                      value={value}
                      existing={selectedId != null}
                      onRename={renameEnv}
                      onChange={updateEnv}
                      onRemove={removeEnv}
                    />
                  ))}
                </div>
              </div>
            )}
          </div>

          {(!showAws || notice || error) && (
            <footer className="secrets-tab__footer">
              {!showAws && (
                <button
                  type="button"
                  className="secrets-tab__button secrets-tab__button--primary"
                  onClick={saveSecret}
                  disabled={saving || loadingDetail || (!!selectedId && selectedId !== draftId)}
                >
                  Save
                </button>
              )}
              <div className="secrets-tab__footer-status">
                {notice ? <span className="secrets-tab__notice">{notice}</span> : null}
                {error ? <span className="secrets-tab__error">{error}</span> : null}
              </div>
              {editingAws && (
                <button type="button" className="secrets-tab__button" onClick={doneEditing}>
                  Cancel
                </button>
              )}
              {selectedId && !managed && !showAws ? (
                <button
                  type="button"
                  className="secrets-tab__button secrets-tab__button--danger"
                  onClick={removeSecret}
                >
                  Delete
                </button>
              ) : null}
            </footer>
          )}
        </section>
      </div>
    </div>
  );
}

function SecretListItem({
  secret,
  active,
  onSelect,
}: {
  secret: SecretMetadata;
  active: boolean;
  onSelect: (id: string) => void;
}) {
  const select = useCallback(() => onSelect(secret.id), [onSelect, secret.id]);
  return (
    <li>
      <button
        type="button"
        className={`secrets-tab__list-item${active ? " is-active" : ""}`}
        onClick={select}
      >
        <span className="secrets-tab__list-title">{secret.id}</span>
        <span className="secrets-tab__list-meta">
          {secret.aws ? `AWS · ${secret.aws.role_name}` : secret.description || secret.scope}
          {secret.all_terminal_programs ? " · every terminal" : ""}
        </span>
        <span className="secrets-tab__list-keys">
          {secret.aws ? (
            <span data-status={secret.aws.status}>
              {secret.aws.status === "reauthenticate"
                ? "Sign-in required"
                : secret.aws.status === "disconnected"
                  ? "Disconnected"
                  : secret.aws.account_id}
            </span>
          ) : (
            secret.env_keys.join(", ")
          )}
        </span>
      </button>
    </li>
  );
}

function EnvRow({
  name,
  value,
  existing,
  onRename,
  onChange,
  onRemove,
}: {
  name: string;
  value: string;
  existing: boolean;
  onRename: (name: string, nextName: string) => void;
  onChange: (name: string, value: string) => void;
  onRemove: (name: string) => void;
}) {
  const rename = useCallback(
    (event: ChangeEvent<HTMLInputElement>) => onRename(name, event.target.value),
    [name, onRename],
  );
  const change = useCallback(
    (event: ChangeEvent<HTMLTextAreaElement>) => onChange(name, event.target.value),
    [name, onChange],
  );
  const remove = useCallback(() => onRemove(name), [name, onRemove]);
  return (
    <div className="secrets-tab__env-row">
      <input
        className="secrets-tab__env-key secrets-tab__input--mono"
        value={name}
        onChange={rename}
        placeholder="ANTHROPIC_API_KEY"
      />
      <textarea
        className="secrets-tab__env-value secrets-tab__input--mono"
        value={value}
        onChange={change}
        placeholder={existing ? "keep existing" : "value"}
        aria-label={`Value for ${name}`}
      />
      <button
        type="button"
        className="secrets-tab__icon-button"
        aria-label={`Remove ${name}`}
        onClick={remove}
      >
        <Icon name="x" size={14} />
      </button>
    </div>
  );
}

function nextEnvKey(env: Record<string, string>) {
  let index = 1;
  while (env[`NEW_KEY_${index}`] !== undefined) index += 1;
  return `NEW_KEY_${index}`;
}

function renameEnvKey(env: Record<string, string>, from: string, to: string) {
  if (from === to || to.trim() === "") return env;
  const next: Record<string, string> = {};
  for (const [key, value] of Object.entries(env)) {
    next[key === from ? to : key] = value;
  }
  return next;
}

function removeEnvKey(env: Record<string, string>, keyToRemove: string) {
  const next: Record<string, string> = {};
  for (const [key, value] of Object.entries(env)) {
    if (key !== keyToRemove) next[key] = value;
  }
  return next;
}

function trimEnvMap(env: Record<string, string>) {
  const next: Record<string, string> = {};
  for (const [key, value] of Object.entries(env)) {
    const trimmedKey = key.trim();
    if (!trimmedKey) continue;
    next[trimmedKey] = value;
  }
  return next;
}
