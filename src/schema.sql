CREATE TABLE projects (
    id TEXT PRIMARY KEY, path TEXT NOT NULL, name TEXT NOT NULL, kind TEXT NOT NULL,
    args TEXT, UNIQUE(path, kind)
);
CREATE TABLE defaults (kind TEXT PRIMARY KEY, args TEXT NOT NULL);
CREATE TABLE groups (id TEXT PRIMARY KEY, name TEXT NOT NULL, root TEXT UNIQUE);
CREATE TABLE members (
    group_id TEXT NOT NULL REFERENCES groups(id), project_id TEXT NOT NULL REFERENCES projects(id),
    PRIMARY KEY(group_id, project_id)
);
CREATE INDEX project_groups ON members(project_id);
CREATE TABLE configs (
    id TEXT PRIMARY KEY, project_id TEXT NOT NULL REFERENCES projects(id), root TEXT NOT NULL,
    package TEXT NOT NULL, bin TEXT NOT NULL, manifest TEXT NOT NULL, args TEXT, UNIQUE(project_id,root,package,bin)
);
CREATE TABLE runs (
    id TEXT PRIMARY KEY, config_id TEXT NOT NULL REFERENCES configs(id),
    status TEXT NOT NULL, detail TEXT NOT NULL DEFAULT '', invocation TEXT
);
CREATE UNIQUE INDEX active_run ON runs(config_id) WHERE status NOT IN ('exited','failed');
