import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";

import type {
  PlanEntryView,
  PlanNodeSummary,
  PlanNodeView,
  PlanTreeNode,
  SessionView,
} from "../api/types";
import { resetSessionStore, useSessionStore } from "../state/SessionStore";
import { resetTabStore } from "../state/TabStore";
import { resetAppCommands } from "../state/AppCommands";
import { appStatePayload, jsonResponse } from "../test/appState";
import { PlanModal } from "./PlanModal";

const NOW = "2026-07-23T00:00:00Z";
const ROOT_TITLE = "Unified plan tree";
const APP_STATE_URL = "/api/app-state";
const TREE_URL = "/api/repos/alpha/plan-nodes/tree";
const NODES_URL = "/api/repos/alpha/plan-nodes";
const BLOCKED_REASON = "Waiting on schema";
const WORKTREE_BRANCH = "plan/node-1";
const noop = () => {};

function liveSession(): SessionView {
  return {
    id: "pty-1",
    repo: "alpha",
    working_dir: "/tmp/alpha",
    state: "live",
    created_at: NOW,
    ended_at: null,
    exit_code: null,
    current_session_uuid: null,
    current_session_agent: null,
    last_event_at: null,
    label: "Frontend agent",
    pinned: false,
    color: null,
    future_prompts_pending_count: 0,
  };
}

function makeTreeNode(overrides: Partial<PlanTreeNode> = {}): PlanTreeNode {
  return {
    depth: 0,
    root_id: "node-1",
    parent_id: null,
    position: 1,
    id: "node-1",
    repo_name: "alpha",
    title: ROOT_TITLE,
    kind: "task",
    state: "in_progress",
    size: "m",
    assigned_role: null,
    is_leaf: true,
    total_leaves: 1,
    done_leaves: 0,
    blocked_leaves: 0,
    open_questions: 0,
    dependency_count: 0,
    active_worker: null,
    attached_pty_ids: [],
    updated_at: NOW,
    ...overrides,
  };
}

function makeSummary(overrides: Partial<PlanNodeSummary> = {}): PlanNodeSummary {
  return {
    id: "node-1",
    repo_name: "alpha",
    parent_id: null,
    position: 1,
    title: ROOT_TITLE,
    kind: "task",
    state: "in_progress",
    size: "m",
    assigned_role: null,
    revision: 2,
    is_leaf: true,
    total_leaves: 1,
    done_leaves: 0,
    blocked_leaves: 0,
    ready_leaves: 0,
    open_questions: 0,
    active_worker: null,
    attached_pty_ids: [],
    updated_at: NOW,
    ...overrides,
  };
}

function makeEntry(overrides: Partial<PlanEntryView> = {}): PlanEntryView {
  return {
    id: "entry-1",
    node_id: "node-1",
    position: 1,
    kind: "boundary",
    text: "Keep zero legacy compatibility mappers",
    rationale: "Avoid dual schemas",
    source: "ADR 0046",
    attribution: "user_requirement",
    provisional: false,
    blocking: false,
    answer_entry_id: null,
    revision: 1,
    retired_at: null,
    superseded_by: null,
    created_at: NOW,
    updated_at: NOW,
    ...overrides,
  };
}

function makeNode(overrides: Partial<PlanNodeView> = {}): PlanNodeView {
  return {
    id: "node-1",
    repo_name: "alpha",
    parent_id: null,
    root_id: "node-1",
    depth: 0,
    position: 1,
    title: ROOT_TITLE,
    kind: "task",
    body: "Implement unified plan nodes end-to-end.",
    acceptance: "All unit tests pass.",
    size: "m",
    state: "in_progress",
    blocked_reason: null,
    assigned_role: "frontend",
    superseded_by: null,
    revision: 2,
    is_leaf: true,
    dispatchable: true,
    needs_review: false,
    started_at: NOW,
    completed_at: null,
    created_at: NOW,
    updated_at: NOW,
    ancestors: [],
    entries: [],
    basis: [],
    dependencies: [],
    dependents: [],
    evidence: [],
    diagrams: [],
    children: [],
    attachments: [],
    worktree: null,
    ...overrides,
  };
}

