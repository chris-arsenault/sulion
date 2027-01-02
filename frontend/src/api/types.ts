// Mirrors the Rust SessionView in backend/src/routes.rs. Keep in sync
// manually — a small enough surface that codegen would be overkill.

export type SessionState = "live" | "dead" | "deleted" | "orphaned";
export type AgentLaunchType = "claude" | "codex" | "fugu" | "antigravity";
export type AgentRuntimeState = "none" | "starting" | "running" | "exited";
export type SessionActivityState =
  | "shell"
  | "starting"
  | "working"
  | "awaiting_prompt"
  | "needs_input"
  | "blocked"
  | "unknown";

export interface AgentRuntimeMetadata {
  agent: AgentLaunchType | string | null;
  state: AgentRuntimeState;
  started_at: string | null;
  ended_at: string | null;
  exit_code: number | null;
}

export interface AgentSessionMetadata {
  agent: string;
  model: string | null;
  model_provider: string | null;
  reasoning_effort: string | null;
  cli_version: string | null;
  cwd: string | null;
  model_context_window: number | null;
  updated_at: string;
}

export interface AgentSessionUsage {
  input_tokens: number;
  cached_input_tokens: number;
  cache_write_input_tokens: number;
  cache_write_1h_input_tokens: number;
  output_tokens: number;
  reasoning_output_tokens: number;
  total_tokens: number;
  /** Estimated token footprint of the latest model call. */
  context_tokens: number | null;
  model_context_window: number | null;
  observed_at: string;
  updated_at: string;
}

export interface SessionActivity {
  state: SessionActivityState;
  summary: string | null;
  reason: string | null;
  source: "launcher" | "hook" | "ingester" | "agent" | "user" | string;
  confidence: "explicit" | "derived" | "unknown" | string;
  updated_at: string | null;
}

export type NodeKind = "capability" | "task";

export type NodeState =
  | "draft"
  | "active"
  | "ready"
  | "in_progress"
  | "blocked"
  | "done"
  | "canceled";

export const CAPABILITY_STATES: readonly NodeState[] = [
  "draft",
  "active",
  "canceled",
] as const;

export const TASK_STATES: readonly NodeState[] = [
  "draft",
  "ready",
  "in_progress",
  "blocked",
  "done",
  "canceled",
] as const;

export type EntryKind =
  | "requirement"
  | "boundary"
  | "decision"
  | "question"
  | "assumption";

export type BoundaryAttribution =
  | "user_requirement"
  | "user_correction"
  | "agent_proposal";

export type DispatchAgent = "claude" | "codex" | "antigravity";

export interface AppCurrentPlanView {
  node_id: string;
  root_id: string;
  root_title: string;
  title: string;
  kind: NodeKind;
  state: NodeState;
  revision: number;
  claimed: boolean;
  total_leaves: number;
  done_leaves: number;
  blocked_leaves: number;
  open_questions: number;
}

export interface SessionView {
  id: string;
  repo: string;
  working_dir: string;
  workspace?: SessionWorkspaceView | null;
  /** Collection identity when this PTY was launched for a meta-repository. */
  meta_repo?: SessionMetaRepoView | null;
  state: SessionState;
  created_at: string;
  ended_at: string | null;
  exit_code: number | null;
  current_session_uuid: string | null;
  current_session_agent: string | null;
  /** MAX(event.timestamp) for this session's current transcript session.
   * Null when no events have been ingested yet. Drives the sidebar
   * unread-dot indicator. */
  last_event_at: string | null;
  /** Backend-maintained revision for this transcript's projected timeline. */
  timeline_revision?: number;
  /** User-facing name; takes priority over the agent name and ID. */
  label: string | null;
  /** Agent-chosen session focus (`sulion name`). Primary when no user
   * name is set. */
  agent_label?: string | null;
  /** Agent's current task, shown beneath the primary name in the sidebar
   * and Overview. */
  agent_task?: string | null;
  /** Pinned sessions float to the top of their repo group. */
  pinned: boolean;
  /** Palette-constrained colour tag name. */
  color: SessionColor | null;
  /** True for headless/non-interactive dispatched worker sessions that do
   * not belong in the normal Session Overview or open terminal tabs. */
  headless?: boolean;
  /** PTY session that dispatched this headless worker, if any. */
  spawned_by_pty_id?: string | null;
  /** Exact prompt the headless worker was spawned with. */
  dispatch_prompt?: string | null;
  /** PTY-scoped first-class agent process state. */
  agent_runtime?: AgentRuntimeMetadata;
  /** Transcript-derived agent metadata for the currently correlated session. */
  agent_metadata?: AgentSessionMetadata | null;
  /** Transcript-reported cumulative spend and latest context pressure. */
  agent_usage?: AgentSessionUsage | null;
  /** Backend-owned operational state for the live PTY/agent process. */
  activity?: SessionActivity;
  /** Plan node currently attached to this PTY, if any. */
  current_plan?: AppCurrentPlanView | null;
  /** Count of queued `pending` future prompts for the session's
   * currently correlated transcript session. Drives the sidebar
   * future-prompts badge. 0 when there's no correlated session. */
  future_prompts_pending_count: number;
  /** Timeline-submitted prompts that no transcript turn has claimed yet.
   * Drives the prompt-bar badge that opens the submitted-prompts window. */
  unmatched_prompt_count?: number;
  /** Oldest model change the user has not confirmed in the current
   * transcript session. The timeline opens its confirmation dialog on it. */
  pending_model_switch?: ModelSwitchView | null;
}

