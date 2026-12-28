-- `config` is the message Server of the protocol without what changes by itself.
CREATE TABLE servers (
    id        TEXT PRIMARY KEY,
    config    TEXT NOT NULL,
    settings  TEXT NOT NULL,
    installed TEXT
);
