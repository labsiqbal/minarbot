-- What the turn scheduler, the notification collector and conversation pages
-- read by, so their cost follows the open work and the conversation, not the
-- whole history. The conversation indexes leave out turns outside any
-- conversation, so a lookup for those reads by agent instead.
CREATE INDEX IF NOT EXISTS turns_thread_seq ON turns(thread,seq) WHERE thread IS NOT NULL;
CREATE INDEX IF NOT EXISTS turns_channel_seq ON turns(channel,seq) WHERE channel IS NOT NULL;
CREATE INDEX IF NOT EXISTS turns_queued ON turns(seq) WHERE status='queued';
CREATE INDEX IF NOT EXISTS turns_interrupted ON turns(seq) WHERE status='interrupted';
CREATE INDEX IF NOT EXISTS turns_paused ON turns(agent) WHERE paused=1;
CREATE INDEX IF NOT EXISTS turns_steer_target ON turns(dispatch_target) WHERE dispatch_mode='steer';
-- Deleting a turn checks which turns wait for it.
CREATE INDEX IF NOT EXISTS turns_waiting_for ON turns(waiting_for) WHERE waiting_for IS NOT NULL;
