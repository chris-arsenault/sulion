-- `agent_label` is the session focus: the first `sulion name` in a
-- conversation, changed only by `sulion name --focus`. `agent_task` is the
-- current step, replaced by every later `sulion name`.
ALTER TABLE pty_sessions
    ADD COLUMN agent_task TEXT;
