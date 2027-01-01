ALTER TABLE timeline_file_touches
    ADD COLUMN IF NOT EXISTS change_kind TEXT NOT NULL DEFAULT 'reference'
        CHECK (change_kind IN ('reference', 'attempted_edit', 'confirmed_edit', 'committed_ref')),
    ADD COLUMN IF NOT EXISTS commit_sha TEXT;

UPDATE timeline_file_touches ft
   SET change_kind = CASE
           WHEN COALESCE(op.is_error OR op.result_is_error OR op.is_pending, FALSE) THEN 'attempted_edit'
           ELSE 'confirmed_edit'
       END,
       is_write = NOT COALESCE(op.is_error OR op.result_is_error OR op.is_pending, FALSE)
  FROM (
      SELECT ft2.session_uuid, ft2.turn_id, ft2.touch_ord,
             op.is_error, op.result_is_error, op.is_pending
        FROM timeline_file_touches ft2
        LEFT JOIN timeline_operations op
          ON op.session_uuid = ft2.session_uuid
         AND op.turn_id = ft2.turn_id
         AND op.operation_ord = ft2.operation_ord
       WHERE ft2.is_write = TRUE
         AND ft2.change_kind = 'reference'
  ) op
 WHERE ft.session_uuid = op.session_uuid
   AND ft.turn_id = op.turn_id
   AND ft.touch_ord = op.touch_ord;
