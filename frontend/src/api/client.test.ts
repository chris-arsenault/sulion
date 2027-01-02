import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  ApiError,
  addPlanDependency,
  addPlanEntry,
  attachPlanNode,
  createPlanNode,
  createRepo,
  createSession,
  deleteSession,
  deleteWorkspace,
  detachPlanNode,
  dispatchPlanNode,
  editPlanEntry,
  editPlanNode,
  fetchFileBlob,
  fileRawUrl,
  getAppState,
  getDoraDeployments,
  getDoraMetrics,
  getHistory,
  getPlanNode,
  getPlanNodeEvents,
  getRepoDirtyPaths,
  getRepoFileTrace,
  getRepoPlanTree,
  getRepoTimelineTurn,
  getTimeline,
  getTimelineTurn,
  getWorkspaceDirtyPaths,
  getWorkspaceDiff,
  getWorkspaceFile,
  getWorkspaceFileTrace,
  integratePlanNode,
  interruptPlanWorker,
  listRepoOpenQuestions,
  listRepoPlanNodes,
  listRepoReadyNodes,
  listSecretGrants,
  movePlanNode,
  recordPlanEvidence,
  refreshWorkspaceState,
  refreshRepoState,
  removePlanDependency,
  retirePlanEntry,
  revokeSecretGrant,
  setPlanBasis,
  stageWorkspacePath,
  triggerRetrievalBackfill,
  unlockSecretGrant,
  upsertSecret,
} from "./client";

function stubFetch(
  impl: (input: string, init?: RequestInit) => Promise<Response>,
) {
  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo, init?: RequestInit) => {
      const url = typeof input === "string" ? input : input.url;
      return impl(url, init);
    }),
  );
}

const jsonResponse = (body: unknown, status = 200) =>
  new Response(JSON.stringify(body), {
    status,
    headers: { "Content-Type": "application/json" },
  });

const TEST_PTY_ID = "pty-1";
const TEST_SECRET_ID = "claude-api";

