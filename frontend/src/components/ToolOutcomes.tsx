import { useState } from "react";
import { getToolOutcomes, type ToolOutcome } from "../api/client";
import { useTabs } from "../state/TabStore";
import { requestBody } from "../state/turnBodies";

function CallEvidence({ call }: { call: ToolOutcome["examples"][number] }) {
  const [evidence, setEvidence] = useState("");
  const [loading, setLoading] = useState(false);
  async function open() {
    setLoading(true);
    try {
      const body = await requestBody(
        call.session,
        call.turn,
        call.pair,
        new AbortController().signal,
      );
      setEvidence(
        JSON.stringify({ input: body.input, result: body.result }, null, 2),
      );
    } catch (error) {
      setEvidence(String(error));
    } finally {
      setLoading(false);
    }
  }
  return (
    <>
      <button type="button" onClick={open} disabled={loading}>
        {loading ? "Loading…" : "Read call and result"}
      </button>
      {evidence && <pre>{evidence}</pre>}
    </>
  );
}

export function ToolOutcomes() {
  const [rows, setRows] = useState<ToolOutcome[]>();
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState("");
  const openTab = useTabs((state) => state.openTab);
  async function load() {
    setLoading(true);
    try {
      setRows(await getToolOutcomes());
      setError("");
    } catch (e) {
      setError(String(e));
    } finally {
      setLoading(false);
    }
  }
  return (
    <section className="metrics-section" aria-label="Tool outcomes">
      <header>Tool outcomes · last 7 days</header>
      <button type="button" onClick={load} disabled={loading}>
        {loading ? "Loading…" : "Load retained calls"}
      </button>
      {error && <p role="alert">{error}</p>}
      {rows?.length === 0 && <p>No retained calls in this period.</p>}
      {rows?.map((row) => (
        <details key={JSON.stringify([row.tool, row.outcome])}>
          <summary>
            {row.tool} · {row.outcome} · {row.calls} of {row.tool_total}
          </summary>
          <ul>
            {row.examples.map((call) => (
              <li key={call.session + "/" + call.turn + "/" + call.number}>
                {call.command && <pre>{call.command}</pre>}
                {call.exit_code != null && <span>Exit {call.exit_code} </span>}
                <CallEvidence call={call} />
                {call.pty && (
                  <button
                    type="button"
                    onClick={() =>
                      openTab(
                        {
                          kind: "timeline",
                          sessionId: call.pty!,
                          focusTurnId: call.turn,
                          focusPairId: call.pair,
                          focusKey: crypto.randomUUID(),
                        },
                        "bottom",
                      )
                    }
                  >
                    Open turn
                  </button>
                )}
                <code>
                  sulion-retrieve operation {call.session} {call.turn}{" "}
                  {call.number}
                </code>
              </li>
            ))}
          </ul>
        </details>
      ))}
    </section>
  );
}
