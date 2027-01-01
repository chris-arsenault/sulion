// Typed REST client. Stateless — callers do their own caching/polling.
import { getAccessToken, isAuthConfigured } from "../auth/cognito";
import { AuthenticationRequiredError, getAuthGeneration, requireAuthentication } from "../auth/session";
import type { Maybe } from "../lib/types";
import type { GrantedUpload, UploadGrant, UploadIntent, UploadTarget } from "./uploadTypes";
import type {
  BrainAuthority,
  BrainEpisode,
  BrainEpisodeSummary,
  BrainInquiry,
  BrainInquirySummary,
  BrainJobSchedule,
  BrainKind,
  BrainMemory,
  BrainOverview,
  BrainReconciliationCandidate,
  BrainRelatedMemories,
  BrainRevision,
  BrainState,
  HarnessFileEntry,
  RecallVerdict,
} from "./brainTypes";

import type {
  AppStateResponse,
  SaveMetaRepoRequest,
  CreateRepoRequest,
  CreateSessionRequest,
  CreateFuturePromptInput,
  DiffResponse,
  DirListing,
  FileTraceResponse,
  FileResponse,
  FuturePromptEntry,
  FuturePromptListResponse,
  ModelSwitchListResponse,
  SubmittedPromptListResponse,
  HistoryQuery,
  HistoryResponse,
  JobsResponse,
  LibraryEntry,
  LibraryKind,
  MaintenanceStatusView,
  MonitorTimelineRequest,
  MetricsResponse,
  NotificationState,
  NotificationView,
  RetryNotificationResponse,
  DeploymentOutcome,
  DoraDeployment,
  DoraDeploymentCursor,
  DoraDeploymentPage,
  DoraMetricsView,
  MonitorTimelineResponse,
  MetaRepoView,
  CreatePlanEntryInput,
  CreatePlanNodeInput,
  DispatchPlanNodeInput,
  DispatchResult,
  EditPlanEntryInput,
  EditPlanNodeInput,
  IntegratePlanNodeInput,
  IntegrateResult,
  MovePlanNodeInput,
  OpenQuestionView,
  PlanEntryView,
  PlanEventView,
  PlanEvidenceView,
  PlanNodeSummary,
  PlanNodeView,
  PlanTreeNode,
  RecordPlanEvidenceInput,
  RenameRepoRequest,
  RepoDirtyPathsResponse,
  RepoView,
  SaveLibraryInput,
  SessionView,
  AwsChallenge,
  AwsProgress,
  SecretEnvelope,
  SecretGrantMetadata,
  SecretGrantScope,
  SecretMetadata,
  TimelineQuery,
  TimelineSummaryResponse,
  TimelineTurnDetailResponse,
  SessionTurnsResponse,
  UpdateSessionRequest,
  UpdateFuturePromptInput,
  AgentLaunchType,
  WorkerSessionView,
  WorkerStatusView,
  WorkspaceDirtyPathsResponse,
} from "./types";

export class ApiError extends Error {
  constructor(
    public status: number,
    message: string,
  ) {
    super(message);
    this.name = "ApiError";
  }
}

async function parseErrorBody(resp: Response): Promise<string> {
  try {
    const body = await resp.json();
    if (body?.code === "WAF_LFI_BODY") {
      return "Security policy blocked this request (LFI_BODY). Review the submitted text before trying again.";
    }
    if (body && typeof body.error === "string") return body.error;
  } catch {
    // Swallow — not JSON.
  }
  return resp.statusText || `HTTP ${resp.status}`;
}

async function authHeaders(
  generation: number,
  init?: RequestInit,
  opts?: { json?: boolean },
  rejectedToken?: string,
): Promise<Headers> {
  const headers = new Headers(init?.headers);
  if (opts?.json !== false && !headers.has("Content-Type")) {
    headers.set("Content-Type", "application/json");
  }
  if (headers.has("Authorization")) return headers;
  let token: string | null;
  try {
    token = await getAccessToken(rejectedToken ? { rejectedToken } : undefined);
  } catch (error) {
    if (error instanceof AuthenticationRequiredError) {
      requireAuthentication(generation);
      throw new ApiError(401, error.message);
    }
    throw error;
  }
  if (!token && isAuthConfigured()) {
    requireAuthentication(generation);
    throw new ApiError(401, new AuthenticationRequiredError().message);
  }
  if (token && !headers.has("Authorization")) {
    headers.set("Authorization", `Bearer ${token}`);
  }
  return headers;
}

// Posts a form to the Ahara pool's OAuth token endpoint (auth/hosted.ts). It is
// another origin and takes no Sulion credentials.
export function postOAuthTokenForm(tokenUrl: string, form: URLSearchParams): Promise<Response> {
  return fetch(tokenUrl, {
    method: "POST",
    headers: { "content-type": "application/x-www-form-urlencoded" },
    body: form.toString(),
  });
}

export async function authFetch(
  url: string,
  init?: RequestInit,
  opts?: { json?: boolean },
): Promise<Response> {
  init?.signal?.throwIfAborted();
  const generation = getAuthGeneration();
  const headers = await authHeaders(generation, init, opts);
  if (generation !== getAuthGeneration()) {
    throw new ApiError(401, new AuthenticationRequiredError().message);
  }
  let response = await fetch(url, {
    ...init,
    headers,
  });
  if (response.status !== 401 || generation !== getAuthGeneration() || !isAuthConfigured()) return response;
  init?.signal?.throwIfAborted();
  // A 401 from our auth middleware occurs before the handler. Only that
  // explicit rejection is replayed; network errors and server errors are not.
  const token = headers.get("Authorization")?.replace(/^Bearer /, "");
  if (new Headers(init?.headers).has("Authorization")) return response;
  if (token) {
    const freshHeaders = await authHeaders(generation, init, opts, token);
    if (generation !== getAuthGeneration()) return response;
    if (init?.body instanceof ReadableStream) return response;
    response = await fetch(url, { ...init, headers: freshHeaders });
    if (response.status !== 401 || generation !== getAuthGeneration()) return response;
    // Another request may have refreshed again while this response was in flight.
    const currentHeaders = await authHeaders(generation, undefined, opts);
    if (freshHeaders.get("Authorization") !== currentHeaders.get("Authorization")) return response;
  }
  requireAuthentication(generation);
  return response;
}

