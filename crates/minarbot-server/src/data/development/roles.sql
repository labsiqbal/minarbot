-- Before roles decided access (roles=0), the owner granted it member by member
-- and a member without a row had none. Nobody gains access here: a member left
-- out of a project the owner set up for GitHub stays out until the owner
-- changes it. A project saved with GitHub off recorded 'off' for everyone,
-- which was not a choice about any of them.
DELETE FROM project_developers WHERE project IN (
    SELECT p.project FROM project_development p WHERE p.roles=0 AND p.github=0
    AND NOT EXISTS(SELECT 1 FROM project_developers g WHERE g.project=p.project AND g.git<>'off'));
INSERT OR IGNORE INTO project_developers(project,agent,git)
SELECT p.project,m.agent,'off' FROM project_development p
JOIN local_project_members m ON m.project=p.project
WHERE p.roles=0 AND (p.github=1
    OR EXISTS(SELECT 1 FROM project_developers g WHERE g.project=p.project));
-- What is left allows no less than the role does.
DELETE FROM project_developers WHERE project IN (SELECT project FROM project_development WHERE roles=0)
AND (git='write' OR git='read' AND EXISTS(SELECT 1 FROM local_project_members m
    WHERE m.project=project_developers.project AND m.agent=project_developers.agent AND m.write=0));
UPDATE project_development SET roles=1 WHERE roles=0;