/** Which transcript record revealed a model change. */
export type ModelSwitchSource =
  | "codex_thread_settings"
  | "codex_turn_context"
  | "claude_fallback"
  | "claude_message"
  | string;

/** Codex's rate-limit snapshot, as it appears in `token_count` records. */
export interface CodexRateLimitWindow {
  used_percent: number;
  window_minutes: number;
  /** Unix seconds. */
  resets_at: number;
}

export interface CodexRateLimits {
  limit_id?: string | null;
  plan_type?: string | null;
  rate_limit_reached_type?: string | null;
  primary?: CodexRateLimitWindow | null;
  secondary?: CodexRateLimitWindow | null;
  credits?: {
    has_credits?: boolean;
    unlimited?: boolean;
    balance?: string | null;
  } | null;
}

/** Whatever the transcript held near a switch that may explain it. The
 * harnesses record no reason; this is the surrounding evidence. */
export interface ModelSwitchContext {
  /** Codex: the last rate-limit snapshot before the switch. */
  rate_limits?: CodexRateLimits | null;
  /** Claude: the `fallback` content block's models. */
  fallback?: { from: string | null; to: string | null } | null;
  /** Claude: per-request iterations, showing the primary attempt and the
   * fallback retry. */
  iterations?: Array<{ type: string | null; model: string | null }> | null;
  service_tier?: string | null;
  model_provider_id?: string | null;
}

export interface ModelSwitchView {
  id: string;
  agent: string;
  source: ModelSwitchSource;
  from_model: string | null;
  to_model: string;
  from_effort: string | null;
  to_effort: string | null;
  turn_id: string | null;
  /** A turn was underway when the change was observed. */
  turn_in_flight: boolean;
  context: ModelSwitchContext;
  observed_at: string;
  /** When the guard's interrupt reached the harness. */
  interrupted_at: string | null;
  interrupt_error: string | null;
}

export interface ModelSwitchRecord extends ModelSwitchView {
  session_uuid: string;
  enforced: boolean;
  detected_at: string;
  acknowledged_at: string | null;
  adopted: boolean | null;
}

export interface ModelSwitchListResponse {
  switches: ModelSwitchRecord[];
}

export interface SessionMetaRepoView {
  id: string;
  name: string;
}

export interface SessionWorkspaceView {
  id: string;
  repo_name: string;
  kind: "main" | "worktree" | string;
  path: string;
  branch_name: string | null;
  base_ref: string | null;
  base_sha: string | null;
  merge_target: string | null;
}

export type SessionColor =
  | "amber"
  | "emerald"
  | "sky"
  | "rose"
  | "violet"
  | "slate"
  | "teal"
  | "fuchsia";

export const SESSION_COLORS: readonly SessionColor[] = [
  "amber",
  "emerald",
  "sky",
  "rose",
  "violet",
  "slate",
  "teal",
  "fuchsia",
] as const;

export interface UpdateSessionRequest {
  label?: string | null;
  pinned?: boolean;
  color?: SessionColor | null;
}

export interface CreateSessionRequest {
  repo?: string;
  meta_repo_id?: string;
  working_dir?: string;
  workspace_id?: string;
  workspace_mode?: "main" | "isolated";
  cols?: number;
  rows?: number;
  /** Resume session id when the backend supports agent-specific resume. */
  resume_session_uuid?: string;
  /** Agent id for `resume_session_uuid`. */
  resume_agent?: string;
  /** Agent to launch immediately in the new PTY. */
  launch_agent?: AgentLaunchType;
}

export interface RepoView {
  name: string;
  path: string;
  exists?: boolean;
  timeline_revision?: number;
  git?: RepoGitSummary | null;
}

export interface MetaRepoMemberView {
  repo_name: string;
  exists: boolean;
}

export interface MetaRepoView {
  id: string;
  name: string;
  primary_repo_name: string;
  members: MetaRepoMemberView[];
  created_at: string;
  updated_at: string;
}

export interface SaveMetaRepoRequest {
  name: string;
  members: string[];
  primary_repo_name: string;
}

export type NodeConnectionState =
  | "pending"
  | "enrolled"
  | "connected"
  | "disconnected";

export interface NodeView {
  id: string;
  display_name: string;
  protocol_version: number | null;
  boot_id: string | null;
  connection_state: NodeConnectionState;
  connected_at: string | null;
  last_heartbeat_at: string | null;
  node_disconnected_at: string | null;
  heartbeat_timeout_seconds: number;
  pending_key_fingerprint: string | null;
}

