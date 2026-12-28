-- What the Doctor knows of each server, in JSON.
CREATE TABLE doctor (
    server_id TEXT PRIMARY KEY REFERENCES servers (id) ON DELETE CASCADE,
    state     TEXT NOT NULL
) WITHOUT ROWID;
