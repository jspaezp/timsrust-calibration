//! Reads the calibration tables with the pure-Rust `turso` engine.
//!
//! # Read-only open, no WAL sidecar
//!
//! [`read_all`] opens the `.tdf` file **read-only** and **never writes a
//! `-wal`/`-shm` sidecar** next to it, including when the enclosing `.d`
//! folder is mounted read-only.
//!
//! This is implemented directly against the low-level [`turso::core`]
//! (`turso_core`) engine rather than the ergonomic `turso::Builder` /
//! `Connection` / `Rows` wrappers, because as of `turso` 0.6.1 those
//! high-level wrappers still have no way to request a read-only open: the
//! `turso::Builder` type has no read-only option, and it never runs a
//! file-backed path through `turso_core`'s SQLite-URI parser, so an
//! attempt to pass a `file:...?mode=ro` URI straight to `Builder::new_local`
//! fails outright (the whole URI string is treated as a literal filesystem
//! path).
//!
//! `turso_core::Connection::from_uri`, by contrast, *does* parse SQLite URIs
//! (see `turso_core::util::OpenOptions::parse`), and correctly turns
//! `mode=ro` into `OpenFlags::ReadOnly`. With that flag set,
//! `turso_core::storage::wal::WalFileShared::open_shared_if_exists` opens
//! the `-wal` path *without* `OpenFlags::Create`: if the sidecar doesn't
//! exist it returns a no-op in-memory WAL instead of creating one on disk.
//! That is the fix this module relies on (confirmed by reading the 0.6.1
//! source, and by `tests/failure_paths.rs`'s
//! `read_only_open_leaves_no_wal_sidecar`, an integration test that asserts
//! no `-wal`/`-shm` file appears after a read-only open of a real fixture).
//!
//! [`read_all`] therefore:
//! - canonicalizes `path` and percent-encodes it into a
//!   `file:<abs-path>?mode=ro&immutable=1` SQLite URI (`immutable=1` tells
//!   SQLite the file is on read-only media, which additionally lets it skip
//!   some locking that would otherwise fail on a read-only mount),
//! - opens it via `turso_core::Connection::from_uri`,
//! - drives the resulting `Statement`/`StepResult` state machine directly.
//!   There is no `async`/`.await` anywhere in this path: `turso_core`'s
//!   local-file I/O backend completes synchronously, so `Statement::step`
//!   never actually parks on a real, local `.tdf` file — [`read_all`] is a
//!   plain synchronous function that drives the step loop to completion in
//!   one shot.
//!
//! Consequence: this crate works unmodified against read-only-mounted `.d`
//! data directories, and leaves no stray files behind on any filesystem.

use std::path::Path;

use turso::core as turso_core;

use crate::{
    sql::{read_tables, CalibrationTables},
    CalibrationError,
};

/// Read the `MzCalibration`, `TimsCalibration`, and `Frames` tables from a
/// Bruker `analysis.tdf` sqlite file.
///
/// `path` is the path to the `.tdf` file itself (not the enclosing `.d`
/// directory). The file is opened strictly read-only, which never creates
/// a `-wal`/`-shm` sidecar.
///
/// # Errors
/// [`CalibrationError::FileNotFound`] if the resolved `analysis.tdf` path
/// doesn't exist (a typo'd path, or a non-TDF `.d` where `analysis.tdf` is
/// absent), [`CalibrationError::NotATdf`] if the file opens as sqlite but has
/// no `MzCalibration` table (so it isn't a TDF),
/// [`CalibrationError::Open`]/[`CalibrationError::Query`] on other I/O or
/// sqlite failures, [`CalibrationError::NoCalibration`] if `MzCalibration` is
/// empty, [`CalibrationError::NoFrames`] if `Frames` is empty,
/// [`CalibrationError::UnexpectedNull`] if a schema-`NOT NULL` column (see
/// [`crate::sql`]) is null.
pub fn read_all(path: impl AsRef<Path>) -> Result<CalibrationTables, CalibrationError> {
    let path = path.as_ref();
    if !path.is_file() {
        return Err(CalibrationError::FileNotFound(path.display().to_string()));
    }
    let uri = read_only_uri(path)?;
    let (io, conn) = turso_core::Connection::from_uri(&uri, turso_core::DatabaseOpts::new())
        .map_err(|e| CalibrationError::Open(e.to_string()))?;
    read_tables(|sql, on_row| {
        let stmt = conn.prepare(sql).map_err(|e| e.to_string())?;
        let columns: Vec<String> = (0..stmt.num_columns())
            .map(|i| stmt.get_column_name(i).into_owned())
            .collect();
        drive_stmt(&io, stmt, |row| {
            on_row(&|column| {
                let i = columns
                    .iter()
                    .position(|c| c.eq_ignore_ascii_case(column))?;
                f64_at(row, i)
            })
        })
    })
}

