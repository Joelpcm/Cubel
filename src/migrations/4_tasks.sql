CREATE TABLE backups (
    server_id  TEXT NOT NULL REFERENCES servers (id) ON DELETE CASCADE,
    name       TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    -- The message Backup.
    data       TEXT NOT NULL,
    -- The server as it was, to put it back with its files.
    server     TEXT NOT NULL,
    PRIMARY KEY (server_id, name)
);

-- The data is the message ScheduledTask.
CREATE TABLE tasks (
    id        TEXT PRIMARY KEY,
    server_id TEXT NOT NULL REFERENCES servers (id) ON DELETE CASCADE,
    data      TEXT NOT NULL
);
CREATE INDEX tasks_server ON tasks (server_id);

-- The data is the message TaskExecution.
CREATE TABLE executions (
    id         TEXT PRIMARY KEY,
    task_id    TEXT NOT NULL REFERENCES tasks (id) ON DELETE CASCADE,
    server_id  TEXT NOT NULL,
    started_at INTEGER NOT NULL,
    data       TEXT NOT NULL
);
CREATE INDEX executions_task ON executions (task_id, started_at);
CREATE INDEX executions_server ON executions (server_id, started_at);

-- What happened in each server, and because of whom.
CREATE TABLE actions (
    id        INTEGER PRIMARY KEY,
    server_id TEXT NOT NULL REFERENCES servers (id) ON DELETE CASCADE,
    at        INTEGER NOT NULL,
    source    TEXT NOT NULL,
    kind      INTEGER NOT NULL,
    message   TEXT NOT NULL
);
CREATE INDEX actions_server ON actions (server_id, id);
