CREATE VIEW memory_learning_candidates AS
SELECT t.id,t.agent,coalesce(nullif(a.memory_model,''),a.model) AS model
FROM turns t JOIN agents a ON a.id=t.agent
WHERE t.status='done' AND a.learn_from_conversations=1
  AND (t.parent IS NULL OR (t.channel IS NOT NULL AND EXISTS(
      SELECT 1 FROM room_turns r WHERE r.turn=t.id AND r.silent IS NULL)))
  AND t.agent<>'00000000-0000-4000-8000-000000000005'
  AND t.id<>t.agent
  AND coalesce(t.routing,'') NOT IN ('clarify','none')
  AND NOT EXISTS(SELECT 1 FROM hub_link_turns WHERE turn_id=t.id);
