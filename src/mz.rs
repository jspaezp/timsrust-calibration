//! Physical (M2) TOF-index <-> m/z conversion; see
//! [`CalibratedTof2MzConverter`].

use timsrust_core::{Converter, Mz, TofIndex};

use crate::{
    sql::{MzCalibration, MzCorrection},
    CalibrationError,
};

/// Physical (M2) TOF-index <-> m/z converter, built from one Bruker
/// `MzCalibration` row plus the actual digitizer T1 observed for a given
/// frame (or a run-median T1; see [`crate::RunCalibration`]).
///
/// Implements [`timsrust_core::Converter`] in both directions
/// ([`TofIndex`] -> [`Mz`] and [`Mz`] -> [`TofIndex`]).
///
/// # Models
///
/// With `tof = index * DigitizerTimebase + DigitizerDelay` in ns, both models
/// solve this for `x`:
///
/// ```text
/// tof = C0 + sqrt(1e12 / C1) * sqrt(x) + C2 * x
/// ```
///
/// Model 1 then has `mz = x - C4`. Many files have `C2 = C4 = 0`, which leaves
/// `mz = C1 * (tof - C0)^2 / 1e12`.
///
/// Model 2 has `mz = x - p(x)`, with `p` the polynomial `C8..C14`. It is used
/// only between `C5` and `C6`: outside that range it reaches tens of ppm.
/// `C3` and `C4` repeat `C0` and `C2` there and are not used.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CalibratedTof2MzConverter {
    digitizer_timebase: f64,
    delay: f64,
    model: MzModel,
}

/// The calibration models, one variant per `MzCalibration.ModelType`.
#[derive(Clone, Copy, Debug, PartialEq)]
enum MzModel {
    /// `mz = x - offset`, with `offset` from `C4`.
    One { flight: FlightTime, offset: f64 },
    /// `mz = x - residual(x)`, with `residual` from `C5..C14`.
    Two {
        flight: FlightTime,
        residual: MzCorrection,
    },
}

/// `tof = c0 + sqrt(1e12 / c1) * sqrt(x) + c2 * x`, with `tof` in ns and `c1`
/// corrected for the temperature.
#[derive(Clone, Copy, Debug, PartialEq)]
struct FlightTime {
    c0: f64,
    c1: f64,
    c2: f64,
}

impl CalibratedTof2MzConverter {
    /// Build a converter from an `MzCalibration` row and the real
    /// (per-frame or median) T1 used for the digitizer-drift correction.
    ///
    /// # Errors
    /// Model types other than 1 and 2, missing coefficients, and coefficients
    /// whose role is not known (a nonzero `C3` in model 1, a `C7` other than 7
    /// in model 2).
    pub fn try_from_calibration(
        cal: &MzCalibration,
        real_t1: f64,
    ) -> Result<Self, CalibrationError> {
        Ok(Self {
            digitizer_timebase: cal.digitizer_timebase,
            delay: cal.digitizer_delay,
            model: match cal.model_type {
                1 => MzModel::one(cal, real_t1)?,
                2 => MzModel::two(cal, real_t1)?,
                other => return Err(CalibrationError::UnsupportedMzModel(other)),
            },
        })
    }

    fn convert_f64(&self, idx: f64) -> f64 {
        self.model.mz(idx * self.digitizer_timebase + self.delay)
    }

    fn invert_f64(&self, mz: f64) -> f64 {
        (self.model.tof(mz) - self.delay) / self.digitizer_timebase
    }
}

impl MzModel {
    fn one(cal: &MzCalibration, real_t1: f64) -> Result<Self, CalibrationError> {
        if cal.c3.is_some_and(|c3| c3 != 0.0) {
            return Err(CalibrationError::UnsupportedMzCoefficient {
                id: cal.id,
                column: "C3",
            });
        }
        Ok(Self::One {
            flight: FlightTime::new(cal, real_t1)?,
            offset: cal.c4.unwrap_or(0.0),
        })
    }

    fn two(cal: &MzCalibration, real_t1: f64) -> Result<Self, CalibrationError> {
        let residual = cal
            .correction
            .ok_or(CalibrationError::MissingMzCoefficients(cal.id))?;
        if residual.n_coefficients != residual.coefficients.len() as f64 {
            return Err(CalibrationError::UnsupportedMzCoefficient {
                id: cal.id,
                column: "C7",
            });
        }
        Ok(Self::Two {
            flight: FlightTime::new(cal, real_t1)?,
            residual,
        })
    }