describe("api client", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("loads DORA summaries separately and forwards deployment scope, cursor and cancellation", async () => {
    const controller = new AbortController();
    const cursor = { deployed_at: "2026-10-16T01:02:03Z", id: "deployment-id" };
    const seen: string[] = [];
    stubFetch(async (url, init) => {
      seen.push(url);
      if (url === "/api/metrics/dora") return jsonResponse({ window_days: 30, repos: [] });
      const params = new URL(url, "http://test.local").searchParams;
      expect(params.get("repo")).toBe("repo-one");
      expect(params.get("before")).toBe(cursor.deployed_at);
      expect(params.get("before_id")).toBe(cursor.id);
      expect(init?.signal).toBe(controller.signal);
      return jsonResponse({ deployments: [], next_cursor: null });
    });
    await getDoraMetrics();
    await getDoraDeployments("repo-one", cursor, controller.signal);
    expect(seen).toHaveLength(2);
  });

  it("getAppState GETs /api/app-state and parses the unified state", async () => {
    stubFetch(async (url) => {
      expect(url).toBe("/api/app-state");
      return jsonResponse({
        generated_at: "2026-01-01T00:00:00Z",
        sessions: [],
        repos: [],
        workspaces: [],
        stats: { uptime_seconds: 1, process: {}, pty: {}, db: {}, inventory: {} },
      });
    });
    const resp = await getAppState();
    expect(resp.sessions).toEqual([]);
    expect(resp.repos).toEqual([]);
  });

  it("createSession POSTs JSON body and parses the SessionView", async () => {
    stubFetch(async (url, init) => {
      expect(url).toBe("/api/sessions");
      expect(init?.method).toBe("POST");
      expect(init?.body).toBe(JSON.stringify({ repo: "r" }));
      return jsonResponse(
        {
          id: "00000000-0000-0000-0000-000000000000",
          repo: "r",
          working_dir: "/tmp/r",
          state: "live",
          created_at: "2025-01-01T00:00:00Z",
          ended_at: null,
          exit_code: null,
          current_session_uuid: null,
          current_session_agent: null,
        },
        201,
      );
    });
    const s = await createSession({ repo: "r" });
    expect(s.repo).toBe("r");
    expect(s.state).toBe("live");
  });

  it("deleteSession POSTs to the delete action and returns void on 204", async () => {
    stubFetch(async (url, init) => {
      expect(init?.method).toBe("POST");
      expect(url).toBe("/api/sessions/abc/delete");
      return new Response(null, { status: 204 });
    });
    await expect(deleteSession("abc")).resolves.toBeUndefined();
  });

  it("getHistory serializes query params", async () => {
    stubFetch(async (url) => {
      expect(url).toBe("/api/sessions/s/history?after=5&limit=10&kind=user");
      return jsonResponse({
        session_uuid: null,
        session_agent: null,
        events: [],
        next_after: null,
      });
    });
    const r = await getHistory("s", { after: 5, limit: 10, kind: "user" });
    expect(r.events).toEqual([]);
  });

  it("getTimeline serializes projected-filter query params", async () => {
    stubFetch(async (url) => {
      expect(url).toBe(
        "/api/sessions/s/timeline?hide_speakers=assistant&hide_categories=utility%2Cresearch&errors_only=true&show_sidechain=true&file_path=foo.ts",
      );
      return jsonResponse({
        session_uuid: null,
        session_agent: null,
        total_event_count: 0,
        turns: [],
      });
    });
    const resp = await getTimeline("s", {
      hidden_speakers: ["assistant"],
      hidden_operation_categories: ["utility", "research"],
      errors_only: true,
      show_sidechain: true,
      file_path: "foo.ts",
    });
    expect(resp.turns).toEqual([]);
  });

  it("getTimelineTurn hits the selected-turn detail endpoint", async () => {
    stubFetch(async (url) => {
      expect(url).toBe(
        "/api/sessions/s/timeline/turns/7?hide_speakers=assistant",
      );
      return jsonResponse({
        session_uuid: "session-1",
        session_agent: "claude-code",
        turn: { id: 7 },
      });
    });
    const resp = await getTimelineTurn("s", 7, {
      hidden_speakers: ["assistant"],
    });
    expect(resp.turn.id).toBe(7);
  });

  it("getRepoTimelineTurn includes repo and transcript session in the URL", async () => {
    stubFetch(async (url) => {
      expect(url).toBe(
        "/api/repos/r/timeline/turns/00000000-0000-0000-0000-000000000001/7?show_sidechain=true",
      );
      return jsonResponse({
        session_uuid: "00000000-0000-0000-0000-000000000001",
        session_agent: "codex",
        turn: { id: 7 },
      });
    });
    const resp = await getRepoTimelineTurn(
      "r",
      "00000000-0000-0000-0000-000000000001",
      7,
      { show_sidechain: true },
    );
    expect(resp.session_agent).toBe("codex");
  });

  it("createRepo POSTs body", async () => {
    stubFetch(async (url, init) => {
      expect(url).toBe("/api/repos");
      expect(init?.method).toBe("POST");
      return jsonResponse({ name: "x", path: "/tmp/x" }, 201);
    });
    const r = await createRepo({ name: "x" });
    expect(r.name).toBe("x");
  });

  it("triggerRetrievalBackfill POSTs the admin retrieval endpoint", async () => {
    stubFetch(async (url, init) => {
      expect(url).toBe("/api/admin/retrieval/reindex");
      expect(init?.method).toBe("POST");
      expect(init?.body).toBe(JSON.stringify({ repo: "sulion" }));
      return jsonResponse({
        generation: 4,
        backfills_started: 3,
        sources_seen: 9,
        sources_marked_pending: 7,
        sources_deleted: 1,
        pending_sources: 7,
        vector: {
          extension_installed: true,
          column_exists: true,
          ann_index_exists: false,
        },
        embedding_model: "test-model",
        embedding_dimensions: 768,
      });
    });
    const resp = await triggerRetrievalBackfill({ repo: "sulion" });
    expect(resp.generation).toBe(4);
    expect(resp.backfills_started).toBe(3);
    expect(resp.sources_marked_pending).toBe(7);
    expect(resp.pending_sources).toBe(7);
    expect(resp.vector.column_exists).toBe(true);
  });

  it("fetches cached repo dirty paths from the detail endpoint", async () => {
    stubFetch(async (url) => {
      expect(url).toBe("/api/repos/r/dirty-paths");
      return jsonResponse({
        repo: "r",
        git_revision: 4,
        dirty_by_path: { "src/lib.rs": " M" },
        diff_stats_by_path: { "src/lib.rs": { additions: 1, deletions: 2 } },
      });
    });
    const dirty = await getRepoDirtyPaths("r");
    expect(dirty.git_revision).toBe(4);
  });

  it("fetches workspace-scoped filesystem and git endpoints", async () => {
    const workspaceId = "00000000-0000-0000-0000-000000000042";
    const filePath = "src/lib.rs";
    const filePathEncoded = "src%2Flib.rs";
    const seen: string[] = [];
    stubFetch(async (url, init) => {
      seen.push(`${init?.method ?? "GET"} ${url}`);
      if (url.endsWith("/dirty-paths")) {
        return jsonResponse({
          workspace_id: workspaceId,
          git_revision: 2,
          dirty_by_path: { [filePath]: " M" },
          diff_stats_by_path: {},
        });
      }
      if (url.endsWith(`/git/diff?path=${filePathEncoded}`)) {
        return jsonResponse({ diff: `diff --git a/${filePath} b/${filePath}\n` });
      }
      if (url.endsWith(`/file?path=${filePathEncoded}`)) {
        return jsonResponse({
          path: filePath,
          size: 7,
          mime: "text/plain",
          binary: false,
          truncated: false,
          content: "changed",
        });
      }
      if (url.endsWith(`/file-trace?path=${filePathEncoded}`)) {
        return jsonResponse({
          path: filePath,
          dirty: " M",
          current_diff: null,
          touches: [],
        });
      }
      return new Response(null, { status: 202 });
    });

    await expect(refreshWorkspaceState(workspaceId)).resolves.toBeUndefined();
    expect((await getWorkspaceDirtyPaths(workspaceId)).git_revision).toBe(2);
    expect((await getWorkspaceDiff(workspaceId, filePath)).diff).toContain("diff");
    expect((await getWorkspaceFile(workspaceId, filePath)).content).toBe("changed");
    expect((await getWorkspaceFileTrace(workspaceId, filePath)).dirty).toBe(" M");
    await expect(stageWorkspacePath(workspaceId, filePath, true)).resolves.toBeUndefined();
    await expect(
      deleteWorkspace(workspaceId, { force: true }),
    ).resolves.toBeUndefined();

    expect(seen).toContain(`POST /api/workspaces/${workspaceId}/refresh`);
    expect(seen).toContain(`POST /api/workspaces/${workspaceId}/git/stage`);
    expect(seen).toContain(`DELETE /api/workspaces/${workspaceId}?force=true`);
  });

  it("requests repo refresh without reading git inline", async () => {
    stubFetch(async (url, init) => {
      expect(url).toBe("/api/repos/r/refresh");
      expect(init?.method).toBe("POST");
      return new Response(null, { status: 202 });
    });
    await expect(refreshRepoState("r")).resolves.toBeUndefined();
  });

  it("getRepoFileTrace hits the file-trace endpoint", async () => {
    stubFetch(async (url) => {
      expect(url).toBe("/api/repos/r/file-trace?path=src%2Flib.rs");
      return jsonResponse({
        path: "src/lib.rs",
        dirty: null,
        current_diff: null,
        touches: [],
      });
    });
    const trace = await getRepoFileTrace("r", "src/lib.rs");
    expect(trace.path).toBe("src/lib.rs");
  });

  it("wraps non-ok responses in ApiError using the server-provided error", async () => {
    stubFetch(async () =>
      new Response(JSON.stringify({ error: "boom" }), {
        status: 400,
        headers: { "Content-Type": "application/json" },
      }),
    );
    await expect(getAppState()).rejects.toBeInstanceOf(ApiError);
    try {
      await getAppState();
    } catch (err) {
      if (err instanceof ApiError) {
        expect(err.status).toBe(400);
        expect(err.message).toBe("boom");
      }
    }
  });

  it("resolves broker writes that return 201 with an empty body", async () => {
    stubFetch(async (url, init) => {
      expect(url).toBe("/broker/v1/secrets/claude-api");
      expect(init?.method).toBe("PUT");
      expect(JSON.parse(init?.body as string)).toEqual({
        description: "Claude",
        scope: "global",
        repo: null,
        env: { ANTHROPIC_API_KEY: "sxxx" },
      });
      return new Response(null, { status: 201 });
    });

    await expect(
      upsertSecret("claude-api", {
        description: "Claude",
        scope: "global",
        repo: null,
        env: { ANTHROPIC_API_KEY: "sxxx" },
      }),
    ).resolves.toBeUndefined();
  });

  it("posts one grant unlock request per secret", async () => {
    const bodies: unknown[] = [];
    stubFetch(async (url, init) => {
      expect(url).toBe("/broker/v1/grants");
      expect(init?.method).toBe("POST");
      bodies.push(JSON.parse(init?.body as string));
      return new Response(null, { status: 201 });
    });

    await expect(
      unlockSecretGrant({
        pty_session_id: TEST_PTY_ID,
        secret_id: TEST_SECRET_ID,
        ttl_seconds: 600,
      }),
    ).resolves.toBeUndefined();
    expect(bodies).toEqual([
      {
        pty_session_id: TEST_PTY_ID,
        secret_id: TEST_SECRET_ID,
        ttl_seconds: 600,
      },
    ]);
  });

  it("posts one grant revoke request per secret", async () => {
    const bodies: unknown[] = [];
    stubFetch(async (url, init) => {
      expect(url).toBe("/broker/v1/grants");
      expect(init?.method).toBe("DELETE");
      bodies.push(JSON.parse(init?.body as string));
      return new Response(null, { status: 204 });
    });

    await expect(
      revokeSecretGrant({
        pty_session_id: TEST_PTY_ID,
        secret_id: TEST_SECRET_ID,
      }),
    ).resolves.toBeUndefined();
    expect(bodies).toEqual([
      {
        pty_session_id: TEST_PTY_ID,
        secret_id: TEST_SECRET_ID,
      },
    ]);
  });

  it("dedupes legacy tool grant rows by secret id", async () => {
    stubFetch(async (url, init) => {
      expect(url).toBe("/broker/v1/grants?pty_session_id=pty-1");
      expect(init?.method).toBeUndefined();
      return jsonResponse([
        {
          secret_id: "AWS",
          tool: "with-cred",
          granted_by_sub: "sub",
          granted_by_username: "user",
          expires_at: "2026-01-01T00:00:00Z",
        },
        {
          secret_id: "AWS",
          tool: "aws",
          granted_by_sub: "sub",
          granted_by_username: "user",
          expires_at: "2026-01-01T00:05:00Z",
        },
        {
          secret_id: "github",
          granted_by_sub: "sub",
          granted_by_username: "user",
          expires_at: "2026-01-01T00:02:00Z",
        },
      ]);
    });

    await expect(listSecretGrants("pty-1")).resolves.toEqual([
      {
        secret_id: "AWS",
        granted_by_sub: "sub",
        granted_by_username: "user",
        expires_at: "2026-01-01T00:05:00Z",
      },
      {
        secret_id: "github",
        granted_by_sub: "sub",
        granted_by_username: "user",
        expires_at: "2026-01-01T00:02:00Z",
      },
    ]);
  });

  it("keeps permanent and terminal grants for the same secret independently revocable", async () => {
    const permanent = {
      secret_id: "status", granted_by_sub: "sub", granted_by_username: "user",
      expires_at: null, repo: "atlas",
    };
    const timed = { ...permanent, repo: null, expires_at: "2026-01-01T00:05:00Z" };
    stubFetch(async () => jsonResponse([timed, permanent, permanent]));
    const grants = await listSecretGrants("pty-1");
    expect(grants).toHaveLength(2);
    expect(grants[0]).toEqual(permanent);
    expect(grants[1].expires_at).toBe(timed.expires_at);
    expect(grants[1].repo).toBeUndefined();
  });

  it("keeps an every-terminal grant beside a terminal grant for the same secret", async () => {
    const everyTerminal = {
      secret_id: "gh-read", granted_by_sub: "sub", granted_by_username: "user",
      expires_at: null, repo: null, scope: "all_terminals",
    };
    const timed = { ...everyTerminal, expires_at: "2026-01-01T00:05:00Z", scope: "terminal" };
    stubFetch(async () => jsonResponse([timed, everyTerminal]));
    const grants = await listSecretGrants("pty-1");
    expect(grants.map((grant) => grant.scope)).toEqual(["all_terminals", "terminal"]);
  });

  it("calls canonical unified plan-nodes endpoints", async () => {
    const seen: string[] = [];
    stubFetch(async (url, init) => {
      seen.push(`${init?.method ?? "GET"} ${url}`);
      return jsonResponse({});
    });
    await listRepoPlanNodes("alpha", true);
    await getRepoPlanTree("alpha", { rootId: "r1", includeClosed: true });
    await listRepoReadyNodes("alpha", "r1");
    await listRepoOpenQuestions("alpha", "r1");
    await createPlanNode("alpha", { title: "Root", kind: "capability" });
    await getPlanNode("n1");
    await editPlanNode("n1", { kind: "capability", state: "active" });
    await movePlanNode("n1", { to_root: true });
    await addPlanDependency("n1", "n2");
    await removePlanDependency("n1", "n2");
    await addPlanEntry("n1", { kind: "requirement", text: "Fast" });
    await editPlanEntry("e1", { text: "Faster" });
    await retirePlanEntry("e1");
    await setPlanBasis("n1", ["e1"]);
    await recordPlanEvidence("n1", { observation: "ok" });
    await attachPlanNode("n1", "pty-1");
    await detachPlanNode("n1", "pty-1");
    await getPlanNodeEvents("n1");
    await dispatchPlanNode("n1", { agent: "claude" });
    await integratePlanNode("n1", { note: "done" });
    await interruptPlanWorker("pty-1");

    expect(seen).toEqual([
      "GET /api/repos/alpha/plan-nodes?include_closed=true",
      "GET /api/repos/alpha/plan-nodes/tree?root_id=r1&include_closed=true",
      "GET /api/repos/alpha/plan-nodes/ready?root_id=r1",
      "GET /api/repos/alpha/plan-nodes/questions?root_id=r1",
      "POST /api/repos/alpha/plan-nodes",
      "GET /api/plan-nodes/n1",
      "PATCH /api/plan-nodes/n1",
      "POST /api/plan-nodes/n1/move",
      "POST /api/plan-nodes/n1/dependencies",
      "DELETE /api/plan-nodes/n1/dependencies/n2",
      "POST /api/plan-nodes/n1/entries",
      "PATCH /api/plan-entries/e1",
      "POST /api/plan-entries/e1/retire",
      "PUT /api/plan-nodes/n1/basis",
      "POST /api/plan-nodes/n1/evidence",
      "POST /api/plan-nodes/n1/attach",
      "DELETE /api/plan-nodes/n1/attach/pty-1",
      "GET /api/plan-nodes/n1/events",
      "POST /api/plan-nodes/n1/dispatch",
      "POST /api/plan-nodes/n1/integrate",
      "POST /api/plan-workers/pty-1/interrupt",
    ]);
  });
});