export interface AppStateResponse {
  generated_at: string;
  /** Optional during rolling upgrades from pre-node control releases. */
  nodes?: NodeView[];
  sessions: SessionView[];
  repos: RepoView[];
  meta_repos?: MetaRepoView[];
  workspaces?: WorkspaceView[];
  plans?: PlanNodeSummary[];
  notifications?: NotificationView[];
  stats: StatsResponse;
}

export type NotificationSeverity = "info" | "warning" | "action_required";
export type NotificationState = "open" | "acknowledged" | "resolved" | "dismissed";

export interface NotificationView {
  id: string;
  kind: string;
  severity: NotificationSeverity | string;
  repo_name: string | null;
  workspace_id: string | null;
  session_uuid: string | null;
  run_url: string | null;
  brain_memory_id: string | null;
  title: string;
  summary: string;
  details_json: Record<string, unknown>;
  dedupe_key: string | null;
  state: NotificationState | string;
  created_at: string;
  updated_at: string;
  resolved_at: string | null;
}

export interface RetryNotificationResponse {
  notification: NotificationView;
  retry_request: {
    id: string;
    bot_kind: string;
    repo_name: string;
    run_url: string | null;
    requested_at: string;
  };
  workspace_cleaned: boolean;
}

export interface RepoEligibilityView {
  repo_name: string;
  path: string;
  github_slug: string | null;
  eligible: boolean;
  reason: string;
  muted: boolean;
  mute_reason: string | null;
  has_live_pty: boolean;
  breaker_tripped: boolean;
  ci_state: string | null;
  ci_branch: string | null;
  ci_run_updated_at: string | null;
  last_deployed_at: string | null;
  head_committed_at: string | null;
}

export interface MaintenanceRunView {
  id: string;
  bot_kind: string;
  repo_name: string;
  trigger_reason: string;
  trigger_key: string;
  workspace_id: string | null;
  cognition_session_uuid: string | null;
  job_id: number | null;
  status: string;
  base_sha: string | null;
  head_sha: string | null;
  pushed_sha: string | null;
  actions_run_url: string | null;
  actions_outcome: string | null;
  blocked_reason: string | null;
  summary: string | null;
  details_json: Record<string, unknown>;
  started_at: string;
  finished_at: string | null;
}

export interface RolloutTargetView {
  rollout_id: string;
  repo_name: string;
  status: string;
  is_canary: boolean;
  run_id: string | null;
  adopted_sha: string | null;
  note: string | null;
  updated_at: string;
}

export interface RolloutView {
  id: string;
  brain_memory_id: string | null;
  source_repo: string;
  source_commit: string | null;
  title: string;
  summary: string;
  instructions: string;
  applicability_tags: string[];
  status: string;
  canary_repo: string | null;
  canary_run_id: string | null;
  canary_verified_at: string | null;
  pause_reason: string | null;
  created_at: string;
  updated_at: string;
  targets: RolloutTargetView[];
}

export interface MaintenanceStatusView {
  daily_pushes_24h: number;
  daily_push_cap: number;
  repos: RepoEligibilityView[];
  recent_runs: MaintenanceRunView[];
  rollouts: RolloutView[];
}

export interface ActiveWorkerSummary {
  pty_id: string;
  role: string | null;
  agent: string | null;
  state: string;
  workspace_id: string | null;
  branch_name: string | null;
  session_uuid: string | null;
  started_at: string;
}

export interface PlanNodeSummary {
  id: string;
  repo_name: string;
  parent_id: string | null;
  position: number;
  title: string;
  kind: NodeKind;
  state: NodeState;
  size: string | null;
  assigned_role: string | null;
  revision: number;
  is_leaf: boolean;
  total_leaves: number;
  done_leaves: number;
  blocked_leaves: number;
  ready_leaves: number;
  open_questions: number;
  active_worker: ActiveWorkerSummary | null;
  attached_pty_ids: string[];
  updated_at: string;
}

export interface PlanTreeNode {
  depth: number;
  root_id: string;
  parent_id: string | null;
  position: number;
  id: string;
  repo_name: string;
  title: string;
  kind: NodeKind;
  state: NodeState;
  size: string | null;
  assigned_role: string | null;
  is_leaf: boolean;
  total_leaves: number;
  done_leaves: number;
  blocked_leaves: number;
  open_questions: number;
  dependency_count: number;
  active_worker: ActiveWorkerSummary | null;
  attached_pty_ids: string[];
  updated_at: string;
}

export interface PlanEntryView {
  id: string;
  node_id: string;
  position: number;
  kind: EntryKind;
  text: string;
  rationale: string | null;
  source: string | null;
  attribution: BoundaryAttribution | null;
  provisional: boolean;
  blocking: boolean;
  answer_entry_id: string | null;
  revision: number;
  retired_at: string | null;
  superseded_by: string | null;
  created_at: string;
  updated_at: string;
}

export interface PlanAncestor {
  id: string;
  title: string;
  kind: NodeKind;
  state: NodeState;
  depth: number;
  revision: number;
  body?: string;
  entries: PlanEntryView[];
}

export interface PlanDependencyView {
  node_id: string;
  title: string;
  kind?: NodeKind;
  state: NodeState;
}