async function brokerRequest<T>(url: string, init?: RequestInit): Promise<T> {
  const resp = await authFetch(url, init);
  if (!resp.ok) {
    throw new ApiError(resp.status, await parseErrorBody(resp));
  }
  const text = await resp.text();
  if (!text.trim()) {
    return undefined as T;
  }
  return JSON.parse(text) as T;
}


async function request<T>(url: string, init?: RequestInit): Promise<T> {
  const resp = await authFetch(url, init);
  if (!resp.ok) {
    throw new ApiError(resp.status, await parseErrorBody(resp));
  }
  if (resp.status === 204) {
    return undefined as T;
  }
  const text = await resp.text();
  if (!text.trim()) {
    return undefined as T;
  }
  return JSON.parse(text) as T;
}

export function getAppState(): Promise<AppStateResponse> {
  return request<AppStateResponse>("/api/app-state");
}

export function createMetaRepo(body: SaveMetaRepoRequest): Promise<MetaRepoView> {
  return request<MetaRepoView>("/api/meta-repos", {
    method: "POST",
    body: JSON.stringify(body),
  });
}

export function updateMetaRepo(
  id: string,
  body: SaveMetaRepoRequest,
): Promise<MetaRepoView> {
  return request<MetaRepoView>(`/api/meta-repos/${encodeURIComponent(id)}`, {
    method: "PUT",
    body: JSON.stringify(body),
  });
}

export function deleteMetaRepo(id: string): Promise<void> {
  return request<void>(`/api/meta-repos/${encodeURIComponent(id)}`, {
    method: "DELETE",
  });
}

export function approveNodePairing(id: string): Promise<void> {
  return request<void>(`/api/nodes/${id}/approve`, {
    method: "POST",
  });
}

export function createSession(body: CreateSessionRequest): Promise<SessionView> {
  return request<SessionView>("/api/sessions", {
    method: "POST",
    body: JSON.stringify(body),
  });
}

export function deleteSession(id: string): Promise<void> {
  return request<void>(`/api/sessions/${id}/delete`, { method: "POST" });
}

/** Restarts the session's shell on the current toolset, in place. */
export function upgradeSession(id: string): Promise<void> {
  return request<void>(`/api/sessions/${id}/upgrade`, { method: "POST" });
}

export function startSessionAgent(
  id: string,
  agent: AgentLaunchType,
): Promise<void> {
  return request<void>(`/api/sessions/${id}/agent`, {
    method: "POST",
    body: JSON.stringify({ agent }),
  });
}

export function interruptSessionAgent(id: string): Promise<void> {
  return request<void>(`/api/sessions/${id}/agent/interrupt`, {
    method: "POST",
  });
}

/** `force` sends past the prompt gate (harness still starting, or waiting
 * in the terminal). The backend records the submission either way. */
export function sendSessionPrompt(
  id: string,
  text: string,
  options?: { force?: boolean },
): Promise<void> {
  return request<void>(`/api/sessions/${id}/prompt`, {
    method: "POST",
    body: JSON.stringify(options?.force ? { text, force: true } : { text }),
  });
}

/** Update user-facing session metadata. Any field you omit is left
 * unchanged server-side. Pass null for label/color to clear (backend
 * interprets empty string as null). */
export function updateSession(
  id: string,
  body: UpdateSessionRequest,
): Promise<void> {
  // Normalise: null → empty string (backend converts to NULL).
  const payload: Record<string, unknown> = { ...body };
  if (payload.label === null) payload.label = "";
  if (payload.color === null) payload.color = "";
  return request<void>(`/api/sessions/${id}`, {
    method: "PATCH",
    body: JSON.stringify(payload),
  });
}

export function getHistory(
  sessionId: string,
  query: HistoryQuery = {},
): Promise<HistoryResponse> {
  const params = new URLSearchParams();
  if (query.after != null) params.set("after", String(query.after));
  if (query.limit != null) params.set("limit", String(query.limit));
  if (query.kind) params.set("kind", query.kind);
  if (query.session) params.set("session", query.session);
  const qs = params.toString();
  const suffix = qs ? `?${qs}` : "";
  return request<HistoryResponse>(
    `/api/sessions/${sessionId}/history${suffix}`,
  );
}

export function getTimeline(
  sessionId: string,
  query: TimelineQuery = {},
): Promise<TimelineSummaryResponse> {
  const params = new URLSearchParams();
  if (query.session) params.set("session", query.session);
  if (query.hidden_speakers?.length) {
    params.set("hide_speakers", query.hidden_speakers.join(","));
  }
  if (query.hidden_operation_categories?.length) {
    params.set("hide_categories", query.hidden_operation_categories.join(","));
  }
  if (query.errors_only) params.set("errors_only", "true");
  if (query.show_bookkeeping) params.set("show_bookkeeping", "true");
  if (query.show_sidechain) params.set("show_sidechain", "true");
  if (query.file_path) params.set("file_path", query.file_path);
  const qs = params.toString();
  const suffix = qs ? `?${qs}` : "";
  return request<TimelineSummaryResponse>(
    `/api/sessions/${sessionId}/timeline${suffix}`,
  );
}

export function getTimelineTurn(
  sessionId: string,
  turnId: number,
  query: TimelineQuery = {},
  since?: number,
): Promise<TimelineTurnDetailResponse> {
  const params = new URLSearchParams();
  if (query.session) params.set("session", query.session);
  appendTimelineFilterParams(params, query);
  if (since != null) params.set("since", String(since));
  const qs = params.toString();
  const suffix = qs ? `?${qs}` : "";
  return request<TimelineTurnDetailResponse>(
    `/api/sessions/${sessionId}/timeline/turns/${turnId}${suffix}`,
  );
}

export function getRepoTimeline(
  repo: string,
  query: TimelineQuery = {},
): Promise<TimelineSummaryResponse> {
  const params = new URLSearchParams();
  appendTimelineFilterParams(params, query);
  const qs = params.toString();
  const suffix = qs ? `?${qs}` : "";
  return request<TimelineSummaryResponse>(
    `/api/repos/${encodeURIComponent(repo)}/timeline${suffix}`,
  );
}

export function getRepoTimelineTurn(
  repo: string,
  sessionUuid: string,
  turnId: number,
  query: TimelineQuery = {},
  since?: number,
): Promise<TimelineTurnDetailResponse> {
  const params = new URLSearchParams();
  appendTimelineFilterParams(params, query);
  if (since != null) params.set("since", String(since));
  const qs = params.toString();
  const suffix = qs ? `?${qs}` : "";
  return request<TimelineTurnDetailResponse>(
    `/api/repos/${encodeURIComponent(repo)}/timeline/turns/${sessionUuid}/${turnId}${suffix}`,
  );
}

