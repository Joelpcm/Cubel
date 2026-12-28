-- The data of each one is its message of the protocol.
CREATE TABLE module_templates (
    id   TEXT PRIMARY KEY,
    data TEXT NOT NULL
);
CREATE TABLE modules (
    id        TEXT PRIMARY KEY,
    -- Empty in those of the whole panel. Not a reference: deleting a server
    -- also has to stop them.
    server_id TEXT NOT NULL,
    data      TEXT NOT NULL
);
CREATE INDEX modules_of_server ON modules (server_id);
