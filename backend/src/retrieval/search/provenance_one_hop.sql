WITH hits AS (
    SELECT hit_idx, plan_id, session_uuid, turn_id
      FROM unnest($1::INT[], $2::UUID[], $3::UUID[], $4::BIGINT[])
        AS h(hit_idx, plan_id, session_uuid, turn_id)
), branch_ranked AS (
    SELECT h.hit_idx,
           'branch'::TEXT AS via,
           dst.title || ' [' || dst.status || ']' AS label,
           dst.id AS plan_id,
           NULL::UUID AS agent_session_uuid,
           NULL::BIGINT AS turn_id,
           NULL::TEXT AS file_path,
           ROW_NUMBER() OVER (
               PARTITION BY h.hit_idx
               ORDER BY dst.updated_at DESC, dst.id
           ) AS rn
      FROM hits h
      JOIN visible_plans($5) src ON src.id = h.plan_id
      JOIN visible_plans($5) dst
        ON dst.root_plan_id = src.root_plan_id
       AND dst.id <> src.id
     WHERE h.plan_id IS NOT NULL
       AND ($6::TEXT IS NULL OR dst.repo_name = $6)
       AND ($7::TIMESTAMPTZ IS NULL OR dst.updated_at >= $7)
       AND ($8::TIMESTAMPTZ IS NULL OR dst.updated_at <= $8)
), child_ranked AS (
    SELECT h.hit_idx,
           'child_session'::TEXT AS via,
           COALESCE(
               NULLIF(trim(left(lt.preview, 120)), ''),
               'subagent session (' || child.agent || ')'
           ) AS label,
           NULL::UUID AS plan_id,
           child.session_uuid AS agent_session_uuid,
           lt.turn_id AS turn_id,
           NULL::TEXT AS file_path,
           ROW_NUMBER() OVER (
               PARTITION BY h.hit_idx
               ORDER BY COALESCE(lt.end_timestamp, child.started_at) DESC NULLS LAST, child.session_uuid
           ) AS rn
      FROM hits h
      JOIN visible_sessions($5) parent_s ON parent_s.session_uuid = h.session_uuid
      JOIN visible_sessions($5) child ON child.parent_session_uuid = parent_s.session_uuid
      LEFT JOIN pty_sessions pps ON pps.id = parent_s.pty_session_id
      LEFT JOIN agent_session_metadata pasm ON pasm.session_uuid = parent_s.session_uuid
      LEFT JOIN pty_sessions cps ON cps.id = child.pty_session_id
      LEFT JOIN agent_session_metadata casm ON casm.session_uuid = child.session_uuid
      LEFT JOIN LATERAL (
          SELECT tt.turn_id, tt.preview, tt.start_timestamp, tt.end_timestamp
            FROM timeline_turns tt
           WHERE tt.session_uuid = child.session_uuid
             AND ($7::TIMESTAMPTZ IS NULL OR tt.end_timestamp >= $7)
             AND ($8::TIMESTAMPTZ IS NULL OR tt.start_timestamp <= $8)
           ORDER BY tt.end_timestamp DESC, tt.turn_id DESC
           LIMIT 1
      ) lt ON TRUE
     WHERE h.session_uuid IS NOT NULL
       AND ($6::TEXT IS NULL OR COALESCE(
               cps.repo,
               CASE
                   WHEN casm.cwd LIKE '/home/sulion/repos/%'
                       THEN split_part(substr(casm.cwd, length('/home/sulion/repos/') + 1), '/', 1)
                   WHEN casm.cwd LIKE '/home/sulion/workspaces/%'
                       THEN split_part(substr(casm.cwd, length('/home/sulion/workspaces/') + 1), '/', 1)
                   ELSE NULL
               END,
               pps.repo,
               CASE
                   WHEN pasm.cwd LIKE '/home/sulion/repos/%'
                       THEN split_part(substr(pasm.cwd, length('/home/sulion/repos/') + 1), '/', 1)
                   WHEN pasm.cwd LIKE '/home/sulion/workspaces/%'
                       THEN split_part(substr(pasm.cwd, length('/home/sulion/workspaces/') + 1), '/', 1)
                   ELSE NULL
               END
           ) = $6)
       AND ($7::TIMESTAMPTZ IS NULL OR COALESCE(lt.end_timestamp, child.started_at) >= $7)
       AND ($8::TIMESTAMPTZ IS NULL OR COALESCE(lt.start_timestamp, child.started_at) <= $8)
), src_file_writes AS (
    SELECT h.hit_idx, src_ft.session_uuid, src_ft.turn_id,
           src_ft.repo_name, src_ft.repo_rel_path, src_ft.touch_ord
      FROM hits h
      JOIN visible_sessions($5) src_s ON src_s.session_uuid = h.session_uuid
      JOIN timeline_file_touches src_ft
        ON src_ft.session_uuid = src_s.session_uuid
       AND src_ft.turn_id = h.turn_id
       AND src_ft.is_write = TRUE
     WHERE h.session_uuid IS NOT NULL AND h.turn_id IS NOT NULL
    UNION ALL
    SELECT h.hit_idx, tt.session_uuid, tt.turn_id,
           f.elem ->> 'repo' AS repo_name,
           f.elem ->> 'path' AS repo_rel_path,
           f.ord::INT AS touch_ord
      FROM hits h
      JOIN visible_sessions($5) src_s ON src_s.session_uuid = h.session_uuid
      JOIN timeline_turns tt
        ON tt.session_uuid = src_s.session_uuid
       AND tt.turn_id = h.turn_id
      CROSS JOIN LATERAL jsonb_array_elements(tt.files_json) WITH ORDINALITY AS f(elem, ord)
     WHERE h.session_uuid IS NOT NULL
       AND h.turn_id IS NOT NULL
       AND src_s.purged_at IS NOT NULL
       AND COALESCE((f.elem ->> 'write')::BOOLEAN, FALSE) = TRUE
       AND f.elem ->> 'repo' IS NOT NULL
       AND f.elem ->> 'path' IS NOT NULL
), file_matches AS (
    SELECT src.hit_idx,
           dst_ft.repo_rel_path,
           dst_ft.session_uuid AS agent_session_uuid,
           dst_ft.turn_id,
           tt.preview,
           tt.end_timestamp AS sort_ts,
           src.touch_ord
      FROM src_file_writes src
      JOIN timeline_file_touches dst_ft
        ON dst_ft.repo_name = src.repo_name
       AND dst_ft.repo_rel_path = src.repo_rel_path
       AND dst_ft.is_write = TRUE
       AND (dst_ft.session_uuid, dst_ft.turn_id) <> (src.session_uuid, src.turn_id)
      JOIN visible_sessions($5) dst_s ON dst_s.session_uuid = dst_ft.session_uuid
      JOIN timeline_turns tt
        ON tt.session_uuid = dst_ft.session_uuid
       AND tt.turn_id = dst_ft.turn_id
     WHERE ($6::TEXT IS NULL OR dst_ft.repo_name = $6)
       AND ($7::TIMESTAMPTZ IS NULL OR tt.end_timestamp >= $7)
       AND ($8::TIMESTAMPTZ IS NULL OR tt.start_timestamp <= $8)
    UNION ALL
    SELECT src.hit_idx,
           src.repo_rel_path,
           tt.session_uuid AS agent_session_uuid,
           tt.turn_id,
           tt.preview,
           tt.end_timestamp AS sort_ts,
           src.touch_ord
      FROM src_file_writes src
      JOIN timeline_turns tt
        ON (tt.session_uuid, tt.turn_id) <> (src.session_uuid, src.turn_id)
       AND tt.files_json @> jsonb_build_array(
               jsonb_build_object('repo', src.repo_name, 'path', src.repo_rel_path, 'write', TRUE)
           )
      JOIN visible_sessions($5) dst_s ON dst_s.session_uuid = tt.session_uuid
     WHERE dst_s.purged_at IS NOT NULL
       AND ($6::TEXT IS NULL OR src.repo_name = $6)
       AND ($7::TIMESTAMPTZ IS NULL OR tt.end_timestamp >= $7)
       AND ($8::TIMESTAMPTZ IS NULL OR tt.start_timestamp <= $8)
), file_candidates AS (
    SELECT DISTINCT ON (hit_idx, agent_session_uuid, turn_id)
           hit_idx,
           'shared_file'::TEXT AS via,
           repo_rel_path || CASE
               WHEN NULLIF(trim(preview), '') IS NOT NULL
                   THEN ' — ' || left(trim(preview), 100)
               ELSE ''
           END AS label,
           NULL::UUID AS plan_id,
           agent_session_uuid,
           turn_id,
           repo_rel_path AS file_path,
           sort_ts
      FROM file_matches
     ORDER BY hit_idx, agent_session_uuid, turn_id, touch_ord ASC
), file_ranked AS (
    SELECT hit_idx, via, label, plan_id, agent_session_uuid, turn_id, file_path,
           ROW_NUMBER() OVER (
               PARTITION BY hit_idx
               ORDER BY sort_ts DESC, agent_session_uuid, turn_id
           ) AS rn
      FROM file_candidates
)
SELECT hit_idx, via, label, plan_id, agent_session_uuid, turn_id, file_path
  FROM (
      SELECT hit_idx, via, label, plan_id, agent_session_uuid, turn_id, file_path, 1 AS prio, rn
        FROM branch_ranked WHERE rn <= 2
      UNION ALL
      SELECT hit_idx, via, label, plan_id, agent_session_uuid, turn_id, file_path, 2 AS prio, rn
        FROM child_ranked WHERE rn <= 2
      UNION ALL
      SELECT hit_idx, via, label, plan_id, agent_session_uuid, turn_id, file_path, 3 AS prio, rn
        FROM file_ranked WHERE rn <= 2
  ) combined
 ORDER BY hit_idx, rn ASC, prio ASC