/** A child transcript's turns: a whole spawned session, or the listed
 * sidechain turns of one. */
export function getSessionTurns(
  sessionUuid: string,
  turnIds: Maybe<number[]>,
  query: TimelineQuery = {},
): Promise<SessionTurnsResponse> {
  const params = new URLSearchParams();
  appendTimelineFilterParams(params, query);
  if (turnIds?.length) params.set("ids", turnIds.join(","));
  const qs = params.toString();
  const suffix = qs ? `?${qs}` : "";
  return request<SessionTurnsResponse>(
    `/api/timeline/sessions/${sessionUuid}/turns${suffix}`,
  );
}

export function getMonitorTimeline(
  body: MonitorTimelineRequest,
): Promise<MonitorTimelineResponse> {
  return request<MonitorTimelineResponse>("/api/monitor/timeline", {
    method: "POST",
    body: JSON.stringify(body),
  });
}

export function getMetrics(): Promise<MetricsResponse> {
  return request<MetricsResponse>("/api/metrics");
}

export interface ToolOutcome {
  tool: string;
  outcome: string;
  calls: number;
  tool_total: number;
  examples: Array<{
    session: string;
    turn: number;
    number: number;
    pair: string;
    pty: string | null;
    command: string | null;
    exit_code: string | null;
  }>;
}

export function getToolOutcomes(): Promise<ToolOutcome[]> {
  return request<ToolOutcome[]>("/api/metrics/tool-outcomes");
}

export function updateDeploymentOutcome(id: string, body: DeploymentOutcome): Promise<DoraDeployment> {
  return request<DoraDeployment>(`/api/metrics/deployments/${encodeURIComponent(id)}/outcome`, {
    method: "PUT",
    body: JSON.stringify(body),
  });
}

export function getDoraMetrics(): Promise<DoraMetricsView> {
  return request<DoraMetricsView>("/api/metrics/dora");
}

export function getDoraDeployments(repo?: string, cursor?: DoraDeploymentCursor, signal?: AbortSignal): Promise<DoraDeploymentPage> {
  const params = new URLSearchParams();
  if (repo) params.set("repo", repo);
  if (cursor) {
    params.set("before", cursor.deployed_at);
    params.set("before_id", cursor.id);
  }
  const query = params.toString();
  const suffix = query ? `?${query}` : "";
  return request<DoraDeploymentPage>(`/api/metrics/deployments${suffix}`, { signal });
}

export function getJobs(): Promise<JobsResponse> {
  return request<JobsResponse>("/api/jobs");
}

export function listRepoPlanNodes(
  repo: string,
  includeClosed = false,
): Promise<PlanNodeSummary[]> {
  const query = includeClosed ? "?include_closed=true" : "";
  return request<PlanNodeSummary[]>(
    `/api/repos/${encodeURIComponent(repo)}/plan-nodes${query}`,
  );
}

export function createPlanNode(
  repo: string,
  body: CreatePlanNodeInput,
): Promise<PlanNodeView> {
  return request<PlanNodeView>(
    `/api/repos/${encodeURIComponent(repo)}/plan-nodes`,
    {
      method: "POST",
      body: JSON.stringify(body),
    },
  );
}

export function getRepoPlanTree(
  repo: string,
  opts: { rootId?: string; includeClosed?: boolean } = {},
): Promise<PlanTreeNode[]> {
  const params = new URLSearchParams();
  if (opts.rootId) params.set("root_id", opts.rootId);
  if (opts.includeClosed) params.set("include_closed", "true");
  const qs = params.toString();
  const suffix = qs ? `?${qs}` : "";
  return request<PlanTreeNode[]>(
    `/api/repos/${encodeURIComponent(repo)}/plan-nodes/tree${suffix}`,
  );
}

export function listRepoReadyNodes(
  repo: string,
  rootId?: string,
): Promise<PlanNodeSummary[]> {
  const suffix = rootId ? `?root_id=${encodeURIComponent(rootId)}` : "";
  return request<PlanNodeSummary[]>(
    `/api/repos/${encodeURIComponent(repo)}/plan-nodes/ready${suffix}`,
  );
}

export function listRepoOpenQuestions(
  repo: string,
  rootId?: string,
): Promise<OpenQuestionView[]> {
  const suffix = rootId ? `?root_id=${encodeURIComponent(rootId)}` : "";
  return request<OpenQuestionView[]>(
    `/api/repos/${encodeURIComponent(repo)}/plan-nodes/questions${suffix}`,
  );
}

export function listRepoPlanWorkers(
  repo: string,
  rootId?: string,
): Promise<WorkerSessionView[]> {
  const suffix = rootId ? `?root_id=${encodeURIComponent(rootId)}` : "";
  return request<WorkerSessionView[]>(
    `/api/repos/${encodeURIComponent(repo)}/plan-nodes/workers${suffix}`,
  );
}

export function getPlanNode(id: string): Promise<PlanNodeView> {
  return request<PlanNodeView>(`/api/plan-nodes/${encodeURIComponent(id)}`);
}

export function editPlanNode(
  id: string,
  body: EditPlanNodeInput,
): Promise<PlanNodeView> {
  return request<PlanNodeView>(`/api/plan-nodes/${encodeURIComponent(id)}`, {
    method: "PATCH",
    body: JSON.stringify(body),
  });
}

export function movePlanNode(
  id: string,
  body: MovePlanNodeInput,
): Promise<PlanNodeView> {
  return request<PlanNodeView>(
    `/api/plan-nodes/${encodeURIComponent(id)}/move`,
    {
      method: "POST",
      body: JSON.stringify(body),
    },
  );
}

export function addPlanDependency(
  nodeId: string,
  dependsOnId: string,
): Promise<PlanNodeView> {
  return request<PlanNodeView>(
    `/api/plan-nodes/${encodeURIComponent(nodeId)}/dependencies`,
    {
      method: "POST",
      body: JSON.stringify({ depends_on_id: dependsOnId }),
    },
  );
}

export function removePlanDependency(
  nodeId: string,
  depId: string,
): Promise<PlanNodeView> {
  return request<PlanNodeView>(
    `/api/plan-nodes/${encodeURIComponent(nodeId)}/dependencies/${encodeURIComponent(depId)}`,
    { method: "DELETE" },
  );
}

