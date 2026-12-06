//! Time zones as the system has them: the list a person picks from (the
//! tz database's `zone.tab`, its countries named from `iso3166.tab`), the
//! zone the system is in (where `/etc/localtime` points), and the time it
//! is now in any of them, read from their TZif files by our own reader so
//! nothing here moves this process's own zone.

mod rule;
mod tzif;

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

pub use rule::Offset;
use rule::{DAY, civil_from_days, weekday_of};
use tzif::Tzif;

/// A zone a person can pick.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Zone {
    /// `America/Denver`: what the system is told.
    pub id: String,
    /// `Denver`.
    pub city: String,
    /// `United States`; empty for UTC.
    pub country: String,
    /// What the tz database says of it among its country's zones, such as
    /// `Mountain (most areas)`; often empty.
    pub note: String,
}

/// Where the tz database lives.
fn dir() -> PathBuf {
    std::env::var_os("TZDIR").map_or_else(|| PathBuf::from("/usr/share/zoneinfo"), PathBuf::from)
}

/// Every zone the system's tz database lists, and UTC, by city.
pub fn list() -> Vec<Zone> {
    let read = |name: &str| std::fs::read_to_string(dir().join(name)).unwrap_or_default();
    from_tables(&read("zone.tab"), &read("iso3166.tab"))
}

/// The zones `zone_tab` lists, their countries named from `iso3166`, and
/// UTC, sorted by city.
pub fn from_tables(zone_tab: &str, iso3166: &str) -> Vec<Zone> {
    let rows = |text: &str| text.lines().filter(|l| !l.starts_with('#') && !l.trim().is_empty()).map(str::to_owned).collect::<Vec<_>>();
    let names: HashMap<String, String> = rows(iso3166).iter().filter_map(|l| l.split_once('\t')).map(|(code, name)| (code.trim().to_owned(), name.trim().to_owned())).collect();
    let mut zones: Vec<Zone> = rows(zone_tab)
        .iter()
        .filter_map(|l| {
            let mut cols = l.split('\t');
            let (code, _where, id) = (cols.next()?.trim(), cols.next()?, cols.next()?.trim());
            let country = names.get(code).cloned().unwrap_or_else(|| code.to_owned());
            Some(Zone { id: id.to_owned(), city: city_of(id), country, note: cols.next().unwrap_or("").trim().to_owned() })
        })
        .collect();
    zones.push(Zone { id: "UTC".into(), city: "UTC".into(), country: String::new(), note: "Coordinated Universal Time".into() });
    zones.sort_by(|a, b| a.city.cmp(&b.city).then_with(|| a.id.cmp(&b.id)));
    zones
}

/// `America/Argentina/Buenos_Aires` → `Buenos Aires`.
pub fn city_of(id: &str) -> String {
    id.rsplit('/').next().unwrap_or(id).replace('_', " ")
}

