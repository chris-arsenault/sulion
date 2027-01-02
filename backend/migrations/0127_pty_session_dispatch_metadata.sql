-- Mark headless/non-interactive dispatched worker sessions so they are excluded
-- from the normal Session Overview and rendered as non-clickable subagent lines
-- nested under their spawning PTY (with their spawn prompt available on hover).
LOCK TABLE pty_sessions IN ACCESS EXCLUSIVE MODE;

ALTER TABLE pty_sessions
    ADD COLUMN IF NOT EXISTS headless BOOLEAN NOT NULL DEFAULT FALSE,
    ADD COLUMN IF NOT EXISTS spawned_by_pty_id UUID NULL REFERENCES pty_sessions(id) ON DELETE SET NULL,
    ADD COLUMN IF NOT EXISTS dispatch_prompt TEXT NULL;

UPDATE pty_sessions ps
   SET headless = TRUE
 WHERE headless = FALSE
   AND EXISTS (
       SELECT 1
         FROM plan_attachments pa
        WHERE pa.pty_session_id = ps.id
          AND pa.claimed = TRUE
   );

CREATE INDEX IF NOT EXISTS pty_sessions_spawned_by_idx
    ON pty_sessions (spawned_by_pty_id)
    WHERE spawned_by_pty_id IS NOT NULL;
