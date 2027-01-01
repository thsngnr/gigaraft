CREATE TABLE downloads (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    url             TEXT NOT NULL,
    directory       TEXT NOT NULL,
    file_name       TEXT,
    part_path       TEXT,
    final_path      TEXT,
    total           INTEGER,
    etag            TEXT,
    last_modified   TEXT,
    ranges          INTEGER NOT NULL DEFAULT 0,
    length_verified INTEGER NOT NULL DEFAULT 1,
    status          TEXT NOT NULL,
    error_kind      TEXT,
    error_detail    TEXT,
    sha256          TEXT
) STRICT;
CREATE TABLE segments (
    download_id INTEGER NOT NULL REFERENCES downloads(id) ON DELETE CASCADE,
    position    INTEGER NOT NULL,
    first_byte  INTEGER NOT NULL,
    end_byte    INTEGER,
    written     INTEGER NOT NULL,
    PRIMARY KEY (download_id, position)
) STRICT, WITHOUT ROWID;
PRAGMA user_version = 1;
INSERT INTO downloads (url, directory, total, ranges, status) VALUES ('http://127.0.0.1:9/a', 'C:\', 1000, 1, 'paused');
INSERT INTO segments VALUES (1, 0, 0, 1000, 300);
