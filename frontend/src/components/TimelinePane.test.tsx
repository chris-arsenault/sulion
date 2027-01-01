import { afterEach, describe, expect, it, vi } from "vitest";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";

vi.mock("react-virtuoso", () => ({
  Virtuoso: ({
    data,
    itemContent,
  }: {
    data: unknown[];
    itemContent: (i: number, item: unknown) => React.ReactNode;
  }) => (
    <div data-testid="virtuoso">
      {data.map((item, idx) => (
        <div key={idx}>{itemContent(idx, item)}</div>
      ))}
    </div>
  ),
}));

import { TimelinePane as TimelinePaneRaw } from "./TimelinePane";
import { ContextMenuHost } from "./common/ContextMenu";
import type { RepoView, SessionView } from "../api/types";
import { appCommands, subscribeToAppCommands } from "../state/AppCommands";
import { useDisplay } from "../state/DisplayStore";
import { useSessionStore } from "../state/SessionStore";
import { resetTimelineControlsStore, useTimelineControlsStore } from "../state/TimelineControlsStore";
import { useTurnDetailStore } from "../state/TurnDetailStore";
import { appStatePayload, jsonResponse } from "../test/appState";

const TimelinePane = (props: { sessionId?: string; repo?: string }) => (
  <>
    <TimelinePaneRaw {...props} />
    <ContextMenuHost />
  </>
);

const transcriptSessionUuid = "00000000-0000-0000-0000-000000000001";
const sessionStartedAt = "2026-05-02T00:00:00Z";
const CLAUDE = "claude-code";

function sessionView(
  timelineRevision = 0,
  overrides: Partial<SessionView> = {},
): SessionView {
  return {
    id: "abc",
    repo: "alpha",
    working_dir: "/tmp/alpha",
    state: "live",
    created_at: sessionStartedAt,
    ended_at: null,
    exit_code: null,
    current_session_uuid: transcriptSessionUuid,
    current_session_agent: CLAUDE,
    last_event_at: null,
    timeline_revision: timelineRevision,
    label: null,
    pinned: false,
    color: null,
    future_prompts_pending_count: 0,
    agent_runtime: {
      agent: null,
      state: "none",
      started_at: null,
      ended_at: null,
      exit_code: null,
    },
    agent_metadata: null,
    ...overrides,
  };
}

function repoView(timelineRevision = 0): RepoView {
  return {
    name: "alpha",
    path: "/tmp/alpha",
    exists: true,
    timeline_revision: timelineRevision,
    git: null,
  };
}

function stubFetch(
  handler: (url: string, init?: RequestInit) => Response,
  sessions: SessionView[] = [sessionView()],
) {
  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo, init?: RequestInit) => {
      const url = typeof input === "string" ? input : input.url;
      if (url === "/api/app-state") {
        return jsonResponse(
          appStatePayload({
            sessions,
            repos: [repoView()],
          }),
        );
      }
      const response = handler(url, init);
      if (!url.includes("/stream") || !response.ok) return response;
      const payload = await response.json();
      const id = Number(url.match(/\/turns\/(\d+)/)?.[1]);
      const turn = payload.turn ?? payload.turns?.find((candidate: { id: number }) => candidate.id === id);
      if (!turn) throw new Error(`Missing stream fixture for ${url}`);
      const cursor = { generation: "fixture", since: -1, through: 1, item_after: 1, operation_after: -1, items_done: true };
      return new Response([
        { kind: "header", turn: { ...turn, items: [], tool_pairs: [] }, archived_at: payload.archived_at ?? null, cursor, reset: true },
        { kind: "batch", items: turn.items, operations: turn.tool_pairs, cursor },
        { kind: "complete", cursor: { ...cursor, since: 1, through: null } },
      ].map((record) => JSON.stringify(record) + "\n").join(""), { headers: { "Content-Type": "application/x-ndjson" } });
    }),
  );
}

function stubMobileViewport() {
  vi.stubGlobal(
    "matchMedia",
    vi.fn().mockImplementation((query: string) => ({
      matches: query.includes("max-width"),
      media: query,
      onchange: null,
      addListener: vi.fn(),
      removeListener: vi.fn(),
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
      dispatchEvent: vi.fn(),
    })),
  );
}

function timelineBody(overrides: Partial<Record<string, unknown>> = {}) {
  return JSON.stringify(timelinePayload(overrides));
}

function timelinePayload(overrides: Partial<Record<string, unknown>> = {}) {
  return {
    session_uuid: transcriptSessionUuid,
    session_agent: "claude-code",
    total_event_count: 2,
    turns: [
      {
        id: 1,
        preview: "hello",
        user_prompt_text: "hello",
        start_timestamp: "2025-01-01T00:00:00Z",
        end_timestamp: "2025-01-01T00:00:02Z",
        duration_ms: 2000,
        event_count: 2,
        operation_count: 0,
        operation_badges: [],
        tool_pairs: [],
        thinking_count: 0,
        has_errors: false,
        markdown: "**Prompt**\n\n> hello",
        items: [
          { offset: 1, kind: "assistant", items: [{ kind: "text", text: "hi there" }], thinking: [] },
        ],
        turn_key: `${transcriptSessionUuid}:1`,
        pty_session_id: "abc",
        session_uuid: transcriptSessionUuid,
        session_agent: "claude-code",
        session_label: "investigation",
        session_state: "dead",
      },
    ],
    ...overrides,
  };
}