export interface PlanBasisView {
  entry_id: string;
  node_id: string;
  kind: EntryKind;
  text: string;
  recorded_revision: number;
  current_revision: number;
  retired: boolean;
  stale: boolean;
}

export interface PlanEvidenceView {
  id: string;
  node_id: string;
  observation: string;
  reference: string | null;
  node_revision: number;
  ancestor_revisions: Record<string, unknown>;
  actor_kind: string;
  pty_session_id: string | null;
  agent_session_uuid: string | null;
  created_at: string;
}

export interface PlanAttachmentView {
  id: string;
  node_id: string;
  pty_session_id: string;
  agent_session_uuid: string | null;
  workspace_id: string | null;
  claimed: boolean;
  attached_at: string;
  detached_at: string | null;
}

export interface PlanWorktreeView {
  workspace_id: string;
  branch_name: string | null;
  path: string;
  state: string;
  merge_target: string | null;
}

export interface NodeDiagramView {
  workspace_id: string;
  room_id: string;
  title: string;
  object_id: string;
  url: string;
}

export interface PlanNodeView {
  id: string;
  repo_name: string;
  parent_id: string | null;
  root_id: string;
  depth: number;
  position: number;
  title: string;
  kind: NodeKind;
  body: string;
  acceptance: string;
  size: string | null;
  state: NodeState;
  blocked_reason: string | null;
  assigned_role: string | null;
  superseded_by: string | null;
  revision: number;
  is_leaf: boolean;
  dispatchable: boolean;
  needs_review: boolean;
  started_at: string | null;
  completed_at: string | null;
  created_at: string;
  updated_at: string;
  ancestors: PlanAncestor[];
  entries: PlanEntryView[];
  basis: PlanBasisView[];
  dependencies: PlanDependencyView[];
  dependents: PlanDependencyView[];
  evidence: PlanEvidenceView[];
  diagrams?: NodeDiagramView[];
  children: PlanNodeSummary[];
  attachments: PlanAttachmentView[];
  worktree: PlanWorktreeView | null;
}

export interface OpenQuestionView {
  entry: PlanEntryView;
  node_title: string;
  ancestor_titles: string[];
}

export interface PlanEventView {
  id: number;
  node_id: string;
  event_type: string;
  actor_kind: string;
  pty_session_id: string | null;
  agent_session_uuid: string | null;
  from_state: string | null;
  to_state: string | null;
  note: string | null;
  from_title: string | null;
  to_title: string | null;
  node_revision?: number | null;
  change_detail?: Record<string, unknown> | null;
  created_at: string;
}

export interface DispatchResult {
  pty_id: string;
  workspace_id: string;
  branch_name: string;
  node_id: string;
  agent: DispatchAgent;
  role: string | null;
}

export interface WorkerSessionView {
  pty_id: string;
  repo: string;
  node_id: string | null;
  node_title: string | null;
  role: string | null;
  agent: string | null;
  state: string;
  exit_code: number | null;
  workspace_id: string | null;
  branch_name: string | null;
  started_at: string;
  ended_at: string | null;
  session_uuid: string | null;
}

export interface WorkerStatusView {
  session: WorkerSessionView;
  activity: Record<string, unknown> | null;
  operations: Array<Record<string, unknown>>;
  latest_turn: Record<string, unknown> | null;
}

export interface IntegrateResult {
  node_id: string;
  merged_branch: string;
  target_branch: string;
  merge_commit: string;
  workspace_deleted: boolean;
  node_state: NodeState;
}

export interface CreatePlanNodeInput {
  parent_id?: string | null;
  title: string;
  kind?: NodeKind;
  body?: string;
  acceptance?: string;
  size?: string | null;
  state?: NodeState;
  assigned_role?: string | null;
  note?: string | null;
  attach_pty_id?: string | null;
}

export interface EditPlanNodeInput {
  title?: string;
  kind?: NodeKind;
  body?: string;
  acceptance?: string;
  size?: string;
  state?: NodeState;
  blocked_reason?: string;
  assigned_role?: string;
  superseded_by?: string;
  revision?: number;
  note?: string;
}

export interface MovePlanNodeInput {
  parent_id?: string;
  to_root?: boolean;
  after_sibling_id?: string;
  to_start?: boolean;
  revision?: number;
  note?: string;
}

export interface CreatePlanEntryInput {
  kind: EntryKind;
  text: string;
  rationale?: string;
  source?: string;
  attribution?: BoundaryAttribution;
  provisional?: boolean;
  blocking?: boolean;
}

export interface EditPlanEntryInput {
  text?: string;
  rationale?: string;
  source?: string;
  attribution?: BoundaryAttribution;
  provisional?: boolean;
  blocking?: boolean;
  answer_entry_id?: string;
  reopen?: boolean;
}

export interface RecordPlanEvidenceInput {
  observation: string;
  reference?: string;
}

export interface DispatchPlanNodeInput {
  agent: DispatchAgent;
  role?: string;
  instructions?: string;
}

export interface IntegratePlanNodeInput {
  note?: string;
}

