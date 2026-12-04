//! Feature dates, as OpenHistoricalMap tags them, and a date range to filter
//! features by.
//!
//! OHM uses four tags: `start_date` and `end_date` hold ISO 8601 dates
//! (`1850`, `1850-03`, `1850-03-12`, `-0500` for 501 BCE), and
//! `start_date:edtf` and `end_date:edtf` hold Extended Date/Time Format
//! values, which add uncertainty (`1850?`, `~1850`), unspecified digits
//! (`18XX`, `1850-XX`), seasons (`1850-21`), intervals (`1850/1860`,
//! `../1850`), sets (`[1850,1852..1855]`) and long years (`Y-170000`).
//! A few common OSM forms (`1850s`, `C19`, `before 1850`, `after 1850`) are
//! read too.
//!
//! Every value is read as the span of days it could denote: its earliest and
//! latest possible day, either of which may be open. Precision is never
//! narrowed: `1850` is all of 1850, `1850?` the same. A feature's life runs
//! from the earliest its start could be to the latest its end could be, so a
//! date filter only hides features that certainly did not exist during it.

use crate::civil_date::days_from_civil;
use crate::tags::Tags;

/// Days since 1970-01-01 (proleptic Gregorian, astronomical years: year 0 is
/// 1 BCE).
pub type Day = i64;

/// Years beyond this (either way) are clamped, so day arithmetic never
/// overflows on values like `Y9E99`.
const MAX_YEAR: i64 = 100_000_000_000;

/// The days a date value could denote. `None` is open (unknown or unbounded)
/// on that side.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bounds {
    pub earliest: Option<Day>,
    pub latest: Option<Day>,
}

/// Read a date value (ISO 8601, EDTF, or one of the OSM forms above).
/// `None` when it is not a date this understands.
pub fn parse(s: &str) -> Option<Bounds> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    if let Some(inner) = s
        .strip_prefix('[')
        .and_then(|r| r.strip_suffix(']'))
        .or_else(|| s.strip_prefix('{').and_then(|r| r.strip_suffix('}')))
    {
        return parse_set(inner);
    }
    if let Some((a, b)) = s.split_once('/') {
        let earliest = match endpoint(a)? {
            Some(b) => b.earliest,
            None => None,
        };
        let latest = match endpoint(b)? {
            Some(b) => b.latest,
            None => None,
        };
        return Some(Bounds { earliest, latest });
    }
    parse_single(s)
}

/// The first day a date value may mean, as `(year, month, day)`: what a
/// calendar picker opens at for `1850~` or `1850-06`. `None` when the value
/// is not a date or has no earliest day (`../1850`).
pub fn earliest_civil_date(s: &str) -> Option<(i64, u32, u32)> {
    let (y, m, d) = crate::civil_date::civil_from_days(parse(s)?.earliest?);
    Some((y, u32::try_from(m).ok()?, u32::try_from(d).ok()?))
}

/// One end of an interval: empty (unknown) or `..` (open) is `Some(None)`.
fn endpoint(s: &str) -> Option<Option<Bounds>> {
    let s = s.trim();
    if s.is_empty() || s == ".." {
        Some(None)
    } else {
        parse_single(s).map(Some)
    }
}

/// `[a, b, c..d]` or `{...}` without the brackets: from the earliest item's
/// start to the latest item's end.
fn parse_set(inner: &str) -> Option<Bounds> {
    let mut out: Option<Bounds> = None;
    for item in inner.split(',') {
        let item = item.trim();
        if item.is_empty() {
            continue;
        }
        let b = match item.split_once("..") {
            Some((a, b)) => {
                let a = a.trim();
                let b = b.trim();
                Bounds {
                    earliest: if a.is_empty() {
                        None
                    } else {
                        parse_single(a)?.earliest
                    },
                    latest: if b.is_empty() {
                        None
                    } else {
                        parse_single(b)?.latest
                    },
                }
            }
            None => parse_single(item)?,
        };
        out = Some(match out {
            None => b,
            Some(o) => Bounds {
                earliest: o.earliest.zip(b.earliest).map(|(x, y)| x.min(y)),
                latest: o.latest.zip(b.latest).map(|(x, y)| x.max(y)),
            },
        });
    }
    out
}

