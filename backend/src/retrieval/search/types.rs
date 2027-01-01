use super::*;

#[derive(Debug, Deserialize)]
pub(in crate::retrieval) struct SearchQuery {
    pub(super) q: String,
    pub(super) scope: Option<String>,
    pub(super) repo: Option<String>,
    pub(super) agent_session_uuid: Option<Uuid>,
    pub(super) pty_session_id: Option<Uuid>,
    pub(super) workspace_id: Option<Uuid>,
    pub(super) cwd: Option<String>,
    pub(super) include: Option<String>,
    pub(super) file_path: Option<String>,
    pub(super) tool_category: Option<String>,
    pub(super) tool_name: Option<String>,
    pub(super) include_low_value: Option<bool>,
    pub(super) agent: Option<String>,
    pub(super) model: Option<String>,
    pub(super) errors_only: Option<bool>,
    pub(super) since: Option<DateTime<Utc>>,
    pub(super) until: Option<DateTime<Utc>>,
    pub(super) limit: Option<i64>,
    pub(super) offset: Option<i64>,
    pub(super) search_mode: Option<String>,
}

#[derive(Debug, Serialize)]
pub(in crate::retrieval) struct SearchResponse {
    pub(super) context: ResolvedContext,
    pub(super) search_mode: String,
    pub(super) warnings: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) brain_guidance: Vec<BrainGuidanceHit>,
    pub(super) results: Vec<SearchHit>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) next_offset: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
pub(in crate::retrieval) struct BrainGuidanceHit {
    pub(in crate::retrieval) memory_id: Uuid,
    pub(in crate::retrieval) revision: i64,
    pub(in crate::retrieval) kind: crate::brain::KnowledgeKind,
    pub(in crate::retrieval) authority: crate::brain::Authority,
    pub(in crate::retrieval) mandatory: bool,
    pub(in crate::retrieval) title: String,
    pub(in crate::retrieval) snippet: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::retrieval) score: Option<f32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(in crate::retrieval) conflicts: Vec<crate::brain::RevisionRef>,
}

#[derive(Debug, Clone, Serialize)]
pub(in crate::retrieval) struct RelatedBranch {
    pub(in crate::retrieval) plan_id: Uuid,
    pub(in crate::retrieval) title: String,
    pub(in crate::retrieval) status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::retrieval) phase_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::retrieval) phase_title: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub(in crate::retrieval) struct EpisodeTurn {
    pub(in crate::retrieval) agent_session_uuid: Uuid,
    pub(in crate::retrieval) turn_id: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::retrieval) timestamp: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::retrieval) user_prompt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::retrieval) assistant_response: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(in crate::retrieval) provenance_kinds: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub(in crate::retrieval) struct ProvenanceLink {
    pub(in crate::retrieval) via: &'static str,
    pub(in crate::retrieval) label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::retrieval) plan_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::retrieval) agent_session_uuid: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::retrieval) turn_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::retrieval) file_path: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
pub(super) enum SearchHit {
    Plan {
        source_kind: &'static str,
        #[serde(flatten)]
        matched: Box<super::super::plan_records::PlanMatch>,
    },
    Topics {
        source_kind: &'static str,
        #[serde(flatten)]
        matched: super::topics::SessionMatch,
    },
    Transcript(Box<SearchResult>),
}

#[derive(Debug, Clone, Serialize)]
pub(in crate::retrieval) struct SearchResult {
    pub(super) source_kind: String,
    pub(super) score: f32,
    pub(super) lexical_score: Option<f32>,
    pub(super) semantic_score: Option<f32>,
    pub(super) repo: Option<String>,
    pub(super) agent_session_uuid: Uuid,
    pub(super) agent: String,
    pub(super) pty_session_id: Option<Uuid>,
    pub(super) turn_id: Option<i64>,
    pub(super) operation_ord: Option<i32>,
    pub(super) byte_offset: Option<i64>,
    pub(super) block_ord: Option<i32>,
    pub(super) timestamp: Option<DateTime<Utc>>,
    pub(super) preview: String,
    pub(super) snippet: String,
    pub(super) tool: Option<ToolSearchPayload>,
    pub(super) evidence: Option<EvidencePacket>,
    /// The session was purged to its turn digest: the hit comes from the
    /// turn's markdown, and operation-level detail needs a restore.
    #[serde(default)]
    pub(super) archived: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) episode_turns: Vec<EpisodeTurn>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) related_links: Vec<ProvenanceLink>,
    /// True when the full source text matched the query verbatim or matched
    /// every identifier/path literal token in the query. Used for the RRF
    /// exact-literal lane and never serialized.
    #[serde(skip)]
    pub(super) exact_match: bool,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct ToolSearchPayload {
    pub(super) name: String,
    pub(super) raw_name: Option<String>,
    pub(super) operation_type: Option<String>,
    pub(super) operation_category: Option<String>,
    pub(super) input: Option<Value>,
    pub(super) result_content: Option<String>,
    pub(super) result_payload: Option<Value>,
    pub(super) is_error: bool,
}

