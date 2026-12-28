import { useCallback, useEffect, useState, type SyntheticEvent } from "react";
import {
  controlDevServer,
  listDevServers,
  type DevServer,
  type DevServerAction,
} from "../api/client";
import { useSessionNavigation } from "../hooks/useSessionNavigation";
import { useSessions } from "../state/SessionStore";

type Action = DevServerAction | "terminal";

function ServerButton({
  action,
  server,
  disabled,
  run,
  children,
}: {
  action: Action;
  server: DevServer;
  disabled?: boolean;
  run: (action: Action, server: DevServer) => void;
  children: string;
}) {
  const click = useCallback(() => run(action, server), [run, action, server]);
  return (
    <button type="button" disabled={disabled} onClick={click}>
      {children}
    </button>
  );
}

export function DevelopmentServers({
  active,
  onNavigate,
}: {
  active: boolean;
  onNavigate?: () => void;
}) {
  const [expanded, setExpanded] = useState(false);
  const [data, setData] =
    useState<Awaited<ReturnType<typeof listDevServers>>>();
  const [loadError, setLoadError] = useState("");
  const [actionError, setActionError] = useState("");
  const [revision, setRevision] = useState(0);
  const [busy, setBusy] = useState<string>();
  const [log, setLog] = useState<{ id: string; text: string }>();
  const openSession = useSessionNavigation();
  const sessions = useSessions((state) => state.sessions);

  useEffect(() => {
    if (!active || !expanded) return;
    let cancelled = false;
    let timer: ReturnType<typeof setTimeout>;
    async function load() {
      try {
        const response = await listDevServers();
        if (!cancelled) {
          setData(response);
          setLoadError("");
        }
      } catch (error) {
        if (!cancelled) setLoadError(String(error));
      } finally {
        if (!cancelled) timer = setTimeout(load, 5000);
      }
    }
    void load();
    return () => {
      cancelled = true;
      clearTimeout(timer);
    };
  }, [active, expanded, revision]);

  const toggle = useCallback((event: SyntheticEvent<HTMLDetailsElement>) => {
    setExpanded(event.currentTarget.open);
  }, []);

  const run = useCallback(
    async (action: Action, server: DevServer) => {
      if (action === "terminal") {
        openSession(server.pty);
        onNavigate?.();
        return;
      }
      if (action === "logs" && log?.id === server.id) {
        setLog(undefined);
        return;
      }
      setBusy(server.id);
      setActionError("");
      setLog(undefined);
      try {
        const result = await controlDevServer(action, server);
        if (action === "logs")
          setLog({ id: server.id, text: result.logs || "No output yet." });
      } catch (error) {
        setActionError(String(error));
      } finally {
        setBusy(undefined);
        setRevision((n) => n + 1);
      }
    },
    [openSession, onNavigate, log?.id],
  );

  return (
    <details className="dev-servers" onToggle={toggle}>
      <summary>Development servers</summary>
      <div className="dev-servers__directory">
        <a href="https://dev.local.ahara.io/" target="_blank" rel="noreferrer">
          Open LAN directory ↗
        </a>
        {!data && !loadError && <span>Loading…</span>}
        {data && !data.proxy && <span>HTTPS proxy unavailable</span>}
        {data?.servers.length === 0 && <span>No registered servers</span>}
      </div>
      {(loadError || actionError) && (
        <p role="alert">{loadError || actionError}</p>
      )}
      {data?.servers.map((server) => {
        const session = sessions.find(
          (s) => s.id === server.pty && s.state === "live",
        );
        const button = { server, run };
        const ready = server.status === "ready";
        const label = server.name + server.path;
        return (
          <section
            key={server.id}
            aria-label={label}
            className="dev-servers__row"
          >
            {ready && data.proxy ? (
              <a href={server.url} target="_blank" rel="noreferrer">
                {label} ↗
              </a>
            ) : (
              <strong>{label}</strong>
            )}
            <span>
              {server.repo} · {server.port} · {server.status}
            </span>
            {session && (
              <ServerButton {...button} action="terminal">
                Terminal
              </ServerButton>
            )}
            {server.managed ? (
              <>
                <ServerButton {...button} action="logs" disabled={!!busy}>
                  {log?.id === server.id ? "Hide logs" : "Logs"}
                </ServerButton>
                <ServerButton
                  {...button}
                  action="restart"
                  disabled={!!busy || !ready}
                >
                  Restart
                </ServerButton>
                <ServerButton {...button} action="stop" disabled={!!busy}>
                  Stop
                </ServerButton>
              </>
            ) : (
              <ServerButton {...button} action="unregister" disabled={!!busy}>
                Unregister
              </ServerButton>
            )}
            {busy === server.id && <span>Working…</span>}
            {log?.id === server.id && <pre>{log.text}</pre>}
          </section>
        );
      })}
    </details>
  );
}
