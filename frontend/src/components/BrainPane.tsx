import { useCallback, useEffect, useMemo, useState } from "react";

import {
  createBrainMemory,
  getBrainEpisode,
  getBrainInquiry,
  getBrainMemory,
  getBrainMemoryHistory,
  getBrainMemoryRelated,
  getBrainOverview,
  importBrainHarnessFile,
  linkBrainMemory,
  listBrainEpisodes,
  listBrainHarnessFiles,
  listBrainInquiries,
  listBrainReconciliationCandidates,
  markBrainCandidateReviewed,
  publishBrainMemoryToHarnessFile,
  recordBrainFeedback,
  reviseBrainMemory,
  saveBrainHarnessFile,
  searchBrainMemories,
  triggerBrainJob,
  updateBrainInquiry,
  updateBrainSchedule,
} from "../api/client";
import type {
  BrainAuthority,
  BrainEpisode,
  BrainEpisodeSummary,
  BrainInquiry,
  BrainInquirySummary,
  BrainKind,
  BrainMemory,
  BrainOverview,
  BrainReconciliationCandidate,
  BrainRelatedMemories,
  BrainRevision,
  BrainState,
  HarnessFileEntry,
  RecallVerdict,
} from "../api/brainTypes";
import { Icon } from "../icons";
import { useSessions } from "../state/SessionStore";
import "./BrainPane.css";

type BrainSection = "overview" | "memories" | "episodes" | "cognition" | "harness";

const KINDS: BrainKind[] = [
  "guidance",
  "decision",
  "lesson",
  "pattern",
  "antipattern",
  "fact",
  "procedure",
  "hypothesis",
  "blurb",
];

const AUTHORITIES: BrainAuthority[] = ["user", "project", "observation", "inference"];

