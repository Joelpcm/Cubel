-- Modpacks that somebody uploaded. The data is the message IndexedModpack.
CREATE TABLE packs (
    id   TEXT PRIMARY KEY,
    data TEXT NOT NULL
);

CREATE TABLE favorites (
    user_id TEXT NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    pack_id TEXT NOT NULL,
    data    TEXT NOT NULL,
    PRIMARY KEY (user_id, pack_id)
);

CREATE TABLE kept_settings (
    server_id TEXT NOT NULL REFERENCES servers (id) ON DELETE CASCADE,
    file      TEXT NOT NULL,
    key       TEXT NOT NULL,
    value     TEXT NOT NULL,
    PRIMARY KEY (server_id, file, key)
) WITHOUT ROWID;

-- What the modpack left in the server.
ALTER TABLE servers ADD COLUMN pack TEXT;