    fn mz(&self, tof: f64) -> f64 {
        match self {
            Self::One { flight, offset } => flight.x(tof) - offset,
            Self::Two { flight, residual } => {
                let x = flight.x(tof);
                x - residual.at(x)
            }
        }
    }

    fn tof(&self, mz: f64) -> f64 {
        match self {
            Self::One { flight, offset } => flight.tof(mz + offset),
            // The residual varies by parts per million of a change in x, so it
            // can be read at m/z instead of at x.
            Self::Two { flight, residual } => flight.tof(mz + residual.at(mz)),
        }
    }
}

impl FlightTime {
    fn new(cal: &MzCalibration, real_t1: f64) -> Result<Self, CalibrationError> {
        let (c0, c1) = match (cal.c0, cal.c1) {
            (Some(c0), Some(c1)) => (c0, c1),
            _ => return Err(CalibrationError::MissingMzCoefficients(cal.id)),
        };
        // cf = dc1 * (T1_reference - real_t1); (dc2 term dropped, assumed 0)
        let cf = cal.dc1 * (cal.t1 - real_t1);
        let cf = 1.0 + (cf / 1.0e6);
        Ok(Self {
            c0,
            c1: c1 * cf,
            c2: cal.c2.unwrap_or(0.0),
        })
    }

    fn x(&self, tof: f64) -> f64 {
        let inner = tof - self.c0;
        // The positive root of the quadratic in sqrt(x), as a factor on its
        // solution for C2 = 0. The factor is exactly 1 when C2 is 0.
        let bend = 4.0 * self.c2 * inner * self.c1 / 1e12;
        let root = 2.0 / (1.0 + (1.0 + bend).sqrt());
        (self.c1 * inner.powi(2)) / 1e12 * (root * root)
    }

    fn tof(&self, x: f64) -> f64 {
        // Capped, as an infinite m/z times a C2 of 0 is NaN.
        let linear = self.c2 * x.min(f64::MAX);
        ((x * 1e12) / self.c1).sqrt() + self.c0 + linear
    }
}

impl MzCorrection {
    /// Zero outside of its range.
    fn at(&self, x: f64) -> f64 {
        let (lo, hi) = self.mz_range;
        if !(lo..=hi).contains(&x) {
            return 0.0;
        }
        self.coefficients
            .iter()
            .rfold(0.0, |sum, coefficient| sum * x + coefficient)
    }
}

impl Converter<TofIndex, Mz> for CalibratedTof2MzConverter {
    fn convert(&self, value: TofIndex) -> Mz {
        Mz::from(self.convert_f64(u32::from(value) as f64))
    }
}

