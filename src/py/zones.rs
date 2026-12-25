//! `zoneinfo`: the time zones of the system's database.

use super::datetime::days_from;
use super::interp::{R, unsupported};
use super::shared::Text;
use std::cell::RefCell;
use std::rc::Rc;

/// Where `CPython` looks, unless `PYTHONTZPATH` says otherwise.
const DIRECTORIES: [&str; 4] = ["/usr/share/zoneinfo", "/usr/lib/zoneinfo", "/usr/share/lib/zoneinfo", "/etc/zoneinfo"];
const DAY: i64 = 86_400;

/// The time that clocks show for a while.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    /// Seconds ahead of universal time.
    pub offset: i64,
    pub name: Text,
}

#[derive(Debug)]
pub struct Region {
    pub key: Text,
    /// When clocks change, in seconds since 1970 of universal time, and to what.
    changes: Vec<(i64, Shown)>,
    before: Shown,
    after: Rule,
}

/// What goes on after the last change.
#[derive(Debug)]
enum Rule {
    Always(Shown),
    /// Standard time and summer time, and when in a year each ends, in seconds of the time that ends.
    Yearly {
        standard: Shown,
        summer: Shown,
        start: Turn,
        end: Turn,
    },
}

/// A weekday of a month: the fifth is the last.
#[derive(Debug, Clone, Copy)]
struct Turn {
    month: i64,
    week: i64,
    weekday: i64,
    time: i64,
}

impl Turn {
    /// The seconds since 1970, as clocks then show them.
    fn in_year(self, year: i64) -> i64 {
        // Days since a Monday, the first of year 1.
        let first = days_from(year, self.month, 1);
        let next = if self.month == 12 {
            days_from(year.saturating_add(1), 1, 1)
        } else {
            days_from(year, self.month.saturating_add(1), 1)
        };
        let weekday = first.saturating_add(1).rem_euclid(7);
        let skipped = self.weekday.saturating_sub(weekday).rem_euclid(7);
        let mut day = first.saturating_add(skipped).saturating_add(self.week.saturating_sub(1).saturating_mul(7));
        if day >= next {
            day = day.saturating_sub(7);
        }
        day.saturating_sub(days_from(1970, 1, 1)).saturating_mul(DAY).saturating_add(self.time)
    }
}

thread_local! {
    static KNOWN: RefCell<Vec<Rc<Region>>> = const { RefCell::new(Vec::new()) };
}

/// `ZoneInfo(key)`.
pub fn load(key: &Text) -> R<Rc<Region>> {
    if let Some(region) = KNOWN.with_borrow(|known| known.iter().find(|region| region.key == *key).cloned()) {
        return Ok(region);
    }
    let plain = |part: &str| !part.is_empty() && !matches!(part, "." | "..");
    if !key.split('/').all(plain) || std::env::var_os("PYTHONTZPATH").is_some() {
        return unsupported("the key of a time zone");
    }
    let data = DIRECTORIES.iter().find_map(|directory| std::fs::read(format!("{directory}/{key}")).ok());
    let Some(data) = data else { return unsupported("a time zone that the system does not have") };
    let Some(region) = parse(key, &data) else { return unsupported("the file of a time zone") };
    let region = Rc::new(region);
    KNOWN.with_borrow_mut(|known| known.push(region.clone()));
    Ok(region)
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(count)?;
        self.0 = rest;
        Some(taken)
    }

    /// The six counts of a header.
    fn header(&mut self) -> Option<[usize; 6]> {
        let head = self.take(20)?;
        if !head.starts_with(b"TZif") || head.get(4).is_none_or(|version| *version < b'2') {
            return None;
        }
        let mut counts = [0; 6];
        for count in &mut counts {
            *count = usize::try_from(u32::from_be_bytes(self.take(4)?.try_into().ok()?)).ok()?;
        }
        Some(counts)
    }
}

fn parse(key: &Text, data: &[u8]) -> Option<Region> {
    let mut reader = Reader(data);
    // First the same with shorter numbers.
    let [is_ut, is_std, leaps, times, types, names] = reader.header()?;
    let old = [times.checked_mul(5)?, types.checked_mul(6)?, names, leaps.checked_mul(8)?, is_std, is_ut];
    reader.take(old.iter().sum())?;
    let [is_ut, is_std, leaps, times, types, names] = reader.header()?;
    let moments = reader.take(times.checked_mul(8)?)?;
    let kinds = reader.take(times)?;
    let types = reader.take(types.checked_mul(6)?)?;
    let names = reader.take(names)?;
    reader.take(leaps.checked_mul(12)?.checked_add(is_std)?.checked_add(is_ut)?)?;
    let footer = std::str::from_utf8(reader.0).ok()?.strip_prefix('\n')?.strip_suffix('\n')?;
    let shown = types.as_chunks::<6>().0.iter().map(|kind| {
        let [a, b, c, d, dst, name] = *kind;
        let name = names.get(usize::from(name)..)?.split(|byte| *byte == 0).next()?;
        let shown =
            Shown { offset: i32::from_be_bytes([a, b, c, d]).into(), name: std::str::from_utf8(name).ok()?.into() };
        Some((shown, dst != 0))
    });
    let shown: Vec<(Shown, bool)> = shown.collect::<Option<_>>()?;
    let changes = moments
        .as_chunks()
        .0
        .iter()
        .zip(kinds)
        .map(|(moment, kind)| Some((i64::from_be_bytes(*moment), shown.get(usize::from(*kind))?.0.clone())));
    let changes: Vec<(i64, Shown)> = changes.collect::<Option<_>>()?;
    let before = shown.iter().find(|(_, summer)| !summer).or_else(|| shown.first())?.0.clone();
    let after = if footer.is_empty() {
        Rule::Always(changes.last().map_or_else(|| before.clone(), |(_, shown)| shown.clone()))
    } else {
        rule(footer)?
    };
    Some(Region { key: key.clone(), changes, before, after })
}

