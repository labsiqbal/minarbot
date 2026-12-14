CREATE INDEX IF NOT EXISTS attention_questions ON questions(turn,id) WHERE answer IS NULL;
CREATE INDEX IF NOT EXISTS attention_app_approvals ON composio_calls(turn,call_id) WHERE state='approval';
CREATE INDEX IF NOT EXISTS attention_harness_approvals ON harness_approvals(turn,id) WHERE state='approval';
CREATE INDEX IF NOT EXISTS attention_computer_waits ON computer_waits(turn,call_id) WHERE state='waiting';

CREATE INDEX IF NOT EXISTS attention_finished ON turns(attention_finished_at DESC)
WHERE attention_finished_at IS NOT NULL;

CREATE TRIGGER IF NOT EXISTS attention_turn_finished AFTER UPDATE OF status ON turns
WHEN NEW.status IN('done','failed') AND OLD.status NOT IN('done','failed')
BEGIN
    UPDATE turns SET attention_finished_at=unixepoch() WHERE seq=NEW.seq;
END;
