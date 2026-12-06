WITH observed AS (
    SELECT o.session_uuid, o.turn_id, o.operation_ord, o.pair_id, cs.pty_session_id,
           tt.end_timestamp, coalesce(o.raw_name, o.name) AS tool,
           coalesce(o.input->>'cmd', o.input->>'command', o.input->>'code') AS command,
           coalesce(o.result_payload->>'exit_code', o.input #>> '{runtime_items,-1,runtime_item,exit_code}',
                    substring(o.result_content from '(?m)^Process exited with code (-?[0-9]+)')) AS exit_code,
           concat_ws(E'\n',o.result_content,o.result_payload->>'stderr',o.result_payload->>'output',
               o.result_payload #>> '{runtime_items,-1,runtime_item,aggregated_output}') AS diagnostic,
           o.result_content IS NOT NULL OR o.result_payload IS NOT NULL AS has_result,
           o.is_pending, o.is_error OR o.result_is_error AS flagged
      FROM timeline_turns tt
      JOIN timeline_operations o USING (session_uuid, turn_id)
      JOIN claude_sessions cs USING (session_uuid)
     WHERE tt.end_timestamp >= now() - interval '7 days' AND cs.purged_at IS NULL
), classified AS (
    SELECT *, CASE
        WHEN diagnostic ~ '(?m)^sulion plan: .+' THEN 'Plan command rejected'
        WHEN diagnostic ~* '(?m)^(apply_patch verification failed:|Failed to find expected lines in|Update File Error: Duplicate Path)' THEN 'Native edit rejected'
        WHEN diagnostic ~* '(?m)^(with-cred|credential-helper):.*(denied|refused|forbidden)' THEN 'Credential denied'
        WHEN diagnostic ~ '(?m)^(test result: FAILED|FAIL +[^ ]|FAILED .+::)' THEN 'Test failed'
        WHEN (command ~ '^\s*(rg|grep)\s' OR command ~ '^\s*(?:/bin/)?(?:ba|z)?sh\s+-[a-z]*c\s+[''"]?\s*(rg|grep)\s')
          AND command !~ '[|;&]' AND exit_code = '1'
          AND coalesce(diagnostic,'') !~ '(?m)^(rg|grep):' THEN 'Negative lookup'
        WHEN flagged OR exit_code ~ '^(-[0-9]+|[1-9][0-9]*)$' THEN 'Other recorded error'
        WHEN is_pending THEN 'Pending'
        WHEN exit_code = '0' THEN 'Successful exit'
        WHEN NOT has_result THEN 'No retained result'
        WHEN command IS NULL AND exit_code IS NULL THEN 'Completed'
        ELSE 'Outcome unknown'
    END AS outcome FROM observed
), ranked AS (
    SELECT *, row_number() OVER (PARTITION BY tool, outcome ORDER BY end_timestamp DESC,
        session_uuid, turn_id DESC, operation_ord DESC) AS example_number FROM classified
)
SELECT tool, outcome, count(*) AS calls, sum(count(*)) OVER (PARTITION BY tool)::bigint AS tool_total,
       jsonb_agg(jsonb_build_object('session',session_uuid,'turn',turn_id,'number',operation_ord,
           'pair',pair_id,'pty',pty_session_id,'command',left(command,600),'exit_code',exit_code)
           ORDER BY example_number) FILTER (WHERE example_number <= 3) AS examples
  FROM ranked GROUP BY tool, outcome ORDER BY tool, calls DESC, outcome
