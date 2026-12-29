//! Any SQLite library reads the same tables as the bundled engine.

use rusqlite::Connection;
use timsrust_calibration::{
    sql::{read_tables, CalibrationTables},
    CalibrationError,
};

fn read_with_rusqlite(fixture: &str) -> Result<CalibrationTables, CalibrationError> {
    let tdf = Connection::open(format!("tests/fixtures/{fixture}.d/analysis.tdf")).unwrap();
    read_tables(|sql, on_row| {
        let mut statement = tdf.prepare(sql)?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            on_row(&|column| row.get(column).ok());
        }
        Ok::<_, rusqlite::Error>(())
    })
}

#[cfg(feature = "turso")]
#[test]
fn rusqlite_reads_the_same_tables() {
    for fixture in ["flat_t1", "spread_t1", "missing_mz_coeffs"] {
        let bundled =
            timsrust_calibration::sql::read_all(format!("tests/fixtures/{fixture}.d/analysis.tdf"))
                .unwrap();
        assert_eq!(read_with_rusqlite(fixture).unwrap(), bundled);
    }
}

#[test]
fn errors_do_not_depend_on_the_library() {
    assert!(matches!(
        read_with_rusqlite("not_a_tdf"),
        Err(CalibrationError::NotATdf(_))
    ));
    assert!(matches!(
        read_with_rusqlite("null_mz_field"),
        Err(CalibrationError::UnexpectedNull {
            table: "MzCalibration",
            column: "DigitizerTimebase"
        })
    ));
    let failed = read_tables(|_, _| Err("database is locked"));
    assert!(matches!(failed, Err(CalibrationError::Query(_))));
}
