//! The POSIX TZ string a TZif file ends with: the rule for every moment
//! past its last recorded change, such as `MST7MDT,M3.2.0,M11.1.0`
//! (Mountain: seven hours behind UTC, six in summer, from the second
//! Sunday of March to the first of November) or `<+0545>-5:45` (Nepal, no
//! summer time). Read as RFC 8536 has it, hours past 24 and before 0
//! included. Also the calendar sums the rest of `tz` counts days with.

/// Seconds in a day.
pub const DAY: i64 = 86_400;

/// What the clock is somewhere: its abbreviation and how far it is ahead
/// of UTC.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offset {
    /// `MST`, or `+0545` for a zone with no letters of its own.
    pub abbr: String,
    /// Seconds ahead of UTC: Mountain standard time is -25200.
    pub utoff: i64,
}

/// A zone's rule: its standard time, and its summer time if it has one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rule {
    pub std: Offset,
    pub summer: Option<Summer>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Summer {
    pub offset: Offset,
    /// When it starts, on the standard clock.
    pub start: When,
    /// When it ends, on the summer clock.
    pub end: When,
}

/// A moment in a year: a day, and the local time on it in seconds (which
/// may run past a day or before its start).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct When {
    pub day: Day,
    pub secs: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Day {
    /// `Jn`: day 1 to 365, February 29 never counted.
    NoLeap(u16),
    /// `n`: day 0 to 365, February 29 counted.
    Leap(u16),
    /// `Mm.w.d`: weekday `d` (0 Sunday) of week `w` (1 to 5, 5 the last)
    /// of month `m`.
    Month { month: u8, week: u8, weekday: u8 },
}

impl Rule {
    /// Read `s`; `None` when it isn't one.
    pub fn parse(s: &str) -> Option<Rule> {
        let mut p = Reader { s: s.as_bytes(), i: 0 };
        let std = Offset { abbr: p.name()?, utoff: -p.hms()? };
        if p.at_end() {
            return Some(Rule { std, summer: None });
        }
        let abbr = p.name()?;
        // Summer time is an hour ahead of standard time unless it says.
        let utoff = if matches!(p.peek(), Some(b',') | None) { std.utoff + 3600 } else { -p.hms()? };
        p.eat(b',')?;
        let start = p.when()?;
        p.eat(b',')?;
        let end = p.when()?;
        p.at_end().then_some(Rule { std, summer: Some(Summer { offset: Offset { abbr, utoff }, start, end }) })
    }

    /// The clock at `t`, seconds since the epoch.
    pub fn at(&self, t: i64) -> &Offset {
        let Some(s) = &self.summer else { return &self.std };
        // The year as the standard clock has it: its start and end are
        // the ones that matter, near New Year as anywhere.
        let (year, _, _) = civil_from_days((t + self.std.utoff).div_euclid(DAY));
        let start = s.start.instant(year) - self.std.utoff;
        let end = s.end.instant(year) - s.offset.utoff;
        // South of the equator summer runs over New Year: it starts late
        // in the year and ends early in it.
        let summer = if start <= end { start <= t && t < end } else { !(end <= t && t < start) };
        if summer { &s.offset } else { &self.std }
    }
}

impl When {
    /// The moment in `year`, as seconds since the epoch on the local clock.
    fn instant(self, year: i64) -> i64 {
        self.day.days(year) * DAY + self.secs
    }
}

impl Day {
    /// This day of `year`, as days since the epoch.
    fn days(self, year: i64) -> i64 {
        let jan1 = days_from_civil(year, 1, 1);
        match self {
            Day::NoLeap(n) => jan1 + i64::from(n) - 1 + i64::from(is_leap(year) && n >= 60),
            Day::Leap(n) => jan1 + i64::from(n),
            Day::Month { month, week, weekday } => {
                let month = u32::from(month);
                let first = days_from_civil(year, month, 1);
                let mut day = first + (i64::from(weekday) - weekday_of(first)).rem_euclid(7) + 7 * (i64::from(week) - 1);
                // Week 5 is the month's last such weekday, in a month of four.
                while day >= first + days_in_month(year, month) {
                    day -= 7;
                }
                day
            }
        }
    }
}

/// A cursor over a TZ string.
struct Reader<'a> {
    s: &'a [u8],
    i: usize,
}

