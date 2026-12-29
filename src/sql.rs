//! Raw row types of the calibration tables, and how they are read through any
//! SQLite library.
//!
//! # Nullability
//!
//! Bruker's TDF schema declares some columns this crate reads as `NOT
//! NULL` (verified via `PRAGMA table_info` on real files and Bruker's
//! `tdf-schema.sql`): `MzCalibration.ModelType`/`DigitizerTimebase`/
//! `DigitizerDelay`/`T1`/`dC1`, `TimsCalibration.ModelType`, and
//! `Frames.T1`/`MzCalibration`/`TimsCalibration` (the two FK columns). A
//! `NULL` in one of these columns cannot be produced by a well-formed TDF
//! file, so it is treated as file corruption: reading one returns
//! [`CalibrationError::UnexpectedNull`] rather than silently defaulting to
//! `0.0`/`0`, which would otherwise produce catastrophically wrong (but
//! not obviously wrong) calibration output.
//!
//! By contrast the polynomial coefficient columns (`MzCalibration.C0..C14`,
//! `TimsCalibration.C0..C4`/`C6`/`C7`) *are* schema-nullable: whether a
//! given model needs them depends on `ModelType`. Files whose model does not
//! use `C5..C14` leave those columns out of the table. A `NULL` there is
//! expected/legal at the schema level and is represented as `Option<f64>`;
//! [`crate::mz::CalibratedTof2MzConverter::try_from_calibration`] and
//! [`crate::im::CalibratedScan2ImConverter::try_from_calibration`] turn a
//! missing-but-required coefficient into
//! [`CalibrationError::MissingMzCoefficients`]/[`CalibrationError::MissingImCoefficients`].
//! Both are "the file told us something is missing" errors, but
//! `UnexpectedNull` means the schema promised a value and didn't deliver
//! (corruption), while `Missing*Coefficients` means the schema always
//! allowed the absence and we simply can't build the requested model
//! without it.

use std::fmt::Display;

use crate::CalibrationError;

#[cfg(feature = "turso")]
pub use crate::turso_reader::read_all;

/// One row of the `MzCalibration` table (physical TOF->m/z model).
///
/// `T2` and `dC2` are dropped: no converter uses them.
/// [`crate::mz::CalibratedTof2MzConverter`] documents what each coefficient
/// means.
#[derive(Clone, Debug, PartialEq)]
pub struct MzCalibration {
    /// `MzCalibration.Id` (primary key), referenced by `Frames.MzCalibration`.
    pub id: u32,
    /// `MzCalibration.ModelType`; `1` and `2` are supported by
    /// [`crate::mz::CalibratedTof2MzConverter`].
    pub model_type: u8,
    /// `MzCalibration.DigitizerTimebase`.
    pub digitizer_timebase: f64,
    /// `MzCalibration.DigitizerDelay`.
    pub digitizer_delay: f64,
    /// `MzCalibration.T1`, the reference digitizer temperature the
    /// calibration was fit at.
    pub t1: f64,
    /// `MzCalibration.dC1`, the per-degree drift coefficient for `C1`.
    pub dc1: f64,
    /// `MzCalibration.C0`; schema-nullable (see module docs).
    pub c0: Option<f64>,
    /// `MzCalibration.C1`; schema-nullable (see module docs).
    pub c1: Option<f64>,
    /// `MzCalibration.C2`; `None` when the file has no such term.
    pub c2: Option<f64>,
    /// `MzCalibration.C3`; `None` when the file has no such term.
    pub c3: Option<f64>,
    /// `MzCalibration.C4`; `None` when the file has no such term.
    pub c4: Option<f64>,
    /// `C5..C14`; `None` unless the file has all of them.
    pub correction: Option<MzCorrection>,
}

