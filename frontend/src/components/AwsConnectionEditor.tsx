import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type ChangeEvent,
  type FormEvent,
  type ReactNode,
} from "react";
import { awsLogin, deleteSecret } from "../api/client";
import type { AwsChallenge, AwsConnection, SecretMetadata } from "../api/types";

interface Props {
  secret?: SecretMetadata;
  onChanged: (id: string | null, notice: string) => Promise<void>;
  onCancel: () => void;
  children?: ReactNode;
}

const button = "secrets-tab__button";
const primary = button + " secrets-tab__button--primary";
const danger = button + " secrets-tab__button--danger";
const field = "secrets-tab__field";
const hint = "secrets-tab__field-hint";

function message(error: unknown) {
  return error instanceof Error ? error.message : "AWS sign-in failed";
}

function ConnectionDetails({ connection }: { connection: AwsConnection }) {
  const status = {
    connected: "Connected",
    renew_on_use: "Renews on next use",
    reauthenticate: "Sign-in required",
    disconnected: "Disconnected",
  }[connection.status];
  const expiry = connection.credentials_expire_at;
  return (
    <>
      <div className="aws-editor__status" data-status={connection.status}>
        {status}
      </div>
      <dl className="aws-editor__details">
        <dt>Account</dt>
        <dd>
          {connection.account_name} {connection.account_id}
        </dd>
        <dt>Role</dt>
        <dd>{connection.role_name}</dd>
        <dt>SSO region</dt>
        <dd>{connection.region}</dd>
        {expiry && connection.status === "connected" ? (
          <>
            <dt>Current keys expire</dt>
            <dd>{new Date(expiry * 1000).toLocaleString()}</dd>
          </>
        ) : null}
      </dl>
      <p className={hint}>
        {connection.status === "disconnected"
          ? "Reconnect and grant access again to use this role."
          : "Sulion renews temporary keys when a granted command starts. Grant access from a terminal’s Secrets menu."}
      </p>
    </>
  );
}

function RolePicker({
  accounts,
  account,
  roles,
  role,
  busy,
  changeAccount,
  changeRole,
}: {
  accounts: { id: string; name: string }[];
  account: string;
  roles: string[] | null;
  role: string;
  busy: boolean;
  changeAccount: (event: ChangeEvent<HTMLSelectElement>) => void;
  changeRole: (event: ChangeEvent<HTMLSelectElement>) => void;
}) {
  return (
    <>
      <label className={field}>
        <span>AWS account</span>
        <select value={account} onChange={changeAccount} disabled={busy}>
          <option value="">{accounts.length ? "Choose an account" : "No assigned accounts"}</option>
          {accounts.map((item) => (
            <option key={item.id} value={item.id}>
              {item.name} {item.id}
            </option>
          ))}
        </select>
      </label>
      {account && (
        <label className={field}>
          <span>Role</span>
          <select value={role} onChange={changeRole} disabled={!roles || busy}>
            <option value="">
              {!roles ? "Loading roles…" : roles.length ? "Choose a role" : "No assigned roles"}
            </option>
            {roles?.map((item) => (
              <option key={item}>{item}</option>
            ))}
          </select>
        </label>
      )}
    </>
  );
}