impl Reader<'_> {
    fn peek(&self) -> Option<u8> {
        self.s.get(self.i).copied()
    }

    fn at_end(&self) -> bool {
        self.i == self.s.len()
    }

    fn eat(&mut self, c: u8) -> Option<()> {
        (self.peek() == Some(c)).then(|| self.i += 1)
    }

    /// Digits, as a number no more than `most`.
    fn number(&mut self, most: i64) -> Option<i64> {
        let start = self.i;
        let mut n: i64 = 0;
        while let Some(c @ b'0'..=b'9') = self.peek() {
            n = n * 10 + i64::from(c - b'0');
            self.i += 1;
            if n > most {
                return None;
            }
        }
        (self.i > start).then_some(n)
    }

    /// `MST`, or `<+0545>` quoted: at least three characters either way.
    fn name(&mut self) -> Option<String> {
        let quoted = self.eat(b'<').is_some();
        let start = self.i;
        let fits = |c: u8| if quoted { c.is_ascii_alphanumeric() || c == b'+' || c == b'-' } else { c.is_ascii_alphabetic() };
        while self.peek().is_some_and(fits) {
            self.i += 1;
        }
        let end = self.i;
        if quoted {
            self.eat(b'>')?;
        }
        (end - start >= 3).then(|| String::from_utf8_lossy(&self.s[start..end]).into_owned())
    }

    /// `[+-]hh[:mm[:ss]]`, in seconds; hours up to 167.
    fn hms(&mut self) -> Option<i64> {
        let sign = if self.eat(b'-').is_some() {
            -1
        } else {
            self.eat(b'+');
            1
        };
        let mut secs = self.number(167)? * 3600;
        if self.eat(b':').is_some() {
            secs += self.number(59)? * 60;
            if self.eat(b':').is_some() {
                secs += self.number(59)?;
            }
        }
        Some(sign * secs)
    }

    /// `Mm.w.d`, `Jn` or `n`, then `/time` (2:00 unless it says).
    fn when(&mut self) -> Option<When> {
        let day = match self.peek()? {
            b'M' => {
                self.i += 1;
                let month = self.number(12)?;
                self.eat(b'.')?;
                let week = self.number(5)?;
                self.eat(b'.')?;
                let weekday = self.number(6)?;
                if month < 1 || week < 1 {
                    return None;
                }
                Day::Month { month: month as u8, week: week as u8, weekday: weekday as u8 }
            }
            b'J' => {
                self.i += 1;
                let n = self.number(365)?;
                if n < 1 {
                    return None;
                }
                Day::NoLeap(n as u16)
            }
            _ => Day::Leap(self.number(365)? as u16),
        };
        let secs = if self.eat(b'/').is_some() { self.hms()? } else { 2 * 3600 };
        Some(When { day, secs })
    }
}

pub fn is_leap(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

fn days_in_month(year: i64, month: u32) -> i64 {
    match month {
        2 => 28 + i64::from(is_leap(year)),
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days since the epoch of `year`-`month`-`day` (Howard Hinnant's sum).
pub fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let (m, d) = (i64::from(month), i64::from(day));
    let y = if m <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The year, month (1 to 12) and day of `days` since the epoch.
pub fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

/// 0 Sunday to 6 Saturday, for `days` since the epoch (a Thursday).
pub fn weekday_of(days: i64) -> i64 {
    (days + 4).rem_euclid(7)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(year: i64, month: u32, day: u32, hour: i64) -> i64 {
        days_from_civil(year, month, day) * DAY + hour * 3600
    }

    #[test]
    fn days_count_from_the_epoch_both_ways() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(weekday_of(0), 4, "a Thursday");
        for (y, m, d) in [(2000, 2, 29), (1969, 12, 31), (2026, 12, 5), (2100, 3, 1), (1600, 1, 1)] {
            assert_eq!(civil_from_days(days_from_civil(y, m, d)), (y, m, d));
        }
        assert_eq!(weekday_of(days_from_civil(2026, 12, 5)), 6, "a Saturday");
    }

    #[test]
    fn mountain_time_turns_on_the_second_sunday_of_march() {
        let r = Rule::parse("MST7MDT,M3.2.0,M11.1.0").unwrap();
        assert_eq!(r.at(utc(2026, 1, 15, 12)), &Offset { abbr: "MST".into(), utoff: -7 * 3600 });
        assert_eq!(r.at(utc(2026, 7, 4, 12)), &Offset { abbr: "MDT".into(), utoff: -6 * 3600 });
        // 2:00 MST on March 8 is 9:00 UTC; 2:00 MDT on November 1 is 8:00.
        assert_eq!(r.at(utc(2026, 3, 8, 9) - 1).abbr, "MST");
        assert_eq!(r.at(utc(2026, 3, 8, 9)).abbr, "MDT");
        assert_eq!(r.at(utc(2026, 11, 1, 8) - 1).abbr, "MDT");
        assert_eq!(r.at(utc(2026, 11, 1, 8)).abbr, "MST");
    }

    #[test]
    fn southern_summer_runs_over_new_year() {
        let r = Rule::parse("AEST-10AEDT,M10.1.0,M4.1.0/3").unwrap();
        assert_eq!(r.at(utc(2026, 1, 10, 0)), &Offset { abbr: "AEDT".into(), utoff: 11 * 3600 });
        assert_eq!(r.at(utc(2026, 7, 10, 0)), &Offset { abbr: "AEST".into(), utoff: 10 * 3600 });
        assert_eq!(r.at(utc(2026, 12, 31, 20)).abbr, "AEDT");
    }

    #[test]
    fn quoted_names_and_minutes_read() {
        let nepal = Rule::parse("<+0545>-5:45").unwrap();
        assert_eq!(nepal, Rule { std: Offset { abbr: "+0545".into(), utoff: 5 * 3600 + 45 * 60 }, summer: None });
        assert_eq!(Rule::parse("UTC0").unwrap().at(0).utoff, 0);
        // A last-week rule lands in the month's last week.
        let eu = Rule::parse("CET-1CEST,M3.5.0,M10.5.0/3").unwrap();
        assert_eq!(eu.at(utc(2026, 3, 29, 1) - 1).abbr, "CET");
        assert_eq!(eu.at(utc(2026, 3, 29, 1)).abbr, "CEST");
    }

    #[test]
    fn what_is_not_a_rule_is_refused() {
        for bad in ["", "M", "EST", "EST5EDT,M3", "EST5EDT,M13.1.0,M11.1.0", "<+05", "EST5 junk"] {
            assert_eq!(Rule::parse(bad), None, "{bad:?}");
        }
    }
}