impl Converter<Mz, TofIndex> for CalibratedTof2MzConverter {
    fn convert(&self, value: Mz) -> TofIndex {
        let result = self.invert_f64(f64::from(value));
        // `Converter::convert` is infallible, but `TofIndex::try_from(u32)`
        // panics on `u32::MAX` (it computes `x + 1` into a `NonZeroU32`).
        // That's reachable here: e.g. `c1 == 0` makes `invert_f64` return
        // `+Inf`, which saturates to `u32::MAX` via `as u32`. Clamp
        // non-finite/out-of-range results to a deterministic, always-valid
        // index instead of ever panicking.
        TofIndex::try_from(crate::clamp_f64_to_index(result))
            .expect("clamp_f64_to_index always returns a value TofIndex can represent")
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::sql::MzCalibration;
    use timsrust_core::{Converter, Mz, TofIndex};

    const NO_CALIBRATION: MzCalibration = MzCalibration {
        id: 1,
        model_type: 1,
        digitizer_timebase: 1.0,
        digitizer_delay: 0.0,
        t1: 0.0,
        dc1: 0.0,
        c0: None,
        c1: None,
        c2: None,
        c3: None,
        c4: None,
        correction: None,
    };

    const TERMS: MzCalibration = MzCalibration {
        c0: Some(300.0),
        c1: Some(150000.0),
        c2: Some(-0.005),
        ..NO_CALIBRATION
    };

    /// Compare with the documented equation, solved for the flight time.
    /// `offset` is `x - mz`.
    fn assert_solves(cal: &MzCalibration, mz: f64, offset: f64) {
        // With a timebase of 1 and no delay, the index is the flight time.
        let conv = CalibratedTof2MzConverter::try_from_calibration(cal, cal.t1).unwrap();
        let x = mz + offset;
        let tof = 300.0 + (1e12_f64 / 150000.0).sqrt() * x.sqrt() - 0.005 * x;
        let ppm = (conv.convert_f64(tof) / mz - 1.0) * 1e6;
        assert!(ppm.abs() < 1e-3, "{mz}: {ppm} ppm");
        assert!((conv.invert_f64(mz) - tof).abs() < 1e-3, "inverse of {mz}");
    }

    #[test]
    fn model_1_uses_every_term() {
        let cal = MzCalibration {
            c3: Some(0.0),
            c4: Some(0.2),
            ..TERMS
        };
        for mz in [150.0, 600.0, 1500.0] {
            assert_solves(&cal, mz, 0.2);
        }
        let unknown = MzCalibration {
            c3: Some(1.0),
            ..cal
        };
        assert!(matches!(
            CalibratedTof2MzConverter::try_from_calibration(&unknown, 0.0),
            Err(CalibrationError::UnsupportedMzCoefficient {
                id: 1,
                column: "C3"
            })
        ));
    }

    #[test]
    fn model_2_corrects_only_within_its_range() {
        let cal = MzCalibration {
            model_type: 2,
            // Repeats of C0 and C2. As a model 1 term, C4 would move the mass.
            c3: Some(300.0),
            c4: Some(-0.005),
            correction: Some(MzCorrection {
                mz_range: (400.0, 1500.0),
                n_coefficients: 7.0,
                coefficients: [1e-4, 2e-7, 0.0, 0.0, 0.0, 0.0, 0.0],
            }),
            ..TERMS
        };
        assert_solves(&cal, 200.0, 0.0);
        assert_solves(&cal, 1000.0, 3e-4);
        assert_solves(&cal, 1600.0, 0.0);
    }

    #[test]
    fn tof2mz_matches_fork_reference() {
        let cal = MzCalibration {
            id: 1,
            model_type: 1,
            digitizer_timebase: 0.125,
            digitizer_delay: 25741.0,
            t1: 20.9410989491122,
            dc1: 20.0,
            c0: Some(286.065160463331),
            c1: Some(154317.348188993),
            ..NO_CALIBRATION
        };
        let real_t1 = 20.9455139021767;
        let conv = CalibratedTof2MzConverter::try_from_calibration(&cal, real_t1).unwrap();

        let mz0 = f64::from(conv.convert(TofIndex::try_from(0u32).unwrap()));
        let mz_max = f64::from(conv.convert(TofIndex::try_from(636029u32).unwrap()));
        const TOL: f64 = 1e-3;
        assert!((mz0 - 99.990834).abs() < TOL, "mz0={mz0}");
        assert!((mz_max - 1700.005).abs() < TOL, "mz_max={mz_max}");

        // round trip
        let back: TofIndex = conv.convert(Mz::from(mz_max));
        assert!((u32::from(back) as i64 - 636029).abs() <= 1);
    }

    /// `c1 == 0` makes `invert_f64` compute `sqrt(mz*1e12/0) == +Inf`; this
    /// must clamp to a valid index rather than panicking (see the
    /// `Converter<Mz, TofIndex>` impl).
    #[test]
    fn invert_with_zero_c1_does_not_panic() {
        let cal = MzCalibration {
            id: 1,
            model_type: 1,
            digitizer_timebase: 0.125,
            digitizer_delay: 25741.0,
            t1: 20.0,
            dc1: 0.0,
            c0: Some(286.0),
            c1: Some(0.0),
            ..NO_CALIBRATION
        };
        let conv = CalibratedTof2MzConverter::try_from_calibration(&cal, 20.0).unwrap();
        let idx: TofIndex = conv.convert(Mz::from(500.0));
        assert!(u32::from(idx) < u32::MAX);
    }

    /// NaN and huge finite inputs must also clamp deterministically instead
    /// of panicking.
    #[test]
    fn invert_with_non_finite_or_huge_input_does_not_panic() {
        let cal = MzCalibration {
            id: 1,
            model_type: 1,
            digitizer_timebase: 0.125,
            digitizer_delay: 25741.0,
            t1: 20.0,
            dc1: 0.0,
            c0: Some(286.0),
            c1: Some(154317.348188993),
            ..NO_CALIBRATION
        };
        let conv = CalibratedTof2MzConverter::try_from_calibration(&cal, 20.0).unwrap();

        let nan_idx: TofIndex = conv.convert(Mz::from(f64::NAN));
        assert_eq!(u32::from(nan_idx), 0);

        let inf_idx: TofIndex = conv.convert(Mz::from(f64::INFINITY));
        assert_eq!(u32::from(inf_idx), u32::MAX - 1);

        let huge_idx: TofIndex = conv.convert(Mz::from(f64::MAX));
        assert_eq!(u32::from(huge_idx), u32::MAX - 1);
    }
}
