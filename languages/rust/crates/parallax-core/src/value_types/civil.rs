//! Proleptic-Gregorian day arithmetic over the years 1 to 9999, after Howard
//! Hinnant's `days_from_civil` and `civil_from_days`.

/// Days from 1970-01-01 to 0001-01-01.
pub(super) const FIRST_DAY: i32 = -719_162;
/// Days from 1970-01-01 to 9999-12-31.
pub(super) const LAST_DAY: i32 = 2_932_896;

/// Days from 0000-03-01, where a 400-year era of the shifted calendar starts,
/// to 1970-01-01.
const EPOCH_SHIFT: i32 = 719_468;
const DAYS_PER_ERA: i32 = 146_097;

pub(super) fn days_in_month(year: i32, month: u8) -> u8 {
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days from 1970-01-01 to a valid date of the years 1 to 9999.
pub(super) fn days_from_civil(year: i32, month: u8, day: u8) -> i32 {
    let year_from_march = if month <= 2 { year - 1 } else { year };
    let era = year_from_march / 400;
    let year_of_era = year_from_march - era * 400;
    let month_from_march = (i32::from(month) + 9) % 12;
    let day_of_year = (153 * month_from_march + 2) / 5 + i32::from(day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * DAYS_PER_ERA + day_of_era - EPOCH_SHIFT
}

/// The year, month and day `days` after 1970-01-01, for `days` within
/// `FIRST_DAY..=LAST_DAY`.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a month and a day of the month are positive and fit a u8"
)]
pub(super) fn civil_from_days(days: i32) -> (i32, u8, u8) {
    let shifted = days + EPOCH_SHIFT;
    let era = shifted / DAYS_PER_ERA;
    let day_of_era = shifted - era * DAYS_PER_ERA;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_from_march = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_from_march + 2) / 5 + 1;
    let month = (month_from_march + 2) % 12 + 1;
    (
        era * 400 + year_of_era + i32::from(month <= 2),
        month as u8,
        day as u8,
    )
}