export interface WorkspaceView {
  id: string;
  repo_name: string;
  kind: "main" | "worktree" | string;
  path: string;
  branch_name: string | null;
  base_ref: string | null;
  base_sha: string | null;
  merge_target: string | null;
  created_by_session_id: string | null;
  state: "active" | "missing" | "deleted" | string;
  created_at: string;
  updated_at: string;
  git: RepoGitSummary;
}

export interface AwsConnection {
  account_id: string;
  account_name: string;
  role_name: string;
  region: string;
  status: "connected" | "renew_on_use" | "reauthenticate" | "disconnected";
  credentials_expire_at: number | null;
}

export interface AwsChallenge {
  attempt: string;
  url: string;
  user_code: string;
  interval: number;
  expires_in: number;
}

export type AwsProgress =
  | { status: "pending"; interval: number }
  | { status: "select"; accounts: { id: string; name: string }[] }
  | { status: "reauthenticated" };

export interface SecretMetadata {
  aws?: AwsConnection;
  id: string;
  description: string;
  scope: string;
  repo: string | null;
  env_keys: string[];
  updated_at: string;
  /**
   * Programs this secret is injected into for every terminal, below terminal
   * and repository grants; null when it has no every-terminal grant.
   */
  all_terminal_programs?: string[] | null;
}

export interface SecretEnvelope {
  aws_version?: string;
  description: string;
  scope: string;
  repo: string | null;
  env: Record<string, string>;
}

export interface SecretGrantMetadata {
  secret_id: string;
  granted_by_sub: string;
  granted_by_username: string | null;
  expires_at: string | null;
  repo?: string | null;
  scope?: SecretGrantScope;
  /** The programs an `all_terminals` grant applies to. */
  programs?: string[] | null;
}

export type SecretGrantScope = "terminal" | "repository" | "all_terminals";

export interface CreateRepoRequest {
  name: string;
  git_url?: string;
}

export interface RenameRepoRequest {
  name: string;
}

export type OperationCategory =
  | "create_content"
  | "inspect"
  | "utility"
  | "research"
  | "delegate"
  | "workflow"
  | "plan"
  | "other";

/** One canonical content block. Agent-agnostic: same shape whether
 * the source is Claude, Codex, or any future parser. `tool_name`
 * preserves the raw emitted name; `tool_name_canonical` is what the
 * renderers switch on, while `operation_category` is the coarser
 * app-facing grouping projected by the backend from ref-data rules.
 * The API intentionally omits any raw per-block JSON to force
 * consumers onto the canonical form. */
export interface TimelineBlock {
  ord: number;
  kind: "text" | "thinking" | "tool_use" | "tool_result" | "unknown";
  text?: string;
  tool_id?: string;
  tool_name?: string;
  tool_name_canonical?: string;
  operation_type?: string;
  operation_category?: OperationCategory;
  tool_input?: unknown;
  tool_output?: unknown;
  is_error?: boolean;
}

export interface TimelineEvent {
  byte_offset: number;
  timestamp: string;
  kind: string;
  /** Ingesting agent id — "claude-code", "codex", etc. */
  agent: string;
  /** Normalised speaker: user / assistant / system / summary / other. */
  speaker: string | null;
  /** Coarse content-kind discriminator for quick filtering without
   * walking `blocks`. */
  content_kind: string | null;
  /** Stable event id emitted by the source transcript, when present. */
  event_uuid: string | null;
  /** Parent event id for sidechain/subagent lineage, when present. */
  parent_event_uuid: string | null;
  /** Related tool_use id carried by some result/report rows. */
  related_tool_use_id: string | null;
  /** True when this event belongs to a Task-subagent conversation. */
  is_sidechain: boolean;
  /** True for internal/bookkeeping system events. */
  is_meta: boolean;
  /** Optional subtype for system/bookkeeping rows. */
  subtype: string | null;
  /** Canonical content blocks, emitted by the ingester's parser. */
  blocks: TimelineBlock[];
}

export interface HistoryResponse {
  session_uuid: string | null;
  session_agent: string | null;
  events: TimelineEvent[];
  next_after: number | null;
}

export interface HistoryQuery {
  after?: number;
  limit?: number;
  kind?: string;
  session?: string;
}

export type SpeakerFacet = "user" | "assistant" | "tool_result";

export interface TimelineQuery {
  session?: string;
  hidden_speakers?: SpeakerFacet[];
  hidden_operation_categories?: OperationCategory[];
  errors_only?: boolean;
  show_bookkeeping?: boolean;
  show_sidechain?: boolean;
  file_path?: string;
}

export interface MonitorTimelineRequest extends TimelineQuery {
  session_ids: string[];
}

export interface TimelineOperationBadge {
  name: string;
  operation_type?: string | null;
  count: number;
  /** Operations in this badge whose result has not arrived yet. */
  pending_count?: number;
}

export interface TimelineToolResult {
  content?: string | null;
  payload?: unknown | null;
  is_error: boolean;
}

export interface TimelineFileTouch {
  repo: string;
  path: string;
  touch_kind: string;
  is_write: boolean;
}

/** A spawning call's transcript, by reference: a whole child session, or
 * the listed sidechain turns of one. Fetch the turns with
 * `getSessionTurns`. */