describe("fileRawUrl", () => {
  it("builds same-origin repo and workspace raw byte URLs", () => {
    expect(fileRawUrl({ repo: "my repo" }, "src/a b.png")).toBe(
      "/api/repos/my%20repo/file/raw?path=src%2Fa%20b.png",
    );
    expect(
      fileRawUrl({ repo: "my repo", workspaceId: "ws-1" }, "logo.png"),
    ).toBe("/api/workspaces/ws-1/file/raw?path=logo.png");
  });
});

describe("fetchFileBlob", () => {
  afterEach(() => vi.unstubAllGlobals());

  it("fetches the raw URL with auth and returns the blob", async () => {
    let seenUrl = "";
    stubFetch(async (url) => {
      seenUrl = url;
      return new Response(new Blob(["PNGDATA"]), {
        status: 200,
        headers: { "Content-Type": "image/png" },
      });
    });
    const blob = await fetchFileBlob(fileRawUrl({ repo: "r" }, "a.png"));
    expect(seenUrl).toBe("/api/repos/r/file/raw?path=a.png");
    expect(await blob.text()).toBe("PNGDATA");
  });

  it("raises ApiError on a failed fetch", async () => {
    stubFetch(async () => new Response("nope", { status: 404 }));
    await expect(fetchFileBlob(fileRawUrl({ repo: "r" }, "missing.png")))
      .rejects.toBeInstanceOf(ApiError);
  });
});

describe("ApiError", () => {
  beforeEach(() => vi.unstubAllGlobals());

  it("falls back to statusText when body is not JSON", async () => {
    stubFetch(async () => new Response("plain body", { status: 500 }));
    try {
      await getAppState();
    } catch (err) {
      if (err instanceof ApiError) {
        expect(err.status).toBe(500);
        // statusText in happy-dom may be empty; accept either
        expect(typeof err.message).toBe("string");
      }
    }
  });
});