/// One date: no interval or set.
fn parse_single(s: &str) -> Option<Bounds> {
    let s = s.trim();
    let lower = s.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("before ") {
        let b = parse_single(rest)?;
        return Some(Bounds {
            earliest: None,
            latest: b.earliest.map(|d| d - 1),
        });
    }
    if let Some(rest) = lower.strip_prefix("after ") {
        let b = parse_single(rest)?;
        return Some(Bounds {
            earliest: b.latest.map(|d| d + 1),
            latest: None,
        });
    }
    for word in ["early ", "mid ", "late "] {
        if let Some(rest) = lower.strip_prefix(word) {
            return parse_single(rest);
        }
    }
    // Uncertainty and approximation keep the whole span: drop the marks.
    let s: String = s
        .chars()
        .filter(|c| !matches!(c, '?' | '~' | '%'))
        .collect();
    let s = s.trim();
    if let Some(b) = century(s) {
        return Some(b);
    }
    if let Some(b) = decade_or_century(s) {
        return Some(b);
    }
    if let Some(rest) = s.strip_prefix(['Y', 'y']) {
        let year = long_year(rest)?;
        return Some(year_span(year, year));
    }
    calendar_date(s)
}

/// `C19`: the 19th century, 1801–1900.
fn century(s: &str) -> Option<Bounds> {
    let digits = s.strip_prefix(['C', 'c'])?;
    if digits.is_empty() || digits.len() > 2 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let c: i64 = digits.parse().ok()?;
    (c > 0).then(|| year_span((c - 1) * 100 + 1, c * 100))
}

/// `1850s`: the decade 1850–1859; `1800s`: 1800–1899 (the form is used for
/// both the decade and the century, so take the wider).
fn decade_or_century(s: &str) -> Option<Bounds> {
    let digits = s.strip_suffix('s')?;
    if digits.len() < 3 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let y: i64 = digits.parse().ok()?;
    if y % 100 == 0 {
        Some(year_span(y, y + 99))
    } else if y % 10 == 0 {
        Some(year_span(y, y + 9))
    } else {
        None
    }
}

/// The year of EDTF's `Y` form, after the `Y`: `170000002`, `-170000002`,
/// `17E7`, with an optional significant-digits suffix (`S3`), ignored.
fn long_year(s: &str) -> Option<i64> {
    let s = match s.find(['S', 's']) {
        Some(i) => &s[..i],
        None => s,
    };
    let (neg, s) = match s.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, s),
    };
    let (mantissa, exp) = match s.split_once(['E', 'e']) {
        Some((m, e)) => (m, e.parse::<u32>().ok()?),
        None => (s, 0),
    };
    if mantissa.is_empty() || !mantissa.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let m: i64 = mantissa.parse().unwrap_or(MAX_YEAR).min(MAX_YEAR);
    let y = 10i64
        .checked_pow(exp)
        .and_then(|p| m.checked_mul(p))
        .unwrap_or(MAX_YEAR)
        .min(MAX_YEAR);
    Some(if neg { -y } else { y })
}

/// The whole of the years `from` to `to`.
fn year_span(from: i64, to: i64) -> Bounds {
    Bounds {
        earliest: Some(days_from_civil(from, 1, 1)),
        latest: Some(days_from_civil(to, 12, 31)),
    }
}

fn days_in_month(y: i64, m: i64) -> i64 {
    let next = if m == 12 {
        days_from_civil(y + 1, 1, 1)
    } else {
        days_from_civil(y, m + 1, 1)
    };
    next - days_from_civil(y, m, 1)
}