export function BrainPane({ active = true }: { active?: boolean }) {
  const repos = useSessions((store) => store.repos);
  const [section, setSection] = useState<BrainSection>("overview");
  const [overview, setOverview] = useState<BrainOverview | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  // Memories explorer state
  const [query, setQuery] = useState("");
  const [repoFilter, setRepoFilter] = useState("");
  const [kindFilter, setKindFilter] = useState<"" | BrainKind>("");
  const [authFilter, setAuthFilter] = useState<"" | BrainAuthority>("");
  const [stateFilter, setStateFilter] = useState<BrainState>("active");
  const [memories, setMemories] = useState<BrainRevision[]>([]);
  const [selectedMemoryId, setSelectedMemoryId] = useState<string | null>(null);
  const [memoryDetail, setMemoryDetail] = useState<BrainMemory | null>(null);
  const [memoryHistory, setMemoryHistory] = useState<BrainRevision[]>([]);
  const [memoryRelated, setMemoryRelated] = useState<BrainRelatedMemories | null>(null);
  const [editingMemory, setEditingMemory] = useState(false);
  const [creatingMemory, setCreatingMemory] = useState(false);
  const [draftTitle, setDraftTitle] = useState("");
  const [draftBody, setDraftBody] = useState("");
  const [draftKind, setDraftKind] = useState<BrainKind>("guidance");
  const [draftAuth, setDraftAuth] = useState<BrainAuthority>("user");
  const [draftMandatory, setDraftMandatory] = useState(false);
  const [draftTags, setDraftTags] = useState("");
  const [draftReason, setDraftReason] = useState("");
  const [publishPath, setPublishPath] = useState("AGENTS.md");

  // Episodes, Inquiries & Reconciliation state
  const [episodes, setEpisodes] = useState<BrainEpisodeSummary[]>([]);
  const [selectedEpisode, setSelectedEpisode] = useState<BrainEpisode | null>(null);
  const [inquiries, setInquiries] = useState<BrainInquirySummary[]>([]);
  const [selectedInquiry, setSelectedInquiry] = useState<BrainInquiry | null>(null);
  const [resolutionText, setResolutionText] = useState("");
  const [candidates, setCandidates] = useState<BrainReconciliationCandidate[]>([]);

  // Harness files state
  const [harnessRepo, setHarnessRepo] = useState("");
  const [harnessFiles, setHarnessFiles] = useState<HarnessFileEntry[]>([]);
  const [selectedHarnessId, setSelectedHarnessId] = useState<string | null>(null);
  const [harnessDraft, setHarnessDraft] = useState("");
  const [importTitle, setImportTitle] = useState("");
  const [importMandatory, setImportMandatory] = useState(true);

  const loadOverview = useCallback(async () => {
    try {
      const data = await getBrainOverview();
      setOverview(data);
      setError(null);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Failed to load Brain overview");
    }
  }, []);

  const loadMemories = useCallback(async () => {
    try {
      const list = await searchBrainMemories({
        q: query.trim() || undefined,
        repository: repoFilter || undefined,
        kind: kindFilter || undefined,
        authority: authFilter || undefined,
        state: stateFilter,
        limit: 80,
      });
      setMemories(list);
      setError(null);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Failed to load memories");
    }
  }, [query, repoFilter, kindFilter, authFilter, stateFilter]);

  const loadMemoryDetail = useCallback(async (id: string) => {
    try {
      const [detail, hist, rel] = await Promise.all([
        getBrainMemory(id),
        getBrainMemoryHistory(id),
        getBrainMemoryRelated(id),
      ]);
      setMemoryDetail(detail);
      setMemoryHistory(hist);
      setMemoryRelated(rel);
      setDraftTitle(detail.title);
      setDraftBody(detail.body);
      setDraftKind(detail.kind);
      setDraftAuth(detail.authority);
      setDraftMandatory(detail.mandatory);
      setDraftTags(detail.applicability.join(", "));
      setDraftReason("");
      setEditingMemory(false);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Failed to load memory detail");
    }
  }, []);

  const loadEpisodesAndInquiries = useCallback(async () => {
    try {
      const [eps, inqs, cands] = await Promise.all([
        listBrainEpisodes({ limit: 40 }),
        listBrainInquiries({ limit: 40 }),
        listBrainReconciliationCandidates(),
      ]);
      setEpisodes(eps);
      setInquiries(inqs);
      setCandidates(cands);
      setError(null);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Failed to load episodes/inquiries");
    }
  }, []);

  const loadHarnessFiles = useCallback(async () => {
    try {
      const files = await listBrainHarnessFiles(harnessRepo || undefined);
      setHarnessFiles(files);
      setError(null);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Failed to load harness instruction files");
    }
  }, [harnessRepo]);

  useEffect(() => {
    if (!active) return;
    void loadOverview();
  }, [active, loadOverview]);

  useEffect(() => {
    if (!active) return;
    if (section === "memories") void loadMemories();
    if (section === "episodes") void loadEpisodesAndInquiries();
    if (section === "harness") void loadHarnessFiles();
  }, [active, section, loadMemories, loadEpisodesAndInquiries, loadHarnessFiles]);

  useEffect(() => {
    if (!selectedMemoryId) {
      setMemoryDetail(null);
      setMemoryHistory([]);
      setMemoryRelated(null);
      return;
    }
    void loadMemoryDetail(selectedMemoryId);
  }, [selectedMemoryId, loadMemoryDetail]);

  const selectedHarness = useMemo(
    () => harnessFiles.find((f) => f.id === selectedHarnessId) ?? null,
    [harnessFiles, selectedHarnessId],
  );

  const selectHarness = useCallback((file: HarnessFileEntry) => {
    setSelectedHarnessId(file.id);
    setHarnessDraft(file.content ?? "");
    setImportTitle(`${file.display_path} instructions`);
  }, []);

  const jumpToFilter = useCallback(
    (opts: { repo?: string; kind?: BrainKind; auth?: BrainAuthority }) => {
      setRepoFilter(opts.repo && opts.repo !== "global" ? opts.repo : "");
      setKindFilter(opts.kind ?? "");
      setAuthFilter(opts.auth ?? "");
      setSection("memories");
    },
    [],
  );

  const handleSaveMemory = useCallback(async () => {
    setBusy(true);
    try {
      const tags = draftTags
        .split(",")
        .map((t) => t.trim())
        .filter(Boolean);
      if (creatingMemory) {
        const created = await createBrainMemory({
          kind: draftKind,
          title: draftTitle,
          body: draftBody,
          authority: draftAuth,
          mandatory: draftMandatory,
          repository: repoFilter || null,
          applicability: tags,
          change_reason: draftReason || "Created from Brain UI",
        });
        setCreatingMemory(false);
        setSelectedMemoryId(created.memory_id);
      } else if (memoryDetail) {
        const revised = await reviseBrainMemory(memoryDetail.memory_id, {
          expected_revision: memoryDetail.revision,
          kind: draftKind,
          title: draftTitle,
          body: draftBody,
          authority: draftAuth,
          mandatory: draftMandatory,
          repository: memoryDetail.repository,
          applicability: tags,
          state: memoryDetail.state,
          change_reason: draftReason || "Revised from Brain UI",
        });
        setMemoryDetail(revised);
        setEditingMemory(false);
      }
      await Promise.all([loadMemories(), loadOverview()]);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Save failed");
    } finally {
      setBusy(false);
    }
  }, [
    creatingMemory,
    draftAuth,
    draftBody,
    draftKind,
    draftMandatory,
    draftReason,
    draftTags,
    draftTitle,
    loadMemories,
    loadOverview,
    memoryDetail,
    repoFilter,
  ]);

  const handleArchiveMemory = useCallback(async () => {
    if (!memoryDetail) return;
    setBusy(true);
    try {
      const nextState: BrainState =
        memoryDetail.state === "active" ? "archived" : "active";
      const revised = await reviseBrainMemory(memoryDetail.memory_id, {
        expected_revision: memoryDetail.revision,
        kind: memoryDetail.kind,
        title: memoryDetail.title,
        body: memoryDetail.body,
        authority: memoryDetail.authority,
        mandatory: memoryDetail.mandatory,
        repository: memoryDetail.repository,
        applicability: memoryDetail.applicability,
        state: nextState,
        change_reason:
          nextState === "archived"
            ? "Archived from Brain UI"
            : "Restored from Brain UI",
      });
      setMemoryDetail(revised);
      await Promise.all([loadMemories(), loadOverview()]);
    } catch (err) {
      setError(err instanceof Error ? err.message : "State change failed");
    } finally {
      setBusy(false);
    }
  }, [loadMemories, loadOverview, memoryDetail]);

  const handleFeedback = useCallback(
    async (verdict: RecallVerdict) => {
      if (!memoryDetail) return;
      setBusy(true);
      try {
        await recordBrainFeedback({
          memory_id: memoryDetail.memory_id,
          revision: memoryDetail.revision,
          verdict,
          note: `Marked ${verdict} from Brain UI`,
        });
        await loadOverview();
      } catch (err) {
        setError(err instanceof Error ? err.message : "Feedback failed");
      } finally {
        setBusy(false);
      }
    },
    [loadOverview, memoryDetail],
  );

  const handlePublishMemory = useCallback(async () => {
    if (!memoryDetail) return;
    setBusy(true);
    try {
      const isGlobal = !memoryDetail.repository;
      await publishBrainMemoryToHarnessFile({
        memory_id: memoryDetail.memory_id,
        scope: isGlobal ? "global" : "repository",
        repo_name: memoryDetail.repository,
        relative_path: isGlobal ? ".claude/CLAUDE.md" : publishPath,
      });
      setError(null);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Publish failed");
    } finally {
      setBusy(false);
    }
  }, [memoryDetail, publishPath]);

  const handleResolveInquiry = useCallback(async () => {
    if (!selectedInquiry || !resolutionText.trim()) return;
    setBusy(true);
    try {
      const updated = await updateBrainInquiry(selectedInquiry.id, {
        status: "resolved",
        resolution: resolutionText.trim(),
      });
      setSelectedInquiry(updated);
      setResolutionText("");
      await Promise.all([loadEpisodesAndInquiries(), loadOverview()]);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Resolve inquiry failed");
    } finally {
      setBusy(false);
    }
  }, [loadEpisodesAndInquiries, loadOverview, resolutionText, selectedInquiry]);

  const handleCandidateAction = useCallback(
    async (
      cand: BrainReconciliationCandidate,
      action: "distinct" | "reinforces" | "contradicts" | "supersedes",
    ) => {
      setBusy(true);
      try {
        if (action !== "distinct") {
          await linkBrainMemory(cand.left_memory_id, {
            expected_revision: cand.left_revision,
            relation: {
              kind: action,
              target_id: cand.right_memory_id,
              target_revision: cand.right_revision,
            },
            change_reason: `Reconciled as ${action} from Brain UI`,
          });
        }
        await markBrainCandidateReviewed({
          left_memory_id: cand.left_memory_id,
          left_revision: cand.left_revision,
          right_memory_id: cand.right_memory_id,
          right_revision: cand.right_revision,
          outcome: action,
        });
        await Promise.all([loadEpisodesAndInquiries(), loadOverview()]);
      } catch (err) {
        setError(err instanceof Error ? err.message : "Reconciliation action failed");
      } finally {
        setBusy(false);
      }
    },
    [loadEpisodesAndInquiries, loadOverview],
  );

  const handleScheduleToggle = useCallback(
    async (kind: string, paused: boolean) => {
      setBusy(true);
      try {
        await updateBrainSchedule(kind, { paused });
        await loadOverview();
      } catch (err) {
        setError(err instanceof Error ? err.message : "Schedule update failed");
      } finally {
        setBusy(false);
      }
    },
    [loadOverview],
  );

  const handleTriggerJob = useCallback(
    async (kind: string) => {
      setBusy(true);
      try {
        await triggerBrainJob(kind);
        await loadOverview();
      } catch (err) {
        setError(err instanceof Error ? err.message : "Trigger failed");
      } finally {
        setBusy(false);
      }
    },
    [loadOverview],
  );

  const handleSaveHarness = useCallback(async () => {
    if (!selectedHarness) return;
    setBusy(true);
    try {
      await saveBrainHarnessFile({
        scope: selectedHarness.scope,
        repo_name: selectedHarness.repo_name,
        relative_path: selectedHarness.relative_path,
        content: harnessDraft,
      });
      await loadHarnessFiles();
    } catch (err) {
      setError(err instanceof Error ? err.message : "Save harness file failed");
    } finally {
      setBusy(false);
    }
  }, [harnessDraft, loadHarnessFiles, selectedHarness]);

  const handleImportHarness = useCallback(async () => {
    if (!selectedHarness || !harnessDraft.trim()) return;
    setBusy(true);
    try {
      const mem = await importBrainHarnessFile({
        scope: selectedHarness.scope,
        repo_name: selectedHarness.repo_name,
        relative_path: selectedHarness.relative_path,
        harness: selectedHarness.harness,
        title: importTitle.trim() || `${selectedHarness.display_path} instructions`,
        body: harnessDraft,
        mandatory: importMandatory,
      });
      await Promise.all([loadHarnessFiles(), loadOverview()]);
      setSelectedMemoryId(mem.memory_id);
      setSection("memories");
    } catch (err) {
      setError(err instanceof Error ? err.message : "Import failed");
    } finally {
      setBusy(false);
    }
  }, [
    harnessDraft,
    importMandatory,
    importTitle,
    loadHarnessFiles,
    loadOverview,
    selectedHarness,
  ]);

  const backfillPct = useMemo(() => {
    const bf = overview?.backfill;
    if (!bf) return 0;
    if (bf.complete) return 100;
    if (!bf.earliest_turn_at || !bf.oldest_covered_at) return 0;
    const earliest = new Date(bf.earliest_turn_at).getTime();
    const covered = new Date(bf.oldest_covered_at).getTime();
    const now = Date.now();
    const span = Math.max(1, now - earliest);
    return Math.min(100, Math.max(0, Math.round(((now - covered) / span) * 100)));
  }, [overview]);

  return (
    <div className="brain">
      <header className="brain__header">
        <div className="brain__brand">
          <Icon name="brain" size={16} />
          <h1 className="brain__title">Sulion Brain</h1>
          {overview && (
            <span className="brain__subtitle">
              {overview.counts.active_memories} memories ·{" "}
              {overview.counts.total_episodes} episodes ·{" "}
              {overview.counts.open_inquiries} inquiries
            </span>
          )}
        </div>
        <nav className="brain__nav" aria-label="Brain views">
          {(
            [
              ["overview", "Overview"],
              ["memories", "Memories"],
              ["episodes", "Episodes & Inquiries"],
              ["cognition", "Cognition"],
              ["harness", "Harness Files"],
            ] as const
          ).map(([id, label]) => (
            <button
              key={id}
              type="button"
              className={`brain__nav-btn ${section === id ? "brain__nav-btn--active" : ""}`}
              onClick={() => setSection(id)}
            >
              {label}
            </button>
          ))}
        </nav>
      </header>

      {error && <div className="brain__error">{error}</div>}

      <div className="brain__body">
        {section === "overview" && (
          <div className="brain__overview">
            {!overview ? (
              <div className="brain__empty">Loading Brain knowledge graph...</div>
            ) : (
              <>
                <div className="brain__kpis">
                  <KpiCard
                    label="Active Memories"
                    value={overview.counts.active_memories}
                    sub={`${overview.counts.mandatory_memories} mandatory`}
                    onClick={() => setSection("memories")}
                  />
                  <KpiCard
                    label="Episodes"
                    value={overview.counts.total_episodes}
                    sub={`${overview.counts.open_episodes} open`}
                    onClick={() => setSection("episodes")}
                  />
                  <KpiCard
                    label="Open Inquiries"
                    value={overview.counts.open_inquiries}
                    sub={`${overview.counts.investigating_inquiries} investigating · ${overview.counts.observations_count} observations`}
                    tone={overview.counts.open_inquiries > 0 ? "warn" : "ok"}
                    onClick={() => setSection("episodes")}
                  />
                  <KpiCard
                    label="Conflicts & Candidates"
                    value={
                      overview.counts.unresolved_conflicts +
                      overview.counts.reconciliation_candidates
                    }
                    sub={`${overview.counts.unresolved_conflicts} conflicts · ${overview.counts.reconciliation_candidates} similar pairs`}
                    tone={overview.counts.unresolved_conflicts > 0 ? "crit" : "ok"}
                    onClick={() => setSection("episodes")}
                  />
                  <KpiCard
                    label="30d Recall Delivery"
                    value={overview.effectiveness.total_recall_events_30d}
                    sub={`${overview.effectiveness.unique_sessions_recalled_30d} sessions · ${overview.effectiveness.helpful_verdicts} helpful`}
                    onClick={() => setSection("cognition")}
                  />
                </div>

                <section className="brain__panel">
                  <div className="brain__panel-head">
                    <h2>Historical Backfill Coverage</h2>
                    <span className="brain__meta">
                      {overview.backfill.complete
                        ? "Complete"
                        : `${backfillPct}% covered · cursor ${
                            overview.backfill.oldest_covered_at
                              ? new Date(
                                  overview.backfill.oldest_covered_at,
                                ).toLocaleDateString()
                              : "starting"
                          }`}
                    </span>
                  </div>
                  <div className="brain__progress">
                    <div
                      className="brain__progress-fill"
                      // eslint-disable-next-line local/no-inline-styles -- dynamic backfill percentage bar
                      style={{ width: `${backfillPct}%` }}
                    />
                  </div>
                </section>

                <div className="brain__grid-3">
                  <section className="brain__panel">
                    <h2>By Repository</h2>
                    <ul className="brain__bars">
                      {overview.by_repository.map((b) => (
                        <li key={b.label}>
                          <button
                            type="button"
                            className="brain__bar-btn"
                            onClick={() => jumpToFilter({ repo: b.label })}
                          >
                            <span className="brain__mono">{b.label}</span>
                            <span className="brain__count">{b.count}</span>
                          </button>
                        </li>
                      ))}
                    </ul>
                  </section>

                  <section className="brain__panel">
                    <h2>By Kind</h2>
                    <ul className="brain__bars">
                      {overview.by_kind.map((b) => (
                        <li key={b.label}>
                          <button
                            type="button"
                            className="brain__bar-btn"
                            onClick={() =>
                              jumpToFilter({ kind: b.label as BrainKind })
                            }
                          >
                            <span>{b.label}</span>
                            <span className="brain__count">{b.count}</span>
                          </button>
                        </li>
                      ))}
                    </ul>
                  </section>

                  <section className="brain__panel">
                    <h2>By Authority & Effectiveness</h2>
                    <ul className="brain__bars">
                      {overview.by_authority.map((b) => (
                        <li key={b.label}>
                          <button
                            type="button"
                            className="brain__bar-btn"
                            onClick={() =>
                              jumpToFilter({ auth: b.label as BrainAuthority })
                            }
                          >
                            <span>{b.label}</span>
                            <span className="brain__count">{b.count}</span>
                          </button>
                        </li>
                      ))}
                    </ul>
                    <div className="brain__eff-strip">
                      <span>Helpful: {overview.effectiveness.helpful_verdicts}</span>
                      <span>Exceptions: {overview.effectiveness.exception_verdicts}</span>
                      <span>Misapplied: {overview.effectiveness.misapplied_verdicts}</span>
                      <span>Misses: {overview.effectiveness.retrieval_miss_verdicts}</span>
                    </div>
                  </section>
                </div>
              </>
            )}
          </div>
        )}

        {section === "memories" && (
          <div
            className={`brain__split ${
              selectedMemoryId || creatingMemory ? "brain__split--detail" : ""
            }`}
          >
            <div className="brain__master">
              <div className="brain__filters">
                <input
                  type="search"
                  className="brain__input"
                  placeholder="Search memories..."
                  value={query}
                  onChange={(e) => setQuery(e.target.value)}
                />
                <div className="brain__filter-row">
                  <select
                    className="brain__select"
                    value={repoFilter}
                    onChange={(e) => setRepoFilter(e.target.value)}
                    aria-label="Filter by repository"
                  >
                    <option value="">All scopes</option>
                    {repos.map((r) => (
                      <option key={r.name} value={r.name}>
                        {r.name}
                      </option>
                    ))}
                  </select>
                  <select
                    className="brain__select"
                    value={kindFilter}
                    onChange={(e) => setKindFilter(e.target.value as "" | BrainKind)}
                    aria-label="Filter by kind"
                  >
                    <option value="">All kinds</option>
                    {KINDS.map((k) => (
                      <option key={k} value={k}>
                        {k}
                      </option>
                    ))}
                  </select>
                  <select
                    className="brain__select"
                    value={authFilter}
                    onChange={(e) =>
                      setAuthFilter(e.target.value as "" | BrainAuthority)
                    }
                    aria-label="Filter by authority"
                  >
                    <option value="">All authority</option>
                    {AUTHORITIES.map((a) => (
                      <option key={a} value={a}>
                        {a}
                      </option>
                    ))}
                  </select>
                  <select
                    className="brain__select"
                    value={stateFilter}
                    onChange={(e) => setStateFilter(e.target.value as BrainState)}
                    aria-label="Filter by state"
                  >
                    <option value="active">Active</option>
                    <option value="archived">Archived</option>
                    <option value="invalidated">Invalidated</option>
                  </select>
                  <button
                    type="button"
                    className="brain__btn brain__btn--primary"
                    onClick={() => {
                      setCreatingMemory(true);
                      setEditingMemory(true);
                      setSelectedMemoryId(null);
                      setDraftTitle("");
                      setDraftBody("");
                      setDraftKind("guidance");
                      setDraftAuth("user");
                      setDraftMandatory(false);
                      setDraftTags("");
                      setDraftReason("");
                    }}
                  >
                    <Icon name="plus" size={12} />
                    <span>New</span>
                  </button>
                </div>
              </div>

              {memories.length === 0 ? (
                <div className="brain__empty">No memories match these filters.</div>
              ) : (
                <ul className="brain__list">
                  {memories.map((m) => (
                    <li key={m.memory_id}>
                      <button
                        type="button"
                        className={`brain__row ${
                          selectedMemoryId === m.memory_id ? "brain__row--selected" : ""
                        }`}
                        onClick={() => {
                          setCreatingMemory(false);
                          setSelectedMemoryId(m.memory_id);
                        }}
                      >
                        <div className="brain__row-meta">
                          <span className="brain__chip">{m.kind}</span>
                          <span className={`brain__chip brain__chip--${m.authority}`}>
                            {m.authority}
                          </span>
                          {m.mandatory && (
                            <span className="brain__chip brain__chip--mandatory">
                              mandatory
                            </span>
                          )}
                          <span className="brain__mono">
                            {m.repository ?? "global"}
                          </span>
                        </div>
                        <div className="brain__row-title">{m.title}</div>
                        {m.applicability.length > 0 && (
                          <div className="brain__tags">
                            {m.applicability.map((tag) => (
                              <span key={tag} className="brain__tag">
                                #{tag}
                              </span>
                            ))}
                          </div>
                        )}
                      </button>
                    </li>
                  ))}
                </ul>
              )}
            </div>

            <div className="brain__detail">
              <button
                type="button"
                className="brain__back"
                onClick={() => {
                  setSelectedMemoryId(null);
                  setCreatingMemory(false);
                }}
              >
                <Icon name="arrow-left" size={12} />
                <span>Back to list</span>
              </button>

              {creatingMemory || (editingMemory && memoryDetail) ? (
                <div className="brain__editor">
                  <h2>{creatingMemory ? "Create Memory" : "Revise Memory"}</h2>
                  <input
                    className="brain__input"
                    placeholder="Title"
                    value={draftTitle}
                    onChange={(e) => setDraftTitle(e.target.value)}
                  />
                  <div className="brain__filter-row">
                    <select
                      className="brain__select"
                      value={draftKind}
                      onChange={(e) => setDraftKind(e.target.value as BrainKind)}
                    >
                      {KINDS.map((k) => (
                        <option key={k} value={k}>
                          {k}
                        </option>
                      ))}
                    </select>
                    <select
                      className="brain__select"
                      value={draftAuth}
                      onChange={(e) =>
                        setDraftAuth(e.target.value as BrainAuthority)
                      }
                    >
                      {AUTHORITIES.map((a) => (
                        <option key={a} value={a}>
                          {a}
                        </option>
                      ))}
                    </select>
                    <label className="brain__check">
                      <input
                        type="checkbox"
                        checked={draftMandatory}
                        onChange={(e) => setDraftMandatory(e.target.checked)}
                      />
                      <span>Mandatory</span>
                    </label>
                  </div>
                  <input
                    className="brain__input"
                    placeholder="Applicability tags (comma-separated, e.g. rust, clippy)"
                    value={draftTags}
                    onChange={(e) => setDraftTags(e.target.value)}
                  />
                  <textarea
                    className="brain__textarea"
                    rows={8}
                    placeholder="Body"
                    value={draftBody}
                    onChange={(e) => setDraftBody(e.target.value)}
                  />
                  <input
                    className="brain__input"
                    placeholder="Change reason"
                    value={draftReason}
                    onChange={(e) => setDraftReason(e.target.value)}
                  />
                  <div className="brain__actions">
                    <button
                      type="button"
                      className="brain__btn brain__btn--primary"
                      disabled={busy}
                      onClick={() => void handleSaveMemory()}
                    >
                      Save
                    </button>
                    <button
                      type="button"
                      className="brain__btn"
                      onClick={() => {
                        setEditingMemory(false);
                        setCreatingMemory(false);
                      }}
                    >
                      Cancel
                    </button>
                  </div>
                </div>
              ) : memoryDetail ? (
                <div className="brain__inspector">
                  <div className="brain__row-meta">
                    <span className="brain__chip">{memoryDetail.kind}</span>
                    <span className={`brain__chip brain__chip--${memoryDetail.authority}`}>
                      {memoryDetail.authority}
                    </span>
                    {memoryDetail.mandatory && (
                      <span className="brain__chip brain__chip--mandatory">
                        mandatory
                      </span>
                    )}
                    <span className="brain__mono">
                      {memoryDetail.repository ?? "global"} · rev {memoryDetail.revision}
                    </span>
                  </div>
                  <h2 className="brain__inspector-title">{memoryDetail.title}</h2>
                  <div className="brain__prose">{memoryDetail.body}</div>

                  <div className="brain__actions">
                    <button
                      type="button"
                      className="brain__btn"
                      onClick={() => setEditingMemory(true)}
                    >
                      <Icon name="pencil" size={12} />
                      <span>Revise</span>
                    </button>
                    <button
                      type="button"
                      className="brain__btn"
                      disabled={busy}
                      onClick={() => void handleArchiveMemory()}
                    >
                      {memoryDetail.state === "active" ? "Archive" : "Restore"}
                    </button>
                    <button
                      type="button"
                      className="brain__btn"
                      disabled={busy}
                      onClick={() => void handleFeedback("helpful")}
                    >
                      Helpful
                    </button>
                    <button
                      type="button"
                      className="brain__btn"
                      disabled={busy}
                      onClick={() => void handleFeedback("exception")}
                    >
                      Exception
                    </button>
                    <button
                      type="button"
                      className="brain__btn"
                      disabled={busy}
                      onClick={() => void handleFeedback("misapplied")}
                    >
                      Misapplied
                    </button>
                  </div>

                  <div className="brain__publish-bar">
                    {memoryDetail.repository && (
                      <select
                        className="brain__select"
                        value={publishPath}
                        onChange={(e) => setPublishPath(e.target.value)}
                      >
                        <option value="AGENTS.md">AGENTS.md</option>
                        <option value="CLAUDE.md">CLAUDE.md</option>
                        <option value=".claude/CLAUDE.md">.claude/CLAUDE.md</option>
                      </select>
                    )}
                    <button
                      type="button"
                      className="brain__btn"
                      disabled={busy}
                      onClick={() => void handlePublishMemory()}
                    >
                      Publish to{" "}
                      {memoryDetail.repository ? publishPath : "~/.claude/CLAUDE.md"}
                    </button>
                  </div>

                  <section className="brain__sub">
                    <h3>Evidence ({memoryDetail.evidence.length})</h3>
                    {memoryDetail.evidence.length === 0 ? (
                      <div className="brain__meta">No linked evidence.</div>
                    ) : (
                      <ul className="brain__ev-list">
                        {memoryDetail.evidence.map((ev, idx) => (
                          <li key={idx} className="brain__ev">
                            <div className="brain__row-meta">
                              <span className="brain__chip">{ev.role}</span>
                              <span className="brain__mono">{ev.source_kind}</span>
                              <span className="brain__meta">{ev.availability}</span>
                            </div>
                            {ev.unavailable_reason && (
                              <div className="brain__meta">{ev.unavailable_reason}</div>
                            )}
                            {ev.content && (
                              <pre className="brain__pre">
                                {JSON.stringify(ev.content, null, 2)}
                              </pre>
                            )}
                          </li>
                        ))}
                      </ul>
                    )}
                  </section>

                  {memoryRelated &&
                    (memoryRelated.outgoing.length > 0 ||
                      memoryRelated.incoming.length > 0) && (
                      <section className="brain__sub">
                        <h3>Related Memories</h3>
                        <ul className="brain__list">
                          {[...memoryRelated.outgoing, ...memoryRelated.incoming].map(
                            (rel, idx) => (
                              <li key={`${rel.memory_id}-${idx}`}>
                                <button
                                  type="button"
                                  className="brain__row"
                                  onClick={() => setSelectedMemoryId(rel.memory_id)}
                                >
                                  <div className="brain__row-meta">
                                    <span className="brain__chip">{rel.kind}</span>
                                    <span className="brain__meta">{rel.direction}</span>
                                    <span className="brain__mono">
                                      {rel.repository ?? "global"}
                                    </span>
                                  </div>
                                  <div className="brain__row-title">{rel.title}</div>
                                </button>
                              </li>
                            ),
                          )}
                        </ul>
                      </section>
                    )}

                  <section className="brain__sub">
                    <h3>Revision History ({memoryHistory.length})</h3>
                    <ul className="brain__ev-list">
                      {memoryHistory.map((h) => (
                        <li key={h.revision} className="brain__ev">
                          <div className="brain__row-meta">
                            <span className="brain__mono">rev {h.revision}</span>
                            <span className="brain__chip">{h.state}</span>
                            <span className="brain__meta">
                              {h.recorded_by} ·{" "}
                              {new Date(h.recorded_at).toLocaleString()}
                            </span>
                          </div>
                          {h.change_reason && (
                            <div className="brain__meta">{h.change_reason}</div>
                          )}
                        </li>
                      ))}
                    </ul>
                  </section>
                </div>
              ) : (
                <div className="brain__empty">
                  Select a memory to inspect provenance, relations, and history.
                </div>
              )}
            </div>
          </div>
        )}

        {section === "episodes" && (
          <div className="brain__stack">
            <section className="brain__panel">
              <h2>Reconciliation Candidates ({candidates.length})</h2>
              {candidates.length === 0 ? (
                <div className="brain__empty">No unreviewed similar memory pairs.</div>
              ) : (
                <ul className="brain__ev-list">
                  {candidates.map((c) => (
                    <li
                      key={`${c.left_memory_id}:${c.right_memory_id}`}
                      className="brain__ev"
                    >
                      <div className="brain__row-meta">
                        <span className="brain__chip">
                          sim {(c.similarity * 100).toFixed(0)}%
                        </span>
                        <span className="brain__mono">
                          {c.left_repository ?? "global"} ↔{" "}
                          {c.right_repository ?? "global"}
                        </span>
                      </div>
                      <div className="brain__pair">
                        <div>
                          <strong>{c.left_title}</strong>
                          <p className="brain__meta">{c.left_body.slice(0, 220)}</p>
                        </div>
                        <div>
                          <strong>{c.right_title}</strong>
                          <p className="brain__meta">{c.right_body.slice(0, 220)}</p>
                        </div>
                      </div>
                      <div className="brain__actions">
                        <button
                          type="button"
                          className="brain__btn"
                          disabled={busy}
                          onClick={() => void handleCandidateAction(c, "reinforces")}
                        >
                          Reinforces
                        </button>
                        <button
                          type="button"
                          className="brain__btn"
                          disabled={busy}
                          onClick={() => void handleCandidateAction(c, "contradicts")}
                        >
                          Contradicts
                        </button>
                        <button
                          type="button"
                          className="brain__btn"
                          disabled={busy}
                          onClick={() => void handleCandidateAction(c, "supersedes")}
                        >
                          Supersedes
                        </button>
                        <button
                          type="button"
                          className="brain__btn"
                          disabled={busy}
                          onClick={() => void handleCandidateAction(c, "distinct")}
                        >
                          Keep Distinct
                        </button>
                      </div>
                    </li>
                  ))}
                </ul>
              )}
            </section>

            <div className="brain__grid-2">
              <section className="brain__panel">
                <div className="brain__panel-head">
                  <h2>Inquiries ({inquiries.length})</h2>
                  <button
                    type="button"
                    className="brain__btn"
                    disabled={busy}
                    onClick={() => void handleTriggerJob("investigation")}
                  >
                    Investigate Open Inquiry
                  </button>
                </div>
                {inquiries.length === 0 ? (
                  <div className="brain__empty">No inquiries recorded.</div>
                ) : (
                  <ul className="brain__list">
                    {inquiries.map((inq) => (
                      <li key={inq.id}>
                        <button
                          type="button"
                          className={`brain__row ${
                            selectedInquiry?.id === inq.id ? "brain__row--selected" : ""
                          }`}
                          onClick={() => void getBrainInquiry(inq.id).then(setSelectedInquiry)}
                        >
                          <div className="brain__row-meta">
                            <span className="brain__chip">{inq.status}</span>
                            <span className="brain__chip">{inq.priority}</span>
                            <span className="brain__mono">
                              {inq.repository ?? "global"}
                            </span>
                          </div>
                          <div className="brain__row-title">{inq.question}</div>
                        </button>
                      </li>
                    ))}
                  </ul>
                )}
                {selectedInquiry && (
                  <div className="brain__inline-detail">
                    <h3>{selectedInquiry.question}</h3>
                    <p className="brain__prose">{selectedInquiry.context}</p>
                    {selectedInquiry.resolution && (
                      <p className="brain__meta">
                        Resolution: {selectedInquiry.resolution}
                      </p>
                    )}
                    {selectedInquiry.status !== "resolved" && (
                      <div className="brain__actions">
                        <input
                          className="brain__input"
                          placeholder="Record resolution..."
                          value={resolutionText}
                          onChange={(e) => setResolutionText(e.target.value)}
                        />
                        <button
                          type="button"
                          className="brain__btn brain__btn--primary"
                          disabled={busy}
                          onClick={() => void handleResolveInquiry()}
                        >
                          Resolve
                        </button>
                      </div>
                    )}
                  </div>
                )}
              </section>

              <section className="brain__panel">
                <h2>Episodes ({episodes.length})</h2>
                {episodes.length === 0 ? (
                  <div className="brain__empty">No episodes recorded yet.</div>
                ) : (
                  <ul className="brain__list">
                    {episodes.map((ep) => (
                      <li key={ep.id}>
                        <button
                          type="button"
                          className={`brain__row ${
                            selectedEpisode?.id === ep.id ? "brain__row--selected" : ""
                          }`}
                          onClick={() => void getBrainEpisode(ep.id).then(setSelectedEpisode)}
                        >
                          <div className="brain__row-meta">
                            <span className="brain__chip">{ep.state}</span>
                            <span className="brain__mono">
                              {ep.repository ?? "global"}
                            </span>
                            <span className="brain__meta">
                              {ep.evidence_count} evidence
                            </span>
                          </div>
                          <div className="brain__row-title">{ep.title}</div>
                        </button>
                      </li>
                    ))}
                  </ul>
                )}
                {selectedEpisode && (
                  <div className="brain__inline-detail">
                    <h3>{selectedEpisode.title}</h3>
                    <p className="brain__prose">{selectedEpisode.summary}</p>
                    {selectedEpisode.derived_memories.length > 0 && (
                      <div className="brain__actions">
                        {selectedEpisode.derived_memories.map((m) => (
                          <button
                            key={m.memory_id}
                            type="button"
                            className="brain__btn"
                            onClick={() => {
                              setSelectedMemoryId(m.memory_id);
                              setSection("memories");
                            }}
                          >
                            {m.title}
                          </button>
                        ))}
                      </div>
                    )}
                  </div>
                )}
              </section>
            </div>
          </div>
        )}

        {section === "cognition" && overview && (
          <div className="brain__stack">
            <section className="brain__panel">
              <h2>Cognition Schedules</h2>
              <ul className="brain__ev-list">
                {overview.schedules.map((s) => (
                  <li key={s.job_kind} className="brain__sched-row">
                    <div>
                      <strong className="brain__mono">{s.job_kind}</strong>
                      <div className="brain__meta">
                        Every {s.cadence_hours}h · last:{" "}
                        {s.last_completed_at
                          ? new Date(s.last_completed_at).toLocaleString()
                          : "never"}{" "}
                        {s.trigger_requested_at ? "· run queued" : ""}
                      </div>
                    </div>
                    <div className="brain__actions">
                      <button
                        type="button"
                        className="brain__btn"
                        disabled={busy}
                        onClick={() => void handleScheduleToggle(s.job_kind, !s.paused)}
                      >
                        {s.paused ? "Resume" : "Pause"}
                      </button>
                      <button
                        type="button"
                        className="brain__btn brain__btn--primary"
                        disabled={busy}
                        onClick={() => void handleTriggerJob(s.job_kind)}
                      >
                        Run Now
                      </button>
                    </div>
                  </li>
                ))}
              </ul>
            </section>

            <section className="brain__panel">
              <h2>Recent Cognition Runs ({overview.recent_jobs.length})</h2>
              {overview.recent_jobs.length === 0 ? (
                <div className="brain__empty">No cognition runs recorded yet.</div>
              ) : (
                <ul className="brain__ev-list">
                  {overview.recent_jobs.map((job) => (
                    <li key={job.id} className="brain__ev">
                      <div className="brain__row-meta">
                        <span className="brain__chip">{job.status}</span>
                        <span className="brain__mono">{job.name}</span>
                        <span className="brain__meta">
                          {job.memories_written} memories · {job.episodes_written} episodes ·{" "}
                          {job.inquiries_opened} inquiries
                        </span>
                        <span className="brain__meta">
                          {new Date(job.started_at).toLocaleString()}
                        </span>
                      </div>
                      {job.error && <div className="brain__error">{job.error}</div>}
                    </li>
                  ))}
                </ul>
              )}
            </section>
          </div>
        )}

        {section === "harness" && (
          <div
            className={`brain__split ${
              selectedHarness ? "brain__split--detail" : ""
            }`}
          >
            <div className="brain__master">
              <div className="brain__filters">
                <select
                  className="brain__select"
                  value={harnessRepo}
                  onChange={(e) => setHarnessRepo(e.target.value)}
                  aria-label="Filter harness files by repository"
                >
                  <option value="">Global + existing repo files</option>
                  {repos.map((r) => (
                    <option key={r.name} value={r.name}>
                      {r.name} (include creatable slots)
                    </option>
                  ))}
                </select>
              </div>
              <ul className="brain__list">
                {harnessFiles.map((file) => (
                  <li key={file.id}>
                    <button
                      type="button"
                      className={`brain__row ${
                        selectedHarnessId === file.id ? "brain__row--selected" : ""
                      }`}
                      onClick={() => selectHarness(file)}
                    >
                      <div className="brain__row-meta">
                        <span className="brain__chip">{file.harness}</span>
                        <span className="brain__chip">
                          {file.scope} (P{file.precedence_rank})
                        </span>
                        <span className="brain__meta">
                          {file.exists ? `${file.bytes} B` : "not created"}
                        </span>
                      </div>
                      <div className="brain__row-title brain__mono">
                        {file.display_path}
                      </div>
                    </button>
                  </li>
                ))}
              </ul>
            </div>

            <div className="brain__detail">
              <button
                type="button"
                className="brain__back"
                onClick={() => setSelectedHarnessId(null)}
              >
                <Icon name="arrow-left" size={12} />
                <span>Back to files</span>
              </button>

              {selectedHarness ? (
                <div className="brain__editor">
                  <div className="brain__row-meta">
                    <span className="brain__chip">{selectedHarness.harness}</span>
                    <span className="brain__chip">
                      {selectedHarness.scope} precedence {selectedHarness.precedence_rank}
                    </span>
                    <span className="brain__mono">{selectedHarness.display_path}</span>
                  </div>
                  <textarea
                    className="brain__textarea brain__textarea--code"
                    rows={16}
                    value={harnessDraft}
                    onChange={(e) => setHarnessDraft(e.target.value)}
                  />
                  <div className="brain__actions">
                    <button
                      type="button"
                      className="brain__btn brain__btn--primary"
                      disabled={busy}
                      onClick={() => void handleSaveHarness()}
                    >
                      Save File on Dev Node
                    </button>
                  </div>
                  <div className="brain__sub">
                    <h3>Import into Brain</h3>
                    <div className="brain__filter-row">
                      <input
                        className="brain__input"
                        placeholder="Memory title"
                        value={importTitle}
                        onChange={(e) => setImportTitle(e.target.value)}
                      />
                      <label className="brain__check">
                        <input
                          type="checkbox"
                          checked={importMandatory}
                          onChange={(e) => setImportMandatory(e.target.checked)}
                        />
                        <span>Mandatory</span>
                      </label>
                      <button
                        type="button"
                        className="brain__btn"
                        disabled={busy || !harnessDraft.trim()}
                        onClick={() => void handleImportHarness()}
                      >
                        Import as Memory
                      </button>
                    </div>
                  </div>
                  {selectedHarness.links.length > 0 && (
                    <div className="brain__sub">
                      <h3>Provenance Links ({selectedHarness.links.length})</h3>
                      <ul className="brain__ev-list">
                        {selectedHarness.links.map((l) => (
                          <li key={l.id} className="brain__ev">
                            <span className="brain__chip">{l.direction}</span>{" "}
                            <span className="brain__meta">
                              sha {l.content_sha256.slice(0, 10)} ·{" "}
                              {new Date(l.updated_at).toLocaleString()}
                            </span>
                            {l.memory_id && (
                              <button
                                type="button"
                                className="brain__btn"
                                onClick={() => {
                                  setSelectedMemoryId(l.memory_id);
                                  setSection("memories");
                                }}
                              >
                                Open Memory
                              </button>
                            )}
                          </li>
                        ))}
                      </ul>
                    </div>
                  )}
                </div>
              ) : (
                <div className="brain__empty">
                  Select a native harness memory file (`CLAUDE.md`, `AGENTS.md`, `GEMINI.md`) to
                  inspect, edit, or import into Brain.
                </div>
              )}
            </div>
          </div>
        )}
      </div>
    </div>
  );
}

function KpiCard({
  label,
  value,
  sub,
  tone = "neutral",
  onClick,
}: {
  label: string;
  value: number;
  sub: string;
  tone?: "neutral" | "ok" | "warn" | "crit";
  onClick: () => void;
}) {
  return (
    <button
      type="button"
      className={`brain__kpi brain__kpi--${tone}`}
      onClick={onClick}
    >
      <span className="brain__kpi-label">{label}</span>
      <span className="brain__kpi-value">{value}</span>
      <span className="brain__kpi-sub">{sub}</span>
    </button>
  );
}
