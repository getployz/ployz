//! Byte counts as people read them. Every size a person sees goes through [`Bytes`]: decimal
//! units, as volume size limits are written, so a disk sold as 400 GB reads as about that.
//! `--json` and RPC details keep the exact number.

use std::fmt;

const DECIMAL: [(u64, &str); 4] = [
    (1_000_000_000_000, "TB"),
    (1_000_000_000, "GB"),
    (1_000_000, "MB"),
    (1_000, "KB"),
];
const BINARY: [(u64, &str); 4] = [
    (1 << 40, "TiB"),
    (1 << 30, "GiB"),
    (1 << 20, "MiB"),
    (1 << 10, "KiB"),
];

/// A byte count that displays rounded to one decimal in the largest decimal unit it
/// reaches: `812 B`, `8.2 KB`, `459.2 GB`.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Bytes(pub u64);

impl Bytes {
    /// The count without rounding, in the unit it was most likely written in: `512 MiB`,
    /// `1 GiB`, `1.5 GB`, `1.073741823 GB`. For values a person set, such as a limit an
    /// approval shows, where a rounded figure would misstate it.
    #[must_use]
    pub const fn exact(self) -> Exact {
        Exact(self.0)
    }
}

impl fmt::Display for Bytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let bytes = u128::from(self.0);
        let mut larger = None;
        let mut shown = None;
        for &(unit, name) in &DECIMAL {
            if self.0 >= unit {
                shown = Some(match larger {
                    Some(larger) if tenths(bytes, unit) >= 10_000 => larger,
                    _ => (unit, name),
                });
                break;
            }
            larger = Some((unit, name));
        }
        let Some((unit, name)) = shown else {
            return write!(f, "{bytes} B");
        };
        let tenths = tenths(bytes, unit);
        match tenths % 10 {
            0 => write!(f, "{} {name}", tenths / 10),
            rest => write!(f, "{}.{rest} {name}", tenths / 10),
        }
    }
}

fn tenths(bytes: u128, unit: u64) -> u128 {
    let unit = u128::from(unit);
    (bytes * 10 + unit / 2) / unit
}

/// [`Bytes::exact`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Exact(u64);

impl fmt::Display for Exact {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let bytes = self.0;
        let decimal = DECIMAL
            .iter()
            .find(|(unit, _)| bytes >= *unit)
            .map(|&(unit, name)| {
                let digits = unit.ilog10() as usize;
                let fraction = format!("{:0digits$}", bytes % unit);
                let fraction = fraction.trim_end_matches('0');
                if fraction.is_empty() {
                    format!("{} {name}", bytes / unit)
                } else {
                    format!("{}.{fraction} {name}", bytes / unit)
                }
            });
        let binary = BINARY
            .iter()
            .find(|(unit, _)| bytes >= *unit && bytes.is_multiple_of(*unit))
            .map(|(unit, name)| format!("{} {name}", bytes / unit));
        match (decimal, binary) {
            (Some(decimal), Some(binary)) if binary.len() < decimal.len() => f.write_str(&binary),
            (Some(decimal), _) => f.write_str(&decimal),
            (None, _) => write!(f, "{bytes} B"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Bytes;

    #[test]
    fn sizes_read_in_decimal_units_to_one_decimal() {
        for (bytes, shown) in [
            (0, "0 B"),
            (812, "812 B"),
            (999, "999 B"),
            (1_000, "1 KB"),
            (8_192, "8.2 KB"),
            (999_960, "1 MB"),
            (428_959_858_688, "429 GB"),
            (459_233_714_432, "459.2 GB"),
            (34_500_000_000, "34.5 GB"),
            (2_000_000_000_000_000, "2000 TB"),
            (u64::MAX, "18446744.1 TB"),
        ] {
            assert_eq!(Bytes(bytes).to_string(), shown, "{bytes}");
        }
    }

    #[test]
    fn exact_sizes_keep_every_byte_in_the_unit_they_were_likely_written_in() {
        for (bytes, shown) in [
            (0, "0 B"),
            (1_000, "1 KB"),
            (1 << 30, "1 GiB"),
            (512 << 20, "512 MiB"),
            (500_000_000, "500 MB"),
            (1_500_000_000, "1.5 GB"),
            (1_000_000_000_000, "1 TB"),
            ((1 << 30) - 1, "1.073741823 GB"),
            (1_023, "1.023 KB"),
        ] {
            assert_eq!(Bytes(bytes).exact().to_string(), shown, "{bytes}");
        }
    }
}