/// The lowest and highest number `digits` can be, `X` standing for any digit.
fn digit_span(digits: &str) -> Option<(i64, i64)> {
    if digits.is_empty()
        || !digits
            .bytes()
            .all(|b| b.is_ascii_digit() || b == b'X' || b == b'x')
    {
        return None;
    }
    let lo: String = digits
        .chars()
        .map(|c| if c.is_ascii_digit() { c } else { '0' })
        .collect();
    let hi: String = digits
        .chars()
        .map(|c| if c.is_ascii_digit() { c } else { '9' })
        .collect();
    Some((lo.parse().ok()?, hi.parse().ok()?))
}

/// An EDTF season (21–41) as (first month, last month, years the last month
/// is after the first).
fn season(code: i64) -> Option<(i64, i64, i64)> {
    Some(match code {
        // Spring, summer, autumn, winter, then the same for the northern
        // hemisphere.
        21 | 25 => (3, 5, 0),
        22 | 26 => (6, 8, 0),
        23 | 27 => (9, 11, 0),
        24 | 28 => (12, 2, 1),
        // Southern hemisphere.
        29 => (9, 11, 0),
        30 => (12, 2, 1),
        31 => (3, 5, 0),
        32 => (6, 8, 0),
        // Quarters, quadrimesters, semesters.
        33 => (1, 3, 0),
        34 => (4, 6, 0),
        35 => (7, 9, 0),
        36 => (10, 12, 0),
        37 => (1, 4, 0),
        38 => (5, 8, 0),
        39 => (9, 12, 0),
        40 => (1, 6, 0),
        41 => (7, 12, 0),
        _ => return None,
    })
}

/// `[-]YYYY[-MM[-DD]][THH:MM:SS...]`, digits possibly `X`, the month possibly
/// a season.
fn calendar_date(s: &str) -> Option<Bounds> {
    // A time of day does not change which day it is.
    let s = s.split(['T', 't']).next()?;
    // `1950S2`: significant digits; the year itself is what matters here.
    let s = match s.find(['S', 's']) {
        Some(i) if i > 0 => &s[..i],
        _ => s,
    };
    let (neg, s) = match s.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, s),
    };
    let mut parts = s.split('-');
    let year = parts.next()?;
    let month = parts.next();
    let day = parts.next();
    if parts.next().is_some() {
        return None;
    }
    if year.bytes().all(|b| b == b'X' || b == b'x') && !year.is_empty() {
        return Some(Bounds {
            earliest: None,
            latest: None,
        });
    }
    let (y_lo, y_hi) = digit_span(year)?;
    let (y_lo, y_hi) = if neg { (-y_hi, -y_lo) } else { (y_lo, y_hi) };
    let (y_lo, y_hi) = (
        y_lo.clamp(-MAX_YEAR, MAX_YEAR),
        y_hi.clamp(-MAX_YEAR, MAX_YEAR),
    );

    let Some(month) = month else {
        return Some(year_span(y_lo, y_hi));
    };
    if month.len() != 2 {
        return None;
    }
    if let Ok(code) = month.parse::<i64>() {
        if let Some((first, last, wrap)) = season(code) {
            if day.is_some() {
                return None;
            }
            let end_year = y_hi + wrap;
            return Some(Bounds {
                earliest: Some(days_from_civil(y_lo, first, 1)),
                latest: Some(days_from_civil(
                    end_year,
                    last,
                    days_in_month(end_year, last),
                )),
            });
        }
    }
    let (m_lo, m_hi) = digit_span(month)?;
    let (m_lo, m_hi) = (m_lo.max(1), m_hi.min(12));
    if m_lo > m_hi {
        return None;
    }

    let Some(day) = day else {
        return Some(Bounds {
            earliest: Some(days_from_civil(y_lo, m_lo, 1)),
            latest: Some(days_from_civil(y_hi, m_hi, days_in_month(y_hi, m_hi))),
        });
    };
    if day.len() != 2 {
        return None;
    }
    let (d_lo, d_hi) = digit_span(day)?;
    let d_lo = d_lo.max(1);
    let d_hi = d_hi.min(days_in_month(y_hi, m_hi));
    if d_lo > d_hi {
        return None;
    }
    Some(Bounds {
        earliest: Some(days_from_civil(
            y_lo,
            m_lo,
            d_lo.min(days_in_month(y_lo, m_lo)),
        )),
        latest: Some(days_from_civil(y_hi, m_hi, d_hi)),
    })
}