export function addPlanEntry(
  nodeId: string,
  body: CreatePlanEntryInput,
): Promise<PlanEntryView> {
  return request<PlanEntryView>(
    `/api/plan-nodes/${encodeURIComponent(nodeId)}/entries`,
    {
      method: "POST",
      body: JSON.stringify(body),
    },
  );
}

export function editPlanEntry(
  entryId: string,
  body: EditPlanEntryInput,
): Promise<PlanEntryView> {
  return request<PlanEntryView>(
    `/api/plan-entries/${encodeURIComponent(entryId)}`,
    {
      method: "PATCH",
      body: JSON.stringify(body),
    },
  );
}

export function retirePlanEntry(
  entryId: string,
  supersededBy?: string,
): Promise<PlanEntryView> {
  return request<PlanEntryView>(
    `/api/plan-entries/${encodeURIComponent(entryId)}/retire`,
    {
      method: "POST",
      body: JSON.stringify(supersededBy ? { superseded_by: supersededBy } : {}),
    },
  );
}

export function setPlanBasis(
  nodeId: string,
  entryIds: string[],
): Promise<PlanNodeView> {
  return request<PlanNodeView>(
    `/api/plan-nodes/${encodeURIComponent(nodeId)}/basis`,
    {
      method: "PUT",
      body: JSON.stringify({ entry_ids: entryIds }),
    },
  );
}

export function recordPlanEvidence(
  nodeId: string,
  body: RecordPlanEvidenceInput,
): Promise<PlanEvidenceView> {
  return request<PlanEvidenceView>(
    `/api/plan-nodes/${encodeURIComponent(nodeId)}/evidence`,
    {
      method: "POST",
      body: JSON.stringify(body),
    },
  );
}

export function attachPlanNode(
  nodeId: string,
  ptySessionId: string,
): Promise<PlanNodeView> {
  return request<PlanNodeView>(
    `/api/plan-nodes/${encodeURIComponent(nodeId)}/attach`,
    {
      method: "POST",
      body: JSON.stringify({ pty_session_id: ptySessionId }),
    },
  );
}

export function detachPlanNode(
  nodeId: string,
  ptySessionId: string,
): Promise<PlanNodeView> {
  return request<PlanNodeView>(
    `/api/plan-nodes/${encodeURIComponent(nodeId)}/attach/${encodeURIComponent(ptySessionId)}`,
    { method: "DELETE" },
  );
}

export function getPlanNodeEvents(id: string): Promise<PlanEventView[]> {
  return request<PlanEventView[]>(
    `/api/plan-nodes/${encodeURIComponent(id)}/events`,
  );
}

export function dispatchPlanNode(
  nodeId: string,
  body: DispatchPlanNodeInput,
): Promise<DispatchResult> {
  return request<DispatchResult>(
    `/api/plan-nodes/${encodeURIComponent(nodeId)}/dispatch`,
    {
      method: "POST",
      body: JSON.stringify(body),
    },
  );
}

export function integratePlanNode(
  nodeId: string,
  body: IntegratePlanNodeInput = {},
): Promise<IntegrateResult> {
  return request<IntegrateResult>(
    `/api/plan-nodes/${encodeURIComponent(nodeId)}/integrate`,
    {
      method: "POST",
      body: JSON.stringify(body),
    },
  );
}

export function getPlanWorkerStatus(ptyId: string): Promise<WorkerStatusView> {
  return request<WorkerStatusView>(
    `/api/plan-workers/${encodeURIComponent(ptyId)}`,
  );
}

export function interruptPlanWorker(
  ptyId: string,
): Promise<Record<string, unknown>> {
  return request<Record<string, unknown>>(
    `/api/plan-workers/${encodeURIComponent(ptyId)}/interrupt`,
    { method: "POST" },
  );
}

function appendTimelineFilterParams(
  params: URLSearchParams,
  query: TimelineQuery,
) {
  if (query.hidden_speakers?.length) {
    params.set("hide_speakers", query.hidden_speakers.join(","));
  }
  if (query.hidden_operation_categories?.length) {
    params.set("hide_categories", query.hidden_operation_categories.join(","));
  }
  if (query.errors_only) params.set("errors_only", "true");
  if (query.show_bookkeeping) params.set("show_bookkeeping", "true");
  if (query.show_sidechain) params.set("show_sidechain", "true");
  if (query.file_path) params.set("file_path", query.file_path);
}

export function createRepo(body: CreateRepoRequest): Promise<RepoView> {
  return request<RepoView>("/api/repos", {
    method: "POST",
    body: JSON.stringify(body),
  });
}

export function renameRepo(
  name: string,
  body: RenameRepoRequest,
): Promise<RepoView> {
  return request<RepoView>(`/api/repos/${encodeURIComponent(name)}`, {
    method: "PATCH",
    body: JSON.stringify(body),
  });
}

export function deleteRepo(
  name: string,
  opts: { force?: boolean } = {},
): Promise<void> {
  const qs = new URLSearchParams();
  if (opts.force) qs.set("force", "true");
  const suffix = qs.toString() ? `?${qs}` : "";
  return request<void>(`/api/repos/${encodeURIComponent(name)}${suffix}`, {
    method: "DELETE",
  });
}

export interface ReindexResponse {
  sessions_rebuilt: number;
  events_preserved: number;
  canonical_events_rebuilt: number;
  timeline_sessions_rebuilt: number;
}

export function triggerReindex(): Promise<ReindexResponse> {
  return request<ReindexResponse>("/api/admin/reindex", { method: "POST" });
}

export interface RetrievalBackfillRequest {
  repo?: string;
  agent_session_uuid?: string;
}

export interface RetrievalBackfillResponse {
  generation: number;
  backfills_started: number;
  sources_seen: number;
  sources_marked_pending: number;
  sources_deleted: number;
  pending_sources: number;
  vector: {
    extension_installed: boolean;
    column_exists: boolean;
    ann_index_exists: boolean;
  };
  embedding_model: string;
  embedding_dimensions: number;
}

export function triggerRetrievalBackfill(
  body: RetrievalBackfillRequest = {},
): Promise<RetrievalBackfillResponse> {
  return request<RetrievalBackfillResponse>("/api/admin/retrieval/reindex", {
    method: "POST",
    body: JSON.stringify(body),
  });
}

export function listSecrets(): Promise<SecretMetadata[]> {
  return brokerRequest<SecretMetadata[]>("/broker/v1/secrets");
}

export function revokeBrowserSessions(): Promise<void> {
  return brokerRequest<void>("/broker/v1/session/revoke", {
    method: "POST",
    signal: AbortSignal.timeout(5000),
  });
}