/// The residual correction of m/z model 2: a polynomial in m/z, in m/z units.
///
/// For example, `mz_range: (400.0, 1500.0)` with coefficients
/// `[1e-4, 2e-7, 0.0, ..]` moves a mass at m/z 1000 by 0.0003 and leaves one at
/// m/z 200 as it is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MzCorrection {
    /// `C5` and `C6`, the m/z range the polynomial applies to.
    pub mz_range: (f64, f64),
    /// `C7`, the number of coefficients.
    pub n_coefficients: f64,
    /// `C8..C14`, lowest order first.
    pub coefficients: [f64; 7],
}

/// One row of the `TimsCalibration` table (physical scan->1/K0 mobility model).
///
/// Only the columns this crate's converters actually consume are kept; see
/// the module docs for the columns dropped as unused (`C5`, `C8`, `C9`).
#[derive(Clone, Debug, PartialEq)]
pub struct TimsCalibration {
    /// `TimsCalibration.Id` (primary key), referenced by
    /// `Frames.TimsCalibration`.
    pub id: u32,
    /// `TimsCalibration.ModelType`; only `2` is supported by
    /// [`crate::im::CalibratedScan2ImConverter`].
    pub model_type: u8,
    /// `TimsCalibration.C0`; schema-nullable (see module docs).
    pub c0: Option<f64>,
    /// `TimsCalibration.C1`; schema-nullable (see module docs).
    pub c1: Option<f64>,
    /// `TimsCalibration.C2`; schema-nullable (see module docs).
    pub c2: Option<f64>,
    /// `TimsCalibration.C3`; schema-nullable (see module docs).
    pub c3: Option<f64>,
    /// `TimsCalibration.C4`; schema-nullable (see module docs).
    pub c4: Option<f64>,
    /// `TimsCalibration.C6`; schema-nullable (see module docs).
    pub c6: Option<f64>,
    /// `TimsCalibration.C7`; schema-nullable (see module docs).
    pub c7: Option<f64>,
}

/// A single `Frames` row's calibration linkage: which calibration rows a
/// given frame refers to, plus the T1 value used for the digitizer-drift
/// correction.
#[derive(Clone, Debug, PartialEq)]
pub struct FrameCal {
    /// The Bruker `Frames.Id` (1-based instrument frame index).
    pub frame_id: usize,
    /// `Frames.T1`, the digitizer temperature observed for this frame.
    pub t1: f64,
    /// FK into `MzCalibration.Id` (`Frames.MzCalibration`).
    pub mz_cal_id: u32,
    /// FK into `TimsCalibration.Id` (`Frames.TimsCalibration`).
    ///
    /// Bruker's `Frames` table has two *separate* calibration FK columns;
    /// they happen to share the same value on files observed so far, but
    /// must not be assumed equal.
    pub tims_cal_id: u32,
}

/// The raw `MzCalibration`, `TimsCalibration`,
/// and per-frame calibration-linkage rows read from a TDF sqlite file.
#[derive(Clone, Debug, PartialEq)]
pub struct CalibrationTables {
    /// The `MzCalibration` rows (physical TOF->m/z models).
    pub mz: Vec<MzCalibration>,
    /// The `TimsCalibration` rows (physical scan->1/K0 mobility models).
    pub tims: Vec<TimsCalibration>,
    /// The per-frame calibration-linkage rows read from `Frames`.
    pub frames: Vec<FrameCal>,
}

/// A row of a query result: the number in a column, by name. `None` when it is
/// `NULL`, not a number, or when the result has no such column.
pub type Row<'a> = dyn Fn(&str) -> Option<f64> + 'a;