#[derive(Debug, Clone, Serialize)]
pub(in crate::retrieval) struct EvidencePacket {
    pub(super) turn_preview: Option<String>,
    pub(super) turn_start_timestamp: Option<DateTime<Utc>>,
    pub(super) turn_end_timestamp: Option<DateTime<Utc>>,
    pub(super) operations: Vec<EvidenceOperation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) total_operations: Option<i64>,
    pub(super) file_touches: Vec<EvidenceFileTouch>,
    /// Operations are gone for an archived turn; `file_touches` then comes
    /// from the digest's own file list.
    #[serde(default)]
    pub(super) archived: bool,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct EvidenceOperation {
    pub(super) operation_ord: i32,
    pub(super) name: String,
    pub(super) operation_category: Option<String>,
    pub(super) operation_type: Option<String>,
    pub(super) is_error: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) exit_code: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) excerpt: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct EvidenceFileTouch {
    pub(super) repo: String,
    pub(super) path: String,
    pub(super) touch_kind: String,
    pub(super) is_write: bool,
    pub(super) change_kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) commit_sha: Option<String>,
}

#[derive(Clone)]
pub(super) struct SearchFilters {
    pub(super) user_only: bool,
    pub(super) context: ResolvedContext,
    pub(super) include: HashSet<SourceKind>,
    pub(super) file_path: Option<String>,
    pub(super) tool_category: Option<String>,
    pub(super) tool_name: Option<String>,
    pub(super) include_low_value: bool,
    pub(super) agent: Option<String>,
    pub(super) model: Option<String>,
    pub(super) errors_only: bool,
    pub(super) since: Option<DateTime<Utc>>,
    pub(super) until: Option<DateTime<Utc>>,
    pub(super) limit: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct ResultKey {
    source_kind: String,
    session_uuid: Uuid,
    byte_offset: Option<i64>,
    block_ord: Option<i32>,
    turn_id: Option<i64>,
    operation_ord: Option<i32>,
}

impl ResultKey {
    pub(super) fn from_result(result: &SearchResult) -> Self {
        Self {
            source_kind: result.source_kind.clone(),
            session_uuid: result.agent_session_uuid,
            byte_offset: result.byte_offset,
            block_ord: result.block_ord,
            turn_id: result.turn_id,
            operation_ord: result.operation_ord,
        }
    }
}

pub(super) struct ParsedSearch {
    pub(super) q: String,
    pub(super) search_mode: SearchMode,
    pub(super) topics_only: bool,
    pub(super) show_topics: bool,
    pub(super) offset: i64,
    pub(super) filters: SearchFilters,
}

pub(super) async fn parse_search_request(
    pool: &Pool,
    headers: &HeaderMap,
    query: SearchQuery,
) -> Result<ParsedSearch, RetrievalError> {
    let q = query.q.trim().to_string();
    if q.is_empty() {
        return Err(RetrievalError::bad_request("q must not be empty"));
    }
    let scope = Scope::parse(query.scope.as_deref())?;
    let search_mode = SearchMode::parse(query.search_mode.as_deref())?;
    let tool_category = clean_opt(query.tool_category);
    let tool_name = clean_opt(query.tool_name);
    let include_raw = query.include.as_deref().or_else(|| {
        if tool_category.is_some() || tool_name.is_some() {
            Some("tools")
        } else {
            None
        }
    });
    let user_only = include_raw == Some("user-only");
    let topics_only = include_raw == Some("topics");
    let include = match include_raw {
        Some("topics") => HashSet::new(),
        Some("user-only") => parse_includes(Some("user"))?,
        _ => parse_includes(include_raw)?,
    };
    let limit = query.limit.unwrap_or(20).clamp(1, MAX_SEARCH_LIMIT);
    let context_query = ContextQuery {
        repo: query.repo.clone(),
        scope: query.scope.clone(),
        agent_session_uuid: query.agent_session_uuid,
        pty_session_id: query.pty_session_id,
        workspace_id: query.workspace_id,
        cwd: query.cwd.clone(),
    };
    let context = resolve_context(pool, headers, context_query, scope).await?;
    let filters = SearchFilters {
        user_only,
        context,
        include,
        file_path: clean_opt(query.file_path),
        tool_category,
        tool_name,
        include_low_value: query.include_low_value.unwrap_or(false),
        agent: clean_opt(query.agent),
        model: clean_opt(query.model),
        errors_only: query.errors_only.unwrap_or(false),
        since: query.since,
        until: query.until,
        limit,
    };
    let show_topics = (topics_only || include_raw.is_none())
        && filters.file_path.is_none()
        && filters.tool_category.is_none()
        && filters.tool_name.is_none()
        && !filters.errors_only;
    if topics_only && !show_topics {
        return Err(RetrievalError::bad_request(
            "topic search cannot filter tool evidence",
        ));
    }
    if !topics_only && query.offset.is_some() {
        return Err(RetrievalError::bad_request("offset requires topic search"));
    }
    Ok(ParsedSearch {
        q,
        search_mode,
        topics_only,
        show_topics,
        offset: query.offset.unwrap_or(0).max(0),
        filters,
    })
}