function awsPost<T>(action: string, body: object): Promise<T> {
  return brokerRequest<T>(`/broker/v1/aws/${action}`, {
    method: "POST",
    body: JSON.stringify(body),
  });
}

export const awsLogin = {
  start: (id: string, updated_at?: string, start_url?: string, region?: string) =>
    awsPost<AwsChallenge>("start", { id, updated_at, start_url, region }),
  poll: (attempt: string) => awsPost<AwsProgress>("poll", { attempt }),
  roles: (attempt: string, account_id: string) =>
    awsPost<string[]>("roles", { attempt, account_id }),
  finish: (attempt: string, account_id: string, role_name: string) =>
    awsPost<void>("finish", { attempt, account_id, role_name }),
  cancel: (attempt: string) => awsPost<void>("cancel", { attempt }),
  disconnect: (id: string) => awsPost<void>(`${encodeURIComponent(id)}/disconnect`, {}),
};

export function getSecret(id: string): Promise<SecretEnvelope> {
  return brokerRequest<SecretEnvelope>(`/broker/v1/secrets/${encodeURIComponent(id)}`);
}

export function upsertSecret(id: string, body: SecretEnvelope): Promise<void> {
  return brokerRequest<void>(`/broker/v1/secrets/${encodeURIComponent(id)}`, {
    method: "PUT",
    body: JSON.stringify(body),
  });
}

export function deleteSecret(id: string): Promise<void> {
  return brokerRequest<void>(`/broker/v1/secrets/${encodeURIComponent(id)}`, {
    method: "DELETE",
  });
}

export function listSecretGrants(ptySessionId: string): Promise<SecretGrantMetadata[]> {
  const qs = new URLSearchParams({ pty_session_id: ptySessionId });
  return brokerRequest<SecretGrantMetadata[]>(`/broker/v1/grants?${qs.toString()}`).then(
    dedupeSecretGrants,
  );
}

/** `pty_session_id` is omitted for `all_terminals`, which takes `programs`. */
export async function unlockSecretGrant(body: {
  pty_session_id?: string;
  secret_id: string;
  ttl_seconds?: number;
  scope?: SecretGrantScope;
  programs?: string[];
}): Promise<void> {
  await brokerRequest<void>("/broker/v1/grants", {
    method: "POST",
    body: JSON.stringify(body),
  });
}

export async function revokeSecretGrant(body: {
  pty_session_id?: string;
  secret_id: string;
  scope?: SecretGrantScope;
}): Promise<void> {
  await brokerRequest<void>("/broker/v1/grants", {
    method: "DELETE",
    body: JSON.stringify(body),
  });
}

/// Collapses legacy duplicates within each scope, retaining independent grants.
///
/// The broker keyed grants by tool until migration 0003 dropped the column, and
/// the UI posted one grant per tool name to match. Both sides are single-grant
/// now, but rows written before that remain, and a browser tab open across the
/// change still double-posts. Retire this once neither is possible.
function dedupeSecretGrants(grants: SecretGrantMetadata[]): SecretGrantMetadata[] {
  const latestBySecret = new Map<string, SecretGrantMetadata>();
  for (const grant of grants) {
    const normalized: SecretGrantMetadata = {
      secret_id: grant.secret_id,
      granted_by_sub: grant.granted_by_sub,
      granted_by_username: grant.granted_by_username,
      expires_at: grant.expires_at,
      ...(grant.repo != null ? { repo: grant.repo } : {}),
      ...(grant.scope != null ? { scope: grant.scope } : {}),
      ...(grant.programs != null ? { programs: grant.programs } : {}),
    };
    const key = JSON.stringify([grant.secret_id, grant.scope ?? grant.repo ?? null]);
    const existing = latestBySecret.get(key);
    if (
      !existing ||
      expiryOrder(normalized) > expiryOrder(existing)
    ) {
      latestBySecret.set(key, normalized);
    }
  }
  return [...latestBySecret.values()].sort(
    (left, right) => expiryOrder(right) - expiryOrder(left),
  );
}

function expiryOrder(grant: SecretGrantMetadata): number {
  return grant.expires_at == null ? Number.MAX_SAFE_INTEGER : Date.parse(grant.expires_at);
}

export function getRepoDirtyPaths(name: string): Promise<RepoDirtyPathsResponse> {
  return request<RepoDirtyPathsResponse>(
    `/api/repos/${encodeURIComponent(name)}/dirty-paths`,
  );
}

export function deleteWorkspace(
  id: string,
  opts: { force?: boolean; deleteBranch?: boolean } = {},
): Promise<void> {
  const qs = new URLSearchParams();
  if (opts.force) qs.set("force", "true");
  if (opts.deleteBranch === false) qs.set("delete_branch", "false");
  const suffix = qs.toString() ? `?${qs}` : "";
  return request<void>(`/api/workspaces/${encodeURIComponent(id)}${suffix}`, {
    method: "DELETE",
  });
}

export function getWorkspaceDirtyPaths(
  id: string,
): Promise<WorkspaceDirtyPathsResponse> {
  return request<WorkspaceDirtyPathsResponse>(
    `/api/workspaces/${encodeURIComponent(id)}/dirty-paths`,
  );
}

export function refreshWorkspaceState(id: string): Promise<void> {
  return request<void>(`/api/workspaces/${encodeURIComponent(id)}/refresh`, {
    method: "POST",
  });
}

export function getWorkspaceFile(
  id: string,
  path: string,
): Promise<FileResponse> {
  return request<FileResponse>(
    `/api/workspaces/${encodeURIComponent(id)}/file?path=${encodeURIComponent(path)}`,
  );
}

export function getWorkspaceFileTrace(
  id: string,
  path: string,
): Promise<FileTraceResponse> {
  return request<FileTraceResponse>(
    `/api/workspaces/${encodeURIComponent(id)}/file-trace?path=${encodeURIComponent(path)}`,
  );
}

export function getWorkspaceDiff(
  id: string,
  path?: string,
): Promise<DiffResponse> {
  const qs = path ? `?path=${encodeURIComponent(path)}` : "";
  return request<DiffResponse>(
    `/api/workspaces/${encodeURIComponent(id)}/git/diff${qs}`,
  );
}

export function stageWorkspacePath(
  id: string,
  path: string,
  stage: boolean,
): Promise<void> {
  return request<void>(`/api/workspaces/${encodeURIComponent(id)}/git/stage`, {
    method: "POST",
    body: JSON.stringify({ path, stage }),
  });
}