/// Read the calibration tables through `query`, which runs a statement and
/// hands each row of its result to the callback.
/// [`RunCalibration::from_query`](crate::RunCalibration::from_query) has an
/// example.
///
/// # Errors
/// [`CalibrationError::NotATdf`] without a `MzCalibration` table,
/// [`CalibrationError::Query`] if a query fails,
/// [`CalibrationError::NoCalibration`]/[`CalibrationError::NoFrames`] on empty
/// tables, and [`CalibrationError::UnexpectedNull`] on a missing value the
/// schema promises (see module docs).
pub fn read_tables<E: Display>(
    mut query: impl FnMut(&str, &mut dyn FnMut(&Row)) -> Result<(), E>,
) -> Result<CalibrationTables, CalibrationError> {
    // A database without the defining table of a TDF is some other kind of file.
    let has_mz_table = collect(
        &mut query,
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'MzCalibration'",
        |_| Ok(()),
    )?;
    if has_mz_table.is_empty() {
        return Err(CalibrationError::NotATdf("no such table".to_string()));
    }
    // All columns, as files differ in the coefficients they have.
    let mz = collect(&mut query, "SELECT * FROM MzCalibration", read_mz_row)?;
    let tims = collect(
        &mut query,
        "SELECT Id, ModelType, C0, C1, C2, C3, C4, C6, C7 FROM TimsCalibration",
        read_tims_row,
    )?;
    let frames = collect(
        &mut query,
        "SELECT Id, T1, MzCalibration, TimsCalibration FROM Frames",
        read_frame_row,
    )?;

    if mz.is_empty() {
        return Err(CalibrationError::NoCalibration);
    }
    if frames.is_empty() {
        return Err(CalibrationError::NoFrames);
    }
    Ok(CalibrationTables { mz, tims, frames })
}

fn collect<T, E: Display>(
    query: &mut impl FnMut(&str, &mut dyn FnMut(&Row)) -> Result<(), E>,
    sql: &str,
    read_row: impl Fn(&Row) -> Result<T, CalibrationError>,
) -> Result<Vec<T>, CalibrationError> {
    let mut rows = Vec::new();
    let mut error = None;
    let ran = query(sql, &mut |row| match read_row(row) {
        Ok(row) => rows.push(row),
        Err(e) => {
            error.get_or_insert(e);
        }
    });
    match error {
        Some(e) => Err(e),
        None => ran
            .map(|()| rows)
            .map_err(|e| CalibrationError::Query(e.to_string())),
    }
}

/// A column the schema declares `NOT NULL`.
fn required(row: &Row, table: &'static str, column: &'static str) -> Result<f64, CalibrationError> {
    row(column).ok_or(CalibrationError::UnexpectedNull { table, column })
}

fn read_mz_row(row: &Row) -> Result<MzCalibration, CalibrationError> {
    let required = |column| required(row, "MzCalibration", column);
    Ok(MzCalibration {
        id: required("Id")? as u32,
        model_type: required("ModelType")? as u8,
        digitizer_timebase: required("DigitizerTimebase")?,
        digitizer_delay: required("DigitizerDelay")?,
        t1: required("T1")?,
        dc1: required("dC1")?,
        c0: row("C0"),
        c1: row("C1"),
        c2: row("C2"),
        c3: row("C3"),
        c4: row("C4"),
        correction: read_mz_correction(row),
    })
}

fn read_mz_correction(row: &Row) -> Option<MzCorrection> {
    let mut coefficients = [0.0; 7];
    for (coefficient, column) in coefficients
        .iter_mut()
        .zip(["C8", "C9", "C10", "C11", "C12", "C13", "C14"])
    {
        *coefficient = row(column)?;
    }
    Some(MzCorrection {
        mz_range: (row("C5")?, row("C6")?),
        n_coefficients: row("C7")?,
        coefficients,
    })
}

fn read_tims_row(row: &Row) -> Result<TimsCalibration, CalibrationError> {
    let required = |column| required(row, "TimsCalibration", column);
    Ok(TimsCalibration {
        id: required("Id")? as u32,
        model_type: required("ModelType")? as u8,
        c0: row("C0"),
        c1: row("C1"),
        c2: row("C2"),
        c3: row("C3"),
        c4: row("C4"),
        c6: row("C6"),
        c7: row("C7"),
    })
}

fn read_frame_row(row: &Row) -> Result<FrameCal, CalibrationError> {
    let required = |column| required(row, "Frames", column);
    Ok(FrameCal {
        frame_id: required("Id")? as usize,
        t1: required("T1")?,
        mz_cal_id: required("MzCalibration")? as u32,
        tims_cal_id: required("TimsCalibration")? as u32,
    })
}