/// When a feature existed, from its date tags: from the earliest its start
/// could be to the latest its end could be, `None` on a side that is open or
/// unknown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lifespan {
    pub start: Option<Day>,
    pub end: Option<Day>,
}

/// The tags that date a feature.
pub const START_KEYS: [&str; 2] = ["start_date", "start_date:edtf"];
pub const END_KEYS: [&str; 2] = ["end_date", "end_date:edtf"];

/// A feature's lifespan, or `None` when it has none of the date tags (an
/// undated feature belongs to every date).
pub fn lifespan(tags: &Tags) -> Option<Lifespan> {
    let mut dated = false;
    let mut side = |keys: [&str; 2], pick: fn(&Bounds) -> Option<Day>, start: bool| {
        let mut out: Option<Option<Day>> = None;
        for key in keys {
            let Some(v) = tags.get(key) else { continue };
            dated = true;
            // An unreadable value leaves that side unknown.
            let d = parse(v).and_then(|b| pick(&b));
            out = Some(match (out, d) {
                (None, d) => d,
                (Some(Some(a)), Some(b)) => Some(if start { a.min(b) } else { a.max(b) }),
                _ => None,
            });
        }
        out.flatten()
    };
    let start = side(START_KEYS, |b| b.earliest, true);
    let end = side(END_KEYS, |b| b.latest, false);
    dated.then_some(Lifespan { start, end })
}

/// The dates the user wants to see features from: a feature is shown when it
/// may have existed at any time in the range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DateRange {
    /// The first day of the range; `None` for no lower limit.
    pub from: Option<Day>,
    /// The last day of the range; `None` for no upper limit.
    pub to: Option<Day>,
}

/// Which field of a date range did not read as a date.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RangeError {
    From,
    To,
    /// "From" is after "to".
    Reversed,
}

impl DateRange {
    /// The range from the start of `from` to the end of `to`, each a date
    /// value as [`parse`] reads it (`1850`, `1850-06`, `1850-06-01`...), or
    /// empty for no limit. `Ok(None)` when both are empty: no filter.
    pub fn parse(from: &str, to: &str) -> Result<Option<DateRange>, RangeError> {
        let from = from.trim();
        let to = to.trim();
        let lo = if from.is_empty() {
            None
        } else {
            Some(parse(from).ok_or(RangeError::From)?.earliest)
        };
        let hi = if to.is_empty() {
            None
        } else {
            Some(parse(to).ok_or(RangeError::To)?.latest)
        };
        let range = DateRange {
            from: lo.flatten(),
            to: hi.flatten(),
        };
        if let (Some(a), Some(b)) = (range.from, range.to) {
            if a > b {
                return Err(RangeError::Reversed);
            }
        }
        Ok((lo.is_some() || hi.is_some()).then_some(range))
    }

    /// Whether a feature tagged `tags` may have existed during the range. An
    /// undated feature always may.
    pub fn admits(&self, tags: &Tags) -> bool {
        lifespan(tags).is_none_or(|l| self.overlaps(l))
    }

    /// Whether `life` and the range may share a day.
    pub fn overlaps(&self, life: Lifespan) -> bool {
        let started = match (life.start, self.to) {
            (Some(s), Some(t)) => s <= t,
            _ => true,
        };
        let not_ended = match (life.end, self.from) {
            (Some(e), Some(f)) => e >= f,
            _ => true,
        };
        started && not_ended
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i64, m: i64, day: i64) -> Option<Day> {
        Some(days_from_civil(y, m, day))
    }

    fn b(s: &str) -> (Option<Day>, Option<Day>) {
        let b = parse(s).unwrap_or_else(|| panic!("{s} should parse"));
        (b.earliest, b.latest)
    }

    fn tags(pairs: &[(&str, &str)]) -> Tags {
        let mut t = Tags::new();
        for (k, v) in pairs {
            t.insert(k.to_string(), v.to_string());
        }
        t
    }

