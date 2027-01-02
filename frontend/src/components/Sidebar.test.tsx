import { cloneElement, isValidElement, type ReactElement } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";

vi.mock("./LibraryPanel", () => ({
  LibraryPanel: () => null,
}));

vi.mock("./StatsStrip", () => ({
  StatsStrip: () => null,
}));

vi.mock("./ui", async () => {
  const actual = await vi.importActual<typeof import("./ui")>("./ui");
  return {
    ...actual,
    Tooltip: ({ label, children }: { label?: unknown; children: ReactElement }) =>
      typeof label === "string" && isValidElement(children)
        ? cloneElement(children, { "data-tooltip": label } as Record<string, unknown>)
        : children,
  };
});

import { Sidebar } from "./Sidebar";
import { ContextMenuHost } from "./common/ContextMenu";
import { resetTabStore, useTabStore } from "../state/TabStore";
import { appCommands, subscribeToAppCommands } from "../state/AppCommands";
import { appStatePayload, jsonResponse } from "../test/appState";
import { resetDisplayStore, useDisplay } from "../state/DisplayStore";
import { useSessionStore } from "../state/SessionStore";
import type { PlanNodeSummary } from "../api/types";

const REPO_ALPHA = "alpha";
const REPO_ALPHA_PATH = "/tmp/alpha";
const META_REPO_ID = "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa";

interface MockState {
  sessions: Array<Record<string, unknown>>;
  repos: Array<Record<string, unknown>>;
  metaRepos: Array<Record<string, unknown>>;
  workspaces: Array<Record<string, unknown>>;
  plans: PlanNodeSummary[];
  secrets: Array<Record<string, unknown>>;
  grantsBySession: Record<string, Array<Record<string, unknown>>>;
  createSessionCalls: Array<unknown>;
  createRepoCalls: Array<unknown>;
  metaRepoCalls: Array<{ method: string; id?: string; body?: unknown }>;
  renameRepoCalls: Array<{ name: string; body: unknown }>;
  deletedRepoRequests: Array<{ name: string; query: string }>;
  deletedIds: string[];
  deletedWorkspaceRequests: Array<{ id: string; query: string }>;
  patches: Array<{ id: string; body: unknown }>;
  unlocks: Array<unknown>;
  revokes: Array<unknown>;
}

function installFetchMock(): MockState {
  const state: MockState = {
    sessions: [],
    repos: [],
    metaRepos: [],
    workspaces: [],
    plans: [],
    secrets: [],
    grantsBySession: {},
    createSessionCalls: [],
    createRepoCalls: [],
    metaRepoCalls: [],
    renameRepoCalls: [],
    deletedRepoRequests: [],
    deletedIds: [],
    deletedWorkspaceRequests: [],
    patches: [],
    unlocks: [],
    revokes: [],
  };

  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo, init?: RequestInit) => {
      const url = typeof input === "string" ? input : (input as Request).url;
      const method = init?.method ?? "GET";
      const jsonResp = jsonResponse;

      if (url === "/api/app-state" && method === "GET") {
        return jsonResp(
          appStatePayload({
            sessions: state.sessions,
            repos: state.repos,
            metaRepos: state.metaRepos,
            workspaces: state.workspaces,
            plans: state.plans,
          }),
        );
      }
      const sessionResponse = handleSessionCreate(state, url, method, init);
      if (sessionResponse) return sessionResponse;
      const metaRepoResponse = handleMetaRepoRequest(state, url, method, init);
      if (metaRepoResponse) return metaRepoResponse;
      if (url.startsWith("/api/workspaces/") && method === "DELETE") {
        const [path, query = ""] = url.split("?");
        const id = path.split("/").pop()!;
        state.workspaces = state.workspaces.filter((w) => w.id !== id);
        state.deletedWorkspaceRequests.push({ id, query });
        return new Response(null, { status: 204 });
      }
      if (
        url.startsWith("/api/sessions/") &&
        url.endsWith("/delete") &&
        method === "POST"
      ) {
        const id = url.split("/")[3]!;
        state.sessions = state.sessions.filter((s) => s.id !== id);
        state.deletedIds.push(id);
        return new Response(null, { status: 204 });
      }
      if (url.startsWith("/api/sessions/") && method === "PATCH") {
        const id = url.split("/").pop()!;
        const body = JSON.parse(init!.body as string);
        state.patches.push({ id, body });
        state.sessions = state.sessions.map((s) =>
          s.id === id ? { ...s, ...body } : s,
        );
        return new Response(null, { status: 204 });
      }
      if (url === "/api/repos" && method === "POST") {
        const body = JSON.parse(init!.body as string);
        state.createRepoCalls.push(body);
        const r = { name: body.name, path: `/tmp/${body.name}` };
        state.repos.push(r);
        return jsonResp(r, 201);
      }
      if (url.match(/^\/api\/repos\/[^/?]+(?:\?.*)?$/) && method === "PATCH") {
        const name = decodeURIComponent(url.split("?")[0].split("/").pop()!);
        const body = JSON.parse(init!.body as string);
        const nextName = body.name;
        state.renameRepoCalls.push({ name, body });
        state.repos = state.repos.map((repo) =>
          repo.name === name
            ? { ...repo, name: nextName, path: `/tmp/${nextName}` }
            : repo,
        );
        state.sessions = state.sessions.map((session) =>
          session.repo === name ? { ...session, repo: nextName } : session,
        );
        state.workspaces = state.workspaces.map((workspace) =>
          workspace.repo_name === name
            ? { ...workspace, repo_name: nextName }
            : workspace,
        );
        return jsonResp({ name: nextName, path: `/tmp/${nextName}` });
      }
      if (url.match(/^\/api\/repos\/[^/?]+(?:\?.*)?$/) && method === "DELETE") {
        const [path, query = ""] = url.split("?");
        const name = decodeURIComponent(path.split("/").pop()!);
        state.repos = state.repos.filter((repo) => repo.name !== name);
        state.deletedRepoRequests.push({ name, query });
        return new Response(null, { status: 204 });
      }
      if (url.match(/^\/api\/repos\/[^/]+\/files/) && method === "GET") {
        return jsonResp({ path: "", entries: [] });
      }
      if (
        (url === "/api/library/references" || url === "/api/library/prompts") &&
        method === "GET"
      ) {
        return jsonResp([]);
      }
      if (url.startsWith("/broker/")) {
        return handleBrokerRequest(state, url, method, init);
      }
      return new Response("", { status: 404 });
    }),
  );
  return state;
}

function handleSessionCreate(
  state: MockState,
  url: string,
  method: string,
  init?: RequestInit,
): Response | null {
  if (url !== "/api/sessions" || method !== "POST") return null;
  const body = JSON.parse(init!.body as string);
  state.createSessionCalls.push(body);
  const metaRepo = state.metaRepos.find(
    (candidate) => candidate.id === body.meta_repo_id,
  );
  const primaryRepoName = metaRepo?.primary_repo_name;
  const repo =
    typeof primaryRepoName === "string" ? primaryRepoName : body.repo;
  const session = {
    id: `00000000-0000-0000-0000-${String(state.sessions.length).padStart(12, "0")}`,
    repo,
    working_dir: body.working_dir ?? `/tmp/${repo}`,
    meta_repo: metaRepo ? { id: metaRepo.id, name: metaRepo.name } : null,
    state: "live",
    created_at: new Date().toISOString(),
    ended_at: null,
    exit_code: null,
    current_session_uuid: null,
    current_session_agent: null,
  };
  state.sessions.push(session);
  return jsonResponse(session, 201);
}

function handleMetaRepoRequest(
  state: MockState,
  url: string,
  method: string,
  init?: RequestInit,
): Response | null {
  if (url === "/api/meta-repos" && method === "POST") {
    const body = JSON.parse(init!.body as string);
    state.metaRepoCalls.push({ method, body });
    const now = new Date().toISOString();
    const metaRepo = {
      id: `aaaaaaaa-aaaa-aaaa-aaaa-${String(state.metaRepos.length).padStart(12, "0")}`,
      name: body.name,
      primary_repo_name: body.primary_repo_name,
      members: body.members.map((repoName: string) => ({
        repo_name: repoName,
        exists: true,
      })),
      created_at: now,
      updated_at: now,
    };
    state.metaRepos.push(metaRepo);
    return jsonResponse(metaRepo, 201);
  }
  const match = url.match(/^\/api\/meta-repos\/([^/]+)$/);
  if (match && method === "PUT") {
    const id = decodeURIComponent(match[1]);
    const body = JSON.parse(init!.body as string);
    state.metaRepoCalls.push({ method, id, body });
    const current = state.metaRepos.find((metaRepo) => metaRepo.id === id)!;
    Object.assign(current, {
      name: body.name,
      primary_repo_name: body.primary_repo_name,
      members: body.members.map((repoName: string) => ({
        repo_name: repoName,
        exists: true,
      })),
    });
    return jsonResponse(current);
  }
  if (match && method === "DELETE") {
    const id = decodeURIComponent(match[1]);
    state.metaRepoCalls.push({ method, id });
    state.metaRepos = state.metaRepos.filter((metaRepo) => metaRepo.id !== id);
    return new Response(null, { status: 204 });
  }
  return null;
}

