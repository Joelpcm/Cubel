-- The data is the message MetricsSample, for each piece of so many seconds.
CREATE TABLE metrics (
    server_id  TEXT NOT NULL REFERENCES servers (id) ON DELETE CASCADE,
    resolution INTEGER NOT NULL,
    at         INTEGER NOT NULL,
    data       BLOB NOT NULL,
    PRIMARY KEY (server_id, resolution, at)
) WITHOUT ROWID;

-- Advice that somebody does not want to see until it changes.
CREATE TABLE dismissed (
    server_id TEXT NOT NULL REFERENCES servers (id) ON DELETE CASCADE,
    finding   TEXT NOT NULL,
    epoch     TEXT NOT NULL,
    PRIMARY KEY (server_id, finding)
);