export interface TimelineSubagent {
  title: string;
  latest_operation?: string | null;
  event_count: number;
  turn_count: number;
  session_uuid?: string | null;
  turn_ids?: number[];
}

export interface TimelineToolPair {
  /** Stream metadata omits bodies until a tool is opened. */
  body_loaded?: boolean;
  body_version?: number;
  id: string;
  name: string;
  raw_name?: string | null;
  operation_type?: string | null;
  category?: OperationCategory | null;
  input?: unknown;
  result?: TimelineToolResult | null;
  is_error: boolean;
  is_pending: boolean;
  file_touches: TimelineFileTouch[];
  subagent?: TimelineSubagent | null;
}

export type TimelineAssistantItem =
  | { kind: "text"; text: string }
  | { kind: "thinking"; text: string }
  | { kind: "tool"; pair_id: string };

export type TimelineChunk =
  | { kind: "assistant"; items: TimelineAssistantItem[]; thinking?: string[] }
  | { kind: "summary"; subtype: string | null; text: string }
  | { kind: "system"; subtype: string | null; text: string; is_meta: boolean }
  | { kind: "agent_message"; author: string; recipient: string; message_type: string | null; text: string }
  | {
      kind: "generic";
      label: string;
      is_meta: boolean;
      details: {
        event_uuid: string | null;
        parent_event_uuid: string | null;
        related_tool_use_id: string | null;
        subtype: string | null;
        speaker: string | null;
        content_kind: string | null;
        blocks: TimelineBlock[];
      };
    };

/** One visible event of a turn, keyed by its transcript byte offset. Items
 * are written once and never change; consecutive assistant items render as
 * one block (see `groupItems`). */
export type TimelineItem = TimelineChunk & { offset: number; timestamp?: string };

export interface TimelineTurn {
  generation?: string;
  id: number;
  turn_key?: string | null;
  preview: string;
  user_prompt_text?: string | null;
  start_timestamp: string;
  end_timestamp: string;
  duration_ms: number;
  event_count: number;
  operation_count: number;
  tool_pairs: TimelineToolPair[];
  thinking_count: number;
  has_errors: boolean;
  is_sidechain?: boolean;
  input_tokens?: number;
  output_tokens?: number;
  markdown: string;
  items: TimelineItem[];
  pty_session_id?: string | null;
  session_uuid?: string | null;
  session_agent?: string | null;
  session_label?: string | null;
  session_state?: SessionState | null;
  /** Set by the client from the detail response when the session was
   * purged to its turn digest: `items` is empty and `markdown` is the
   * whole record until the session is restored. */
  archived_at?: string | null;
}

export interface TimelineTurnSummary {
  id: number;
  turn_key?: string | null;
  preview: string;
  start_timestamp: string;
  end_timestamp: string;
  duration_ms: number;
  event_count: number;
  operation_count: number;
  operation_badges: TimelineOperationBadge[];
  thinking_count: number;
  has_errors: boolean;
  is_sidechain?: boolean;
  input_tokens?: number;
  output_tokens?: number;
  pty_session_id?: string | null;
  session_uuid?: string | null;
  session_agent?: string | null;
  session_label?: string | null;
  session_state?: SessionState | null;
}

export interface TimelineSummaryResponse {
  session_uuid: string | null;
  session_agent: string | null;
  total_event_count: number;
  turns: TimelineTurnSummary[];
  /** The session was purged to its turn digest on this date. */
  archived_at?: string | null;
}

export interface TimelineTurnDetailResponse {
  session_uuid: string;
  session_agent: string | null;
  turn: TimelineTurn;
  archived_at?: string | null;
  /** Transcript offset the read reflects; pass it back as `since`. */
  through: number;
  /** Set on a `since` read: `turn` holds only the items and tool pairs
   * changed by events after that offset, and no markdown. */
  since?: number | null;
}

export interface SessionTurnsResponse {
  session_uuid: string;
  session_agent: string | null;
  through: number;
  turns: TimelineTurn[];
}

export interface MonitorSessionTurn {
  pty_session_id: string;
  repo: string;
  label: string | null;
  pty_state: SessionState;
  current_session_uuid: string | null;
  current_session_agent: string | null;
  total_event_count: number;
  turn: TimelineTurn | null;
}

export interface MonitorTimelineResponse {
  generated_at: string;
  sessions: MonitorSessionTurn[];
}

export interface GitCommit {
  sha: string;
  subject: string;
  committed_at: string;
}

export interface GitStatus {
  branch: string | null;
  uncommitted_count: number;
  untracked_count: number;
  last_commit: GitCommit | null;
  recent_commits: GitCommit[];
  /** Repo-relative path → 2-char status code. */
  dirty_by_path: Record<string, string>;
  /** Repo-relative path → current working-copy churn. */
  diff_stats_by_path: Record<string, DiffStat>;
}

export interface RepoGitSummary {
  revision: number;
  branch: string | null;
  uncommitted_count: number;
  untracked_count: number;
  last_commit: GitCommit | null;
  recent_commits: GitCommit[];
  refreshing: boolean;
  status_error: string | null;
  /** GitHub page for the origin remote; null for other hosts. */
  web_url?: string | null;
  ci?: RepoCiStatus | null;
}

