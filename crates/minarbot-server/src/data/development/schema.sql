-- Local project services are off until the owner selects a repository and
-- turns GitHub on. The token stays in Environment.
CREATE TABLE IF NOT EXISTS project_development (
    project TEXT PRIMARY KEY REFERENCES local_projects(id),
    repo TEXT NOT NULL, base TEXT NOT NULL,
    github INTEGER NOT NULL CHECK(github IN(0,1)),
    sandbox INTEGER NOT NULL CHECK(sandbox IN(0,1) AND sandbox>=github),
    prefixes TEXT NOT NULL,
    revision INTEGER NOT NULL
) STRICT;
-- A member's role decides its access: Can edit pushes work branches and opens
-- drafts, Read only reads. A row here allows less than that, 'off' or 'read'. It
-- stays when the member leaves, so joining again never lifts it.
CREATE TABLE IF NOT EXISTS project_developers (
    project TEXT NOT NULL REFERENCES project_development(project) ON DELETE CASCADE,
    agent TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
    git TEXT NOT NULL CHECK(git IN('off','read','write')),
    PRIMARY KEY(project,agent)
) STRICT;
-- A rotated or removed credential needs an explicit new grant.
CREATE TRIGGER IF NOT EXISTS github_token_removed AFTER DELETE ON project_environment
WHEN OLD.name IN ('GITHUB_TOKEN','GH_TOKEN') BEGIN
    UPDATE project_development SET github=0,revision=revision+1 WHERE project=OLD.project AND github=1;
END;
CREATE TRIGGER IF NOT EXISTS github_token_changed AFTER UPDATE OF ciphertext ON project_environment
WHEN OLD.name IN ('GITHUB_TOKEN','GH_TOKEN') BEGIN
    UPDATE project_development SET github=0,revision=revision+1 WHERE project=OLD.project AND github=1;
END;
CREATE TRIGGER IF NOT EXISTS github_token_added AFTER INSERT ON project_environment
WHEN NEW.name IN ('GITHUB_TOKEN','GH_TOKEN') BEGIN
    UPDATE project_development SET github=0,revision=revision+1 WHERE project=NEW.project AND github=1;
END;