export function AwsConnectionEditor({ secret, onChanged, onCancel, children }: Props) {
  const connection = secret?.aws;
  const [id, setId] = useState(secret?.id ?? "");
  const [startUrl, setStartUrl] = useState("");
  const [region, setRegion] = useState("us-east-1");
  const [challenge, setChallenge] = useState<AwsChallenge | null>(null);
  const [accounts, setAccounts] = useState<{ id: string; name: string }[] | null>(null);
  const [account, setAccount] = useState("");
  const [roles, setRoles] = useState<string[] | null>(null);
  const [role, setRole] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [confirm, setConfirm] = useState<"Disconnect" | "Delete" | null>(null);
  const active = useRef(true);

  useEffect(() => {
    active.current = true;
    return () => {
      active.current = false;
    };
  }, []);

  const reset = useCallback(() => {
    setChallenge(null);
    setAccounts(null);
    setAccount("");
    setRoles(null);
    setRole("");
    setError("");
    setConfirm(null);
  }, []);

  useEffect(() => {
    if (!challenge) return;
    const expiry = window.setTimeout(() => {
      reset();
      setError("AWS sign-in expired. Start again.");
    }, challenge.expires_in * 1000);
    return () => {
      window.clearTimeout(expiry);
      void awsLogin.cancel(challenge.attempt).catch(() => {});
    };
  }, [challenge, reset]);

  const begin = useCallback(
    async (event: FormEvent) => {
      event.preventDefault();
      setBusy(true);
      setError("");
      const tab = window.open("about:blank", "_blank");
      if (tab) tab.opener = null;
      try {
        const data = await awsLogin.start(
          id.trim(),
          secret?.updated_at,
          connection ? undefined : startUrl.trim(),
          connection ? undefined : region.trim(),
        );
        if (!active.current) {
          tab?.close();
          await awsLogin.cancel(data.attempt);
          return;
        }
        setChallenge(data);
        if (tab && !tab.closed) tab.location.replace(data.url);
      } catch (err) {
        tab?.close();
        setError(message(err));
      } finally {
        setBusy(false);
      }
    },
    [id, secret, connection, startUrl, region],
  );

  useEffect(() => {
    if (!challenge || accounts) return;
    let stopped = false;
    let timer: number;
    async function check(attempt: string) {
      try {
        const result = await awsLogin.poll(attempt);
        if (stopped) return;
        if (result.status === "pending") {
          timer = window.setTimeout(check, result.interval * 1000, attempt);
        } else if (result.status === "select") {
          setAccounts(result.accounts);
          if (result.accounts.length === 1) setAccount(result.accounts[0].id);
        } else {
          reset();
          await onChanged(id, "AWS sign-in renewed");
        }
      } catch (err) {
        if (stopped) return;
        reset();
        setError(message(err));
      }
    }
    timer = window.setTimeout(check, challenge.interval * 1000, challenge.attempt);
    return () => {
      stopped = true;
      window.clearTimeout(timer);
    };
  }, [accounts, challenge, id, onChanged, reset]);

  useEffect(() => {
    if (!account || !challenge) return;
    let stopped = false;
    void awsLogin
      .roles(challenge.attempt, account)
      .then((items) => {
        if (stopped) return;
        setRoles(items);
        if (items.length === 1) setRole(items[0]);
      })
      .catch((err) => {
        if (stopped) return;
        setError(message(err));
        setRoles([]);
      });
    return () => {
      stopped = true;
    };
  }, [account, challenge]);

  const finish = useCallback(async () => {
    if (!challenge) return;
    setBusy(true);
    try {
      await awsLogin.finish(challenge.attempt, account, role);
      if (active.current) {
        reset();
        await onChanged(id.trim(), "AWS role connected");
      }
    } catch (err) {
      setError(message(err));
    } finally {
      setBusy(false);
    }
  }, [account, challenge, id, onChanged, reset, role]);

  const remove = useCallback(async () => {
    setBusy(true);
    try {
      if (confirm === "Delete") {
        await deleteSecret(id);
        await onChanged(null, "Deleted " + id);
      } else {
        await awsLogin.disconnect(id);
        await onChanged(id, "Disconnected and revoked all grants");
      }
      reset();
    } catch (err) {
      setError(message(err));
    } finally {
      setBusy(false);
    }
  }, [confirm, id, onChanged, reset]);

  const changeAccount = useCallback((event: ChangeEvent<HTMLSelectElement>) => {
    setError("");
    setAccount(event.target.value);
    setRole("");
    setRoles(null);
  }, []);
  const changeRole = useCallback(
    (event: ChangeEvent<HTMLSelectElement>) => setRole(event.target.value),
    [],
  );
  const changeId = useCallback(
    (event: ChangeEvent<HTMLInputElement>) => setId(event.target.value),
    [],
  );
  const changeUrl = useCallback(
    (event: ChangeEvent<HTMLInputElement>) => setStartUrl(event.target.value),
    [],
  );
  const changeRegion = useCallback(
    (event: ChangeEvent<HTMLInputElement>) => setRegion(event.target.value),
    [],
  );
  const disconnect = useCallback(() => setConfirm("Disconnect"), []);
  const discard = useCallback(() => setConfirm("Delete"), []);

  return (
    <div className="aws-editor">
      <h3 className="secrets-tab__editor-title">{secret?.id ?? "Connect AWS"}</h3>
      {connection && <ConnectionDetails connection={connection} />}
      {secret && !connection && (
        <p className="aws-editor__warning">
          Connecting replaces the three saved AWS keys. Existing grants will use the selected role.
          Other saved variables stay in this bundle.
        </p>
      )}
      {challenge ? (
        <>
          {accounts ? (
            <RolePicker
              accounts={accounts}
              account={account}
              roles={roles}
              role={role}
              busy={busy}
              changeAccount={changeAccount}
              changeRole={changeRole}
            />
          ) : (
            <div role="status">
              <p>
                Confirm code <strong>{challenge.user_code}</strong> on the AWS page, then return
                here.
              </p>
              <a href={challenge.url} target="_blank" rel="noopener noreferrer">
                Open AWS sign-in
              </a>
            </div>
          )}
          <div className="aws-editor__actions">
            {accounts && (
              <button className={primary} disabled={!role || busy} onClick={finish}>
                Connect role
              </button>
            )}
            <button className={button} disabled={busy} onClick={reset}>
              Cancel sign-in
            </button>
          </div>
        </>
      ) : confirm ? (
        <>
          <p className="aws-editor__warning">
            {confirm === "Delete"
              ? "Delete this bundle and all its grants?"
              : "Remove the AWS session and revoke all grants? Sulion will keep the account and role for reconnection."}{" "}
            Already issued keys remain valid until they expire.
          </p>
          <div className="aws-editor__actions">
            <button className={danger} disabled={busy} onClick={remove}>
              Confirm {confirm.toLowerCase()}
            </button>
            <button className={button} disabled={busy} onClick={reset}>
              Cancel
            </button>
          </div>
        </>
      ) : (
        <form onSubmit={begin}>
          {!connection && (
            <>
              {!secret && (
                <label className={field}>
                  <span>Bundle ID</span>
                  <input
                    required
                    pattern="[a-zA-Z0-9_.\-]+"
                    value={id}
                    onChange={changeId}
                    placeholder="work-aws"
                  />
                </label>
              )}
              <label className={field}>
                <span>SSO start URL</span>
                <input
                  required
                  type="url"
                  value={startUrl}
                  onChange={changeUrl}
                  placeholder="https://…"
                />
              </label>
              <label className={field}>
                <span>SSO region</span>
                <input required value={region} onChange={changeRegion} />
              </label>
              <p className={hint}>
                Find both values in the AWS access portal under Access keys → IAM Identity Center
                credentials.
              </p>
              <p className={hint}>
                AWS authorizes the broker for your assigned accounts. Commands receive keys only for
                the role you select.
              </p>
            </>
          )}
          <div className="aws-editor__actions">
            <button className={primary} disabled={busy} type="submit">
              {busy ? "Opening AWS…" : connection ? "Reauthenticate" : "Sign in with AWS"}
            </button>
            {connection && connection.status !== "disconnected" && (
              <button className={button} disabled={busy} type="button" onClick={disconnect}>
                Disconnect
              </button>
            )}
            {connection ? (
              <button className={danger} disabled={busy} type="button" onClick={discard}>
                Delete
              </button>
            ) : (
              <button className={button} disabled={busy} type="button" onClick={onCancel}>
                Cancel
              </button>
            )}
          </div>
        </form>
      )}
      {error && (
        <p className="secrets-tab__error" role="alert">
          {error}
        </p>
      )}
      {connection && !challenge && !confirm && children}
    </div>
  );
}