describe("PlanModal", () => {
  afterEach(() => {
    cleanup();
    vi.unstubAllGlobals();
    resetAppCommands();
    act(() => {
      resetSessionStore();
      resetTabStore();
    });
  });

  it("deep-links to a node without repo and displays Arconis diagram links", async () => {
    const url = "https://arconis.ahara.io/#room=" + "a".repeat(48);
    const linked = makeNode({
      diagrams: [
        {
          workspace_id: "ws-1",
          room_id: "a".repeat(48),
          title: "Architecture map",
          object_id: "plan_tree",
          url: `${url}&item=plan_tree`,
        },
      ],
    });
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: RequestInfo) => {
        const path = typeof input === "string" ? input : input.url;
        if (path.startsWith(TREE_URL)) return jsonResponse([makeTreeNode()]);
        if (path.endsWith("/events")) return jsonResponse([]);
        return jsonResponse(linked);
      }),
    );

    render(<PlanModal open repo={null} nodeId="node-1" onClose={noop} />);
    const link = await screen.findByRole("link", {
      name: "Architecture map · plan_tree",
    });
    expect(link.getAttribute("href")).toBe(`${url}&item=plan_tree`);
    expect(screen.getByText("alpha · plan")).toBeDefined();
  });

  it("creates a root plan node with body, acceptance, size, and terminal attachment", async () => {
    const requests: Array<{ url: string; method: string; body?: unknown }> = [];
    const created = makeNode();
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: RequestInfo, init?: RequestInit) => {
        const url = typeof input === "string" ? input : input.url;
        const method = init?.method ?? "GET";
        if (url === APP_STATE_URL) {
          return jsonResponse(
            appStatePayload({ sessions: useSessionStore.getState().sessions }),
          );
        }
        requests.push({
          url,
          method,
          body: init?.body ? JSON.parse(init.body as string) : undefined,
        });
        if (method === "POST" && url === NODES_URL) {
          return jsonResponse(created, 201);
        }
        if (url.endsWith("/events")) return jsonResponse([]);
        if (url.endsWith("/plan-nodes/node-1")) return jsonResponse(created);
        return jsonResponse([]);
      }),
    );
    useSessionStore.setState({
      sessions: [liveSession()],
      sessionsLoaded: true,
    });

    render(<PlanModal open repo="alpha" onClose={noop} />);
    const user = userEvent.setup();
    const kindGroup = await screen.findByRole("radiogroup", {
      name: "Plan kind",
    });
    expect(
      within(kindGroup)
        .getByRole("radio", { name: "Capability" })
        .getAttribute("aria-checked"),
    ).toBe("true");
    await user.click(within(kindGroup).getByRole("radio", { name: "Task" }));
    await user.type(screen.getByLabelText("Title"), ROOT_TITLE);
    await user.type(
      screen.getByLabelText("Body (Markdown)"),
      "Implement unified plan nodes end-to-end.",
    );
    await user.type(
      screen.getByLabelText("Acceptance criteria"),
      "All unit tests pass.",
    );
    await user.selectOptions(screen.getByLabelText("Size"), "m");
    await user.selectOptions(screen.getByLabelText("Attach to terminal"), "pty-1");
    await user.click(screen.getByRole("button", { name: "Create task" }));

    await waitFor(() =>
      expect(requests.find((r) => r.method === "POST")?.body).toEqual({
        kind: "task",
        title: ROOT_TITLE,
        body: "Implement unified plan nodes end-to-end.",
        acceptance: "All unit tests pass.",
        size: "m",
        attach_pty_id: "pty-1",
      }),
    );
    expect(await screen.findByText("revision 2")).toBeDefined();
  });

  it("reloads the latest revision on 409 conflict, preserves draft, and succeeds on retry", async () => {
    let current = makeNode({ revision: 2 });
    const requests: unknown[] = [];
    let reject = true;
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: RequestInfo, init?: RequestInit) => {
        const url = typeof input === "string" ? input : input.url;
        if (url.startsWith(TREE_URL)) return jsonResponse([makeTreeNode()]);
        if (url === APP_STATE_URL) return jsonResponse(appStatePayload());
        if (url.endsWith("/events")) return jsonResponse([]);
        if (init?.method === "PATCH" && url.endsWith("/plan-nodes/node-1")) {
          const body = JSON.parse(init.body as string);
          requests.push(body);
          if (reject) {
            current = { ...current, revision: 5 };
            return jsonResponse({ error: "plan node revision conflict" }, 409);
          }
          current = { ...current, ...body, revision: 6 };
          return jsonResponse(current);
        }
        return jsonResponse(current);
      }),
    );

    render(<PlanModal open repo="alpha" nodeId="node-1" onClose={noop} />);
    const user = userEvent.setup();
    await user.click(await screen.findByRole("button", { name: "Edit" }));
    await user.selectOptions(screen.getByLabelText("Node state"), "blocked");
    await user.type(
      screen.getByLabelText("Blocked reason"),
      BLOCKED_REASON,
    );
    await user.click(screen.getByRole("button", { name: "Save" }));

    await screen.findByText(/plan node revision conflict/);
    await screen.findByText("revision 5");
    expect(
      (screen.getByLabelText("Blocked reason") as HTMLInputElement).value,
    ).toBe(BLOCKED_REASON);
    expect(requests[0]).toMatchObject({
      state: "blocked",
      blocked_reason: BLOCKED_REASON,
      revision: 2,
    });

    reject = false;
    await user.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(screen.queryByLabelText("Blocked reason")).toBeNull(),
    );
    expect(requests[1]).toMatchObject({
      state: "blocked",
      blocked_reason: BLOCKED_REASON,
      revision: 5,
    });
    expect(screen.getByText(BLOCKED_REASON)).toBeDefined();
    expect(screen.getByText("revision 6")).toBeDefined();
  });

  it("shows ancestor breadcrumbs and inherited boundary/decision/open question context", async () => {
    const child = makeNode({
      id: "node-2",
      parent_id: "node-1",
      depth: 1,
      title: "Frontend modal",
      ancestors: [
        {
          id: "node-1",
          title: ROOT_TITLE,
          kind: "capability",
          state: "active",
          depth: 0,
          revision: 4,
          entries: [
            makeEntry({
              id: "e-b",
              kind: "boundary",
              text: "No legacy shims",
              attribution: "user_correction",
            }),
            makeEntry({
              id: "e-d",
              kind: "decision",
              text: "Use React Markdown for body",
              attribution: null,
            }),
            makeEntry({
              id: "e-q-open",
              kind: "question",
              text: "Should dispatch support custom env?",
              blocking: true,
              attribution: null,
            }),
            makeEntry({
              id: "e-q-closed",
              kind: "question",
              text: "Already answered question",
              answer_entry_id: "e-d",
              attribution: null,
            }),
          ],
        },
      ],
    });
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: RequestInfo) => {
        const url = typeof input === "string" ? input : input.url;
        if (url.startsWith(TREE_URL)) {
          return jsonResponse([
            makeTreeNode(),
            makeTreeNode({
              id: "node-2",
              parent_id: "node-1",
              depth: 1,
              title: "Frontend modal",
            }),
          ]);
        }
        if (url.endsWith("/events")) return jsonResponse([]);
        return jsonResponse(child);
      }),
    );

    render(<PlanModal open repo="alpha" nodeId="node-2" onClose={noop} />);
    const inherited = await screen.findByRole("region", {
      name: `Inherited from ${ROOT_TITLE}`,
    });
    expect(within(inherited).getByText("No legacy shims")).toBeDefined();
    expect(
      within(inherited).getByText("Use React Markdown for body"),
    ).toBeDefined();
    expect(
      within(inherited).getByText("Should dispatch support custom env?"),
    ).toBeDefined();
    expect(within(inherited).queryByText("Already answered question")).toBeNull();
  });

  it("manages entries: add boundary, answer question, reopen, and retire", async () => {
    const question = makeEntry({
      id: "entry-q",
      kind: "question",
      text: "Which agent default?",
      blocking: true,
      attribution: null,
    });
    let current = makeNode({ entries: [question] });
    const calls: Array<{ url: string; method: string; body?: unknown }> = [];
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: RequestInfo, init?: RequestInit) => {
        const url = typeof input === "string" ? input : input.url;
        const method = init?.method ?? "GET";
        if (url === APP_STATE_URL) return jsonResponse(appStatePayload());
        if (url.startsWith(TREE_URL)) return jsonResponse([makeTreeNode()]);
        if (url.endsWith("/events")) return jsonResponse([]);
        const body = init?.body ? JSON.parse(init.body as string) : undefined;
        calls.push({ url, method, body });
        if (method === "POST" && url.endsWith("/entries")) {
          const created = makeEntry({
            id: `entry-${calls.length}`,
            kind: body.kind,
            text: body.text,
            attribution: body.attribution ?? null,
            provisional: Boolean(body.provisional),
            blocking: Boolean(body.blocking),
          });
          current = { ...current, entries: [...current.entries, created] };
          return jsonResponse(created, 201);
        }
        if (method === "PATCH" && url.includes("/api/plan-entries/")) {
          const entryId = url.split("/").pop()!;
          current = {
            ...current,
            entries: current.entries.map((item) =>
              item.id === entryId
                ? {
                    ...item,
                    answer_entry_id: body.reopen
                      ? null
                      : (body.answer_entry_id ?? item.answer_entry_id),
                  }
                : item,
            ),
          };
          return jsonResponse(
            current.entries.find((item) => item.id === entryId),
          );
        }
        if (method === "POST" && url.endsWith("/retire")) {
          const entryId = url.split("/").slice(-2, -1)[0]!;
          current = {
            ...current,
            entries: current.entries.map((item) =>
              item.id === entryId ? { ...item, retired_at: NOW } : item,
            ),
          };
          return jsonResponse(
            current.entries.find((item) => item.id === entryId),
          );
        }
        return jsonResponse(current);
      }),
    );

    render(<PlanModal open repo="alpha" nodeId="node-1" onClose={noop} />);
    const user = userEvent.setup();
    await screen.findByText("Which agent default?");

    // Answer the open question by creating a settled decision
    await user.click(screen.getByRole("button", { name: "Answer" }));
    await user.type(
      screen.getByLabelText("Settled decision"),
      "Default to claude",
    );
    await user.click(screen.getByRole("button", { name: "Record answer" }));
    expect(
      await screen.findByText("Answered by decision: Default to claude"),
    ).toBeDefined();

    // Reopen the answered question
    await user.click(screen.getByRole("button", { name: "Reopen" }));
    await waitFor(() =>
      expect(screen.queryByText(/Answered by decision/)).toBeNull(),
    );

    // Add a boundary entry
    await user.click(screen.getByRole("button", { name: "Add entry" }));
    await user.selectOptions(screen.getByLabelText("Entry kind"), "boundary");
    await user.selectOptions(
      screen.getByLabelText("Boundary attribution"),
      "user_correction",
    );
    await user.type(
      screen.getByLabelText("Entry text"),
      "Stay LAN-only by default",
    );
    await user.click(screen.getByRole("button", { name: "Save entry" }));
    expect(await screen.findByText("Stay LAN-only by default")).toBeDefined();

    // Retire the question
    await user.click(screen.getByRole("button", { name: "Retire question" }));
    expect(await screen.findByText("Retired entries · 1")).toBeDefined();
  });

  it("handles dependencies, stale basis review, children, dispatch, integrate, and evidence", async () => {
    const depNode = makeTreeNode({
      id: "node-dep",
      title: "Backend API",
      state: "done",
      position: 2,
    });
    let current = makeNode({
      needs_review: true,
      basis: [
        {
          entry_id: "entry-1",
          node_id: "node-1",
          kind: "decision",
          text: "Use unified plan_nodes table",
          recorded_revision: 1,
          current_revision: 2,
          retired: false,
          stale: true,
        },
      ],
      worktree: {
        workspace_id: "ws-1",
        branch_name: WORKTREE_BRANCH,
        path: "/tmp/ws-1",
        state: "active",
        merge_target: "main",
      },
      children: [
        makeSummary({
          id: "node-child",
          parent_id: "node-1",
          title: "Child work item",
          state: "ready",
        }),
      ],
    });
    const requests: Array<{ url: string; method: string; body?: unknown }> = [];
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: RequestInfo, init?: RequestInit) => {
        const url = typeof input === "string" ? input : input.url;
        const method = init?.method ?? "GET";
        if (url === APP_STATE_URL) return jsonResponse(appStatePayload());
        if (url.startsWith(TREE_URL)) {
          return jsonResponse([makeTreeNode(), depNode]);
        }
        if (url.endsWith("/events")) {
          return jsonResponse([
            {
              id: 1,
              node_id: "node-1",
              event_type: "state_changed",
              actor_kind: "user",
              pty_session_id: null,
              agent_session_uuid: null,
              from_state: "ready",
              to_state: "in_progress",
              note: null,
              from_title: null,
              to_title: null,
              node_revision: 2,
              created_at: NOW,
            },
          ]);
        }
        const body = init?.body ? JSON.parse(init.body as string) : undefined;
        requests.push({ url, method, body });
        if (method === "POST" && url.endsWith("/dependencies")) {
          current = {
            ...current,
            dependencies: [
              { node_id: "node-dep", title: "Backend API", state: "done" },
            ],
          };
          return jsonResponse(current);
        }
        if (method === "PUT" && url.endsWith("/basis")) {
          current = {
            ...current,
            needs_review: false,
            basis: [{ ...current.basis[0]!, recorded_revision: 2, stale: false }],
          };
          return jsonResponse(current);
        }
        if (method === "POST" && url === NODES_URL) {
          const child = makeSummary({
            id: "node-child-2",
            parent_id: "node-1",
            title: body.title,
            state: "draft",
          });
          current = { ...current, children: [...current.children, child] };
          return jsonResponse(makeNode({ id: "node-child-2", title: body.title }), 201);
        }
        if (method === "POST" && url.endsWith("/dispatch")) {
          return jsonResponse({
            pty_id: "pty-w1",
            workspace_id: "ws-1",
            branch_name: WORKTREE_BRANCH,
            node_id: "node-1",
            agent: body.agent,
            role: body.role ?? null,
          });
        }
        if (method === "POST" && url.endsWith("/integrate")) {
          current = { ...current, state: "done", worktree: null };
          return jsonResponse({
            node_id: "node-1",
            merged_branch: WORKTREE_BRANCH,
            target_branch: "main",
            merge_commit: "abc123",
            workspace_deleted: true,
            node_state: "done",
          });
        }
        if (method === "POST" && url.endsWith("/evidence")) {
          const ev = {
            id: "ev-1",
            node_id: "node-1",
            observation: body.observation,
            reference: body.reference ?? null,
            node_revision: 2,
            ancestor_revisions: {},
            actor_kind: "user",
            pty_session_id: null,
            agent_session_uuid: null,
            created_at: NOW,
          };
          current = { ...current, evidence: [...current.evidence, ev] };
          return jsonResponse(ev, 201);
        }
        return jsonResponse(current);
      }),
    );

    render(<PlanModal open repo="alpha" nodeId="node-1" onClose={noop} />);
    const user = userEvent.setup();

    // Stale basis indicator + mark reviewed
    expect(await screen.findByText("stale · needs review")).toBeDefined();
    await user.click(screen.getByRole("button", { name: "Mark basis reviewed" }));
    await waitFor(() =>
      expect(screen.queryByText("stale · needs review")).toBeNull(),
    );

    // Add dependency
    await user.selectOptions(
      screen.getByLabelText("Add dependency"),
      "node-dep",
    );
    await user.click(screen.getByRole("button", { name: "Add dependency" }));
    expect(await screen.findByText("Backend API")).toBeDefined();

    // Add child node
    await user.click(screen.getByRole("button", { name: "Add child" }));
    await user.type(screen.getByLabelText("Child title"), "Write E2E coverage");
    await user.click(screen.getByRole("button", { name: "Create child" }));
    expect(await screen.findByText("Write E2E coverage")).toBeDefined();

    // Dispatch worker
    await user.click(screen.getByRole("button", { name: "Dispatch" }));
    await user.selectOptions(screen.getByLabelText("Dispatch agent"), "codex");
    await user.type(screen.getByLabelText("Dispatch instructions"), "Run tests");
    await user.click(screen.getByRole("button", { name: "Launch worker" }));
    await waitFor(() =>
      expect(
        requests.find((r) => r.url.endsWith("/dispatch"))?.body,
      ).toMatchObject({ agent: "codex", instructions: "Run tests" }),
    );

    // Record evidence
    await user.type(
      screen.getByLabelText("Evidence observation"),
      "vitest passed",
    );
    await user.type(screen.getByLabelText("Evidence reference"), "commit abc");
    await user.click(screen.getByRole("button", { name: "Record" }));
    expect(await screen.findByText("vitest passed")).toBeDefined();

    // Integrate worktree
    await user.click(screen.getByRole("button", { name: "Integrate" }));
    await user.click(screen.getByRole("button", { name: "Confirm integrate" }));
    await waitFor(() =>
      expect(requests.some((r) => r.url.endsWith("/integrate"))).toBe(true),
    );

    // Event history
    await user.click(screen.getByText("History · 1"));
    expect(screen.getByText(/ready → in_progress/)).toBeDefined();
  });

  it("keeps the tree and unsaved edit draft when switching back to plans", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: RequestInfo) => {
        const url = typeof input === "string" ? input : input.url;
        if (url.startsWith(TREE_URL)) return jsonResponse([makeTreeNode()]);
        if (url.endsWith("/events")) return jsonResponse([]);
        return jsonResponse(makeNode());
      }),
    );

    render(<PlanModal open repo="alpha" nodeId="node-1" onClose={noop} />);
    const user = userEvent.setup();
    await user.click(await screen.findByRole("button", { name: "Edit" }));
    await user.type(screen.getByLabelText("Change note"), "Draft note");
    await user.type(
      screen.getByRole("searchbox", { name: "Search plans" }),
      "Unified",
    );
    await user.click(screen.getByRole("button", { name: "Back to plans" }));
    expect(document.querySelector(".plan-modal--browsing")).not.toBeNull();
    await user.click(screen.getByRole("treeitem", { name: ROOT_TITLE }));
    expect(document.querySelector(".plan-modal--reading")).not.toBeNull();
    expect(
      (screen.getByLabelText("Change note") as HTMLInputElement).value,
    ).toBe("Draft note");
    expect((screen.getByRole("searchbox") as HTMLInputElement).value).toBe(
      "Unified",
    );
  });

  it("resets modal state across close/reopen and ignores stale in-flight fetches", async () => {
    let resolveStaleNode: ((resp: Response) => void) | null = null;
    const nodeA = makeNode({ id: "node-a", repo_name: "alpha", title: "Alpha node" });
    const nodeB = makeNode({ id: "node-b", repo_name: "beta", title: "Beta node" });
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: RequestInfo) => {
        const url = typeof input === "string" ? input : input.url;
        if (url.endsWith("/plan-nodes/node-a")) {
          return new Promise<Response>((resolve) => {
            resolveStaleNode = resolve;
          });
        }
        if (url.endsWith("/plan-nodes/node-b")) return jsonResponse(nodeB);
        if (url.includes("/repos/beta/plan-nodes/tree")) {
          return jsonResponse([
            makeTreeNode({ id: "node-b", root_id: "node-b", repo_name: "beta", title: "Beta node" }),
          ]);
        }
        if (url.endsWith("/events")) return jsonResponse([]);
        return jsonResponse([]);
      }),
    );

    const { rerender } = render(
      <PlanModal open repo="alpha" nodeId="node-a" onClose={noop} />,
    );
    await waitFor(() => expect(resolveStaleNode).not.toBeNull());

    rerender(<PlanModal open={false} repo={null} onClose={noop} />);
    rerender(<PlanModal open repo="beta" nodeId="node-b" onClose={noop} />);

    expect(await screen.findByText("beta · plan")).toBeDefined();
    expect(document.querySelector(".ui-overlay__title")?.textContent).toBe(
      "Beta node",
    );

    // Resolving the stale node-a fetch after closing & reopening on node-b must not clobber node-b.
    await act(async () => {
      resolveStaleNode?.(jsonResponse(nodeA));
      await Promise.resolve();
    });
    expect(document.querySelector(".ui-overlay__title")?.textContent).toBe(
      "Beta node",
    );
    expect(screen.queryByText("alpha · plan")).toBeNull();
  });

  it("refreshes and surfaces Integrate when a dispatched worker exits", async () => {
    const workerSession: SessionView = {
      ...liveSession(),
      id: "pty-w1",
      state: "live",
      current_plan: {
        node_id: "node-1",
        root_id: "node-1",
        root_title: ROOT_TITLE,
        title: ROOT_TITLE,
        kind: "task",
        state: "in_progress",
        revision: 2,
        claimed: true,
        total_leaves: 1,
        done_leaves: 0,
        blocked_leaves: 0,
        open_questions: 0,
      },
    };
    let workerLive = true;
    const baseWorktree = {
      workspace_id: "ws-1",
      branch_name: WORKTREE_BRANCH,
      path: "/tmp/ws-1",
      state: "active",
      merge_target: "main",
    };
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: RequestInfo) => {
        const url = typeof input === "string" ? input : input.url;
        if (url === APP_STATE_URL) return jsonResponse(appStatePayload());
        if (url.startsWith(TREE_URL)) {
          return jsonResponse([
            makeTreeNode({
              active_worker: workerLive
                ? {
                    pty_id: "pty-w1",
                    role: "implementer",
                    agent: "claude",
                    state: "live",
                    workspace_id: "ws-1",
                    branch_name: WORKTREE_BRANCH,
                    session_uuid: null,
                    started_at: NOW,
                  }
                : null,
            }),
          ]);
        }
        if (url.endsWith("/events")) return jsonResponse([]);
        return jsonResponse(
          makeNode({
            worktree: baseWorktree,
            attachments: [
              {
                id: "att-1",
                node_id: "node-1",
                pty_session_id: "pty-w1",
                agent_session_uuid: null,
                workspace_id: "ws-1",
                claimed: true,
                attached_at: NOW,
                detached_at: null,
              },
            ],
          }),
        );
      }),
    );

    useSessionStore.setState({
      sessions: [workerSession],
      plans: [
        makeSummary({
          active_worker: {
            pty_id: "pty-w1",
            role: "implementer",
            agent: "claude",
            state: "live",
            workspace_id: "ws-1",
            branch_name: WORKTREE_BRANCH,
            session_uuid: null,
            started_at: NOW,
          },
        }),
      ],
      sessionsLoaded: true,
    });

    render(<PlanModal open repo="alpha" nodeId="node-1" onClose={noop} />);
    await screen.findByRole("button", { name: "Interrupt worker" });
    expect(screen.queryByRole("button", { name: "Integrate" })).toBeNull();

    // Worker PTY exits -> session transitions to dead and root summary clears active_worker.
    workerLive = false;
    act(() => {
      useSessionStore.setState({
        sessions: [{ ...workerSession, state: "dead" }],
        plans: [makeSummary({ active_worker: null })],
      });
    });

    expect(
      await screen.findByRole("button", { name: "Integrate" }),
    ).toBeDefined();
    expect(screen.queryByRole("button", { name: "Interrupt worker" })).toBeNull();
  });

  it("excludes provisional decisions when answering an open question", async () => {
    const node = makeNode({
      entries: [
        makeEntry({
          id: "e-q",
          kind: "question",
          text: "Which transport?",
          attribution: null,
          blocking: true,
        }),
        makeEntry({
          id: "e-prov",
          kind: "decision",
          text: "Tentative websocket",
          attribution: null,
          provisional: true,
        }),
        makeEntry({
          id: "e-settled",
          kind: "decision",
          text: "Confirmed HTTP polling",
          attribution: null,
          provisional: false,
        }),
      ],
    });
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: RequestInfo) => {
        const url = typeof input === "string" ? input : input.url;
        if (url.startsWith(TREE_URL)) return jsonResponse([makeTreeNode()]);
        if (url.endsWith("/events")) return jsonResponse([]);
        return jsonResponse(node);
      }),
    );

    render(<PlanModal open repo="alpha" nodeId="node-1" onClose={noop} />);
    const user = userEvent.setup();
    await user.click(await screen.findByRole("button", { name: "Answer" }));
    const select = screen.getByLabelText("Existing decision") as HTMLSelectElement;
    const optionTexts = Array.from(select.options).map((o) => o.textContent);
    expect(optionTexts).toContain("Confirmed HTTP polling");
    expect(optionTexts).not.toContain("Tentative websocket");
  });

  it("renders capability living spec, hides task fields and dispatch controls, and groups delivered tasks collapsibly", async () => {
    const capability = makeNode({
      id: "cap-1",
      root_id: "cap-1",
      title: "Authentication",
      kind: "capability",
      state: "active",
      body: "Maintains session tokens and refresh flows.",
      acceptance: "Should stay hidden on capabilities",
      size: "l",
      assigned_role: "backend",
      dispatchable: true,
      worktree: {
        workspace_id: "ws-1",
        branch_name: WORKTREE_BRANCH,
        path: "/tmp/ws-1",
        state: "active",
        merge_target: "main",
      },
      children: [
        makeSummary({
          id: "cap-sub",
          parent_id: "cap-1",
          title: "OAuth providers",
          kind: "capability",
          state: "active",
        }),
        makeSummary({
          id: "task-open",
          parent_id: "cap-1",
          title: "Rotate signing keys",
          kind: "task",
          state: "ready",
        }),
        makeSummary({
          id: "task-done-1",
          parent_id: "cap-1",
          title: "Ship PKCE login",
          kind: "task",
          state: "done",
        }),
        makeSummary({
          id: "task-done-2",
          parent_id: "cap-1",
          title: "Add logout revocation",
          kind: "task",
          state: "done",
        }),
      ],
    });
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: RequestInfo) => {
        const url = typeof input === "string" ? input : input.url;
        if (url.startsWith(TREE_URL)) {
          return jsonResponse([
            makeTreeNode({
              id: "cap-1",
              root_id: "cap-1",
              title: "Authentication",
              kind: "capability",
              state: "active",
              is_leaf: false,
            }),
          ]);
        }
        if (url.endsWith("/events")) return jsonResponse([]);
        return jsonResponse(capability);
      }),
    );

    render(<PlanModal open repo="alpha" nodeId="cap-1" onClose={noop} />);

    expect(
      await screen.findByText("Maintains session tokens and refresh flows."),
    ).toBeDefined();
    expect(screen.getByText("Living spec")).toBeDefined();
    expect(screen.queryByText("Acceptance")).toBeNull();
    expect(screen.queryByText("size l")).toBeNull();
    expect(screen.queryByText("role: backend")).toBeNull();
    expect(screen.queryByRole("button", { name: "Dispatch" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Integrate" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Interrupt worker" })).toBeNull();

    // Interactive attach, evidence, and history remain available
    expect(screen.getByRole("button", { name: "Attach" })).toBeDefined();
    expect(screen.getByRole("button", { name: "Record" })).toBeDefined();
    expect(screen.getByText("History · 0")).toBeDefined();

    // Sub-capabilities, open tasks, and collapsible Delivered tasks (2)
    expect(screen.getByText("OAuth providers")).toBeDefined();
    expect(screen.getByText("Rotate signing keys")).toBeDefined();
    const deliveredSummary = screen.getByText("Delivered tasks (2)");
    const deliveredDetails = deliveredSummary.closest("details")!;
    expect(deliveredDetails.open).toBe(false);

    const user = userEvent.setup();
    await user.click(deliveredSummary);
    expect(deliveredDetails.open).toBe(true);
    expect(within(deliveredDetails).getByText("Ship PKCE login")).toBeDefined();
    expect(
      within(deliveredDetails).getByText("Add logout revocation"),
    ).toBeDefined();
  });

  it("updates valid state options and hides task fields when switching kind in edit form, and blocks capability children under tasks", async () => {
    let current = makeNode({
      id: "node-1",
      kind: "task",
      state: "in_progress",
    });
    const patchBodies: unknown[] = [];
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: RequestInfo, init?: RequestInit) => {
        const url = typeof input === "string" ? input : input.url;
        if (url === APP_STATE_URL) return jsonResponse(appStatePayload());
        if (url.startsWith(TREE_URL)) return jsonResponse([makeTreeNode()]);
        if (url.endsWith("/events")) return jsonResponse([]);
        if (init?.method === "PATCH" && url.endsWith("/plan-nodes/node-1")) {
          const body = JSON.parse(init.body as string);
          patchBodies.push(body);
          current = { ...current, ...body, revision: current.revision + 1 };
          return jsonResponse(current);
        }
        return jsonResponse(current);
      }),
    );

    render(<PlanModal open repo="alpha" nodeId="node-1" onClose={noop} />);
    const user = userEvent.setup();

    // Creating a child under a task disables Capability
    await user.click(await screen.findByRole("button", { name: "Add child" }));
    const childKindGroup = screen.getByRole("radiogroup", {
      name: "Child kind",
    });
    const capChildRadio = within(childKindGroup).getByRole("radio", {
      name: "Capability",
    }) as HTMLButtonElement;
    expect(capChildRadio.disabled).toBe(true);
    expect(
      within(childKindGroup)
        .getByRole("radio", { name: "Task" })
        .getAttribute("aria-checked"),
    ).toBe("true");
    await user.click(screen.getByRole("button", { name: "Cancel" }));

    // Edit node: task starts with task states
    await user.click(screen.getByRole("button", { name: "Edit" }));
    const stateSelect = screen.getByLabelText("Node state") as HTMLSelectElement;
    expect(Array.from(stateSelect.options).map((o) => o.value)).toEqual([
      "draft",
      "ready",
      "in_progress",
      "blocked",
      "done",
      "canceled",
    ]);
    expect(screen.getByLabelText("Acceptance criteria")).toBeDefined();
    expect(screen.getByLabelText("Node size")).toBeDefined();
    expect(screen.getByLabelText("Assigned role")).toBeDefined();

    // Switch kind to capability -> states update to draft | active | canceled, task fields hide
    const editKindGroup = screen.getByRole("radiogroup", { name: "Node kind" });
    await user.click(
      within(editKindGroup).getByRole("radio", { name: "Capability" }),
    );
    expect(Array.from(stateSelect.options).map((o) => o.value)).toEqual([
      "draft",
      "active",
      "canceled",
    ]);
    expect(stateSelect.value).toBe("active");
    expect(screen.queryByLabelText("Acceptance criteria")).toBeNull();
    expect(screen.queryByLabelText("Node size")).toBeNull();
    expect(screen.queryByLabelText("Assigned role")).toBeNull();

    await user.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(patchBodies).toHaveLength(1));
    expect(patchBodies[0]).toEqual({
      title: ROOT_TITLE,
      kind: "capability",
      state: "active",
      body: "Implement unified plan nodes end-to-end.",
      revision: 2,
    });
  });

  it("defaults new root plans to capability and omits task-only fields", async () => {
    const requests: Array<{ url: string; method: string; body?: unknown }> = [];
    const created = makeNode({
      id: "cap-root",
      root_id: "cap-root",
      title: "Billing system",
      kind: "capability",
      state: "draft",
      body: "Owns invoices and subscriptions.",
    });
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: RequestInfo, init?: RequestInit) => {
        const url = typeof input === "string" ? input : input.url;
        const method = init?.method ?? "GET";
        if (url === APP_STATE_URL) return jsonResponse(appStatePayload());
        requests.push({
          url,
          method,
          body: init?.body ? JSON.parse(init.body as string) : undefined,
        });
        if (method === "POST" && url === NODES_URL) {
          return jsonResponse(created, 201);
        }
        if (url.endsWith("/events")) return jsonResponse([]);
        if (url.endsWith("/plan-nodes/cap-root")) return jsonResponse(created);
        return jsonResponse([]);
      }),
    );

    render(<PlanModal open repo="alpha" onClose={noop} />);
    const user = userEvent.setup();

    await user.type(await screen.findByLabelText("Title"), "Billing system");
    expect(screen.queryByLabelText("Acceptance criteria")).toBeNull();
    expect(screen.queryByLabelText("Size")).toBeNull();
    await user.type(
      screen.getByLabelText("Living spec (Markdown)"),
      "Owns invoices and subscriptions.",
    );
    await user.click(screen.getByRole("button", { name: "Create capability" }));

    await waitFor(() =>
      expect(requests.find((r) => r.method === "POST")?.body).toEqual({
        kind: "capability",
        title: "Billing system",
        body: "Owns invoices and subscriptions.",
      }),
    );
  });
});
