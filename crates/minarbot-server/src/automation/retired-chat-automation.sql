-- Keep routine definitions and run history. Remove the signing setup.
DELETE FROM webhook_commands
 WHERE json_extract(result, '$.route') IN (
    SELECT h.route FROM webhooks h JOIN routines r ON r.id=h.routine WHERE r.webhook_source='slack'
 );
DELETE FROM webhook_receipts WHERE routine IN (SELECT id FROM routines WHERE webhook_source='slack');
DELETE FROM webhooks WHERE routine IN (SELECT id FROM routines WHERE webhook_source='slack');
UPDATE routines SET enabled=0,webhook_source=NULL,revision=revision+1 WHERE webhook_source='slack';

-- Keep graphs and completed runs for editing and history. Stop scheduled and active runs.
UPDATE workflow_schedules SET enabled=0,revision=revision+1
 WHERE enabled=1 AND workflow IN (
    SELECT w.id FROM workflows w JOIN workflow_versions v ON v.workflow=w.id AND v.revision=w.revision
     WHERE json_valid(v.graph) AND (
        json_type(v.graph, '$.trigger') IS NOT NULL OR EXISTS (
            SELECT 1 FROM json_each(v.graph, '$.nodes')
             WHERE json_type(CASE WHEN type='object' THEN value END, '$.discordChannel') IS NOT NULL
        )
     )
 );
UPDATE workflow_runs
 SET status='failed',revision=revision+1,
     error='Replace the removed chat app trigger or output before running this workflow.'
 WHERE status IN ('ready','waiting','approval') AND json_valid(graph) AND (
    json_type(graph, '$.trigger') IS NOT NULL OR EXISTS (
        SELECT 1 FROM json_each(graph, '$.nodes')
         WHERE json_type(CASE WHEN type='object' THEN value END, '$.discordChannel') IS NOT NULL
    )
 );