function timelineDetailBody(turn: Record<string, unknown>) {
  return JSON.stringify({
    session_uuid:
      turn.session_uuid ?? transcriptSessionUuid,
    session_agent: turn.session_agent ?? CLAUDE,
    turn,
    through: 1,
  });
}

describe("TimelinePane", () => {
  it("filters already loaded content without another detail request or loading placeholder", async () => {
    const urls: string[] = [];
    stubFetch((url) => {
      urls.push(url);
      return new Response(timelineBody(), { headers: { "Content-Type": "application/json" } });
    });
    render(<TimelinePane sessionId="abc" />);
    const user = userEvent.setup();
    await user.click(await screen.findByRole("button", { name: /hello/ }));
    await screen.findByText("hi there");
    await waitFor(() => expect(useTurnDetailStore.getState().entries.get(`${transcriptSessionUuid}:1`)?.loading).toBe(false));
    const count = urls.filter((url) => url.includes("/stream")).length;
    act(() => useTimelineControlsStore.getState().toggleSpeaker("assistant"));
    expect(screen.queryByText("hi there")).toBeNull();
    expect(screen.queryByText(/Loading turn detail/)).toBeNull();
    act(() => useTimelineControlsStore.getState().toggleSpeaker("assistant"));
    expect(screen.getByText("hi there")).toBeDefined();
    expect(urls.filter((url) => url.includes("/stream"))).toHaveLength(count);
  });
  afterEach(() => {
    vi.unstubAllGlobals();
    window.localStorage.clear();
    resetTimelineControlsStore();
    useDisplay.setState({ mode: "split" });
  });

  it("renders projected turns and opens the inspector on click", async () => {
    const payload = timelinePayload();
    const turn = payload.turns[0] as Record<string, unknown>;
    stubFetch((url) =>
      new Response(
        url.includes("/turns/") ? timelineDetailBody(turn) : JSON.stringify(payload),
        {
          status: 200,
          headers: { "Content-Type": "application/json" },
        },
      ),
    );

    render(<TimelinePane sessionId="abc" />);
    await waitFor(() => expect(screen.getByText(/hello/)).toBeDefined());
    expect(screen.getByText(/1 turn/)).toBeDefined();

    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: /hello/ }));
    await waitFor(() => expect(screen.getByText("hi there")).toBeDefined());
  });

  it("opens a relative markdown link in turn detail as a file tab for the session repo", async () => {
    const payload = timelinePayload();
    const turn = payload.turns[0] as Record<string, unknown>;
    turn.items = [
      {
        offset: 1,
        kind: "assistant",
        items: [{ kind: "text", text: "Start with the [brief](docs/BRIEF.md)." }],
        thinking: [],
      },
    ];
    stubFetch((url) =>
      new Response(
        url.includes("/turns/") ? timelineDetailBody(turn) : JSON.stringify(payload),
        {
          status: 200,
          headers: { "Content-Type": "application/json" },
        },
      ),
    );
    const seen: unknown[] = [];
    const unsubscribe = subscribeToAppCommands((command) => seen.push(command));

    render(<TimelinePane sessionId="abc" />);
    const user = userEvent.setup();
    await user.click(await screen.findByRole("button", { name: /hello/ }));
    const link = await screen.findByRole("link", { name: "brief" });
    await user.click(link);

    expect(seen).toEqual([
      { type: "open-file", repo: "alpha", workspaceId: undefined, path: "docs/BRIEF.md", line: undefined },
    ]);
    expect(window.location.pathname).toBe("/");
    unsubscribe();
  });

  it("keeps mobile inline detail above the prompt controls", async () => {
    stubMobileViewport();
    const payload = timelinePayload();
    const turn = payload.turns[0] as Record<string, unknown>;
    stubFetch(
      (url) =>
        new Response(
          url.includes("/turns/")
            ? timelineDetailBody(turn)
            : JSON.stringify(payload),
          {
            status: 200,
            headers: { "Content-Type": "application/json" },
          },
        ),
      [
        sessionView(0, {
          agent_runtime: {
            agent: "claude",
            state: "running",
            started_at: sessionStartedAt,
            ended_at: null,
            exit_code: null,
          },
        }),
      ],
    );

    render(<TimelinePane sessionId="abc" />);
    const user = userEvent.setup();
    const turnButton = await screen.findByRole("button", { name: /hello/ });
    expect(screen.getByLabelText("Prompt text")).toBeDefined();

    await user.click(turnButton);
    await waitFor(() => expect(screen.getByText("hi there")).toBeDefined());
    expect(screen.getByTestId("inspector-pane")).toBeDefined();
    expect(screen.queryByTestId("inspector-overlay")).toBeNull();
    expect(screen.getByLabelText("Prompt text")).toBeDefined();

    await user.click(screen.getByRole("button", { name: "Back to timeline" }));
    expect(await screen.findByRole("button", { name: /hello/ })).toBeDefined();
    expect(screen.queryByTestId("inspector-pane")).toBeNull();
  });

  it("reloads only the chosen timeline and reads its selection from scratch without losing a draft", async () => {
    const requests: string[] = [];
    let updated = false;
    const first = timelinePayload().turns[0]!;
    const second = { ...first, id: 2, preview: "another prompt", turn_key: "second" };
    stubFetch((url) => {
      requests.push(url);
      if (url.includes("/stream")) {
        const text = updated ? "recovered reply" : "old reply";
        return jsonResponse({ turn: { ...first, items: [
          { offset: 1, kind: "assistant", items: [{ kind: "text", text }] },
        ] } });
      }
      return jsonResponse(timelinePayload({ turns: updated ? [first, second] : [first] }));
    }, [sessionView(0, {
      agent_runtime: { agent: "codex", state: "running", started_at: sessionStartedAt, ended_at: null, exit_code: null },
    })]);
    const { unmount } = render(<><TimelinePaneRaw sessionId="abc" /><TimelinePaneRaw repo="alpha" /></>);
    const [session, repo] = screen.getAllByTestId("timeline-pane").map((pane) => within(pane));
    const user = userEvent.setup();
    await user.click(await session.findByRole("button", { name: /hello/ }));
    await session.findByText("old reply");
    await user.type(await session.findByRole("textbox"), "keep this draft");
    await repo.findByRole("button", { name: /hello/ });
    requests.length = 0;
    updated = true;
    const reload = session.getByRole("button", { name: "Reload timeline" });
    await user.click(reload);
    await session.findByText("recovered reply");
    await session.findByRole("button", { name: /another prompt/ });
    expect(session.queryByText("old reply")).toBeNull();
    expect((session.getByRole("textbox") as HTMLTextAreaElement).value).toBe("keep this draft");
    expect(requests).toHaveLength(2);
    expect(requests).toContain(`/api/timeline/${transcriptSessionUuid}/turns/1/stream`);
    expect(requests.some((url) => url.startsWith("/api/sessions/abc/timeline"))).toBe(true);
    expect(repo.queryByText("another prompt")).toBeNull();
    requests.length = 0;
    await user.click(repo.getByRole("button", { name: "Reload timeline" }));
    await repo.findByRole("button", { name: /another prompt/ });
    expect(requests).toEqual([expect.stringMatching(/^\/api\/repos\/alpha\/timeline/)]);
    expect(session.getByText("recovered reply")).toBeDefined();
    unmount();
  });

  it("opens the subagent modal, drills into a nested subagent, and returns", async () => {
    // Pairs reference their child transcripts; the modal reads the turns.
    const nested = {
      title: "inner agent",
      event_count: 1,
      turn_count: 1,
      session_uuid: "child-inner",
    };
    const nestedTurns = [
      {
        ...timelinePayload().turns[0],
        id: 3,
        preview: "inner prompt",
        user_prompt_text: "inner prompt",
        tool_pairs: [],
        items: [],
        turn_key: "child-inner:3",
      },
    ];
    const outer = {
      title: "outer agent",
      event_count: 2,
      turn_count: 1,
      session_uuid: "child-outer",
    };
    const outerTurns = [
      {
        ...timelinePayload().turns[0],
        id: 2,
        preview: "outer prompt",
        user_prompt_text: "outer prompt",
        tool_pairs: [
          {
            id: "task-2",
            name: "Task",
            operation_type: "task",
            is_error: false,
            is_pending: false,
            file_touches: [],
            subagent: nested,
          },
        ],
        items: [
          { offset: 1, kind: "assistant", items: [{ kind: "tool", pair_id: "task-2" }], thinking: [] },
        ],
        turn_key: "child-outer:2",
      },
    ];
    const turn = {
      ...timelinePayload().turns[0],
      operation_count: 1,
      tool_pairs: [
        {
          id: "task-1",
          name: "Task",
          operation_type: "task",
          is_error: false,
          is_pending: false,
          file_touches: [],
          subagent: outer,
        },
      ],
      items: [
        { offset: 1, kind: "assistant", items: [{ kind: "tool", pair_id: "task-1" }], thinking: [] },
      ],
    };
    const payload = timelinePayload({ turns: [turn] });
    const sessionTurns = (turns: unknown[]) =>
      JSON.stringify({ session_uuid: "child", session_agent: CLAUDE, through: 1, turns });
    stubFetch((url) => {
      const body = url.includes("/api/timeline/child-outer/")
        ? sessionTurns(outerTurns)
        : url.includes("/api/timeline/child-inner/")
          ? sessionTurns(nestedTurns)
          : url.includes("/turns/")
            ? timelineDetailBody(turn)
            : JSON.stringify(payload);
      return new Response(body, {
        status: 200,
        headers: { "Content-Type": "application/json" },
      });
    });

    render(<TimelinePane sessionId="abc" />);
    const user = userEvent.setup();
    await waitFor(() => expect(screen.getByText(/hello/)).toBeDefined());
    await user.click(screen.getByRole("button", { name: /hello/ }));

    // Open the top-level agent log from the inspector's Task pair.
    await waitFor(() => expect(screen.getByText(/view agent log/i)).toBeDefined());
    await user.click(screen.getByText(/view agent log/i));
    const modal = await screen.findByTestId("subagent-modal");
    expect(within(modal).getByText("outer agent")).toBeDefined();
    expect(screen.queryByRole("button", { name: /parent agent/i })).toBeNull();

    // Drill into the nested Task's agent log; back returns to the parent.
    await waitFor(() => expect(within(modal).getByText(/view agent log/i)).toBeDefined());
    await user.click(within(modal).getByText(/view agent log/i));
    await waitFor(() => expect(within(screen.getByTestId("subagent-modal")).getByText("inner agent")).toBeDefined());
    await waitFor(() => expect(screen.getByText(/inner prompt/)).toBeDefined());
    await user.click(screen.getByRole("button", { name: /parent agent/i }));
    await waitFor(() => expect(within(screen.getByTestId("subagent-modal")).getByText("outer agent")).toBeDefined());
  });

  it("shows the needs-input banner and routes to the terminal", async () => {
    stubFetch(
      () =>
        new Response(timelineBody(), {
          status: 200,
          headers: { "Content-Type": "application/json" },
        }),
      [
        sessionView(0, {
          activity: {
            state: "needs_input",
            summary: "Question in the terminal: Which auth method?",
            reason: null,
            source: "ingester",
            confidence: "derived",
            updated_at: null,
          },
        }),
      ],
    );

    render(<TimelinePane sessionId="abc" />);
    const banner = await screen.findByTestId("needs-input-banner");
    expect(banner.textContent).toContain("needs your input in the terminal");
    expect(banner.textContent).toContain("Which auth method?");

    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: /go to terminal/i }));
    const { useTabStore } = await import("../state/TabStore");
    expect(
      Object.values(useTabStore.getState().tabs).some(
        (tab) => tab.kind === "terminal" && tab.sessionId === "abc",
      ),
    ).toBe(true);
  });

  it("opens the model-switch dialog from app-state and acknowledges it", async () => {
    const calls: Array<{ url: string; body: unknown }> = [];
    stubFetch(
      (url, init) => {
        if (url === "/api/sessions/abc/model-switches/sw-1/acknowledge") {
          calls.push({ url, body: JSON.parse(String(init?.body)) });
          return new Response(null, { status: 204 });
        }
        return new Response(timelineBody(), {
          status: 200,
          headers: { "Content-Type": "application/json" },
        });
      },
      [
        sessionView(0, {
          pending_model_switch: {
            id: "sw-1",
            agent: "codex",
            source: "codex_thread_settings",
            from_model: "gpt-6-astra",
            to_model: "gpt-5.6-luna",
            from_effort: "high",
            to_effort: "medium",
            turn_id: null,
            turn_in_flight: false,
            context: {},
            observed_at: "2026-09-17T07:50:36Z",
            interrupted_at: null,
            interrupt_error: null,
          },
        }),
      ],
    );

    render(<TimelinePane sessionId="abc" />);
    const dialog = await screen.findByTestId("model-switch-modal");
    expect(dialog.textContent).toContain("gpt-5.6-luna");
    expect(screen.queryByTestId("model-switch-banner")).toBeNull();

    const user = userEvent.setup();
    // Closing without deciding leaves a banner that reopens the dialog.
    await user.keyboard("{Control>}{Shift>}X{/Shift}{/Control}");
    expect(screen.queryByTestId("model-switch-modal")).toBeNull();
    await user.click(screen.getByRole("button", { name: "Review" }));
    expect(screen.getByTestId("model-switch-modal")).toBeDefined();

    await user.click(screen.getByRole("button", { name: "Continue with gpt-5.6-luna" }));
    await waitFor(() => expect(calls).toHaveLength(1));
    expect(calls[0].body).toEqual({ adopt: true });
  });

  it("hides the banner while the agent is simply working", async () => {
    stubFetch(
      () =>
        new Response(timelineBody(), {
          status: 200,
          headers: { "Content-Type": "application/json" },
        }),
      [
        sessionView(0, {
          activity: {
            state: "working",
            summary: null,
            reason: null,
            source: "ingester",
            confidence: "derived",
            updated_at: null,
          },
        }),
      ],
    );

    render(<TimelinePane sessionId="abc" />);
    await waitFor(() => expect(screen.getByText(/hello/)).toBeDefined());
    expect(screen.queryByTestId("needs-input-banner")).toBeNull();
  });

  it("shows empty-state copy when the API returns no correlated session", async () => {
    stubFetch(() => new Response(JSON.stringify({
      session_uuid: null,
      session_agent: null,
      total_event_count: 0,
      turns: [],
    }), {
      status: 200,
      headers: { "Content-Type": "application/json" },
    }));

    render(<TimelinePane sessionId="abc" />);
    await waitFor(() => {
      expect(screen.getByText(/no transcript session correlated yet/i)).toBeDefined();
    });
  });

  it("fetches the timeline endpoint rather than history", async () => {
    const urls: string[] = [];
    stubFetch((url) => {
      urls.push(url);
      return new Response(timelineBody(), {
        status: 200,
        headers: { "Content-Type": "application/json" },
      });
    });

    render(<TimelinePane sessionId="abc" />);
    await waitFor(() => expect(screen.getByText(/hello/)).toBeDefined());
    expect(urls[0]).toMatch(/\/api\/sessions\/abc\/timeline/);
    expect(urls.some((url) => url.includes("/history"))).toBe(false);
  });

  it("sends prompt text through the session prompt endpoint", async () => {
    const calls: Array<Record<string, unknown>> = [];
    stubFetch(
      (url, init) => {
        if (url === "/api/sessions/abc/prompt") {
          calls.push(JSON.parse(init?.body as string));
          return new Response("", { status: 202 });
        }
        return new Response(timelineBody(), {
          status: 200,
          headers: { "Content-Type": "application/json" },
        });
      },
      [
        sessionView(0, {
          agent_runtime: {
            agent: "codex",
            state: "running",
            started_at: sessionStartedAt,
            ended_at: null,
            exit_code: null,
          },
          agent_metadata: {
            agent: "codex",
            model: "gpt-5.4",
            model_provider: "openai",
            reasoning_effort: "medium",
            cli_version: "1.0.0",
            cwd: "/tmp/alpha",
            model_context_window: 258400,
            updated_at: sessionStartedAt,
          },
        }),
      ],
    );

    render(<TimelinePane sessionId="abc" />);
    const user = userEvent.setup();
    const input = await screen.findByLabelText("Prompt text");
    await user.type(input, "inspect this");
    await user.click(screen.getByRole("button", { name: "Send" }));

    await waitFor(() => expect(calls).toEqual([{ text: "inspect this" }]));
  });

  it("takes injected prompt text into the box in timeline-only mode", async () => {
    useDisplay.setState({ mode: "timeline" });
    stubFetch(
      () =>
        new Response(timelineBody(), {
          status: 200,
          headers: { "Content-Type": "application/json" },
        }),
      [
        sessionView(0, {
          agent_runtime: {
            agent: "claude",
            state: "running",
            started_at: sessionStartedAt,
            ended_at: null,
            exit_code: null,
          },
        }),
      ],
    );

    render(<TimelinePane sessionId="abc" />);
    await screen.findByRole("button", { name: /hello/ });
    const input = screen.getByLabelText("Prompt text") as HTMLTextAreaElement;

    act(() => appCommands.injectPrompt({ sessionId: "abc", text: "from the library" }));
    expect(input.value).toBe("from the library");
    expect(document.activeElement).toBe(input);

    // Another session's injection is not ours.
    act(() => appCommands.injectPrompt({ sessionId: "other", text: "nope" }));
    expect(input.value).toBe("from the library");
  });

  it("leaves injected prompt text to the terminal in split mode", async () => {
    stubFetch(
      () =>
        new Response(timelineBody(), {
          status: 200,
          headers: { "Content-Type": "application/json" },
        }),
      [
        sessionView(0, {
          agent_runtime: {
            agent: "claude",
            state: "running",
            started_at: sessionStartedAt,
            ended_at: null,
            exit_code: null,
          },
        }),
      ],
    );

    render(<TimelinePane sessionId="abc" />);
    await screen.findByRole("button", { name: /hello/ });
    const input = screen.getByLabelText("Prompt text") as HTMLTextAreaElement;

    act(() => appCommands.injectPrompt({ sessionId: "abc", text: "from the library" }));
    expect(input.value).toBe("");
  });

  it("offers save-as-file for large pastes and inserts the uploaded path", async () => {
    const uploads: string[] = [];
    stubFetch(
      (url, init) => {
        if (url.startsWith("/api/repos/alpha/upload")) {
          uploads.push(url);
          void init;
          return new Response(
            JSON.stringify({ path: ".sulion-paste/paste-test.txt", size: 9000 }),
            { status: 200, headers: { "Content-Type": "application/json" } },
          );
        }
        return new Response(timelineBody(), {
          status: 200,
          headers: { "Content-Type": "application/json" },
        });
      },
      [
        sessionView(0, {
          agent_runtime: {
            agent: "claude",
            state: "running",
            started_at: sessionStartedAt,
            ended_at: null,
            exit_code: null,
          },
        }),
      ],
    );

    render(<TimelinePane sessionId="abc" />);
    const user = userEvent.setup();
    const input = await screen.findByLabelText("Prompt text");
    input.focus();

    const raw = "x".repeat(9000);
    fireEvent.paste(input, {
      clipboardData: {
        items: [],
        files: [],
        getData: () => raw,
      },
    });

    await screen.findByText(/save it to \.sulion-paste/i);
    await user.click(screen.getByRole("button", { name: /save as file/i }));

    await waitFor(() => expect(uploads.length).toBe(1));
    await waitFor(() =>
      expect((input as HTMLTextAreaElement).value).toContain(
        ".sulion-paste/paste-test.txt",
      ),
    );
    // The oversized text never landed inline.
    expect((input as HTMLTextAreaElement).value).not.toContain("xxxx");
  });

  it("paste-inline keeps the raw text in the prompt box", async () => {
    stubFetch(
      () =>
        new Response(timelineBody(), {
          status: 200,
          headers: { "Content-Type": "application/json" },
        }),
      [
        sessionView(0, {
          agent_runtime: {
            agent: "claude",
            state: "running",
            started_at: sessionStartedAt,
            ended_at: null,
            exit_code: null,
          },
        }),
      ],
    );

    render(<TimelinePane sessionId="abc" />);
    const user = userEvent.setup();
    const input = await screen.findByLabelText("Prompt text");
    input.focus();

    fireEvent.paste(input, {
      clipboardData: {
        items: [],
        files: [],
        getData: () => "line\n".repeat(300),
      },
    });

    await screen.findByText(/save it to \.sulion-paste/i);
    await user.click(screen.getByRole("button", { name: /paste inline/i }));
    await waitFor(() =>
      expect((input as HTMLTextAreaElement).value).toContain("line\nline"),
    );
  });

  it("marks a turn in progress and relabels Send as Steer", async () => {
    stubFetch(
      () =>
        new Response(timelineBody(), {
          status: 200,
          headers: { "Content-Type": "application/json" },
        }),
      [
        sessionView(0, {
          agent_runtime: {
            agent: "claude",
            state: "running",
            started_at: sessionStartedAt,
            ended_at: null,
            exit_code: null,
          },
          activity: {
            state: "working",
            summary: null,
            reason: null,
            source: "ingester",
            confidence: "derived",
            updated_at: null,
          },
        }),
      ],
    );

    render(<TimelinePane sessionId="abc" />);
    const indicator = await screen.findByTestId("prompt-activity");
    expect(indicator.textContent).toContain("turn in progress");
    expect(screen.getByRole("button", { name: "Steer" })).toBeDefined();
  });

  it("marks an idle agent as ready for a new prompt", async () => {
    stubFetch(
      () =>
        new Response(timelineBody(), {
          status: 200,
          headers: { "Content-Type": "application/json" },
        }),
      [
        sessionView(0, {
          agent_runtime: {
            agent: "claude",
            state: "running",
            started_at: sessionStartedAt,
            ended_at: null,
            exit_code: null,
          },
          activity: {
            state: "awaiting_prompt",
            summary: null,
            reason: null,
            source: "ingester",
            confidence: "derived",
            updated_at: null,
          },
        }),
      ],
    );

    render(<TimelinePane sessionId="abc" />);
    const indicator = await screen.findByTestId("prompt-activity");
    expect(indicator.textContent).toContain("ready for a new prompt");
    expect(screen.getByRole("button", { name: "Send" })).toBeDefined();
  });

  it("closes the prompt box while a running harness has not reported its session", async () => {
    const calls: Array<Record<string, unknown>> = [];
    stubFetch(
      (url, init) => {
        if (url === "/api/sessions/abc/prompt") {
          calls.push(JSON.parse(init?.body as string));
          return new Response("", { status: 202 });
        }
        return new Response(timelineBody(), {
          status: 200,
          headers: { "Content-Type": "application/json" },
        });
      },
      [
        sessionView(0, {
          unmatched_prompt_count: 2,
          agent_runtime: {
            agent: "claude",
            state: "running",
            started_at: sessionStartedAt,
            ended_at: null,
            exit_code: null,
          },
          activity: {
            state: "starting",
            summary: "Agent has not reported a session for this launch yet",
            reason: null,
            source: "launcher",
            confidence: "derived",
            updated_at: null,
          },
        }),
      ],
    );

    render(<TimelinePane sessionId="abc" />);
    const gate = await screen.findByTestId("prompt-gate");
    expect(gate.textContent).toContain("startup prompt in the terminal");
    const input = screen.getByLabelText("Prompt text") as HTMLTextAreaElement;
    expect(input.disabled).toBe(true);
    expect(screen.getByTestId("needs-input-banner").textContent).toContain("starting");
    expect(screen.getByTestId("submitted-prompts-button").textContent).toContain("2 unmatched");

    // The escape hatch reopens the box and flags the send.
    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: "Type anyway" }));
    expect(input.disabled).toBe(false);
    await user.type(input, "hello");
    await user.click(screen.getByRole("button", { name: "Send anyway" }));
    await waitFor(() => expect(calls).toEqual([{ text: "hello", force: true }]));
  });

  it("strips textarea-only trailing newlines before sending a prompt", async () => {
    const calls: Array<Record<string, unknown>> = [];
    stubFetch(
      (url, init) => {
        if (url === "/api/sessions/abc/prompt") {
          calls.push(JSON.parse(init?.body as string));
          return new Response("", { status: 202 });
        }
        return new Response(timelineBody(), {
          status: 200,
          headers: { "Content-Type": "application/json" },
        });
      },
      [
        sessionView(0, {
          agent_runtime: {
            agent: "codex",
            state: "running",
            started_at: sessionStartedAt,
            ended_at: null,
            exit_code: null,
          },
        }),
      ],
    );

    render(<TimelinePane sessionId="abc" />);
    const user = userEvent.setup();
    const input = await screen.findByLabelText("Prompt text");
    await user.type(input, "inspect this{enter}");
    await user.click(screen.getByRole("button", { name: "Send" }));

    await waitFor(() => expect(calls).toEqual([{ text: "inspect this" }]));
  });

  it("starts an agent through the session agent endpoint", async () => {
    const calls: Array<Record<string, unknown>> = [];
    stubFetch((url, init) => {
      if (url === "/api/sessions/abc/agent") {
        calls.push(JSON.parse(init?.body as string));
        return new Response("", { status: 202 });
      }
      return new Response(timelineBody({ turns: [], total_event_count: 0 }), {
        status: 200,
        headers: { "Content-Type": "application/json" },
      });
    });

    render(<TimelinePane sessionId="abc" />);
    const user = userEvent.setup();
    await user.click(await screen.findByRole("button", { name: "Start Codex" }));

    await waitFor(() => expect(calls).toEqual([{ agent: "codex" }]));
  });

  it("interrupts a running agent from the prompt bar", async () => {
    const calls: string[] = [];
    stubFetch(
      (url) => {
        if (url === "/api/sessions/abc/agent/interrupt") {
          calls.push(url);
          return new Response("", { status: 202 });
        }
        return new Response(timelineBody(), {
          status: 200,
          headers: { "Content-Type": "application/json" },
        });
      },
      [
        sessionView(0, {
          agent_runtime: {
            agent: "codex",
            state: "running",
            started_at: sessionStartedAt,
            ended_at: null,
            exit_code: null,
          },
        }),
      ],
    );

    render(<TimelinePane sessionId="abc" />);
    const user = userEvent.setup();
    await user.click(await screen.findByRole("button", { name: "Interrupt agent" }));

    await waitFor(() =>
      expect(calls).toEqual(["/api/sessions/abc/agent/interrupt"]),
    );
  });

  it("surfaces projected event counts in the header", async () => {
    stubFetch(() => new Response(timelineBody({ total_event_count: 3 }), {
      status: 200,
      headers: { "Content-Type": "application/json" },
    }));

    render(<TimelinePane sessionId="abc" />);
    await waitFor(() => expect(screen.getByText(/1 turn/)).toBeDefined());
    expect(screen.getByText(/3 events/)).toBeDefined();
  });

  it("keeps the user's manual turn selection across poll refreshes", async () => {
    const makeTurn = (
      id: number,
      preview: string,
      assistantText: string,
    ) => ({
      id,
      preview,
      user_prompt_text: preview,
      start_timestamp: "2025-01-01T00:00:00Z",
      end_timestamp: "2025-01-01T00:00:02Z",
      duration_ms: 2000,
      event_count: 2,
      operation_count: 0,
      operation_badges: [],
      tool_pairs: [],
      thinking_count: 0,
      has_errors: false,
      markdown: `**Prompt**\n\n> ${preview}`,
      items: [
        {
          offset: 1,
          kind: "assistant",
          items: [{ kind: "text", text: assistantText }],
          thinking: [],
        },
      ],
      turn_key: `${transcriptSessionUuid}:${id}`,
      session_uuid: transcriptSessionUuid,
    });
    const turns = [
      makeTurn(1, "hello", "hi there"),
      makeTurn(2, "goodbye", "later content"),
    ];

    let summaryCalls = 0;
    stubFetch((url) => {
      if (url.includes("/turns/")) {
        return new Response(
          timelineDetailBody(
            turns.find((turn) => url.includes(`/turns/${turn.id}`)) ?? turns[0]!,
          ),
          { status: 200, headers: { "Content-Type": "application/json" } },
        );
      }
      summaryCalls += 1;
      return new Response(timelineBody({ turns }), {
        status: 200,
        headers: { "Content-Type": "application/json" },
      });
    });

    render(<TimelinePaneRaw sessionId="abc" focusTurnId={1} focusKey="k1" />);

    // focusKey effect applies after the first poll response, selecting turn 1.
    await waitFor(() => expect(screen.getByText("hi there")).toBeDefined());

    // User clicks turn 2 — inspector swaps to its content.
    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: /goodbye/ }));
    await waitFor(() =>
      expect(screen.getByText("later content")).toBeDefined(),
    );

    // A revision bump gives the pane a fresh summary array. The focus
    // effect must not re-apply the original focus after the user
    // manually selected another turn.
    await act(async () => {
      useSessionStore.setState({ sessions: [sessionView(1)] });
    });
    await waitFor(() => expect(summaryCalls).toBeGreaterThan(1));

    expect(screen.getByText("later content")).toBeDefined();
    expect(screen.queryByText("hi there")).toBeNull();
  });

  it("refetches the selected turn detail when its summary changes", async () => {
    let summaryCalls = 0;
    let detailCalls = 0;
    const makeTurn = (text: string, eventCount: number) => ({
      ...((timelinePayload().turns[0] as Record<string, unknown>) ?? {}),
      event_count: eventCount,
      items: [
        {
          offset: 1,
          kind: "assistant",
          items: [{ kind: "text", text }],
          thinking: [],
        },
      ],
    });

    stubFetch((url) => {
      if (url.includes("/turns/")) {
        detailCalls += 1;
        return new Response(
          timelineDetailBody(makeTurn(`detail ${detailCalls}`, summaryCalls + 1)),
          { status: 200, headers: { "Content-Type": "application/json" } },
        );
      }
      summaryCalls += 1;
      return new Response(
        timelineBody({
          turns: [makeTurn("summary only", summaryCalls + 1)],
        }),
        { status: 200, headers: { "Content-Type": "application/json" } },
      );
    });

    const user = userEvent.setup();
    render(<TimelinePane sessionId="abc" />);
    await waitFor(() => expect(screen.getByText(/hello/)).toBeDefined());

    await user.click(screen.getByRole("button", { name: /hello/ }));
    await waitFor(() => expect(screen.getByText("detail 1")).toBeDefined());

    await act(async () => {
      useSessionStore.setState({ sessions: [sessionView(1)] });
    });

    // The revision tick refreshes detail once; summary arrival does not restart it.
    await waitFor(() => expect(screen.getByText(/^detail [2-9]$/)).toBeDefined());
    expect(detailCalls).toBe(2);
  });

  it("shows a reply that arrived while the pane was hidden mid-stream", async () => {
    const turn = { ...timelinePayload().turns[0]!, session_agent: "antigravity", items: [] };
    const snapshot = { turn_id: 1, generation: "fixture", since: -1, through: 10,
      item_after: -1, operation_after: -1, items_done: false };
    const partial = { ...snapshot, items_done: true };
    const complete = { ...snapshot, since: 10, item_after: 10, through: null };
    const header = { kind: "header", turn, archived_at: null, cursor: snapshot, reset: false };
    const batch = { kind: "batch", items: [], operations: [], cursor: partial };
    const line = (record: unknown) => JSON.stringify(record) + "\n";
    const requests: unknown[] = [];
    vi.stubGlobal("fetch", async (url: string, init: RequestInit) => {
      if (!url.includes("/stream")) {
        return new Response(timelineBody({ session_agent: "antigravity", turns: [turn] }));
      }
      const raw = new URL(url, window.location.origin).searchParams.get("cursor");
      const cursor = raw && JSON.parse(raw);
      requests.push(cursor);
      if (!cursor) {
        return new Response(new ReadableStream({
          start(controller) {
            const first = { ...header, reset: true, turn: { ...turn, event_count: 1 } };
            controller.enqueue(new TextEncoder().encode(line(first) + line(batch)));
            init.signal?.addEventListener("abort", () => controller.error(init.signal?.reason));
          },
        }));
      }
      // Resuming finishes the original snapshot, even though the header is newer.
      if (cursor.through != null) {
        return new Response(line({ ...header, cursor }) + line({ kind: "complete", cursor: complete }));
      }
      const next = { ...complete, through: 20 };
      const reply = { kind: "assistant", offset: 20, items: [{ kind: "text", text: "Final reply" }] };
      return new Response([
        { ...header, cursor: next },
        { ...batch, items: [reply], cursor: { ...next, item_after: 20, items_done: true } },
        { kind: "complete", cursor: { ...complete, since: 20, item_after: 20 } },
      ].map(line).join(""));
    });
    const pane = (active: boolean) => <TimelinePaneRaw sessionId="abc" active={active} focusTurnId={1} focusKey="latest" />;
    const { rerender, unmount } = render(pane(true));
    const cached = () => useTurnDetailStore.getState().entries.get(`${transcriptSessionUuid}:1`);
    await waitFor(() => expect(cached()?.cursor).toEqual(partial));
    rerender(pane(false));
    act(() => useSessionStore.setState({ sessions: [sessionView(2)] }));
    rerender(pane(true));
    expect(await screen.findByText("Final reply")).toBeDefined();
    await waitFor(() => expect(cached()?.revision).toBe(2));
    expect(requests).toEqual([null, partial, complete]);
    unmount();
  });

  it("fetches the repo timeline endpoint in repo mode", async () => {
    const urls: string[] = [];
    stubFetch((url) => {
      urls.push(url);
      return new Response(timelineBody({ session_uuid: null, session_agent: null }), {
        status: 200,
        headers: { "Content-Type": "application/json" },
      });
    });

    render(<TimelinePane repo="alpha" />);
    await waitFor(() => expect(screen.getByText(/repo alpha/i)).toBeDefined());
    expect(urls[0]).toMatch(/\/api\/repos\/alpha\/timeline/);
  });

  it("follows from the toolbar until a turn is selected manually", async () => {
    const first = timelinePayload().turns[0]!;
    const latest = { ...first, id: 2, turn_key: "second", user_prompt_text: "latest", preview: "latest" };
    stubFetch(() => new Response(timelineBody({ turns: [first, latest] })));
    useDisplay.setState({ mode: "timeline" });
    useTimelineControlsStore.setState({ turnNavMode: "grid" });
    const user = userEvent.setup();
    render(<TimelinePane sessionId="abc" />);
    const grid = await screen.findByRole("button", { name: "Turn grid" });
    const follow = within(grid.parentElement!).getByRole("button", { name: "Follow latest turn" });
    expect(follow.getAttribute("aria-pressed")).toBe("false");
    await user.click(follow);
    expect(follow.getAttribute("aria-pressed")).toBe("true");
    await screen.findByText("latest");
    await user.click(screen.getByRole("button", { name: "Timeline settings" }));
    const settings = within(screen.getByRole("dialog"));
    expect(settings.queryByRole("button", { name: /follow latest/i })).toBeNull();
    await user.click(settings.getByRole("button", { name: "assistant" }));
    await user.click(settings.getByRole("button", { name: "Show all" }));
    expect(follow.getAttribute("aria-pressed")).toBe("true");
    await user.click(screen.getByRole("button", { name: "Close timeline settings" }));
    await user.click(grid);
    await user.click(screen.getByRole("button", { name: /hello/ }));
    expect(follow.getAttribute("aria-pressed")).toBe("false");
    await screen.findByText("hello");
  });

  it("adjusts timeline text size without changing the pane layout tokens", async () => {
    stubFetch(() => new Response(timelineBody(), {
      status: 200,
      headers: { "Content-Type": "application/json" },
    }));

    const user = userEvent.setup();
    render(<TimelinePane sessionId="abc" />);

    await waitFor(() => expect(screen.getByText(/1 turn/)).toBeDefined());

    await user.click(screen.getByRole("button", { name: /timeline settings/i }));
    await user.click(screen.getByRole("button", { name: /increase timeline text size/i }));

    const pane = screen.getByTestId("timeline-pane");
    expect(pane.style.getPropertyValue("--timeline-t-ui")).toContain("1.1");
    expect(window.localStorage.getItem("sulion.timeline.font-scale.v1")).toBe("1.1");
  });
});