/// The zone the system is in: where `/etc/localtime` points, else what
/// `/etc/timezone` says.
pub fn current() -> Option<String> {
    if let Ok(target) = std::fs::read_link("/etc/localtime") {
        return zone_of_link(&target.to_string_lossy());
    }
    std::fs::read_to_string("/etc/timezone").ok().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

/// The zone a link into the tz database names:
/// `../usr/share/zoneinfo/America/Denver` → `America/Denver`.
pub fn zone_of_link(target: &str) -> Option<String> {
    let (_, id) = target.split_once("zoneinfo/")?;
    // Some systems link into the database's `posix/` or `right/` copies.
    let id = id.strip_prefix("posix/").or_else(|| id.strip_prefix("right/")).unwrap_or(id);
    (!id.is_empty()).then(|| id.to_owned())
}

/// Whether `a` and `b` are one zone: the same name, or two of UTC's.
pub fn same(a: &str, b: &str) -> bool {
    const UTC: [&str; 8] = ["UTC", "Etc/UTC", "Etc/UCT", "UCT", "Etc/Universal", "Universal", "Etc/Zulu", "Zulu"];
    a == b || (UTC.contains(&a) && UTC.contains(&b))
}

/// Lower case, with the tz database's `_` and `/` as spaces.
fn fold(s: &str) -> String {
    s.to_lowercase().replace(['_', '/'], " ")
}

/// The zones that match `query` (every word of it somewhere in a zone's
/// city, country, note or name), at most `most` of them: cities that
/// start with it first, then cities with it inside, then the rest.
pub fn search<'a>(zones: &'a [Zone], query: &str, most: usize) -> Vec<&'a Zone> {
    let q = fold(query);
    let words: Vec<&str> = q.split_whitespace().collect();
    let Some(first) = words.first() else { return Vec::new() };
    let whole = words.join(" ");
    let mut hits: Vec<(u8, &Zone)> = zones
        .iter()
        .filter_map(|z| {
            let (city, country) = (fold(&z.city), fold(&z.country));
            let hay = format!("{city} {country} {} {}", fold(&z.note), fold(&z.id));
            words.iter().all(|w| hay.contains(w)).then(|| {
                let rank = if city.starts_with(&whole) {
                    0
                } else if city.contains(first) {
                    1
                } else if country.starts_with(first) {
                    2
                } else {
                    3
                };
                (rank, z)
            })
        })
        .collect();
    // Stable: within a rank, the list's own order (by city) holds.
    hits.sort_by_key(|h| h.0);
    hits.into_iter().take(most).map(|h| h.1).collect()
}

/// Seconds since the epoch, now.
pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// A moment as some zone's clock shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reading {
    pub offset: Offset,
    pub year: i64,
    /// 1 to 12.
    pub month: u32,
    pub day: u32,
    /// 0 Sunday to 6 Saturday.
    pub weekday: u32,
    pub hour: u32,
    pub minute: u32,
}

impl Reading {
    /// `t` (seconds since the epoch) on a clock `offset` from UTC.
    pub fn new(t: i64, offset: Offset) -> Reading {
        let local = t + offset.utoff;
        let (days, secs) = (local.div_euclid(DAY), local.rem_euclid(DAY));
        let (year, month, day) = civil_from_days(days);
        Reading { year, month, day, weekday: weekday_of(days) as u32, hour: (secs / 3600) as u32, minute: (secs % 3600 / 60) as u32, offset }
    }
}

/// Zones' files, each read the first time it is asked about.
#[derive(Default)]
pub struct Clocks {
    files: HashMap<String, Option<Tzif>>,
}

impl Clocks {
    /// The time `t` on zone `id`'s clock; `None` when its file won't read.
    pub fn at(&mut self, id: &str, t: i64) -> Option<Reading> {
        let tz = self.files.entry(id.to_owned()).or_insert_with(|| load(id)).as_ref()?;
        Some(Reading::new(t, tz.at(t)?))
    }
}

fn load(id: &str) -> Option<Tzif> {
    // A zone's name is a path inside the database, never one out of it.
    if id.is_empty() || id.starts_with('/') || id.split('/').any(|part| part.is_empty() || part == "..") {
        return None;
    }
    Tzif::parse(&std::fs::read(dir().join(id)).ok()?)
}

/// `UTC-7`, `UTC+5:45`, `UTC`.
pub fn utc_label(utoff: i64) -> String {
    if utoff == 0 {
        return "UTC".to_owned();
    }
    let sign = if utoff < 0 { '-' } else { '+' };
    let (h, m) = (utoff.abs() / 3600, utoff.abs() % 3600 / 60);
    if m == 0 { format!("UTC{sign}{h}") } else { format!("UTC{sign}{h}:{m:02}") }
}

/// A zone's clock in short: `MST`, or `UTC+5:45` for one whose
/// abbreviation is only its offset.
pub fn short_label(o: &Offset) -> String {
    if o.abbr.chars().all(|c| c.is_ascii_alphabetic()) { o.abbr.clone() } else { utc_label(o.utoff) }
}

