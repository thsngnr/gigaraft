// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! Durable download records.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};

use crate::error::{EngineError, ErrorKind, Result};
use crate::{DownloadId, SegmentInfo, SetInfo, Status};

const SCHEMA: &str = "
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
    sha256          TEXT,
    git_blob        TEXT,
    expected        INTEGER,
    set_id          INTEGER,
    set_name        TEXT
) STRICT;
CREATE TABLE segments (
    download_id INTEGER NOT NULL REFERENCES downloads(id) ON DELETE CASCADE,
    position    INTEGER NOT NULL,
    first_byte  INTEGER NOT NULL,
    end_byte    INTEGER,
    written     INTEGER NOT NULL,
    PRIMARY KEY (download_id, position)
) STRICT, WITHOUT ROWID;
PRAGMA user_version = 2;
";

/// Version 1 knew nothing about sets of files.
const UPGRADE: &str = "
ALTER TABLE downloads ADD COLUMN git_blob TEXT;
ALTER TABLE downloads ADD COLUMN expected INTEGER;
ALTER TABLE downloads ADD COLUMN set_id INTEGER;
ALTER TABLE downloads ADD COLUMN set_name TEXT;
PRAGMA user_version = 2;
";

pub(crate) struct NewRecord<'a> {
    pub url: &'a str,
    pub directory: &'a str,
    pub file_name: Option<&'a str>,
    pub sha256: Option<&'a str>,
    pub git_blob: Option<&'a str>,
    pub expected: Option<u64>,
}

#[derive(Clone, Debug)]
pub(crate) struct Record {
    pub id: DownloadId,
    pub url: String,
    pub directory: PathBuf,
    pub file_name: Option<String>,
    pub part_path: Option<PathBuf>,
    pub final_path: Option<PathBuf>,
    pub total: Option<u64>,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub ranges: bool,
    pub length_verified: bool,
    pub status: Status,
    pub error: Option<EngineError>,
    pub sha256: Option<String>,
    pub git_blob: Option<String>,
    pub expected: Option<u64>,
    pub set: Option<SetInfo>,
    pub segments: Vec<SegmentInfo>,
}

