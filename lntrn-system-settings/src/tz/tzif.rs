//! TZif, the files under `/usr/share/zoneinfo`: a zone's history as the
//! moments its clock changed, and a POSIX rule for after the last one
//! (RFC 8536, versions 1 to 4). Read whole; nothing in them is trusted
//! to be the size it says.

use super::rule::{Offset, Rule};

pub struct Tzif {
    /// The moments the clock changed (seconds since the epoch, in order)
    /// and the offset in force from each, by its place in `offsets`.
    changes: Vec<(i64, usize)>,
    offsets: Vec<Offset>,
    /// The rule for after the last change.
    footer: Option<Rule>,
}

impl Tzif {
    /// Read a TZif file's bytes; `None` when they aren't one.
    pub fn parse(data: &[u8]) -> Option<Tzif> {
        let mut r = Bytes { data, i: 0 };
        let v1 = Header::read(&mut r)?;
        if v1.version == 0 {
            return Tzif::block(&mut r, &v1, 4);
        }
        // Version 2 on repeats the data with 64-bit times, then the rule.
        r.take(v1.size(4)?)?;
        let v2 = Header::read(&mut r)?;
        let mut tz = Tzif::block(&mut r, &v2, 8)?;
        if r.take(1).is_some_and(|nl| nl == b"\n") {
            let rest = &r.data[r.i..];
            let line = &rest[..rest.iter().position(|&b| b == b'\n').unwrap_or(rest.len())];
            tz.footer = std::str::from_utf8(line).ok().and_then(Rule::parse);
        }
        Some(tz)
    }

    /// One data block, its times `time_bytes` wide.
    fn block(r: &mut Bytes, h: &Header, time_bytes: usize) -> Option<Tzif> {
        let times = r.take(h.timecnt.checked_mul(time_bytes)?)?;
        let kinds = r.take(h.timecnt)?;
        let infos = r.take(h.typecnt.checked_mul(6)?)?;
        let chars = r.take(h.charcnt)?;
        let abbr_at = |at: usize| -> Option<String> {
            let tail = chars.get(at..)?;
            let end = tail.iter().position(|&b| b == 0).unwrap_or(tail.len());
            Some(String::from_utf8_lossy(&tail[..end]).into_owned())
        };
        let offsets = infos.chunks_exact(6).map(|i| Some(Offset { utoff: i64::from(i32::from_be_bytes([i[0], i[1], i[2], i[3]])), abbr: abbr_at(usize::from(i[5]))? })).collect::<Option<Vec<_>>>()?;
        if offsets.is_empty() {
            return None;
        }
        let changes = times
            .chunks_exact(time_bytes)
            .zip(kinds)
            .map(|(t, &k)| {
                let when = if time_bytes == 8 { i64::from_be_bytes(t.try_into().ok()?) } else { i64::from(i32::from_be_bytes(t.try_into().ok()?)) };
                (usize::from(k) < offsets.len()).then_some((when, usize::from(k)))
            })
            .collect::<Option<Vec<_>>>()?;
        // What follows (leap seconds, standard/wall and UT/local marks)
        // says nothing a clock face needs.
        r.take(h.leapcnt.checked_mul(time_bytes + 4)? + h.isstdcnt + h.isutcnt)?;
        Some(Tzif { changes, offsets, footer: None })
    }

    /// The clock at `t`, seconds since the epoch.
    pub fn at(&self, t: i64) -> Option<Offset> {
        let n = self.changes.partition_point(|&(when, _)| when <= t);
        if n == self.changes.len()
            && let Some(rule) = &self.footer
        {
            return Some(rule.at(t).clone());
        }
        // Before the first change, the first offset stands.
        let index = n.checked_sub(1).map_or(0, |last| self.changes[last].1);
        self.offsets.get(index).cloned()
    }
}

/// A TZif header's counts.
struct Header {
    /// 0 for version 1, else the version's digit (`b'2'` and on).
    version: u8,
    isutcnt: usize,
    isstdcnt: usize,
    leapcnt: usize,
    timecnt: usize,
    typecnt: usize,
    charcnt: usize,
}

impl Header {
    fn read(r: &mut Bytes) -> Option<Header> {
        let head = r.take(44)?;
        if &head[..4] != b"TZif" {
            return None;
        }
        let count = |i: usize| u32::from_be_bytes([head[20 + i * 4], head[21 + i * 4], head[22 + i * 4], head[23 + i * 4]]) as usize;
        Some(Header { version: head[4], isutcnt: count(0), isstdcnt: count(1), leapcnt: count(2), timecnt: count(3), typecnt: count(4), charcnt: count(5) })
    }

