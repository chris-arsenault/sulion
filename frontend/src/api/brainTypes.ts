export type BrainKind =
  | "fact"
  | "lesson"
  | "pattern"
  | "antipattern"
  | "decision"
  | "guidance"
  | "hypothesis"
  | "blurb"
  | "procedure";

export type BrainAuthority = "user" | "project" | "observation" | "inference";
export type BrainState = "active" | "archived" | "invalidated";
export type RecallVerdict =
  | "helpful"
  | "exception"
  | "misapplied"
  | "ignored"
  | "retrieval_miss";

export interface BrainRevision {
  memory_id: string;
  revision: number;
  kind: BrainKind;
  title: string;
  body: string;
  authority: BrainAuthority;
  mandatory: boolean;
  confidence: number | null;
  repository_id: string | null;
  repository: string | null;
  collection_id: string | null;
  applicability: string[];
  state: BrainState;
  valid_from: string;
  valid_until: string | null;
  recorded_at: string;
  recorded_by: string;
  reflection_job_id: number | null;
  change_reason: string | null;
}

export interface BrainEvidence {
  role: string;
  source_kind: string;
  source_id: string | null;
  source_position: number | null;
  block_ordinal: number | null;
  agent: string | null;
  availability: string;
  unavailable_reason: string | null;
  content: Record<string, unknown> | null;
}

export interface BrainRelation {
  kind: string;
  target_id: string;
  target_revision: number;
}

export interface BrainMemory extends BrainRevision {
  evidence: BrainEvidence[];
  relations: BrainRelation[];
}

export interface BrainRelatedLink {
  direction: "outgoing" | "incoming";
  kind: string;
  memory_id: string;
  revision: number;
  title: string;
  memory_kind: string;
  authority: string;
  state: string;
  repository: string | null;
}

export interface BrainRelatedMemories {
  memory_id: string;
  revision: number;
  outgoing: BrainRelatedLink[];
  incoming: BrainRelatedLink[];
}

export interface BrainEpisodeSummary {
  id: string;
  title: string;
  summary: string;
  repository: string | null;
  collection_id: string | null;
  state: "open" | "resolved" | "archived";
  evidence_count: number;
  created_at: string;
  updated_at: string;
  recorded_by: string;
}

export interface BrainEpisode extends BrainEpisodeSummary {
  evidence: BrainEvidence[];
  derived_memories: BrainRevision[];
}

export interface BrainInquirySummary {
  id: string;
  question: string;
  context: string;
  priority: "low" | "normal" | "high";
  status: "open" | "investigating" | "resolved" | "dismissed";
  repository: string | null;
  applicability: string[];
  resolution: string | null;
  resolved_memory_id: string | null;
  created_at: string;
  updated_at: string;
  resolved_at: string | null;
}

export interface BrainInquiry extends BrainInquirySummary {
  evidence: BrainEvidence[];
}

export interface BrainReconciliationCandidate {
  similarity: number;
  left_memory_id: string;
  left_revision: number;
  left_kind: string;
  left_authority: string;
  left_mandatory: boolean;
  left_repository: string | null;
  left_title: string;
  left_body: string;
  left_applicability: string[];
  right_memory_id: string;
  right_revision: number;
  right_kind: string;
  right_authority: string;
  right_mandatory: boolean;
  right_repository: string | null;
  right_title: string;
  right_body: string;
  right_applicability: string[];
}

export interface BrainBackfillStatus {
  earliest_turn_at: string | null;
  oldest_covered_at: string | null;
  next_slice_since: string | null;
  next_slice_until: string | null;
  complete: boolean;
  completed_at: string | null;
}

export interface BrainJobSchedule {
  job_kind: "reflection" | "reconciliation" | "investigation" | "synthesis" | string;
  paused: boolean;
  cadence_hours: number;
  trigger_requested_at: string | null;
  updated_at: string;
  last_completed_at: string | null;
  last_status: string | null;
}

export interface BrainCognitionJob {
  id: number;
  name: string;
  title: string;
  status: string;
  processed: number;
  total: number | null;
  error: string | null;
  started_at: string;
  finished_at: string | null;
  cognition_session_uuid: string | null;
  cognition_kind: string | null;
  memories_written: number;
  episodes_written: number;
  inquiries_opened: number;
}

export interface BrainKindBucket {
  label: string;
  count: number;
}

export interface BrainMemoryEffectiveness {
  memory_id: string;
  title: string;
  repository: string | null;
  authority: string;
  mandatory: boolean;
  recalls_30d: number;
  mandatory_recalls_30d: number;
  helpful_count: number;
  exception_count: number;
  misapplied_count: number;
  ignored_count: number;
  retrieval_miss_count: number;
  sessions_with_followup_errors: number;
}

export interface BrainEffectivenessSummary {
  window_days: number;
  total_recall_events_30d: number;
  unique_sessions_recalled_30d: number;
  total_revisions_delivered_30d: number;
  helpful_verdicts: number;
  exception_verdicts: number;
  misapplied_verdicts: number;
  ignored_verdicts: number;
  retrieval_miss_verdicts: number;
  top_memories: BrainMemoryEffectiveness[];
}

export interface BrainOverview {
  counts: {
    active_memories: number;
    archived_memories: number;
    invalidated_memories: number;
    mandatory_memories: number;
    open_episodes: number;
    total_episodes: number;
    open_inquiries: number;
    investigating_inquiries: number;
    unresolved_conflicts: number;
    reconciliation_candidates: number;
    observations_count: number;
  };
  by_kind: BrainKindBucket[];
  by_authority: BrainKindBucket[];
  by_repository: BrainKindBucket[];
  backfill: BrainBackfillStatus;
  schedules: BrainJobSchedule[];
  recent_jobs: BrainCognitionJob[];
  effectiveness: BrainEffectivenessSummary;
}

export interface HarnessFileLink {
  id: string;
  file_path: string;
  scope: string;
  repo_name: string | null;
  harness: string;
  memory_id: string | null;
  direction: string;
  content_sha256: string;
  updated_by: string;
  updated_at: string;
}

export interface HarnessFileEntry {
  id: string;
  scope: "global" | "repository";
  repo_name: string | null;
  harness: "claude" | "codex" | "antigravity" | "shared" | string;
  relative_path: string;
  display_path: string;
  exists: boolean;
  bytes: number;
  sha256: string | null;
  content: string | null;
  precedence_rank: number;
  links: HarnessFileLink[];
}