pub(crate) struct Store {
    connection: Mutex<Connection>,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let mut connection = Connection::open(path)?;
        connection.busy_timeout(Duration::from_secs(2))?;
        // One process owns the downloads; a second one fails to open instead of interfering.
        connection.pragma_update(None, "locking_mode", "EXCLUSIVE")?;
        connection.pragma_update(None, "journal_mode", "WAL")?;
        // Every commit reaches the disk before the call returns.
        connection.pragma_update(None, "synchronous", "FULL")?;
        connection.pragma_update(None, "foreign_keys", "ON")?;

        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let version: i64 =
            transaction.pragma_query_value(None, "user_version", |row| row.get(0))?;
        match version {
            0 => transaction.execute_batch(SCHEMA)?,
            1 => transaction.execute_batch(UPGRADE)?,
            2 => {}
            newer => {
                return Err(EngineError::new(
                    ErrorKind::Internal,
                    format!("the download list was written by a newer version ({newer})"),
                ));
            }
        }
        transaction.commit()?;
        Ok(Self { connection: Mutex::new(connection) })
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        // Transactions roll back on unwind, so the connection stays usable.
        self.connection.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Adds all or nothing. With `set_name` the downloads belong together from now on.
    pub fn add(&self, records: &[NewRecord], set_name: Option<&str>) -> Result<Vec<DownloadId>> {
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        let mut ids = Vec::new();
        for record in records {
            transaction.execute(
                "INSERT INTO downloads (url, directory, file_name, sha256, git_blob, expected, status)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    record.url,
                    record.directory,
                    record.file_name,
                    record.sha256,
                    record.git_blob,
                    record.expected.map(to_db),
                    Status::Queued.as_str()
                ],
            )?;
            let id = transaction.last_insert_rowid();
            ids.push(id);
            if set_name.is_some() {
                transaction.execute(
                    "UPDATE downloads SET set_id = ?2, set_name = ?3 WHERE id = ?1",
                    params![id, ids[0], set_name],
                )?;
            }
        }
        transaction.commit()?;
        Ok(ids)
    }

    pub fn load(&self, id: DownloadId) -> Result<Record> {
        let connection = self.lock();
        let record = connection
            .query_row("SELECT * FROM downloads WHERE id = ?1", [id], read_record)
            .optional()?;
        let mut record = record.ok_or_else(|| {
            EngineError::new(ErrorKind::InvalidInput, format!("there is no download {id}"))
        })?;
        record.segments = read_segments(&connection, id)?;
        Ok(record)
    }

    pub fn load_all(&self) -> Result<Vec<Record>> {
        let connection = self.lock();
        let mut statement = connection.prepare("SELECT * FROM downloads ORDER BY id")?;
        let mut records =
            statement.query_map([], read_record)?.collect::<rusqlite::Result<Vec<_>>>()?;
        for record in &mut records {
            record.segments = read_segments(&connection, record.id)?;
        }
        Ok(records)
    }

    pub fn set_status(
        &self,
        id: DownloadId,
        status: Status,
        error: Option<&EngineError>,
    ) -> Result<()> {
        self.lock().execute(
            "UPDATE downloads SET status = ?2, error_kind = ?3, error_detail = ?4 WHERE id = ?1",
            params![id, status.as_str(), error.map(|e| e.kind.as_str()), error.map(|e| &e.detail)],
        )?;
        Ok(())
    }

    pub fn set_url(&self, id: DownloadId, url: &str) -> Result<()> {
        self.lock().execute("UPDATE downloads SET url = ?2 WHERE id = ?1", params![id, url])?;
        Ok(())
    }

    /// Another server describes the same file in its own words, so what the old one said is
    /// forgotten together with its address.
    pub fn set_source(&self, id: DownloadId, url: &str) -> Result<()> {
        self.lock().execute(
            "UPDATE downloads SET url = ?2, etag = NULL, last_modified = NULL WHERE id = ?1",
            params![id, url],
        )?;
        Ok(())
    }

    pub fn set_sha256(&self, id: DownloadId, sha256: &str) -> Result<()> {
        self.lock()
            .execute("UPDATE downloads SET sha256 = ?2 WHERE id = ?1", params![id, sha256])?;
        Ok(())
    }

    pub fn set_part(&self, id: DownloadId, part: &str, file_name: &str) -> Result<()> {
        self.lock().execute(
            "UPDATE downloads SET part_path = ?2, file_name = ?3 WHERE id = ?1",
            params![id, part, file_name],
        )?;
        Ok(())
    }

    pub fn set_final(&self, id: DownloadId, path: &str) -> Result<()> {
        self.lock()
            .execute("UPDATE downloads SET final_path = ?2 WHERE id = ?1", params![id, path])?;
        Ok(())
    }

    pub fn save_plan(
        &self,
        id: DownloadId,
        total: Option<u64>,
        etag: Option<&str>,
        last_modified: Option<&str>,
        ranges: bool,
        segments: &[SegmentInfo],
    ) -> Result<()> {
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        transaction.execute(
            "UPDATE downloads SET total = ?2, etag = ?3, last_modified = ?4, ranges = ?5,
             length_verified = 1, final_path = NULL WHERE id = ?1",
            params![id, total.map(to_db), etag, last_modified, ranges],
        )?;
        transaction.execute("DELETE FROM segments WHERE download_id = ?1", [id])?;
        for (position, segment) in segments.iter().enumerate() {
            transaction.execute(
                "INSERT INTO segments (download_id, position, first_byte, end_byte, written)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    id,
                    position as i64,
                    to_db(segment.start),
                    segment.end.map(to_db),
                    to_db(segment.written)
                ],
            )?;
        }
        transaction.commit()?;
        Ok(())
    }

    /// Moves the end of one segment to where the new segment `half` begins.
    pub fn split_segment(
        &self,
        id: DownloadId,
        shortened: usize,
        added: usize,
        half: &SegmentInfo,
    ) -> Result<()> {
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        transaction.execute(
            "UPDATE segments SET end_byte = ?3 WHERE download_id = ?1 AND position = ?2",
            params![id, shortened as i64, to_db(half.start)],
        )?;
        transaction.execute(
            "INSERT INTO segments (download_id, position, first_byte, end_byte, written)
             VALUES (?1, ?2, ?3, ?4, 0)",
            params![id, added as i64, to_db(half.start), half.end.map(to_db)],
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// Must only be called for bytes that have already been flushed to disk.
    pub fn save_progress(&self, id: DownloadId, written: &[u64]) -> Result<()> {
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        for (position, written) in written.iter().enumerate() {
            transaction.execute(
                "UPDATE segments SET written = ?3 WHERE download_id = ?1 AND position = ?2",
                params![id, position as i64, to_db(*written)],
            )?;
        }
        transaction.commit()?;
        Ok(())
    }

    pub fn begin_finalizing(
        &self,
        id: DownloadId,
        total: u64,
        length_verified: bool,
    ) -> Result<()> {
        self.lock().execute(
            "UPDATE downloads SET status = ?2, total = ?3, length_verified = ?4 WHERE id = ?1",
            params![id, Status::Finalizing.as_str(), to_db(total), length_verified],
        )?;
        Ok(())
    }

    pub fn forget_progress(&self, id: DownloadId) -> Result<()> {
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        transaction.execute("DELETE FROM segments WHERE download_id = ?1", [id])?;
        transaction.execute(
            "UPDATE downloads SET total = NULL, etag = NULL, last_modified = NULL, ranges = 0,
             length_verified = 1, final_path = NULL WHERE id = ?1",
            [id],
        )?;
        transaction.commit()?;
        Ok(())
    }

    pub fn remove(&self, id: DownloadId) -> Result<()> {
        self.lock().execute("DELETE FROM downloads WHERE id = ?1", [id])?;
        Ok(())
    }

    #[cfg(test)]
    pub fn move_to(&self, id: DownloadId, directory: &Path, part: &Path) {
        let sql = "UPDATE downloads SET directory = ?2, part_path = ?3 WHERE id = ?1";
        let (directory, part) = (directory.to_str(), part.to_str());
        self.lock().execute(sql, params![id, directory, part]).unwrap();
    }

    #[cfg(test)]
    pub fn refuse_writes(&self) {
        self.lock().pragma_update(None, "query_only", "ON").unwrap();
    }
}

/// SQLite integers are signed; no real file comes near the limit.
fn to_db(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn read_record(row: &Row<'_>) -> rusqlite::Result<Record> {
    let path = |name| -> rusqlite::Result<Option<PathBuf>> {
        Ok(row.get::<_, Option<String>>(name)?.map(PathBuf::from))
    };
    let error_kind: Option<String> = row.get("error_kind")?;
    let detail: Option<String> = row.get("error_detail")?;
    Ok(Record {
        id: row.get("id")?,
        url: row.get("url")?,
        directory: PathBuf::from(row.get::<_, String>("directory")?),
        file_name: row.get("file_name")?,
        part_path: path("part_path")?,
        final_path: path("final_path")?,
        total: row.get::<_, Option<i64>>("total")?.map(|v| v as u64),
        etag: row.get("etag")?,
        last_modified: row.get("last_modified")?,
        ranges: row.get("ranges")?,
        length_verified: row.get("length_verified")?,
        status: Status::parse(&row.get::<_, String>("status")?),
        error: error_kind
            .map(|kind| EngineError::new(ErrorKind::parse(&kind), detail.unwrap_or_default())),
        sha256: row.get("sha256")?,
        git_blob: row.get("git_blob")?,
        expected: row.get::<_, Option<i64>>("expected")?.map(|v| v as u64),
        set: match (row.get("set_id")?, row.get("set_name")?) {
            (Some(id), Some(name)) => Some(SetInfo { id, name }),
            _ => None,
        },
        segments: Vec::new(),
    })
}

fn read_segments(connection: &Connection, id: DownloadId) -> rusqlite::Result<Vec<SegmentInfo>> {
    connection
        .prepare_cached(
            "SELECT first_byte, end_byte, written FROM segments WHERE download_id = ?1 ORDER BY position",
        )?
        .query_map([id], |row| {
            Ok(SegmentInfo {
                start: row.get::<_, i64>(0)? as u64,
                end: row.get::<_, Option<i64>>(1)?.map(|v| v as u64),
                written: row.get::<_, i64>(2)? as u64,
            })
        })?
        .collect()
}