    /// How many bytes its data block takes, its times `time_bytes` wide.
    fn size(&self, time_bytes: usize) -> Option<usize> {
        let times = self.timecnt.checked_mul(time_bytes + 1)?;
        let leaps = self.leapcnt.checked_mul(time_bytes + 4)?;
        times.checked_add(self.typecnt.checked_mul(6)?)?.checked_add(self.charcnt)?.checked_add(leaps)?.checked_add(self.isstdcnt)?.checked_add(self.isutcnt)
    }
}

struct Bytes<'a> {
    data: &'a [u8],
    i: usize,
}

impl<'a> Bytes<'a> {
    /// The next `n` bytes, if there are that many.
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let out = self.data.get(self.i..self.i.checked_add(n)?)?;
        self.i += n;
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A version 2 file: an empty version 1 block, then `changes` (time,
    /// type), `types` (offset, abbreviation) and `footer`.
    fn file(changes: &[(i64, u8)], types: &[(i32, &str)], footer: &str) -> Vec<u8> {
        let mut chars = Vec::new();
        let mut infos = Vec::new();
        for (utoff, abbr) in types {
            infos.extend_from_slice(&utoff.to_be_bytes());
            infos.extend_from_slice(&[0, chars.len() as u8]);
            chars.extend_from_slice(abbr.as_bytes());
            chars.push(0);
        }
        let header = |timecnt: usize, typecnt: usize, charcnt: usize| {
            let mut h = b"TZif2".to_vec();
            h.extend_from_slice(&[0; 15]);
            for n in [0, 0, 0, timecnt, typecnt, charcnt] {
                h.extend_from_slice(&(n as u32).to_be_bytes());
            }
            h
        };
        let mut out = header(0, 0, 0);
        out.extend(header(changes.len(), types.len(), chars.len()));
        for (t, _) in changes {
            out.extend_from_slice(&t.to_be_bytes());
        }
        out.extend(changes.iter().map(|c| c.1));
        out.extend(infos);
        out.extend(chars);
        out.extend(format!("\n{footer}\n").bytes());
        out
    }

    #[test]
    fn changes_then_the_rule_tell_the_clock() {
        let tz = Tzif::parse(&file(&[(1000, 1), (2000, 2)], &[(-26632, "LMT"), (-25200, "MST"), (-21600, "MDT")], "MST7MDT,M3.2.0,M11.1.0")).unwrap();
        assert_eq!(tz.at(0).unwrap().abbr, "LMT", "before the first change, the first offset");
        assert_eq!(tz.at(1500).unwrap().abbr, "MST");
        assert_eq!(tz.at(1999).unwrap().abbr, "MST");
        // Past the last change the rule takes over: January is standard time.
        assert_eq!(tz.at(2000).unwrap().abbr, "MST");
        assert_eq!(tz.at(1_768_478_400).unwrap(), Offset { abbr: "MST".into(), utoff: -25200 });
        // And July is summer time, though no change in the file says so.
        assert_eq!(tz.at(1_783_166_400).unwrap().abbr, "MDT");
    }

    #[test]
    fn a_zone_with_no_changes_is_its_rule() {
        let tz = Tzif::parse(&file(&[], &[(0, "UTC")], "UTC0")).unwrap();
        assert_eq!(tz.at(1_783_166_400).unwrap(), Offset { abbr: "UTC".into(), utoff: 0 });
    }

    #[test]
    fn broken_files_are_refused_not_trusted() {
        let good = file(&[(1000, 1)], &[(0, "LMT"), (3600, "CET")], "CET-1");
        assert!(Tzif::parse(&good).is_some());
        // Cut short anywhere before the rule: in a header, the times, the
        // abbreviations.
        for cut in [0, 10, 44, 50, 95, good.len() - 12] {
            assert!(Tzif::parse(&good[..cut]).is_none(), "cut at {cut}");
        }
        // A change pointing at a type that isn't there.
        assert!(Tzif::parse(&file(&[(1000, 7)], &[(0, "LMT")], "UTC0")).is_none());
        assert!(Tzif::parse(b"not a zone file at all, not even close!!!!!!!!").is_none());
    }

    #[test]
    fn the_systems_own_denver_reads() {
        let Ok(data) = std::fs::read("/usr/share/zoneinfo/America/Denver") else { return };
        let tz = Tzif::parse(&data).expect("the tz database's Denver");
        // July 4 2026 and January 15 2026, at noon UTC.
        assert_eq!(tz.at(1_783_166_400).unwrap(), Offset { abbr: "MDT".into(), utoff: -21600 });
        assert_eq!(tz.at(1_768_478_400).unwrap(), Offset { abbr: "MST".into(), utoff: -25200 });
    }
}