/// Reads a rule like `PST8PDT,M3.2.0,M11.1.0`.
fn rule(text: &str) -> Option<Rule> {
    let (names, turns) = text.split_once(',').map_or((text, None), |(names, turns)| (names, Some(turns)));
    let (name, rest) = zone_name(names)?;
    let (offset, rest) = seconds(rest)?;
    let standard = Shown { offset: offset.checked_neg()?, name };
    let Some(turns) = turns else { return rest.is_empty().then_some(Rule::Always(standard)) };
    let (name, rest) = zone_name(rest)?;
    let offset = if rest.is_empty() {
        standard.offset.checked_add(3600)?
    } else {
        let (offset, rest) = seconds(rest)?;
        rest.is_empty().then_some(offset.checked_neg()?)?
    };
    let (start, end) = turns.split_once(',')?;
    Some(Rule::Yearly { standard, summer: Shown { offset, name }, start: turn(start)?, end: turn(end)? })
}

fn zone_name(text: &str) -> Option<(Text, &str)> {
    if let Some(text) = text.strip_prefix('<') {
        let (name, rest) = text.split_once('>')?;
        return Some((name.into(), rest));
    }
    let end = text.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(text.len());
    let (name, rest) = text.split_at_checked(end)?;
    (!name.is_empty()).then(|| (name.into(), rest))
}

/// Reads `[+-]hh[:mm[:ss]]`.
fn seconds(text: &str) -> Option<(i64, &str)> {
    let sign = if text.starts_with('-') { -1 } else { 1 };
    let text = text.strip_prefix(['+', '-']).unwrap_or(text);
    let end = text.find(|c: char| !c.is_ascii_digit() && c != ':').unwrap_or(text.len());
    let (time, rest) = text.split_at_checked(end)?;
    let mut total = 0_i64;
    let mut unit = 3600_i64;
    for part in time.split(':') {
        total = total.checked_add(part.parse::<i64>().ok()?.checked_mul(unit)?)?;
        unit = unit.checked_div(60)?;
    }
    Some((total.checked_mul(sign)?, rest))
}

fn turn(text: &str) -> Option<Turn> {
    let (day, time) = text.split_once('/').unwrap_or((text, "2"));
    let (time, rest) = seconds(time)?;
    let mut parts = day.strip_prefix('M')?.split('.').map(str::parse::<i64>);
    let (month, week, weekday) = (parts.next()?.ok()?, parts.next()?.ok()?, parts.next()?.ok()?);
    rest.is_empty().then_some(Turn { month, week, weekday, time })
}

impl Region {
    /// What clocks show at a local time in this year, in seconds since 1970. `fold` tells which one
    /// is meant when they show it twice.
    pub fn at_local(&self, local: i64, year: i64, fold: bool) -> &Shown {
        let mut previous = &self.before;
        let mut found = previous;
        for (at, next) in &self.changes {
            let (low, high) = (previous.offset.min(next.offset), previous.offset.max(next.offset));
            if local < at.saturating_add(if fold { low } else { high }) {
                return found;
            }
            found = next;
            previous = next;
        }
        let last = self.changes.last().map(|(at, _)| at.saturating_add(found.offset));
        let Rule::Yearly { standard, summer, start, end } = &self.after else {
            let Rule::Always(shown) = &self.after else { return found };
            return shown;
        };
        if last.is_some_and(|last| local <= last) {
            return found;
        }
        let (mut start, mut end) = (start.in_year(year), end.in_year(year));
        let ahead = summer.offset.saturating_sub(standard.offset);
        if fold == (ahead >= 0) {
            end = end.saturating_sub(ahead);
        } else {
            start = start.saturating_add(ahead);
        }
        if within(local, start, end) { summer } else { standard }
    }

    /// What clocks show at a universal time in this year, and whether they show that for the
    /// second time.
    pub fn at_universal(&self, at: i64, year: i64) -> (&Shown, bool) {
        let index = self.changes.partition_point(|(change, _)| *change <= at);
        let past_all = index == self.changes.len() && self.changes.last().is_none_or(|(change, _)| *change < at);
        if past_all && let Rule::Yearly { standard, summer, start, end } = &self.after {
            let start = start.in_year(year).saturating_sub(standard.offset);
            let end = end.in_year(year).saturating_sub(summer.offset);
            let ahead = summer.offset.saturating_sub(standard.offset);
            let (from, to) =
                if ahead > 0 { (end, end.saturating_add(ahead)) } else { (start, start.saturating_sub(ahead)) };
            return (if within(at, start, end) { summer } else { standard }, from <= at && at < to);
        }
        let Some((change, shown)) = index.checked_sub(1).and_then(|index| self.changes.get(index)) else {
            return (&self.before, false);
        };
        let previous =
            index.checked_sub(2).and_then(|index| self.changes.get(index)).map_or(&self.before, |(_, shown)| shown);
        let back = previous.offset.saturating_sub(shown.offset);
        (shown, back > at.saturating_sub(*change))
    }
}

/// Whether a time is in the part of the year between these, which may go over its end.
const fn within(at: i64, start: i64, end: i64) -> bool {
    if start < end { start <= at && at < end } else { !(end <= at && at < start) }
}