/// A zone's clock in full: `MST (UTC-7)`, or `UTC+5:45` alone.
pub fn long_label(o: &Offset) -> String {
    let (short, utc) = (short_label(o), utc_label(o.utoff));
    if short == utc { utc } else { format!("{short} ({utc})") }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ZONE_TAB: &str = "# a comment\nUS\t+394421-1045903\tAmerica/Denver\tMountain (most areas)\nUS\t+404251-0740023\tAmerica/New_York\tEastern (most areas)\nJP\t+353916+1394441\tAsia/Tokyo\nAR\t-3436-05827\tAmerica/Argentina/Buenos_Aires\tBuenos Aires (BA, CF)\nCA\t+5333-11328\tAmerica/Edmonton\tMountain - AB; BC (E); NT (E); SK (W)\n";
    const ISO: &str = "# codes\nAR\tArgentina\nCA\tCanada\nJP\tJapan\nUS\tUnited States\n";

    #[test]
    fn the_tables_make_a_list_by_city() {
        let zones = from_tables(ZONE_TAB, ISO);
        let cities: Vec<&str> = zones.iter().map(|z| z.city.as_str()).collect();
        assert_eq!(cities, ["Buenos Aires", "Denver", "Edmonton", "New York", "Tokyo", "UTC"]);
        let denver = &zones[1];
        assert_eq!((denver.id.as_str(), denver.country.as_str(), denver.note.as_str()), ("America/Denver", "United States", "Mountain (most areas)"));
        assert_eq!(zones[4].note, "", "Tokyo has no note");
    }

    #[test]
    fn search_finds_cities_countries_and_regions() {
        let zones = from_tables(ZONE_TAB, ISO);
        let ids = |q: &str| search(&zones, q, 8).iter().map(|z| z.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids("denver"), ["America/Denver"]);
        assert_eq!(ids("  New_york "), ["America/New_York"]);
        assert_eq!(ids("buenos"), ["America/Argentina/Buenos_Aires"]);
        // By what the zone is called: both Mountain zones, Denver's city
        // order ahead of Edmonton's.
        assert_eq!(ids("mountain"), ["America/Denver", "America/Edmonton"]);
        // A country lists its zones; a city that starts with it comes first.
        assert_eq!(ids("japan"), ["Asia/Tokyo"]);
        assert_eq!(ids("united states"), ["America/Denver", "America/New_York"]);
        assert_eq!(ids("asia/tokyo"), ["Asia/Tokyo"]);
        assert!(ids("").is_empty() && ids("atlantis").is_empty());
        assert_eq!(search(&zones, "a", 2).len(), 2, "capped");
    }

    #[test]
    fn a_link_names_its_zone() {
        assert_eq!(zone_of_link("../usr/share/zoneinfo/America/New_York").as_deref(), Some("America/New_York"));
        assert_eq!(zone_of_link("/usr/share/zoneinfo/posix/Europe/Paris").as_deref(), Some("Europe/Paris"));
        assert_eq!(zone_of_link("/usr/share/zoneinfo/"), None);
        assert_eq!(zone_of_link("/etc/somewhere"), None);
        assert!(same("UTC", "Etc/UTC") && same("Asia/Tokyo", "Asia/Tokyo") && !same("UTC", "Asia/Tokyo"));
    }

    #[test]
    fn readings_and_labels() {
        // 2026-12-06 04:27 UTC is 9:27 PM on Saturday the 5th in Denver.
        let mst = Offset { abbr: "MST".into(), utoff: -25200 };
        let r = Reading::new(1_796_531_220, mst.clone());
        assert_eq!((r.year, r.month, r.day, r.weekday, r.hour, r.minute), (2026, 12, 5, 6, 21, 27));
        assert_eq!(long_label(&mst), "MST (UTC-7)");
        let nepal = Offset { abbr: "+0545".into(), utoff: 20700 };
        assert_eq!((short_label(&nepal), long_label(&nepal)), ("UTC+5:45".to_owned(), "UTC+5:45".to_owned()));
        assert_eq!(long_label(&Offset { abbr: "UTC".into(), utoff: 0 }), "UTC");
    }

    #[test]
    fn a_name_never_reads_outside_the_database() {
        let mut clocks = Clocks::default();
        for bad in ["", "/etc/passwd", "../../etc/passwd", "America//Denver", "America/../../etc"] {
            assert_eq!(clocks.at(bad, 0), None, "{bad:?}");
        }
    }
}
