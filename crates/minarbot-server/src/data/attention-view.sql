CREATE VIEW conversation_attention AS
-- Open requests are few and turns are many, so the view starts from the
-- requests and finds each one's turn by id. CROSS JOIN keeps that order
-- whatever the planner estimates.
WITH requests(turn,kind,request) AS (
    SELECT turn,'question',id FROM questions WHERE answer IS NULL
    UNION ALL
    SELECT turn,'app',call_id FROM composio_calls WHERE state='approval'
    UNION ALL
    SELECT turn,'harness',id FROM harness_approvals WHERE state='approval'
    UNION ALL
    SELECT turn,'computer',call_id FROM computer_waits WHERE state='waiting'
)
SELECT coalesce(th.agent,t.agent) AS agent,t.thread,t.channel,t.seq,t.id AS turn,
       coalesce(r.root,t.id) AS focus,requests.kind,requests.request
FROM requests
CROSS JOIN turns t ON t.id=requests.turn
LEFT JOIN threads th ON th.id=t.thread
LEFT JOIN channels c ON c.id=t.channel
LEFT JOIN room_turns r ON r.turn=t.id
LEFT JOIN agent_visibility v ON v.agent=coalesce(th.agent,t.agent)
WHERE coalesce(th.archived,0)=0 AND coalesce(th.deleted,0)=0 AND coalesce(c.archived,0)=0
  AND (t.channel IS NOT NULL OR coalesce(v.hidden,0)=0)
  AND CASE requests.kind
    WHEN 'question' THEN t.paused=1 AND t.status IN('queued','interrupted')
    WHEN 'app' THEN t.status='queued'
    WHEN 'harness' THEN t.status='running'
    WHEN 'computer' THEN t.status NOT IN('done','cancelled')
  END;