/// Percent-encode a filesystem path for embedding in a SQLite `file:` URI
/// path component. Keeps unreserved characters and `/` (the path separator)
/// literal; encodes everything else byte-by-byte, matching the decoder in
/// `turso_core::util::decode_percent`. Encoding `?`/`#`/`%` is required for
/// correctness (they are URI metacharacters); encoding e.g. spaces is not
/// strictly required by the parser but keeps the result a well-formed URI.
fn percent_encode_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for b in path.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
                out.push(b as char);
            }
            _ => {
                out.push('%');
                out.push_str(&format!("{b:02X}"));
            }
        }
    }
    out
}

/// Build a read-only, no-WAL-sidecar SQLite URI for `path`.
///
/// Returns [`CalibrationError::Open`] (rather than silently lossy-converting)
/// if the canonicalized path isn't valid UTF-8, since the URI it feeds to
/// `turso_core` must be a `str`.
fn read_only_uri(path: &Path) -> Result<String, CalibrationError> {
    let abs = std::fs::canonicalize(path)
        .map_err(|e| CalibrationError::Open(format!("{}: {e}", path.display())))?;
    let abs = abs.to_str().ok_or_else(|| {
        CalibrationError::Open(format!("{}: path is not valid UTF-8", path.display()))
    })?;
    Ok(format!(
        "file:{}?mode=ro&immutable=1",
        percent_encode_path(abs)
    ))
}

/// Drive a prepared [`turso_core::Statement`] to completion, calling
/// `on_row` for each row produced.
///
/// `turso_core`'s local-file I/O backend never actually yields (see module
/// docs); `StepResult::IO` is still handled per the documented `step()`
/// contract so this stays correct if a different `IO` backend is ever
/// substituted in.
fn drive_stmt(
    io: &std::sync::Arc<dyn turso_core::IO>,
    mut stmt: turso_core::Statement,
    mut on_row: impl FnMut(&turso_core::Row),
) -> Result<(), String> {
    loop {
        match stmt.step().map_err(|e| e.to_string())? {
            turso_core::StepResult::Row => {
                let row = stmt.row().expect("StepResult::Row implies a row exists");
                on_row(row);
            }
            turso_core::StepResult::IO => {
                io.step().map_err(|e| e.to_string())?;
            }
            turso_core::StepResult::Done => break,
            turso_core::StepResult::Busy => {
                return Err("database busy on a read-only single-connection query".to_string());
            }
            turso_core::StepResult::Interrupt => {
                return Err("query interrupted".to_string());
            }
        }
    }
    Ok(())
}

/// Column `i` as a number, `None` if it is `NULL` or something else.
fn f64_at(row: &turso_core::Row, i: usize) -> Option<f64> {
    match row.get_value(i) {
        turso_core::Value::Numeric(turso_core::Numeric::Float(f)) => Some((*f).into()),
        turso_core::Value::Numeric(turso_core::Numeric::Integer(n)) => Some(*n as f64),
        _ => None,
    }
}
