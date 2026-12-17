ALTER TABLE plan_phases ADD COLUMN assigned_role text;
ALTER TABLE plan_attachments ADD COLUMN phase_id uuid REFERENCES plan_phases(id) ON DELETE SET NULL;
-- Preserve the originating assignment even when a worker later switches plans.
CREATE UNIQUE INDEX plan_assignment_session ON plan_attachments(pty_session_id) WHERE phase_id IS NOT NULL;