export type RepoCiState = "failed" | "in_progress" | "succeeded";

/** Latest GitHub Actions run on the checked-out branch (public repos). */
export interface RepoCiStatus {
  state: RepoCiState;
  updated_at: string;
  run_url: string;
}

export interface RepoDirtyPathsResponse {
  repo: string;
  git_revision: number;
  dirty_by_path: Record<string, string>;
  diff_stats_by_path: Record<string, DiffStat>;
}

export interface WorkspaceDirtyPathsResponse {
  workspace_id: string;
  git_revision: number;
  dirty_by_path: Record<string, string>;
  diff_stats_by_path: Record<string, DiffStat>;
}

export interface DiffStat {
  additions: number;
  deletions: number;
}

export interface DirEntryView {
  name: string;
  kind: "file" | "dir";
  size: number;
  mtime: string | null;
  dirty: string | null;
  diff?: DiffStat | null;
}

export interface DirListing {
  path: string;
  entries: DirEntryView[];
}

export interface FileResponse {
  path: string;
  size: number;
  mime: string;
  binary: boolean;
  truncated: boolean;
  content: string | null;
}

export interface DiffResponse {
  diff: string;
}

export interface FileTraceTouch {
  pty_session_id: string | null;
  session_uuid: string;
  session_agent: string | null;
  session_label: string | null;
  session_state: SessionState | null;
  turn_id: number;
  turn_preview: string;
  turn_timestamp: string;
  operation_type: string | null;
  operation_category: OperationCategory | null;
  /** Tool-call id this touch belongs to. Null when the touch has no
   * specific tool (e.g. plain user-prompt turns). Lets the client jump
   * to the exact tool row inside the turn. */
  pair_id: string | null;
  touch_kind: string;
  is_write: boolean;
}

export interface FileTraceResponse {
  path: string;
  dirty: string | null;
  current_diff: DiffStat | null;
  touches: FileTraceTouch[];
}

export interface StatsResponse {
  uptime_seconds: number;
  /** Whole-machine pressure on the development node, from its latest
   * heartbeat. Null until a node reports one, and again once it disconnects. */
  node: {
    memory_used_bytes: number;
    memory_total_bytes: number;
    cpu_percent: number;
  } | null;
  /** The node's PTY path: whether the devenv that hosts new shells is dialed
   * in. Null while no node has reported one (including a node release that
   * predates the field), so absence must not render as an outage. */
  devenv: {
    current_ident: string;
    current_connected: boolean;
    connected_idents: string[];
  } | null;
  pty: {
    live_sessions: number;
    live_agent_sessions: number;
  };
  db: {
    database_size_bytes: number;
  };
  ingest: {
    last_tick_started_at_unix: number | null;
    last_progress_at_unix: number | null;
    stalled_seconds: number | null;
  };
  inventory: {
    event_rows: number;
    agent_sessions: number;
    pty_sessions: number;
    tracked_files: number;
    events_inserted_since_boot: number;
    parse_errors_since_boot: number;
  };
}

/** One global library entry. References store assistant output for
 * later rereading; prompts store reusable user instructions. */
export interface LibraryEntry {
  slug: string;
  name: string;
  created_at: string | null;
  updated_at: string | null;
  body: string;
}

export type LibraryKind = "references" | "prompts";

export interface SaveLibraryInput {
  name: string;
  body: string;
}

export type FuturePromptState = "pending" | "sent";

export interface FuturePromptEntry {
  id: string;
  state: FuturePromptState;
  created_at: string | null;
  updated_at: string | null;
  text: string;
}

export interface FuturePromptListResponse {
  session_uuid: string | null;
  session_agent: string | null;
  prompts: FuturePromptEntry[];
}

export interface CreateFuturePromptInput {
  text: string;
}

/** Why the timeline input is closed for a PTY. */
export type PromptGate = "starting" | "needs_input" | "blocked";

export type SubmittedPromptState = "matched" | "unmatched" | "failed" | "dismissed";

/** A prompt sent from the timeline input, recorded before it reached the
 * PTY. `matched` once the ingester projected a turn with the same text. */
export interface SubmittedPrompt {
  id: string;
  agent: string | null;
  text: string;
  forced: boolean;
  submitted_at: string;
  state: SubmittedPromptState;
  delivery_error: string | null;
  /** `<session_uuid>:<turn_id>` of the turn this prompt became. */
  matched_turn_key: string | null;
  matched_at: string | null;
  dismissed_at: string | null;
}

export interface SubmittedPromptListResponse {
  gate: PromptGate | null;
  prompts: SubmittedPrompt[];
}

export interface UpdateFuturePromptInput {
  text?: string;
  state?: FuturePromptState;
}

// ─── Portfolio metrics (`/api/metrics`) ─────────────────────────────

