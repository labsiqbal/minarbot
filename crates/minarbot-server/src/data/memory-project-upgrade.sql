-- Move existing units in place so an upgrade preserves source IDs, edits,
-- pins and extraction progress. The enclosing schema transaction checks
-- composite foreign keys once both sides have moved.
PRAGMA defer_foreign_keys=ON;
CREATE TEMP TABLE memory_moves(unit INTEGER PRIMARY KEY, previous TEXT NOT NULL, bank TEXT NOT NULL);
INSERT INTO memory_moves
SELECT u.id,u.bank,h.bank FROM memory_units u JOIN memory_history_scope h ON h.id=u.source_id
WHERE u.origin IN ('prompt','reply') AND u.bank<>h.bank AND h.bank LIKE 'threads:%';
INSERT INTO memory_moves
SELECT f.unit,m.previous,m.bank FROM memory_facts f JOIN memory_moves m ON m.unit=f.raw;

-- A summary with evidence from different conversations is unsafe in any
-- one of them. Keep it recoverable, outside every searchable conversation.
INSERT INTO memory_moves
SELECT e.observation,o.bank,
    CASE WHEN count(DISTINCT coalesce(m.bank,o.bank))=1 THEN max(m.bank)
         ELSE 'isolated:'||e.observation END
FROM memory_observation_evidence e JOIN memory_observations o ON o.unit=e.observation
LEFT JOIN memory_moves m ON m.unit=e.fact
GROUP BY e.observation HAVING count(m.unit)>0;
INSERT OR IGNORE INTO memory_banks SELECT DISTINCT bank FROM memory_moves;

DELETE FROM memory_links
WHERE coalesce((SELECT bank FROM memory_moves WHERE unit=source),bank)
      <>coalesce((SELECT bank FROM memory_moves WHERE unit=target),bank);
UPDATE memory_links SET bank=m.bank FROM memory_moves m WHERE memory_links.source=m.unit;
UPDATE memory_unit_entities SET bank=m.bank FROM memory_moves m WHERE memory_unit_entities.unit=m.unit;
UPDATE memory_observations SET bank=m.bank FROM memory_moves m WHERE memory_observations.unit=m.unit;
UPDATE memory_units SET bank=m.bank FROM memory_moves m WHERE memory_units.id=m.unit;
UPDATE memory_mental_models SET answer='',evidence='[]',generation=-1,retry_at=0
WHERE bank IN (SELECT previous FROM memory_moves);
DROP TABLE memory_moves;