export function refreshRepoState(name: string): Promise<void> {
  return request<void>(`/api/repos/${encodeURIComponent(name)}/refresh`, {
    method: "POST",
  });
}

export function getRepoFiles(
  name: string,
  path = "",
  all = false,
): Promise<DirListing> {
  const qs = new URLSearchParams();
  if (path) qs.set("path", path);
  if (all) qs.set("all", "true");
  const suffix = qs.toString() ? `?${qs}` : "";
  return request<DirListing>(
    `/api/repos/${encodeURIComponent(name)}/files${suffix}`,
  );
}

export function getRepoFile(name: string, path: string): Promise<FileResponse> {
  return request<FileResponse>(
    `/api/repos/${encodeURIComponent(name)}/file?path=${encodeURIComponent(path)}`,
  );
}

/** Same-origin URL for a file's raw bytes (images, PDFs, downloads). Fetched
 * with the bearer token via {@link fetchFileBlob} — never used as a bare
 * `<img src>`, which couldn't carry auth. Works identically on the LAN and
 * behind the reverse proxy. */
export function fileRawUrl(
  target: { repo: string; workspaceId?: string },
  path: string,
): string {
  const query = `path=${encodeURIComponent(path)}`;
  return target.workspaceId
    ? `/api/workspaces/${encodeURIComponent(target.workspaceId)}/file/raw?${query}`
    : `/api/repos/${encodeURIComponent(target.repo)}/file/raw?${query}`;
}

/** Fetch a file's raw bytes as a Blob using the authenticated fetch path. */
export async function fetchFileBlob(url: string): Promise<Blob> {
  const resp = await authFetch(url, undefined, { json: false });
  if (!resp.ok) {
    throw new ApiError(resp.status, await parseErrorBody(resp));
  }
  return resp.blob();
}

export function getRepoFileTrace(
  name: string,
  path: string,
): Promise<FileTraceResponse> {
  return request<FileTraceResponse>(
    `/api/repos/${encodeURIComponent(name)}/file-trace?path=${encodeURIComponent(path)}`,
  );
}

export function getRepoDiff(name: string, path?: string): Promise<DiffResponse> {
  const qs = path ? `?path=${encodeURIComponent(path)}` : "";
  return request<DiffResponse>(`/api/repos/${encodeURIComponent(name)}/git/diff${qs}`);
}

export function stageRepoPath(
  name: string,
  path: string,
  stage: boolean,
): Promise<void> {
  return request<void>(`/api/repos/${encodeURIComponent(name)}/git/stage`, {
    method: "POST",
    body: JSON.stringify({ path, stage }),
  });
}

/** Upload files via multipart. `path` is the directory under the repo
 * root to drop into; empty for repo root. Returns the first-written
 * absolute path. */
export async function uploadLocalFile(
  target: UploadTarget,
  path: string,
  file: File,
): Promise<{ path: string; size: number }> {
  const form = new FormData();
  form.append("file", file, file.name);
  const qs = path ? `?path=${encodeURIComponent(path)}` : "";
  const resp = await authFetch(
    target.workspaceId
      ? `/api/workspaces/${encodeURIComponent(target.workspaceId)}/upload${qs}`
      : `/api/repos/${encodeURIComponent(target.repo)}/upload${qs}`,
    { method: "POST", body: form },
    { json: false },
  );
  if (!resp.ok) {
    throw new ApiError(resp.status, await parseErrorBody(resp));
  }
  return resp.json();
}

export function createUpload(input: UploadIntent): Promise<GrantedUpload> {
  return request("/api/uploads", { method: "POST", body: JSON.stringify(input) });
}

/** Preserve the existing upload result and interaction across LAN and public access. */
export async function uploadFile(target: UploadTarget, directory: string, file: File): Promise<{ path: string; size: number }> {
  if (file.size > 50 * 1024 * 1024) throw new Error("Files must be 50 MiB or smaller.");
  const publicOrigin = window.__APP_CONFIG__?.publicUploadOrigin;
  if (!publicOrigin || window.location.origin !== publicOrigin) return uploadLocalFile(target, directory, file);

  const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", await file.arrayBuffer()));
  const input: UploadIntent = {
    repo: target.workspaceId ? undefined : target.repo, workspace_id: target.workspaceId,
    directory, filename: file.name, size: file.size, checksum: btoa(String.fromCharCode(...digest)),
  };
  const { id, grant } = await createUpload(input);
  await putStagedFile(grant, file);
  try {
    return await request(`/api/uploads/${id}/complete`, {
      method: "POST", body: JSON.stringify(input), signal: AbortSignal.timeout(270_000),
    });
  } catch (error) {
    if (error instanceof ApiError) throw error;
    throw new Error("The upload response was interrupted. Check the destination before retrying.");
  }
}

/** This bearer capability must never inherit Sulion authentication or cookies. */
export async function putStagedFile(grant: UploadGrant, file: File): Promise<void> {
  let response: Response;
  try {
    response = await fetch(grant.url, {
      method: "PUT", body: file, headers: grant.headers,
      credentials: "omit", redirect: "error", referrerPolicy: "no-referrer",
      signal: AbortSignal.timeout(15 * 60 * 1000),
    });
  } catch {
    // Fetch errors can contain the signed URL; expose only a safe message.
    throw new Error("File transfer was interrupted. Try uploading again.");
  }
  if (!response.ok) {
    throw new ApiError(response.status, `File storage rejected the upload (HTTP ${response.status}).`);
  }
}

// ─── global library ──────────────────────────────────────────────────

export function listLibrary(
  kind: LibraryKind,
): Promise<LibraryEntry[]> {
  return request<LibraryEntry[]>(`/api/library/${kind}`);
}

export function getLibraryEntry(
  kind: LibraryKind,
  slug: string,
): Promise<LibraryEntry> {
  return request<LibraryEntry>(
    `/api/library/${kind}/${encodeURIComponent(slug)}`,
  );
}

export function saveLibraryEntry(
  kind: LibraryKind,
  input: SaveLibraryInput,
  slug?: string,
): Promise<LibraryEntry> {
  const url = slug
    ? `/api/library/${kind}/${encodeURIComponent(slug)}`
    : `/api/library/${kind}`;
  return request<LibraryEntry>(url, {
    method: "PUT",
    body: JSON.stringify(input),
  });
}

