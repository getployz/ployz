//! The gen a Deploy run gives every new copy it makes: one value per run, minted by the
//! operator when the run starts executing, as a hybrid logical clock. The physical half
//! orders runs by when they started, and the logical half keeps the run above the newest
//! copy its own plan saw, so a clock that runs behind still numbers above that copy.
//! Gens order copies of one Service, so one value serves every Service of the run and
//! the run's own copies never outrank each other.

use std::time::{Duration, SystemTime};

use ployz_core::Gen;

/// The highest gen a run mints. Gens reach TypeScript as a `number`, exact up to here.
pub const CEILING: u64 = (1 << 53) - 1;

/// How many low bits of a gen carry the run's random draw, so two operators starting in
/// the same millisecond almost never mint the same gen.
pub const DRAW_BITS: u32 = 10;

/// Why a run can't mint a gen at or below [`CEILING`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Unmintable {
    /// The newest copy the plan saw is already at the ceiling.
    Newest,
    /// The operator's clock is so far ahead that its gen passes the ceiling.
    Clock,
}

/// The gen of a run that starts executing at `at` with the random `draw`, whose plan saw
/// `newest` as the highest gen of any copy. Only the low [`DRAW_BITS`] of `draw` count.
///
/// # Errors
/// Returns [`Unmintable`] rather than wrap when the gen would pass [`CEILING`].
pub fn mint(at: SystemTime, draw: u16, newest: Option<Gen>) -> Result<Gen, Unmintable> {
    let floor = match newest {
        Some(newest) if newest.get() >= CEILING => return Err(Unmintable::Newest),
        Some(newest) => newest.get() + 1,
        None => Gen::FIRST.get(),
    };
    let millis = at
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_millis();
    let clock = u64::try_from(millis)
        .ok()
        .and_then(|millis| millis.checked_mul(1 << DRAW_BITS))
        .map(|clock| clock | u64::from(draw & ((1 << DRAW_BITS) - 1)))
        .filter(|clock| *clock <= CEILING)
        .ok_or(Unmintable::Clock)?;
    Ok(Gen::new(clock.max(floor)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(millis: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_millis(millis)
    }

    #[test]
    fn a_clock_behind_the_newest_copy_still_numbers_above_it() {
        let newest = mint(at(2_000), 0, None).unwrap();
        assert_eq!(
            mint(at(1_000), 1023, Some(newest)),
            Ok(Gen::new(newest.get() + 1))
        );
    }

    #[test]
    fn a_run_never_mints_past_the_ceiling() {
        assert_eq!(
            mint(at(1), 0, Some(Gen::new(CEILING))),
            Err(Unmintable::Newest)
        );
        assert_eq!(
            mint(at(1), 0, Some(Gen::new(CEILING - 1))),
            Ok(Gen::new(CEILING))
        );
        assert_eq!(mint(at(CEILING), 0, None), Err(Unmintable::Clock));
    }
}