    #[test]
    fn iso_dates_span_their_precision() {
        assert_eq!(b("1850"), (d(1850, 1, 1), d(1850, 12, 31)));
        assert_eq!(b("1850-02"), (d(1850, 2, 1), d(1850, 2, 28)));
        assert_eq!(b("1852-02"), (d(1852, 2, 1), d(1852, 2, 29)));
        assert_eq!(b("1850-03-12"), (d(1850, 3, 12), d(1850, 3, 12)));
        assert_eq!(
            b(" 1850-03-12T10:00:00Z "),
            (d(1850, 3, 12), d(1850, 3, 12))
        );
    }

    #[test]
    fn negative_years_are_astronomical() {
        // -0500 is 501 BCE.
        assert_eq!(b("-0500"), (d(-500, 1, 1), d(-500, 12, 31)));
        assert_eq!(b("0000"), (d(0, 1, 1), d(0, 12, 31)));
    }

    #[test]
    fn uncertainty_keeps_the_span() {
        assert_eq!(b("1850?"), b("1850"));
        assert_eq!(b("~1850"), b("1850"));
        assert_eq!(b("1850-06%"), b("1850-06"));
        assert_eq!(b("2004-?06-~11"), b("2004-06-11"));
    }

    #[test]
    fn unspecified_digits_widen() {
        assert_eq!(b("18XX"), (d(1800, 1, 1), d(1899, 12, 31)));
        assert_eq!(b("1850-XX"), (d(1850, 1, 1), d(1850, 12, 31)));
        assert_eq!(b("1850-1X"), (d(1850, 10, 1), d(1850, 12, 31)));
        assert_eq!(b("1850-02-XX"), (d(1850, 2, 1), d(1850, 2, 28)));
        assert_eq!(b("-05XX"), (d(-599, 1, 1), d(-500, 12, 31)));
        assert_eq!(b("XXXX"), (None, None));
    }

    #[test]
    fn seasons_cover_their_months() {
        assert_eq!(b("1850-21"), (d(1850, 3, 1), d(1850, 5, 31)));
        assert_eq!(b("1850-24"), (d(1850, 12, 1), d(1851, 2, 28)));
        assert_eq!(b("1850-33"), (d(1850, 1, 1), d(1850, 3, 31)));
        assert_eq!(b("1850-41"), (d(1850, 7, 1), d(1850, 12, 31)));
    }

    #[test]
    fn intervals_run_from_first_start_to_second_end() {
        assert_eq!(b("1850/1860"), (d(1850, 1, 1), d(1860, 12, 31)));
        assert_eq!(b("../1860"), (None, d(1860, 12, 31)));
        assert_eq!(b("1850/.."), (d(1850, 1, 1), None));
        assert_eq!(b("/1860-05"), (None, d(1860, 5, 31)));
        assert_eq!(b("1850~/1860?"), (d(1850, 1, 1), d(1860, 12, 31)));
    }

    #[test]
    fn sets_span_their_members() {
        assert_eq!(
            b("[1667,1668,1670..1672]"),
            (d(1667, 1, 1), d(1672, 12, 31))
        );
        assert_eq!(b("[..1760-12-03]"), (None, d(1760, 12, 3)));
        assert_eq!(b("{1960, 1961-12}"), (d(1960, 1, 1), d(1961, 12, 31)));
        assert_eq!(b("[1760-01, 1760-02, 1760-12..]"), (d(1760, 1, 1), None));
    }

    #[test]
    fn long_years() {
        assert_eq!(b("Y170000002").0, d(170_000_002, 1, 1));
        assert_eq!(b("Y-170000002").0, d(-170_000_002, 1, 1));
        assert_eq!(b("Y-17E7").0, d(-170_000_000, 1, 1));
        assert_eq!(b("Y17E7S3").0, d(170_000_000, 1, 1));
        assert!(parse("Y9E99").is_some());
        assert_eq!(b("1950S2"), b("1950"));
    }