export function deleteLibraryEntry(
  kind: LibraryKind,
  slug: string,
): Promise<void> {
  return request<void>(`/api/library/${kind}/${encodeURIComponent(slug)}`, {
    method: "DELETE",
  });
}

// ─── submitted prompts ───────────────────────────────────────────────

export function listSubmittedPrompts(
  sessionId: string,
): Promise<SubmittedPromptListResponse> {
  return request<SubmittedPromptListResponse>(
    `/api/sessions/${sessionId}/submitted-prompts`,
  );
}

export function dismissSubmittedPrompt(
  sessionId: string,
  id: string,
): Promise<void> {
  return request<void>(
    `/api/sessions/${sessionId}/submitted-prompts/${encodeURIComponent(id)}`,
    { method: "DELETE" },
  );
}

export function listModelSwitches(
  sessionId: string,
): Promise<ModelSwitchListResponse> {
  return request<ModelSwitchListResponse>(
    `/api/sessions/${sessionId}/model-switches`,
  );
}

/** Close a model-switch dialog. `adopt` accepts the new model as the one
 * the session should run on; without it the previous model stays the
 * expected one, for a user about to switch back in the terminal. */
export function acknowledgeModelSwitch(
  sessionId: string,
  switchId: string,
  adopt: boolean,
): Promise<void> {
  return request<void>(
    `/api/sessions/${sessionId}/model-switches/${encodeURIComponent(switchId)}/acknowledge`,
    {
      method: "POST",
      body: JSON.stringify({ adopt }),
    },
  );
}

// ─── future prompts ──────────────────────────────────────────────────

export function listFuturePrompts(
  sessionId: string,
): Promise<FuturePromptListResponse> {
  return request<FuturePromptListResponse>(
    `/api/sessions/${sessionId}/future-prompts`,
  );
}

export function createFuturePrompt(
  sessionId: string,
  input: CreateFuturePromptInput,
): Promise<FuturePromptEntry> {
  return request<FuturePromptEntry>(
    `/api/sessions/${sessionId}/future-prompts`,
    {
      method: "PUT",
      body: JSON.stringify(input),
    },
  );
}

export function updateFuturePrompt(
  sessionId: string,
  id: string,
  input: UpdateFuturePromptInput,
): Promise<FuturePromptEntry> {
  return request<FuturePromptEntry>(
    `/api/sessions/${sessionId}/future-prompts/${encodeURIComponent(id)}`,
    {
      method: "PATCH",
      body: JSON.stringify(input),
    },
  );
}

export function deleteFuturePrompt(
  sessionId: string,
  id: string,
): Promise<void> {
  return request<void>(
    `/api/sessions/${sessionId}/future-prompts/${encodeURIComponent(id)}`,
    {
      method: "DELETE",
    },
  );
}

// ─── notifications & maintenance ─────────────────────────────────────

export function listNotifications(opts?: {
  state?: NotificationState;
  repo?: string;
  includeClosed?: boolean;
  limit?: number;
}): Promise<NotificationView[]> {
  const params = new URLSearchParams();
  if (opts?.state) params.set("state", opts.state);
  if (opts?.repo) params.set("repo", opts.repo);
  if (opts?.includeClosed) params.set("include_closed", "true");
  if (opts?.limit != null) params.set("limit", String(opts.limit));
  const qs = params.toString();
  const path = qs ? `/api/notifications?${qs}` : "/api/notifications";
  return request<NotificationView[]>(path);
}

export function updateNotificationState(
  id: string,
  state: NotificationState,
): Promise<NotificationView> {
  return request<NotificationView>(
    `/api/notifications/${encodeURIComponent(id)}/state`,
    {
      method: "POST",
      body: JSON.stringify({ state }),
    },
  );
}

export function retryNotificationBot(
  id: string,
): Promise<RetryNotificationResponse> {
  return request<RetryNotificationResponse>(
    `/api/notifications/${encodeURIComponent(id)}/retry`,
    { method: "POST" },
  );
}

export function getMaintenanceStatus(): Promise<MaintenanceStatusView> {
  return request<MaintenanceStatusView>("/api/maintenance/status");
}

export function setMaintenanceRepoMute(
  repo: string,
  muted: boolean,
  reason?: string,
): Promise<MaintenanceStatusView> {
  return request<MaintenanceStatusView>(
    `/api/maintenance/repos/${encodeURIComponent(repo)}/mute`,
    {
      method: "PUT",
      body: JSON.stringify({ muted, reason }),
    },
  );
}

export function updateMaintenanceRolloutStatus(
  id: string,
  status: "active" | "paused" | "canceled",
  reason?: string,
): Promise<MaintenanceStatusView> {
  return request<MaintenanceStatusView>(
    `/api/maintenance/rollouts/${encodeURIComponent(id)}/status`,
    {
      method: "POST",
      body: JSON.stringify({ status, reason }),
    },
  );
}

// ─── brain ───────────────────────────────────────────────────────────

export function getBrainOverview(): Promise<BrainOverview> {
  return request<BrainOverview>("/brain/v1/overview");
}

export function searchBrainMemories(params?: {
  q?: string;
  repository?: string;
  kind?: BrainKind;
  authority?: BrainAuthority;
  state?: BrainState;
  limit?: number;
}): Promise<BrainRevision[]> {
  const qs = new URLSearchParams();
  if (params?.q) qs.set("q", params.q);
  if (params?.repository) qs.set("repository", params.repository);
  if (params?.kind) qs.set("kind", params.kind);
  if (params?.authority) qs.set("authority", params.authority);
  if (params?.state) qs.set("state", params.state);
  if (params?.limit != null) qs.set("limit", String(params.limit));
  const suffix = qs.toString();
  const path = suffix ? `/brain/v1/memories?${suffix}` : "/brain/v1/memories";
  return request<BrainRevision[]>(path);
}

export function getBrainMemory(id: string): Promise<BrainMemory> {
  return request<BrainMemory>(`/brain/v1/memories/${encodeURIComponent(id)}`);
}

export function getBrainMemoryHistory(id: string): Promise<BrainRevision[]> {
  return request<BrainRevision[]>(
    `/brain/v1/memories/${encodeURIComponent(id)}/revisions`,
  );
}

export function getBrainMemoryRelated(id: string): Promise<BrainRelatedMemories> {
  return request<BrainRelatedMemories>(
    `/brain/v1/memories/${encodeURIComponent(id)}/related`,
  );
}