function handleBrokerRequest(
  state: MockState,
  url: string,
  method: string,
  init?: RequestInit,
): Response {
  if (url === "/broker/v1/secrets" && method === "GET") {
    return jsonResponse(state.secrets);
  }
  if (url.startsWith("/broker/v1/grants?") && method === "GET") {
    const qs = new URLSearchParams(url.split("?")[1]);
    return jsonResponse(
      state.grantsBySession[qs.get("pty_session_id") ?? ""] ?? [],
    );
  }
  const body = JSON.parse(init?.body as string);
  if (method === "POST") {
    state.unlocks.push(body);
    const grant = {
      secret_id: body.secret_id,
      granted_by_sub: "user",
      granted_by_username: null,
      expires_at: new Date(Date.now() + body.ttl_seconds * 1000).toISOString(),
    };
    const current = state.grantsBySession[body.pty_session_id] ?? [];
    state.grantsBySession[body.pty_session_id] = [...current, grant];
    return new Response(null, { status: 201 });
  }
  state.revokes.push(body);
  state.grantsBySession[body.pty_session_id] = (
    state.grantsBySession[body.pty_session_id] ?? []
  ).filter((grant) => grant.secret_id !== body.secret_id);
  return new Response(null, { status: 204 });
}

function workspaceFixture(overrides: Record<string, unknown> = {}) {
  return {
    id: "99999999-9999-9999-9999-999999999999",
    repo_name: REPO_ALPHA,
    kind: "worktree",
    path: "/tmp/workspaces/alpha/99999999-9999-9999-9999-999999999999",
    branch_name: "sulion/alpha/999999999999",
    base_ref: "main",
    base_sha: "aaaaaaaaaaaa",
    merge_target: "main",
    created_by_session_id: null,
    state: "active",
    created_at: new Date(Date.now() - 60_000).toISOString(),
    updated_at: new Date().toISOString(),
    git: {
      revision: 1,
      branch: "sulion/alpha/999999999999",
      uncommitted_count: 0,
      untracked_count: 0,
      last_commit: null,
      recent_commits: [],
      refreshing: false,
      status_error: null,
    },
    ...overrides,
  };
}

function metaRepoFixture(overrides: Record<string, unknown> = {}) {
  return {
    id: META_REPO_ID,
    name: "Ahara platform",
    primary_repo_name: REPO_ALPHA,
    members: [
      { repo_name: REPO_ALPHA, exists: true },
      { repo_name: "beta", exists: true },
    ],
    created_at: "2026-08-09T00:00:00Z",
    updated_at: "2026-08-09T00:00:00Z",
    ...overrides,
  };
}