export interface UsageWindowView {
  /** Standard input plus cache writes; cache reads are excluded. */
  input_tokens: number;
  /** Cache-write subset of input_tokens. */
  cache_write_input_tokens: number;
  cached_input_tokens: number;
  output_tokens: number;
  estimated_cost_usd: number;
  unpriced_tokens: number;
}

export interface MetricsUsageDay {
  day: string;
  input_tokens: number;
  cache_write_input_tokens: number;
  cached_input_tokens: number;
  output_tokens: number;
  estimated_cost_usd: number;
  unpriced_tokens: number;
}

export interface MetricsRepoUsage {
  repo: string;
  all_time: UsageWindowView;
  today: UsageWindowView;
  last_7d: UsageWindowView;
}

export interface MetricsUsage {
  all_time: UsageWindowView;
  today: UsageWindowView;
  last_7d: UsageWindowView;
  per_repo: MetricsRepoUsage[];
  by_model: MetricsModelUsage[];
  model_window_days: number;
  daily: MetricsUsageDay[];
  pricing: MetricsUsagePricing;
}

export interface MetricsModelPrice {
  basis: MetricsModelPriceBasis;
  input_usd_per_million: number;
  cached_input_usd_per_million: number;
  cache_write_usd_per_million: number;
  cache_write_1h_usd_per_million: number;
  output_usd_per_million: number;
}

export type MetricsModelPriceBasis =
  | { kind: "published" }
  | {
      kind: "estimated";
      reference_model: string;
      source_url: string;
      note: string;
    };

export interface MetricsModelUsage {
  model: string;
  agent: string;
  usage: UsageWindowView;
  price: MetricsModelPrice | null;
}

export interface MetricsUsagePricing {
  basis: string;
  as_of: string;
  openai_source_url: string;
  anthropic_source_url: string;
  google_source_url?: string;
  note: string;
}

export interface MetricsGitDay {
  day: string;
  commits: number;
  insertions: number;
  deletions: number;
}

export interface RepoGitActivityView {
  repo: string;
  commits_24h: number;
  commits_7d: number;
  insertions_24h: number;
  deletions_24h: number;
  insertions_7d: number;
  deletions_7d: number;
  agent_commits_7d: number;
  human_commits_7d: number;
  last_commit_at: string | null;
  daily: MetricsGitDay[];
}

export interface ChurnHotspotView {
  repo: string;
  path: string;
  write_turns: number;
  sessions: number;
  last_write_at: string;
}

export interface FlowCfdDay {
  day: string;
  pending: number;
  in_progress: number;
  blocked: number;
  completed: number;
  skipped: number;
}

export interface BurndownDayView {
  day: string;
  remaining_weight: number;
  total_weight: number;
}

export interface PlanBurndownView {
  plan_id: string;
  repo: string;
  title: string;
  total_weight: number;
  days: BurndownDayView[];
}

export interface ThroughputWeekView {
  week_start: string;
  completed_weight: number;
}

export interface FlowMetricsView {
  wip: number;
  blocked: number;
  throughput_weeks: ThroughputWeekView[];
  cycle_time_hours_p50: number | null;
  cfd: FlowCfdDay[];
  burndowns: PlanBurndownView[];
}

export interface MetricsResponse {
  generated_at: string;
  usage: MetricsUsage;
  git: RepoGitActivityView[];
  churn: ChurnHotspotView[];
  flow: FlowMetricsView;
  /** Optional while frontend and control releases roll out independently. */
  dora?: DoraMetricsView;
}

export interface DeploymentOutcome {
  outcome: "unknown" | "healthy" | "failed";
  failed_at: string | null;
  recovered_at: string | null;
  rework: boolean | null;
}

export interface DoraDeployment extends DeploymentOutcome {
  id: string;
  repo_name: string;
  revision: string;
  deployed_at: string;
  source_url: string;
}

export interface RepoDoraMetrics {
  repo: string;
  checked_at: string | null;
  scanned_since: string | null;
  collection_error: string | null;
  repository_count?: number;
  collected_repository_count?: number;
  deployments: number;
  deployments_per_day: number | null;
  change_lead_time_hours_p50: number | null;
  lead_time_samples: number;
  classified_outcomes: number;
  failed_deployments: number;
  change_failure_rate: number | null;
  recovery_time_hours_p50: number | null;
  recovered_deployments: number;
  open_failures: number;
  classified_rework: number;
  rework_rate: number | null;
  recent_deployments: DoraDeployment[];
}

export interface DoraMetricsView {
  window_days: number;
  summary?: RepoDoraMetrics;
  repos: RepoDoraMetrics[];
}

export interface DoraDeploymentCursor {
  deployed_at: string;
  id: string;
}

export interface DoraDeploymentPage {
  deployments: DoraDeployment[];
  next_cursor: DoraDeploymentCursor | null;
}

export interface JobView {
  id: number;
  name: string;
  label: string;
  status: "running" | "completed" | "failed" | "interrupted";
  progress_current: number;
  progress_total: number | null;
  unit: string;
  detail: string | null;
  error: string | null;
  started_at: string;
  updated_at: string;
  finished_at: string | null;
  stalled: boolean;
}

export interface JobsResponse {
  active: JobView[];
  recent: JobView[];
}