export function createBrainMemory(input: {
  kind: BrainKind;
  title: string;
  body: string;
  authority: BrainAuthority;
  mandatory?: boolean;
  repository?: string | null;
  applicability?: string[];
  change_reason?: string;
}): Promise<BrainMemory> {
  return request<BrainMemory>("/brain/v1/memories", {
    method: "POST",
    body: JSON.stringify(input),
  });
}

export function reviseBrainMemory(
  id: string,
  input: {
    expected_revision: number;
    kind: BrainKind;
    title: string;
    body: string;
    authority: BrainAuthority;
    mandatory?: boolean;
    repository?: string | null;
    applicability?: string[];
    state?: BrainState;
    change_reason?: string;
  },
): Promise<BrainMemory> {
  return request<BrainMemory>(`/brain/v1/memories/${encodeURIComponent(id)}`, {
    method: "PUT",
    body: JSON.stringify(input),
  });
}

export function linkBrainMemory(
  id: string,
  input: {
    expected_revision: number;
    relation: { kind: string; target_id: string; target_revision: number };
    change_reason?: string;
  },
): Promise<BrainMemory> {
  return request<BrainMemory>(
    `/brain/v1/memories/${encodeURIComponent(id)}/link`,
    {
      method: "POST",
      body: JSON.stringify(input),
    },
  );
}

export function listBrainEpisodes(params?: {
  repository?: string;
  state?: string;
  limit?: number;
}): Promise<BrainEpisodeSummary[]> {
  const qs = new URLSearchParams();
  if (params?.repository) qs.set("repository", params.repository);
  if (params?.state) qs.set("state", params.state);
  if (params?.limit != null) qs.set("limit", String(params.limit));
  const suffix = qs.toString();
  const path = suffix ? `/brain/v1/episodes?${suffix}` : "/brain/v1/episodes";
  return request<BrainEpisodeSummary[]>(path);
}

export function getBrainEpisode(id: string): Promise<BrainEpisode> {
  return request<BrainEpisode>(`/brain/v1/episodes/${encodeURIComponent(id)}`);
}

export function listBrainInquiries(params?: {
  repository?: string;
  status?: string;
  limit?: number;
}): Promise<BrainInquirySummary[]> {
  const qs = new URLSearchParams();
  if (params?.repository) qs.set("repository", params.repository);
  if (params?.status) qs.set("status", params.status);
  if (params?.limit != null) qs.set("limit", String(params.limit));
  const suffix = qs.toString();
  const path = suffix ? `/brain/v1/inquiries?${suffix}` : "/brain/v1/inquiries";
  return request<BrainInquirySummary[]>(path);
}

export function getBrainInquiry(id: string): Promise<BrainInquiry> {
  return request<BrainInquiry>(`/brain/v1/inquiries/${encodeURIComponent(id)}`);
}

export function updateBrainInquiry(
  id: string,
  input: { status?: string; resolution?: string; resolved_memory_id?: string | null },
): Promise<BrainInquiry> {
  return request<BrainInquiry>(`/brain/v1/inquiries/${encodeURIComponent(id)}`, {
    method: "PATCH",
    body: JSON.stringify(input),
  });
}

export function listBrainReconciliationCandidates(): Promise<
  BrainReconciliationCandidate[]
> {
  return request<BrainReconciliationCandidate[]>(
    "/brain/v1/reconciliation/candidates?limit=30",
  );
}

export function markBrainCandidateReviewed(input: {
  left_memory_id: string;
  left_revision: number;
  right_memory_id: string;
  right_revision: number;
  outcome: string;
}): Promise<void> {
  return request<void>("/brain/v1/reconciliation/reviewed", {
    method: "POST",
    body: JSON.stringify(input),
  });
}

export function updateBrainSchedule(
  kind: string,
  input: { paused?: boolean; cadence_hours?: number },
): Promise<BrainJobSchedule> {
  return request<BrainJobSchedule>(
    `/brain/v1/schedules/${encodeURIComponent(kind)}`,
    {
      method: "PUT",
      body: JSON.stringify(input),
    },
  );
}

export function triggerBrainJob(kind: string): Promise<BrainJobSchedule> {
  return request<BrainJobSchedule>(
    `/brain/v1/jobs/${encodeURIComponent(kind)}/run`,
    { method: "POST" },
  );
}

export function recordBrainFeedback(input: {
  memory_id: string;
  revision?: number;
  verdict: RecallVerdict;
  note?: string;
}): Promise<void> {
  return request<void>("/brain/v1/feedback", {
    method: "POST",
    body: JSON.stringify(input),
  });
}

export function listBrainHarnessFiles(repo?: string): Promise<HarnessFileEntry[]> {
  const path = repo
    ? `/brain/v1/harness-files?repo=${encodeURIComponent(repo)}&include_content=true`
    : "/brain/v1/harness-files?include_content=true";
  return request<HarnessFileEntry[]>(path);
}

export function saveBrainHarnessFile(input: {
  scope: "global" | "repository";
  repo_name?: string | null;
  relative_path: string;
  content: string;
}): Promise<void> {
  return request<void>("/brain/v1/harness-files", {
    method: "PUT",
    body: JSON.stringify(input),
  });
}

export function importBrainHarnessFile(input: {
  scope: "global" | "repository";
  repo_name?: string | null;
  relative_path: string;
  harness: string;
  title: string;
  body: string;
  mandatory?: boolean;
}): Promise<BrainMemory> {
  return request<BrainMemory>("/brain/v1/harness-files/import", {
    method: "POST",
    body: JSON.stringify(input),
  });
}

export function publishBrainMemoryToHarnessFile(input: {
  memory_id: string;
  scope: "global" | "repository";
  repo_name?: string | null;
  relative_path: string;
}): Promise<void> {
  return request<void>("/brain/v1/harness-files/publish", {
    method: "POST",
    body: JSON.stringify(input),
  });
}

export interface DevServer {
  id: string;
  name: string;
  repo: string;
  path: string;
  port: number;
  pty: string;
  url: string;
  managed: boolean;
  started: number;
  status: "starting" | "ready" | "stopping";
}

export function listDevServers() {
  return request<{ servers: DevServer[]; proxy: boolean }>("/api/monitor/dev-servers", {
    method: "POST",
    body: JSON.stringify({ action: "list" }),
  });
}

export type DevServerAction = "logs" | "stop" | "restart" | "unregister";

export function controlDevServer(action: DevServerAction, { id, pty }: DevServer) {
  return request<{ logs?: string }>("/api/monitor/dev-servers", {
    method: "POST",
    body: JSON.stringify({ action, id, pty }),
  });
}