describe("Sidebar", () => {
  beforeEach(() => {
    useDisplay.getState().setSidebarView("desktop", "full");
  });
  afterEach(() => {
    vi.unstubAllGlobals();
    resetTabStore();
  });

  function setup() {
    return render(
      <>
        <Sidebar />
        <ContextMenuHost />
      </>,
    );
  }

  async function openSessionContextMenu(
    user: ReturnType<typeof userEvent.setup>,
    text: RegExp,
  ) {
    await user.pointer({
      keys: "[MouseRight]",
      target: screen.getByText(text),
    });
  }

  async function openRepoContextMenu(
    user: ReturnType<typeof userEvent.setup>,
    text: string,
  ) {
    await user.pointer({
      keys: "[MouseRight]",
      target: screen.getByText(text),
    });
  }

  async function hoverMenuItem(
    user: ReturnType<typeof userEvent.setup>,
    name: string | RegExp,
  ) {
    const item = await screen.findByRole("menuitem", { name });
    await user.hover(item);
    return item;
  }

  function sessionFixture(id: string, overrides: Record<string, unknown> = {}) {
    return {
      id,
      label: id,
      repo: REPO_ALPHA,
      working_dir: REPO_ALPHA_PATH,
      state: "live",
      created_at: "2026-10-01T00:00:00Z",
      ended_at: null,
      exit_code: null,
      current_session_uuid: null,
      current_session_agent: "codex",
      last_event_at: "2026-10-02T00:00:00Z",
      pinned: false,
      color: null,
      future_prompts_pending_count: 0,
      ...overrides,
    };
  }

  it.each(["open", "sessions", "full"] as const)(
    "uses user name, agent name, then ID in the %s view",
    async (view) => {
      const state = installFetchMock();
      state.repos.push({ name: REPO_ALPHA, path: REPO_ALPHA_PATH });
      const names = [
        {
          id: "11111111-fallback",
          label: null,
          agent_label: null,
          primary: "11111111",
          secondary: null,
        },
        {
          id: "22222222-agent",
          label: null,
          agent_label: "Agent task",
          primary: "Agent task",
          secondary: null,
        },
        {
          id: "33333333-user",
          label: "User task",
          agent_label: null,
          primary: "User task",
          secondary: null,
        },
        {
          id: "44444444-both",
          label: "User primary",
          agent_label: "Agent secondary",
          primary: "User primary",
          secondary: "Agent secondary",
        },
        {
          id: "55555555-blank",
          label: "  ",
          agent_label: " Trimmed task ",
          primary: "Trimmed task",
          secondary: null,
        },
        {
          id: "66666666-same",
          label: "Same task",
          agent_label: " Same task ",
          primary: "Same task",
          secondary: null,
        },
        {
          id: "77777777-task",
          label: null,
          agent_label: "Add tutorial flags",
          agent_task: "Commit and push",
          primary: "Add tutorial flags",
          secondary: "Commit and push",
        },
        {
          id: "88888888-all",
          label: "User over all",
          agent_label: "Hidden focus",
          agent_task: "Run tests",
          primary: "User over all",
          secondary: "Run tests",
        },
      ];
      state.sessions.push(
        ...names.map((name) => sessionFixture(name.id, name)),
      );
      useDisplay.getState().setSidebarView("desktop", view);
      setup();
      await screen.findByText("Agent task");

      for (const name of names) {
        const row = document.querySelector(`[data-session-id="${name.id}"]`)!;
        expect(row.querySelector(".sidebar__session-name")?.textContent).toBe(
          name.primary,
        );
        expect(
          row.querySelector(".sidebar__session-agent-label")?.textContent ??
            null,
        ).toBe(name.secondary);
        if (name.primary !== name.id.slice(0, 8)) {
          expect(row.textContent).not.toContain(name.id.slice(0, 8));
        }
      }
    },
  );

  it("lists plan nodes in the main sidebar with leaf progress, questions, and worker indicators", async () => {
    const state = installFetchMock();
    state.repos.push({ name: REPO_ALPHA, path: REPO_ALPHA_PATH });
    const plans = Array.from({ length: 9 }, (_, depth): PlanNodeSummary => ({
      id: `node-${depth}`,
      repo_name: REPO_ALPHA,
      parent_id: depth ? `node-${depth - 1}` : null,
      position: 1,
      title: depth
        ? `Sub-node ${depth}: investigate regional terrain generation`
        : "World relief: make the built mechanism visible",
      kind: depth === 0 ? "capability" : "task",
      state: depth === 0 ? "active" : "in_progress",
      size: "m",
      assigned_role: null,
      revision: 1,
      is_leaf: depth === 8,
      total_leaves: 12,
      done_leaves: 6,
      blocked_leaves: depth === 8 ? 1 : 0,
      ready_leaves: 2,
      open_questions: depth === 8 ? 2 : 0,
      active_worker:
        depth === 8
          ? {
              pty_id: "pty-worker-1",
              role: "implementer",
              agent: "claude",
              state: "live",
              workspace_id: "ws-1",
              branch_name: "plan/node-8",
              session_uuid: null,
              started_at: "2026-11-06T00:00:00Z",
            }
          : null,
      attached_pty_ids: [],
      updated_at: "2026-11-06T00:00:00Z",
    }));
    state.plans.push(...[...plans].reverse());
    setup();
    const tree = await screen.findByRole("tree", { name: "Plans for alpha" });
    const leaf = within(tree).getByRole("treeitem", { name: plans[8]!.title });
    expect(leaf.getAttribute("aria-level")).toBe("9");
    expect(leaf.closest('[role="group"]')?.parentElement?.getAttribute("aria-label")).toBe(plans[7]!.title);
    expect(within(leaf).getByText("6/12 leaves")).toBeDefined();
    expect(within(leaf).getByText("1 blocked")).toBeDefined();
    expect(within(leaf).getByText("2 questions")).toBeDefined();
    expect(within(leaf).getByText("implementer")).toBeDefined();
    const progress = within(leaf).getByRole("progressbar") as HTMLProgressElement;
    expect(progress.value).toBe(6);
    expect(progress.max).toBe(12);
    const opened: unknown[] = [];
    const unsubscribe = subscribeToAppCommands((command) => {
      if (command.type === "open-plan") opened.push(command);
    });
    const user = userEvent.setup();
    await user.click(within(tree).getByRole("button", { name: `Collapse ${plans[0]!.title}` }));
    expect(within(tree).getAllByRole("treeitem")).toHaveLength(1);
    expect(opened).toEqual([]);
    await act(async () => { await useSessionStore.getState().refresh(); });
    expect(within(tree).getAllByRole("treeitem")).toHaveLength(1);
    await user.click(within(tree).getByRole("button", { name: `Expand ${plans[0]!.title}` }));
    expect(within(tree).getAllByRole("treeitem")).toHaveLength(9);
    await user.click(within(tree).getByText(plans[8]!.title));
    expect(opened).toEqual([{ type: "open-plan", repo: REPO_ALPHA, nodeId: "node-8" }]);
    unsubscribe();
    expect(vi.mocked(fetch).mock.calls.some(([input]) => String(input).startsWith("/api/plan-nodes/"))).toBe(false);
  });

  it("shows only running sessions in Open with stable pin order, collection scope and attention", async () => {
    const state = installFetchMock();
    state.repos.push(
      { name: REPO_ALPHA, path: REPO_ALPHA_PATH },
      { name: "empty", path: "/tmp/empty" },
    );
    state.sessions.push(
      sessionFixture("newest", { created_at: "2026-10-03T00:00:00Z" }),
      sessionFixture("pinned", {
        pinned: true,
        meta_repo: { id: META_REPO_ID, name: "Platform" },
        activity: { state: "needs_input", summary: "Choose a direction" },
        workspace: { kind: "worktree", branch_name: "feature/sidebar" },
        future_prompts_pending_count: 2,
      }),
      sessionFixture("ended", { state: "dead" }),
      sessionFixture("orphan", { state: "orphaned" }),
    );
    useDisplay.getState().setSidebarView("desktop", "open");
    setup();
    await screen.findByText("pinned");
    const rows = () =>
      Array.from(document.querySelectorAll("[data-session-name]")).map((row) =>
        row.getAttribute("data-session-name"),
      );
    expect(rows()).toEqual(["pinned", "newest"]);
    const groups = Array.from(document.querySelectorAll("[data-open-group]"));
    expect(groups.map((group) => group.getAttribute("data-open-group"))).toEqual(
      ["Platform", REPO_ALPHA],
    );
    expect(screen.getByText("Needs input")).toBeDefined();
    expect(screen.getByText("feature/sidebar")).toBeDefined();
    expect(screen.getByLabelText("2 queued future prompts")).toBeDefined();
    expect(
      screen.getAllByLabelText("new activity since last view"),
    ).toHaveLength(2);
    expect(document.querySelector("[data-repo-name]")).toBeNull();
    act(() =>
      useSessionStore.setState((current) => ({
        sessions: current.sessions.map((session) => ({
          ...session,
          last_event_at: "2026-10-04T00:00:00Z",
        })),
      })),
    );
    expect(rows()).toEqual(["pinned", "newest"]);
  });

  it("groups Open by active repo and collapses groups from the header", async () => {
    const state = installFetchMock();
    state.repos.push(
      { name: "zeta", path: "/tmp/zeta" },
      { name: REPO_ALPHA, path: REPO_ALPHA_PATH },
      { name: "idle", path: "/tmp/idle" },
    );
    state.sessions.push(
      sessionFixture("zeta-newest", {
        repo: "zeta",
        created_at: "2026-10-03T00:00:00Z",
      }),
      sessionFixture("alpha-new", { created_at: "2026-10-02T00:00:00Z" }),
      sessionFixture("alpha-pinned", { pinned: true }),
      sessionFixture("idle-ended", { repo: "idle", state: "dead" }),
    );
    useDisplay.getState().setSidebarView("desktop", "open");
    setup();
    await screen.findByText("alpha-pinned");
    const rows = () =>
      Array.from(document.querySelectorAll("[data-session-name]")).map((row) =>
        row.getAttribute("data-session-name"),
      );
    expect(
      Array.from(document.querySelectorAll("[data-open-group]")).map((group) =>
        group.getAttribute("data-open-group"),
      ),
    ).toEqual([REPO_ALPHA, "zeta"]);
    expect(rows()).toEqual(["alpha-pinned", "alpha-new", "zeta-newest"]);

    const user = userEvent.setup();
    const collapse = screen.getByRole("button", { name: "Collapse all repos" });
    await user.click(collapse);
    expect(rows()).toEqual([]);
    expect(collapse.hasAttribute("disabled")).toBe(true);
    const search = screen.getByRole("searchbox", { name: "Search sessions" });
    await user.type(search, "zeta");
    expect(rows()).toEqual(["zeta-newest"]);
    await user.clear(search);
    await user.click(screen.getByRole("button", { name: /^alpha/ }));
    expect(rows()).toEqual(["alpha-pinned", "alpha-new"]);
  });

  it.each(["open", "sessions", "full"] as const)(
    "offers the same header actions in the %s view",
    async (view) => {
      const state = installFetchMock();
      state.repos.push({ name: REPO_ALPHA, path: REPO_ALPHA_PATH });
      state.sessions.push(sessionFixture("running"));
      useDisplay.getState().setSidebarView("desktop", view);
      setup();
      await screen.findByText("running");
      for (const name of [
        "Collapse all repos",
        "New repo",
        "New meta-repository",
      ])
        expect(screen.getByRole("button", { name })).toBeDefined();
    },
  );

  it("keeps grouped sessions compact, searches through collapsed groups, and restores Full", async () => {
    const state = installFetchMock();
    state.repos.push(
      { name: REPO_ALPHA, path: REPO_ALPHA_PATH },
      { name: "beta", path: "/tmp/beta" },
    );
    state.metaRepos.push(metaRepoFixture());
    state.sessions.push(
      sessionFixture("running"),
      sessionFixture("ended", { state: "dead" }),
    );
    state.workspaces.push(workspaceFixture());
    useDisplay.getState().setSidebarView("desktop", "sessions");
    setup();
    await screen.findByText("ended", { selector: ".sidebar__session-name" });
    for (const label of ["Workspaces", "Plans", "Files", "Git"])
      expect(screen.queryByText(label)).toBeNull();
    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: REPO_ALPHA }));
    expect(screen.queryByText("running")).toBeNull();
    await user.type(
      screen.getByRole("searchbox", { name: "Search sessions" }),
      "Ahara running",
    );
    expect(screen.getByText("running")).toBeDefined();
    expect(screen.queryByText("ended")).toBeNull();
    await user.clear(
      screen.getByRole("searchbox", { name: "Search sessions" }),
    );
    expect(screen.queryByText("running")).toBeNull();
    await user.click(screen.getByRole("button", { name: "Full" }));
    expect(screen.queryByText("running")).toBeNull();
    await user.click(screen.getByRole("button", { name: REPO_ALPHA }));
    for (const label of ["Workspaces", "Plans", "Files", "Git"])
      expect(screen.getAllByText(label).length).toBeGreaterThan(0);
  });

  it("starts a session in an empty repo from Open and opens its tabs", async () => {
    const state = installFetchMock();
    state.repos.push({ name: REPO_ALPHA, path: REPO_ALPHA_PATH });
    useDisplay.getState().setSidebarView("desktop", "open");
    setup();
    const user = userEvent.setup();
    await screen.findByText(/No open sessions/);
    await waitFor(() =>
      expect(useSessionStore.getState().repos).toHaveLength(1),
    );
    await user.click(screen.getByRole("button", { name: "New session" }));
    await user.type(
      screen.getByRole("searchbox", { name: "Search repositories" }),
      "alpha",
    );
    await user.click(screen.getByRole("button", { name: "alpha Repository" }));
    await user.click(screen.getByRole("radio", { name: "Codex" }));
    await user.click(screen.getByRole("button", { name: "Spawn" }));
    await waitFor(() => expect(state.createSessionCalls).toHaveLength(1));
    expect(state.createSessionCalls[0]).toEqual({
      repo: REPO_ALPHA,
      workspace_mode: "main",
      launch_agent: "codex",
    });
    expect(screen.queryByRole("dialog", { name: "New session" })).toBeNull();
    expect(
      Object.values(useTabStore.getState().tabs).map((tab) => tab.kind),
    ).toEqual(["terminal", "timeline"]);
  });

  it("offers collection launches in the picker with canonical workspace mode", async () => {
    const state = installFetchMock();
    state.repos.push({ name: REPO_ALPHA, path: REPO_ALPHA_PATH });
    state.metaRepos.push(metaRepoFixture());
    useDisplay.getState().setSidebarView("desktop", "open");
    setup();
    const user = userEvent.setup();
    await waitFor(() =>
      expect(useSessionStore.getState().metaRepos).toHaveLength(1),
    );
    await user.click(screen.getByRole("button", { name: "New session" }));
    await user.click(
      within(screen.getByRole("dialog", { name: "New session" })).getByRole(
        "button",
        { name: "New session in Ahara platform" },
      ),
    );
    expect(screen.queryByRole("checkbox", { name: "Isolated worktree" })).toBeNull();
    await user.click(screen.getByRole("button", { name: "Spawn" }));
    await waitFor(() => expect(state.createSessionCalls).toHaveLength(1));
    expect(state.createSessionCalls[0]).toEqual({
      meta_repo_id: META_REPO_ID,
      workspace_mode: "main",
      launch_agent: "antigravity",
    });
  });

  it("uses the mobile preference and exposes actions without selecting a session", async () => {
    vi.stubGlobal(
      "matchMedia",
      vi.fn((query: string) => ({
        matches: query.includes("max-width"),
        media: query,
        addEventListener: vi.fn(),
        removeEventListener: vi.fn(),
      })),
    );
    const state = installFetchMock();
    state.repos.push({ name: REPO_ALPHA, path: REPO_ALPHA_PATH });
    state.sessions.push(sessionFixture("running"));
    setup();
    const user = userEvent.setup();
    await screen.findByText("running");
    expect(
      screen.getByRole("button", { name: "Open" }).getAttribute("aria-pressed"),
    ).toBe("true");
    await user.click(
      screen.getByRole("button", { name: "Actions for running" }),
    );
    await user.click(screen.getByRole("menuitem", { name: "Pin to top" }));
    await waitFor(() => expect(state.patches).toHaveLength(1));
    expect(Object.values(useTabStore.getState().tabs)).toHaveLength(0);
    await user.click(screen.getByRole("button", { name: "Sessions" }));
    expect(useDisplay.getState().desktopSidebarView).toBe("full");
    expect(useDisplay.getState().mobileSidebarView).toBe("sessions");
    await user.click(screen.getByText("running"));
    expect(
      Object.values(useTabStore.getState().tabs).map((tab) => tab.kind),
    ).toEqual(["timeline"]);
  });

  it("reveals repo navigation from Open without losing its collapsed state", async () => {
    const state = installFetchMock();
    state.repos.push({ name: REPO_ALPHA, path: REPO_ALPHA_PATH });
    state.sessions.push(sessionFixture("running"));
    localStorage.clear();
    resetDisplayStore();
    useDisplay.getState().setSidebarView("desktop", "open");
    setup();
    await screen.findByText("running");
    act(() => {
      useSessionStore.getState().setRepoExpanded(REPO_ALPHA, false);
      appCommands.revealRepo({ repo: REPO_ALPHA });
    });
    expect(useDisplay.getState().desktopSidebarView).toBe("sessions");
    expect(screen.queryByText("running")).toBeNull();
    expect(
      screen
        .getByRole("button", { name: REPO_ALPHA })
        .getAttribute("aria-expanded"),
    ).toBe("false");
  });

  it("renders repo groups and their sessions", async () => {
    const state = installFetchMock();
    state.repos.push({ name: REPO_ALPHA, path: REPO_ALPHA_PATH });
    state.repos.push({ name: "beta", path: "/tmp/beta" });
    state.sessions.push({
      id: "11111111-1111-1111-1111-111111111111",
      repo: REPO_ALPHA,
      working_dir: REPO_ALPHA_PATH,
      state: "live",
      created_at: new Date().toISOString(),
      ended_at: null,
      exit_code: null,
      current_session_uuid: null,
      current_session_agent: null,
    });
    setup();
    await waitFor(() => {
      expect(screen.getByText(REPO_ALPHA)).toBeDefined();
      expect(screen.getByText("beta")).toBeDefined();
    });
    await waitFor(() => {
      expect(screen.getByText(/11111111/)).toBeDefined();
    });
  });

  it("renders meta-repositories above their member repos and keeps collection sessions at the parent", async () => {
    const state = installFetchMock();
    state.repos.push({ name: REPO_ALPHA, path: REPO_ALPHA_PATH });
    state.repos.push({ name: "beta", path: "/tmp/beta" });
    state.repos.push({ name: "gamma", path: "/tmp/gamma" });
    state.metaRepos.push(metaRepoFixture());
    state.sessions.push({
      id: "cccccccc-cccc-cccc-cccc-cccccccccccc",
      repo: REPO_ALPHA,
      working_dir: REPO_ALPHA_PATH,
      meta_repo: { id: META_REPO_ID, name: "Ahara platform" },
      state: "live",
      created_at: new Date().toISOString(),
      ended_at: null,
      exit_code: null,
      current_session_uuid: null,
      current_session_agent: null,
    });

    setup();

    const metaName = await screen.findByText("Ahara platform");
    const metaGroup = metaName.closest("[data-meta-repo-id]");
    expect(metaGroup).not.toBeNull();
    expect(metaGroup?.querySelector('[data-repo-name="alpha"]')).not.toBeNull();
    expect(metaGroup?.querySelector('[data-repo-name="beta"]')).not.toBeNull();
    expect(screen.getByText("Ungrouped")).toBeDefined();
    expect(screen.getByText("gamma")).toBeDefined();
    expect(screen.getAllByText(/cccccccc/)).toHaveLength(1);
    expect(metaGroup?.textContent).toContain("cccccccc");
  });

  it("creates a meta-repository with members and an explicit primary", async () => {
    const state = installFetchMock();
    state.repos.push({ name: REPO_ALPHA, path: REPO_ALPHA_PATH });
    state.repos.push({ name: "beta", path: "/tmp/beta" });
    setup();
    const user = userEvent.setup();

    await screen.findByText(REPO_ALPHA);
    await user.click(screen.getByLabelText("New meta-repository"));
    await user.type(screen.getByLabelText("meta-repository name"), "platform");
    await user.click(screen.getByRole("checkbox", { name: REPO_ALPHA }));
    await user.click(screen.getByRole("checkbox", { name: "beta" }));
    await user.click(screen.getByLabelText("Use beta as primary repository"));
    await user.click(screen.getByRole("button", { name: "Create" }));

    await waitFor(() => expect(state.metaRepoCalls).toHaveLength(1));
    expect(state.metaRepoCalls[0]).toEqual({
      method: "POST",
      body: {
        name: "platform",
        members: [REPO_ALPHA, "beta"],
        primary_repo_name: "beta",
      },
    });
  });

  it("updates a meta-repository with one atomic request", async () => {
    const state = installFetchMock();
    state.repos.push({ name: REPO_ALPHA, path: REPO_ALPHA_PATH });
    state.repos.push({ name: "beta", path: "/tmp/beta" });
    state.repos.push({ name: "gamma", path: "/tmp/gamma" });
    state.metaRepos.push(metaRepoFixture());
    setup();
    const user = userEvent.setup();

    await screen.findByText("Ahara platform");
    await user.click(screen.getByLabelText("Edit Ahara platform"));
    const name = screen.getByLabelText("meta-repository name");
    await user.clear(name);
    await user.type(name, "Platform tools");
    await user.click(screen.getByRole("checkbox", { name: "beta" }));
    await user.click(screen.getByRole("checkbox", { name: "gamma" }));
    await user.click(screen.getByRole("button", { name: "Save" }));

    await waitFor(() => expect(state.metaRepoCalls).toHaveLength(1));
    expect(state.metaRepoCalls[0]).toEqual({
      method: "PUT",
      id: META_REPO_ID,
      body: {
        name: "Platform tools",
        members: [REPO_ALPHA, "gamma"],
        primary_repo_name: REPO_ALPHA,
      },
    });
  });

  it("creates a collection session from a meta-repository", async () => {
    const state = installFetchMock();
    state.repos.push({ name: REPO_ALPHA, path: REPO_ALPHA_PATH });
    state.repos.push({ name: "beta", path: "/tmp/beta" });
    state.metaRepos.push(metaRepoFixture());
    setup();
    const user = userEvent.setup();

    await screen.findByText("Ahara platform");
    await user.click(screen.getByLabelText("New session in Ahara platform"));
    await user.click(screen.getByRole("button", { name: "Spawn" }));

    await waitFor(() => expect(state.createSessionCalls).toHaveLength(1));
    expect(state.createSessionCalls[0]).toEqual({
      meta_repo_id: META_REPO_ID,
      workspace_mode: "main",
      launch_agent: "antigravity",
    });
  });

  it("leaves the Files subsection collapsed when a reveal-file fires while it is closed", async () => {
    const state = installFetchMock();
    state.repos.push({ name: REPO_ALPHA, path: REPO_ALPHA_PATH });
    setup();
    const user = userEvent.setup();
    await waitFor(() => expect(screen.getByText(REPO_ALPHA)).toBeDefined());
    await user.click(screen.getByRole("button", { name: REPO_ALPHA }));

    // The Files label exists in the header, but the tree body should
    // not render until the subsection is opened. Initial state is
    // closed; if the reveal listener wrongly force-opened it, the
    // hidden upload input (only present inside FileTree) would appear.
    expect(screen.queryByText(/show all \(incl\. ignored\)/i)).toBeNull();

    act(() => {
      appCommands.revealFile({ repo: REPO_ALPHA, path: "src/lib.rs" });
    });

    // Files should still be collapsed — the tree body remains absent.
    expect(screen.queryByText(/show all \(incl\. ignored\)/i)).toBeNull();
  });

  it("does not reopen a manually collapsed repo for reveal commands", async () => {
    const state = installFetchMock();
    state.repos.push({ name: REPO_ALPHA, path: REPO_ALPHA_PATH });
    state.sessions.push({
      id: "11111111-1111-1111-1111-111111111111",
      repo: REPO_ALPHA,
      working_dir: REPO_ALPHA_PATH,
      state: "live",
      created_at: new Date().toISOString(),
      ended_at: null,
      exit_code: null,
      current_session_uuid: null,
      current_session_agent: null,
    });
    setup();
    const user = userEvent.setup();

    await waitFor(() => expect(screen.getByText(/11111111/)).toBeDefined());
    await user.click(screen.getByRole("button", { name: REPO_ALPHA }));
    expect(screen.queryByText(/11111111/)).toBeNull();

    act(() => {
      appCommands.revealRepo({ repo: REPO_ALPHA });
      appCommands.revealFile({ repo: REPO_ALPHA, path: "src/lib.rs" });
    });

    expect(screen.queryByText(/11111111/)).toBeNull();
  });

  it("keeps repo collapse state across sidebar remounts", async () => {
    const state = installFetchMock();
    state.repos.push({ name: REPO_ALPHA, path: REPO_ALPHA_PATH });
    state.sessions.push({
      id: "11111111-1111-1111-1111-111111111111",
      repo: REPO_ALPHA,
      working_dir: REPO_ALPHA_PATH,
      state: "live",
      created_at: new Date().toISOString(),
      ended_at: null,
      exit_code: null,
      current_session_uuid: null,
      current_session_agent: null,
    });
    const rendered = setup();
    const user = userEvent.setup();

    await waitFor(() => expect(screen.getByText(/11111111/)).toBeDefined());
    await user.click(screen.getByRole("button", { name: REPO_ALPHA }));
    expect(screen.queryByText(/11111111/)).toBeNull();

    rendered.unmount();
    setup();

    await waitFor(() => expect(screen.getByText(REPO_ALPHA)).toBeDefined());
    expect(screen.queryByText(/11111111/)).toBeNull();
  });

  it("collapses empty repos first, then all repos", async () => {
    const state = installFetchMock();
    state.repos.push({ name: REPO_ALPHA, path: REPO_ALPHA_PATH });
    state.repos.push({ name: "beta", path: "/tmp/beta" });
    state.sessions.push({
      id: "11111111-1111-1111-1111-111111111111",
      repo: REPO_ALPHA,
      working_dir: REPO_ALPHA_PATH,
      state: "live",
      created_at: new Date().toISOString(),
      ended_at: null,
      exit_code: null,
      current_session_uuid: null,
      current_session_agent: null,
    });
    setup();
    const user = userEvent.setup();

    await waitFor(() => expect(screen.getByText(/11111111/)).toBeDefined());
    await user.click(screen.getByRole("button", { name: "beta" }));
    expect(screen.getByText("— no sessions —")).toBeDefined();

    await user.click(
      screen.getByRole("button", { name: "Collapse repos without sessions" }),
    );
    expect(screen.queryByText("— no sessions —")).toBeNull();
    expect(screen.getByText(/11111111/)).toBeDefined();

    await user.click(
      screen.getByRole("button", { name: "Collapse all repos" }),
    );
    expect(screen.queryByText(/11111111/)).toBeNull();
  });

  it("shows the future-prompts badge when the session has queued pending entries", async () => {
    const state = installFetchMock();
    state.repos.push({ name: REPO_ALPHA, path: REPO_ALPHA_PATH });
    state.sessions.push({
      id: "44444444-4444-4444-4444-444444444444",
      repo: REPO_ALPHA,
      working_dir: REPO_ALPHA_PATH,
      state: "live",
      created_at: new Date().toISOString(),
      ended_at: null,
      exit_code: null,
      current_session_uuid: "99999999-9999-9999-9999-999999999999",
      current_session_agent: "claude-code",
      future_prompts_pending_count: 3,
    });
    state.sessions.push({
      id: "55555555-5555-5555-5555-555555555555",
      repo: REPO_ALPHA,
      working_dir: REPO_ALPHA_PATH,
      state: "live",
      created_at: new Date().toISOString(),
      ended_at: null,
      exit_code: null,
      current_session_uuid: null,
      current_session_agent: null,
      future_prompts_pending_count: 0,
    });
    setup();

    const badge = await waitFor(() =>
      screen.getByLabelText("3 queued future prompts"),
    );
    expect(badge.textContent).toContain("3");
    // The second session has 0 queued prompts, so no second badge.
    expect(screen.getAllByTestId("session-future-prompts-badge")).toHaveLength(
      1,
    );
  });

  it("new-session inline form creates a session via the API", async () => {
    const state = installFetchMock();
    state.repos.push({ name: REPO_ALPHA, path: REPO_ALPHA_PATH });
    setup();
    const user = userEvent.setup();

    await waitFor(() => expect(screen.getByText(REPO_ALPHA)).toBeDefined());
    await user.click(screen.getByRole("button", { name: REPO_ALPHA }));

    // Find the "+" button scoped to the alpha group.
    const spawnBtn = screen.getByLabelText("New session in alpha");
    await user.click(spawnBtn);
    const submitBtn = screen.getByRole("button", { name: /spawn/i });
    await user.click(submitBtn);

    await waitFor(() => {
      expect(state.createSessionCalls.length).toBe(1);
    });
    expect(state.createSessionCalls[0]).toEqual({
      repo: REPO_ALPHA,
      workspace_mode: "main",
      launch_agent: "antigravity",
    });
  });

  it("shows isolated workspaces and opens their workspace diff", async () => {
    const state = installFetchMock();
    const workspace = workspaceFixture({
      git: {
        revision: 1,
        branch: "sulion/alpha/999999999999",
        uncommitted_count: 2,
        untracked_count: 1,
        last_commit: null,
        recent_commits: [],
        refreshing: false,
        status_error: null,
      },
    });
    state.repos.push({ name: REPO_ALPHA, path: REPO_ALPHA_PATH });
    state.workspaces.push(workspace);
    setup();
    const user = userEvent.setup();

    const label = await screen.findByText("alpha/999999999999");
    expect(screen.getByText(/2 dirty/)).toBeDefined();
    await user.click(label.closest("button")!);

    const tab = Object.values(useTabStore.getState().tabs).find(
      (item) =>
        item.kind === "diff" &&
        item.repo === REPO_ALPHA &&
        item.workspaceId === workspace.id,
    );
    expect(tab).toBeDefined();
  });

  it("resumes an isolated workspace from its row action", async () => {
    const state = installFetchMock();
    const workspace = workspaceFixture();
    state.repos.push({ name: REPO_ALPHA, path: REPO_ALPHA_PATH });
    state.workspaces.push(workspace);
    setup();
    const user = userEvent.setup();

    await user.click(
      await screen.findByLabelText("Resume workspace alpha/999999999999"),
    );

    await waitFor(() => expect(state.createSessionCalls).toHaveLength(1));
    expect(state.createSessionCalls[0]).toEqual({
      repo: REPO_ALPHA,
      workspace_id: workspace.id,
    });
  });

  it("deletes an isolated workspace from its row action", async () => {
    const state = installFetchMock();
    const workspace = workspaceFixture();
    state.repos.push({ name: REPO_ALPHA, path: REPO_ALPHA_PATH });
    state.workspaces.push(workspace);
    setup();
    const user = userEvent.setup();

    await user.click(
      await screen.findByLabelText("Delete workspace alpha/999999999999"),
    );
    await user.click(await screen.findByRole("button", { name: "Delete" }));

    await waitFor(() =>
      expect(state.deletedWorkspaceRequests).toEqual([
        { id: workspace.id, query: "" },
      ]),
    );
    expect(screen.queryByText("alpha/999999999999")).toBeNull();
  });

  it("force deletes an isolated workspace from the row delete dialog", async () => {
    const state = installFetchMock();
    const workspace = workspaceFixture();
    state.repos.push({ name: REPO_ALPHA, path: REPO_ALPHA_PATH });
    state.workspaces.push(workspace);
    setup();
    const user = userEvent.setup();

    await user.click(
      await screen.findByLabelText("Delete workspace alpha/999999999999"),
    );
    await user.click(
      await screen.findByRole("button", { name: "Force delete" }),
    );

    await waitFor(() =>
      expect(state.deletedWorkspaceRequests).toEqual([
        { id: workspace.id, query: "force=true" },
      ]),
    );
    expect(screen.queryByText("alpha/999999999999")).toBeNull();
  });

  it("force deletes an isolated workspace from its context menu", async () => {
    const state = installFetchMock();
    const workspace = workspaceFixture();
    state.repos.push({ name: REPO_ALPHA, path: REPO_ALPHA_PATH });
    state.workspaces.push(workspace);
    setup();
    const user = userEvent.setup();

    await user.pointer({
      keys: "[MouseRight]",
      target: await screen.findByText("alpha/999999999999"),
    });
    await user.click(
      await screen.findByRole("menuitem", { name: "Force delete workspace" }),
    );
    await user.click(
      await screen.findByRole("button", { name: "Force delete" }),
    );

    await waitFor(() =>
      expect(state.deletedWorkspaceRequests).toEqual([
        { id: workspace.id, query: "force=true" },
      ]),
    );
  });

  it("deletes a session from the shared context menu", async () => {
    const state = installFetchMock();
    state.repos.push({ name: REPO_ALPHA, path: REPO_ALPHA_PATH });
    state.sessions.push({
      id: "22222222-2222-2222-2222-222222222222",
      repo: REPO_ALPHA,
      working_dir: REPO_ALPHA_PATH,
      state: "live",
      created_at: new Date().toISOString(),
      ended_at: null,
      exit_code: null,
      current_session_uuid: null,
      current_session_agent: null,
    });
    setup();
    const user = userEvent.setup();

    await waitFor(() => expect(screen.getByText(/22222222/)).toBeDefined());

    await openSessionContextMenu(user, /22222222/);
    await user.click(screen.getByRole("menuitem", { name: /delete session/i }));

    // ConfirmDialog appears with a red Delete button; click it.
    const confirmBtn = await waitFor(() =>
      screen.getByRole("button", { name: "Delete" }),
    );
    await user.click(confirmBtn);

    await waitFor(() => {
      expect(state.deletedIds.length).toBe(1);
    });
  });

  it("cancelling the delete dialog does not fire DELETE", async () => {
    const state = installFetchMock();
    state.repos.push({ name: REPO_ALPHA, path: REPO_ALPHA_PATH });
    state.sessions.push({
      id: "33333333-3333-3333-3333-333333333333",
      repo: REPO_ALPHA,
      working_dir: REPO_ALPHA_PATH,
      state: "live",
      created_at: new Date().toISOString(),
      ended_at: null,
      exit_code: null,
      current_session_uuid: null,
      current_session_agent: null,
    });
    setup();
    const user = userEvent.setup();

    await waitFor(() => expect(screen.getByText(/33333333/)).toBeDefined());
    await openSessionContextMenu(user, /33333333/);
    await user.click(screen.getByRole("menuitem", { name: /delete session/i }));
    const cancelBtn = await waitFor(() =>
      screen.getByRole("button", { name: "Cancel" }),
    );
    await user.click(cancelBtn);

    // Give any stray requests a moment to fire — none should.
    await new Promise((r) => setTimeout(r, 50));
    expect(state.deletedIds.length).toBe(0);
  });

  it("fires PATCH { pinned: true } on Pin to top from the context menu", async () => {
    const state = installFetchMock();
    state.repos.push({ name: REPO_ALPHA, path: REPO_ALPHA_PATH });
    state.sessions.push({
      id: "44444444-4444-4444-4444-444444444444",
      repo: REPO_ALPHA,
      working_dir: REPO_ALPHA_PATH,
      state: "live",
      created_at: new Date().toISOString(),
      ended_at: null,
      exit_code: null,
      current_session_uuid: null,
      current_session_agent: null,
      last_event_at: null,
      label: null,
      agent_label: "batcher dedupe pass",
      pinned: false,
      color: null,
    });
    setup();
    const user = userEvent.setup();

    await screen.findByText("batcher dedupe pass");
    expect(screen.queryByText(/44444444/)).toBeNull();

    await openSessionContextMenu(user, /batcher dedupe pass/);
    await user.click(screen.getByRole("menuitem", { name: /pin to top/i }));

    await waitFor(() => expect(state.patches.length).toBe(1));
    expect(state.patches[0]).toEqual({
      id: "44444444-4444-4444-4444-444444444444",
      body: { pinned: true },
    });
  });

  it("opens a repo timeline tab from the repo context menu", async () => {
    const state = installFetchMock();
    state.repos.push({ name: REPO_ALPHA, path: REPO_ALPHA_PATH });
    setup();
    const user = userEvent.setup();

    await waitFor(() => expect(screen.getByText(REPO_ALPHA)).toBeDefined());
    await openRepoContextMenu(user, REPO_ALPHA);
    await user.click(
      screen.getByRole("menuitem", { name: /open repo timeline/i }),
    );

    const tab = Object.values(useTabStore.getState().tabs).find(
      (item) => item.kind === "timeline" && item.repo === REPO_ALPHA,
    );
    expect(tab).toBeDefined();
  });

  it("opens the GitHub repo and latest CI run from the repo context menu", async () => {
    const state = installFetchMock();
    state.repos.push({
      name: REPO_ALPHA,
      path: REPO_ALPHA_PATH,
      git: {
        revision: 1,
        branch: "main",
        uncommitted_count: 0,
        untracked_count: 0,
        last_commit: null,
        recent_commits: [],
        refreshing: false,
        status_error: null,
        web_url: "https://github.com/acme/alpha",
        ci: {
          state: "failed",
          updated_at: new Date(Date.now() - 5 * 60_000).toISOString(),
          run_url: "https://github.com/acme/alpha/actions/runs/7",
        },
      },
    });
    const open = vi.fn();
    vi.stubGlobal("open", open);
    setup();
    const user = userEvent.setup();

    const chip = await screen.findByLabelText("CI failed, 5m ago");
    expect(chip.getAttribute("data-ci-state")).toBe("failed");

    await openRepoContextMenu(user, REPO_ALPHA);
    await user.click(screen.getByRole("menuitem", { name: "Go to repo" }));
    expect(open).toHaveBeenLastCalledWith(
      "https://github.com/acme/alpha",
      "_blank",
      "noopener,noreferrer",
    );

    await openRepoContextMenu(user, REPO_ALPHA);
    await user.click(
      screen.getByRole("menuitem", { name: "Open latest CI run" }),
    );
    expect(open).toHaveBeenLastCalledWith(
      "https://github.com/acme/alpha/actions/runs/7",
      "_blank",
      "noopener,noreferrer",
    );
  });

  it("disables Go to repo without a GitHub remote and shows no CI chip", async () => {
    const state = installFetchMock();
    state.repos.push({ name: REPO_ALPHA, path: REPO_ALPHA_PATH });
    setup();
    const user = userEvent.setup();

    await waitFor(() => expect(screen.getByText(REPO_ALPHA)).toBeDefined());
    expect(screen.queryByLabelText(/^CI /)).toBeNull();
    await openRepoContextMenu(user, REPO_ALPHA);
    const item = screen.getByRole("menuitem", { name: "Go to repo" });
    expect((item as HTMLButtonElement).disabled).toBe(true);
    expect(
      screen.queryByRole("menuitem", { name: "Open latest CI run" }),
    ).toBeNull();
  });

  it("renames a repo from the repo context menu", async () => {
    const state = installFetchMock();
    state.repos.push({ name: REPO_ALPHA, path: REPO_ALPHA_PATH });
    setup();
    const user = userEvent.setup();

    await waitFor(() => expect(screen.getByText(REPO_ALPHA)).toBeDefined());
    await openRepoContextMenu(user, REPO_ALPHA);
    await user.click(screen.getByRole("menuitem", { name: "Rename repo" }));

    const input = screen.getByLabelText("Repo name");
    await user.clear(input);
    await user.type(input, "omega{enter}");

    await waitFor(() => expect(state.renameRepoCalls).toHaveLength(1));
    expect(state.renameRepoCalls[0]).toEqual({
      name: REPO_ALPHA,
      body: { name: "omega" },
    });
    await waitFor(() => expect(screen.getByText("omega")).toBeDefined());
    expect(screen.queryByText(REPO_ALPHA)).toBeNull();
  });

  it("deletes a repo from the repo context menu after typing its name", async () => {
    const state = installFetchMock();
    state.repos.push({ name: REPO_ALPHA, path: REPO_ALPHA_PATH });
    setup();
    const user = userEvent.setup();

    await waitFor(() => expect(screen.getByText(REPO_ALPHA)).toBeDefined());
    await openRepoContextMenu(user, REPO_ALPHA);
    await user.click(screen.getByRole("menuitem", { name: "Delete repo" }));

    const confirm = await screen.findByRole("button", { name: "Delete" });
    expect(confirm).toHaveProperty("disabled", true);
    await user.type(
      screen.getByLabelText(`Type ${REPO_ALPHA} to confirm`),
      REPO_ALPHA,
    );
    await user.click(confirm);

    await waitFor(() =>
      expect(state.deletedRepoRequests).toEqual([
        { name: REPO_ALPHA, query: "" },
      ]),
    );
    expect(screen.queryByText(REPO_ALPHA)).toBeNull();
  });

  it("dispatches the future-prompts command from the session context menu", async () => {
    const state = installFetchMock();
    state.repos.push({ name: REPO_ALPHA, path: REPO_ALPHA_PATH });
    state.sessions.push({
      id: "77777777-7777-7777-7777-777777777777",
      repo: REPO_ALPHA,
      working_dir: REPO_ALPHA_PATH,
      state: "live",
      created_at: new Date().toISOString(),
      ended_at: null,
      exit_code: null,
      current_session_uuid: "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa",
      current_session_agent: "codex",
    });
    const seen: Array<unknown> = [];
    const unsubscribe = subscribeToAppCommands((command) => {
      seen.push(command);
    });
    setup();
    const user = userEvent.setup();

    await waitFor(() => expect(screen.getByText(/77777777/)).toBeDefined());
    await openSessionContextMenu(user, /77777777/);
    await user.click(screen.getByRole("menuitem", { name: /future prompts/i }));

    expect(seen).toContainEqual({
      type: "open-future-prompts",
      sessionId: "77777777-7777-7777-7777-777777777777",
    });
    unsubscribe();
  });

  it("enables and revokes a secret grant from the session context menu", async () => {
    const sessionId = "88888888-8888-8888-8888-888888888888";
    const secretId = "claude-api";
    const state = installFetchMock();
    state.repos.push({ name: REPO_ALPHA, path: REPO_ALPHA_PATH });
    state.secrets.push({
      id: secretId,
      description: "Claude",
      scope: "global",
      repo: null,
      env_keys: ["ANTHROPIC_API_KEY"],
      updated_at: "2026-04-24T00:00:00Z",
    });
    state.sessions.push({
      id: sessionId,
      repo: REPO_ALPHA,
      working_dir: REPO_ALPHA_PATH,
      state: "live",
      created_at: new Date().toISOString(),
      ended_at: null,
      exit_code: null,
      current_session_uuid: null,
      current_session_agent: null,
      last_event_at: null,
      label: "secret-session",
      pinned: false,
      color: null,
    });
    setup();
    const user = userEvent.setup();

    await waitFor(() =>
      expect(screen.getByText("secret-session")).toBeDefined(),
    );
    await openSessionContextMenu(user, /secret-session/);
    await hoverMenuItem(user, "Secrets");
    await hoverMenuItem(user, "Enable secret");
    await hoverMenuItem(user, secretId);
    await user.click(await screen.findByRole("menuitem", { name: "10m" }));

    await waitFor(() => expect(state.unlocks).toHaveLength(1));
    expect(state.unlocks).toEqual([
      {
        pty_session_id: sessionId,
        secret_id: secretId,
        ttl_seconds: 600,
      },
    ]);

    await openSessionContextMenu(user, /secret-session/);
    await hoverMenuItem(user, "Secrets");
    await hoverMenuItem(user, "Active secrets");
    await user.click(
      await screen.findByRole("menuitem", {
        name: new RegExp(`${secretId} ·`),
      }),
    );

    await waitFor(() => expect(state.revokes).toHaveLength(1));
    expect(state.revokes).toEqual([
      {
        pty_session_id: sessionId,
        secret_id: secretId,
      },
    ]);
  });

  it("renames a session through the menu", async () => {
    const state = installFetchMock();
    state.repos.push({ name: REPO_ALPHA, path: REPO_ALPHA_PATH });
    state.sessions.push({
      id: "55555555-5555-5555-5555-555555555555",
      repo: REPO_ALPHA,
      working_dir: REPO_ALPHA_PATH,
      state: "live",
      created_at: new Date().toISOString(),
      ended_at: null,
      exit_code: null,
      current_session_uuid: null,
      current_session_agent: null,
      last_event_at: null,
      label: null,
      pinned: false,
      color: null,
    });
    setup();
    const user = userEvent.setup();

    await waitFor(() => expect(screen.getByText(/55555555/)).toBeDefined());

    await openSessionContextMenu(user, /55555555/);
    await user.click(screen.getByRole("menuitem", { name: /rename/i }));

    const input = screen.getByLabelText("Session name");
    await user.clear(input);
    await user.type(input, "deploy-work{enter}");

    await waitFor(() => expect(state.patches.length).toBe(1));
    expect(state.patches[0]).toEqual({
      id: "55555555-5555-5555-5555-555555555555",
      body: { label: "deploy-work" },
    });
    // Label replaces the uuid prefix after the optimistic update.
    await waitFor(() => expect(screen.getByText("deploy-work")).toBeDefined());
  });

  it("picks a colour through the context-menu submenu", async () => {
    const state = installFetchMock();
    state.repos.push({ name: REPO_ALPHA, path: REPO_ALPHA_PATH });
    state.sessions.push({
      id: "66666666-6666-6666-6666-666666666666",
      repo: REPO_ALPHA,
      working_dir: REPO_ALPHA_PATH,
      state: "live",
      created_at: new Date().toISOString(),
      ended_at: null,
      exit_code: null,
      current_session_uuid: null,
      current_session_agent: null,
      last_event_at: null,
      label: null,
      pinned: false,
      color: null,
    });
    setup();
    const user = userEvent.setup();

    await waitFor(() => expect(screen.getByText(/66666666/)).toBeDefined());

    await openSessionContextMenu(user, /66666666/);
    await user.hover(screen.getByRole("menuitem", { name: /colour/i }));
    await waitFor(() =>
      expect(screen.getByRole("menuitem", { name: /emerald/i })).toBeDefined(),
    );
    await user.click(screen.getByRole("menuitem", { name: /emerald/i }));

    await waitFor(() => expect(state.patches.length).toBe(1));
    expect(state.patches[0]).toEqual({
      id: "66666666-6666-6666-6666-666666666666",
      body: { color: "emerald" },
    });
  });

  it("pinned sessions float to the top of their repo group", async () => {
    const state = installFetchMock();
    state.repos.push({ name: REPO_ALPHA, path: REPO_ALPHA_PATH });
    // Newer session, unpinned.
    state.sessions.push({
      id: "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa",
      repo: REPO_ALPHA,
      working_dir: REPO_ALPHA_PATH,
      state: "live",
      created_at: new Date(Date.now()).toISOString(),
      ended_at: null,
      exit_code: null,
      current_session_uuid: null,
      current_session_agent: null,
      last_event_at: null,
      label: null,
      pinned: false,
      color: null,
    });
    // Older session, pinned — should appear first.
    state.sessions.push({
      id: "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb",
      repo: REPO_ALPHA,
      working_dir: REPO_ALPHA_PATH,
      state: "live",
      created_at: new Date(Date.now() - 3_600_000).toISOString(),
      ended_at: null,
      exit_code: null,
      current_session_uuid: null,
      current_session_agent: null,
      last_event_at: null,
      label: "pinned-one",
      pinned: true,
      color: null,
    });
    setup();

    await waitFor(() => {
      expect(screen.getByText("pinned-one")).toBeDefined();
      expect(screen.getByText(/aaaaaaaa/)).toBeDefined();
    });
    const ids = Array.from(
      document.querySelectorAll(".sidebar__session-id"),
    ).map((el) => el.textContent ?? "");
    const pinnedIdx = ids.findIndex((t) => t.includes("pinned-one"));
    const newerIdx = ids.findIndex((t) => t.includes("aaaaaaaa"));
    expect(pinnedIdx).toBeLessThan(newerIdx);
  });

  it("new-repo form POSTs to /api/repos", async () => {
    const state = installFetchMock();
    setup();
    const user = userEvent.setup();

    await waitFor(() =>
      expect(screen.getByText(/no repos yet/i)).toBeDefined(),
    );

    const plus = screen.getByLabelText("New repo");
    await user.click(plus);

    const nameInput = screen.getByPlaceholderText(/repo name/i);
    await user.type(nameInput, "newrepo");
    const createBtn = screen.getByRole("button", { name: /create/i });
    await user.click(createBtn);

    await waitFor(() => {
      expect(state.createRepoCalls.length).toBe(1);
    });
    expect(state.createRepoCalls[0]).toEqual({
      name: "newrepo",
      git_url: undefined,
    });
  });

  it("hard refresh reloads a single repo file tree", async () => {
    let filesCalls = 0;
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: RequestInfo, init?: RequestInit) => {
        const url = typeof input === "string" ? input : (input as Request).url;
        const method = init?.method ?? "GET";
        const jsonResp = jsonResponse;

        if (url === "/api/app-state" && method === "GET") {
          return jsonResp(
            appStatePayload({
              repos: [{ name: REPO_ALPHA, path: REPO_ALPHA_PATH }],
            }),
          );
        }
        if (
          (url === "/api/library/references" ||
            url === "/api/library/prompts") &&
          method === "GET"
        ) {
          return jsonResp([]);
        }
        if (url === "/api/repos/alpha/files" && method === "GET") {
          filesCalls += 1;
          const name = filesCalls === 1 ? "first.txt" : "second.txt";
          return jsonResp({
            path: "",
            entries: [
              {
                name,
                kind: "file",
                size: 1,
                mtime: null,
                dirty: null,
                diff: null,
              },
            ],
          });
        }
        if (url === "/api/repos/alpha/refresh" && method === "POST") {
          return new Response(null, { status: 202 });
        }
        return new Response("", { status: 404 });
      }),
    );

    setup();
    const user = userEvent.setup();

    await waitFor(() => expect(screen.getByText(REPO_ALPHA)).toBeDefined());
    await user.click(screen.getByRole("button", { name: REPO_ALPHA }));
    await user.click(screen.getByRole("button", { name: /files/i }));

    await waitFor(() => {
      expect(screen.getByText("first.txt")).toBeDefined();
    });

    await user.click(screen.getByLabelText("Hard refresh alpha"));

    await waitFor(() => {
      expect(screen.getByText("second.txt")).toBeDefined();
    });
  });

  it("renders headless subagents as non-clickable thin lines under their spawner in Open view and in a separate Subagents section in Full view", async () => {
    const state = installFetchMock();
    state.repos.push({ name: REPO_ALPHA, path: REPO_ALPHA_PATH });
    state.sessions.push(
      {
        id: "parent-pty",
        repo: REPO_ALPHA,
        working_dir: REPO_ALPHA_PATH,
        state: "live",
        created_at: "2026-04-17T10:00:00Z",
        ended_at: null,
        exit_code: null,
        current_session_uuid: "conv-parent",
        current_session_agent: "antigravity",
        last_event_at: null,
        label: "Chief of Staff",
        pinned: false,
        color: null,
        future_prompts_pending_count: 0,
      },
      {
        id: "worker-live",
        repo: REPO_ALPHA,
        working_dir: `${REPO_ALPHA_PATH}-wt`,
        state: "live",
        created_at: "2026-04-17T10:05:00Z",
        ended_at: null,
        exit_code: null,
        current_session_uuid: null,
        current_session_agent: null,
        last_event_at: null,
        label: null,
        pinned: false,
        color: null,
        headless: true,
        spawned_by_pty_id: "parent-pty",
        dispatch_prompt: "Role: implementer\nBuild occlusion handling cleanly.",
        agent_runtime: {
          agent: "antigravity",
          state: "running",
          started_at: "2026-04-17T10:05:00Z",
          ended_at: null,
          exit_code: null,
        },
        current_plan: {
          node_id: "node-1",
          root_id: "root-1",
          root_title: "Product",
          title: "Occlusion pass",
          kind: "task",
          state: "in_progress",
          revision: 1,
          claimed: true,
          total_leaves: 1,
          done_leaves: 0,
          blocked_leaves: 0,
          open_questions: 0,
        },
        future_prompts_pending_count: 0,
      },
      {
        id: "worker-done",
        repo: REPO_ALPHA,
        working_dir: `${REPO_ALPHA_PATH}-wt2`,
        state: "dead",
        created_at: "2026-04-17T09:00:00Z",
        ended_at: "2026-04-17T09:10:00Z",
        exit_code: 0,
        current_session_uuid: null,
        current_session_agent: null,
        last_event_at: null,
        label: "Earlier worker",
        pinned: false,
        color: null,
        headless: true,
        spawned_by_pty_id: "parent-pty",
        dispatch_prompt: "Finished earlier task prompt",
        future_prompts_pending_count: 0,
      },
    );

    setup();
    const user = userEvent.setup();
    await user.click(await screen.findByRole("button", { name: "Open" }));

    // Open view: live subagent renders nested beneath its spawning session; dead subagent is omitted.
    const subagentLine = await screen.findByText("Occlusion pass");
    const subagentEl = subagentLine.closest("[data-headless-subagent='worker-live']");
    expect(subagentEl).not.toBeNull();
    expect(subagentEl?.getAttribute("data-spawned-by")).toBe("parent-pty");
    expect(subagentEl?.closest("button")).toBeNull();
    expect(screen.queryByText("Earlier worker")).toBeNull();

    // Hover tooltip carries the exact prompt the subagent was spawned with.
    const tooltipLabel = subagentEl?.getAttribute("data-tooltip") ?? "";
    expect(tooltipLabel).toContain("Role: implementer");
    expect(tooltipLabel).toContain("Build occlusion handling cleanly.");

    // Clicking the thin line must not select it or open any tabs.
    await user.click(subagentLine);
    expect(useSessionStore.getState().selectedSessionId).toBeNull();
    expect(Object.keys(useTabStore.getState().tabs)).toHaveLength(0);

    // Switch to Full view: dedicated Subagents section lists both live and finished headless workers,
    // separate from normal Sessions, and remains non-clickable.
    await user.click(screen.getByRole("button", { name: "Full" }));
    expect(await screen.findByText("Subagents")).toBeDefined();
    const doneEl = screen
      .getByText("Earlier worker")
      .closest("[data-headless-subagent='worker-done']");
    expect(doneEl?.getAttribute("data-tooltip")).toBe(
      "Finished earlier task prompt",
    );
    await user.click(screen.getByText("Earlier worker"));
    expect(Object.keys(useTabStore.getState().tabs)).toHaveLength(0);
  });
});