    #[test]
    fn osm_forms() {
        assert_eq!(b("1850s"), (d(1850, 1, 1), d(1859, 12, 31)));
        assert_eq!(b("1800s"), (d(1800, 1, 1), d(1899, 12, 31)));
        assert_eq!(b("C19"), (d(1801, 1, 1), d(1900, 12, 31)));
        assert_eq!(b("before 1850"), (None, d(1849, 12, 31)));
        assert_eq!(b("after 1850"), (d(1851, 1, 1), None));
        assert_eq!(b("late 1850s"), b("1850s"));
    }

    #[test]
    fn earliest_civil_date_is_the_first_day_meant() {
        assert_eq!(earliest_civil_date("1850~"), Some((1850, 1, 1)));
        assert_eq!(earliest_civil_date("1850-06"), Some((1850, 6, 1)));
        assert_eq!(earliest_civil_date("1850-06-12"), Some((1850, 6, 12)));
        assert_eq!(earliest_civil_date("1850-24/1851"), Some((1850, 12, 1)));
        assert_eq!(earliest_civil_date("../1850"), None);
        assert_eq!(earliest_civil_date("soon"), None);
    }

    #[test]
    fn junk_is_not_a_date() {
        for s in [
            "",
            "yes",
            "1850-13",
            "1850-00",
            "1850-02-30",
            "1850-02-01-1",
            "18.5",
            "1850-1",
            "[]",
        ] {
            assert!(parse(s).is_none(), "{s:?} should not parse");
        }
    }

    #[test]
    fn lifespan_takes_the_widest_of_both_tags() {
        let t = tags(&[
            ("start_date", "1850"),
            ("start_date:edtf", "1848~/1850"),
            ("end_date", "1900-06"),
            ("end_date:edtf", "1900-06/1901"),
        ]);
        assert_eq!(
            lifespan(&t),
            Some(Lifespan {
                start: d(1848, 1, 1),
                end: d(1901, 12, 31)
            })
        );
        assert_eq!(lifespan(&tags(&[("name", "x")])), None);
        // Unreadable start: open.
        assert_eq!(
            lifespan(&tags(&[("start_date", "long ago"), ("end_date", "1900")])),
            Some(Lifespan {
                start: None,
                end: d(1900, 12, 31)
            })
        );
    }

    #[test]
    fn range_admits_features_that_may_have_existed_in_it() {
        let r = DateRange::parse("1880", "1890").unwrap().unwrap();
        let admits = |pairs: &[(&str, &str)]| r.admits(&tags(pairs));
        assert!(admits(&[("highway", "raceway")]));
        assert!(admits(&[("start_date", "1870"), ("end_date", "1885")]));
        assert!(admits(&[("start_date", "1890-12-31")]));
        assert!(admits(&[("end_date", "1880")]));
        assert!(!admits(&[("start_date", "1891")]));
        assert!(!admits(&[("end_date", "1879-12")]));
        assert!(!admits(&[("start_date", "1700"), ("end_date", "1750")]));
        // Uncertain end could reach into the range.
        assert!(admits(&[
            ("end_date", "1879"),
            ("end_date:edtf", "1879/1881")
        ]));
    }

    #[test]
    fn range_fields_are_optional_and_checked() {
        assert_eq!(DateRange::parse(" ", ""), Ok(None));
        let open = DateRange::parse("1880", "").unwrap().unwrap();
        assert_eq!(open.to, None);
        assert!(!open.admits(&tags(&[("end_date", "1700")])));
        assert!(open.admits(&tags(&[("start_date", "2020")])));
        assert_eq!(DateRange::parse("nope", "1890"), Err(RangeError::From));
        assert_eq!(DateRange::parse("1890", "nope"), Err(RangeError::To));
        assert_eq!(DateRange::parse("1900", "1890"), Err(RangeError::Reversed));
        // Same year both ends: all of it.
        let y = DateRange::parse("1885", "1885").unwrap().unwrap();
        assert_eq!((y.from, y.to), (d(1885, 1, 1), d(1885, 12, 31)));
    }
}
