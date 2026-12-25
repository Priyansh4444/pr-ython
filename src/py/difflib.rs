//! `difflib.unified_diff`: `SequenceMatcher` with `CPython`'s matching rules (no junk function,
//! `autojunk` on), so hunks come out exactly as `CPython` finds them.

use super::builtins::{Kw, expect_int, take_kw};
use super::interp::{Interp, Iter, R, unsupported};
use super::shared::Text;
use super::value::Value;
use num_traits::AsPrimitive as _;
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tag {
    Equal,
    Replace,
    Delete,
    Insert,
}

type Opcode = (Tag, usize, usize, usize, usize);

/// Run lengths for `longest_match`, kept zeroed between rows by clearing only what was set.
struct Scratch {
    previous: Vec<usize>,
    current: Vec<usize>,
    /// Entries of `previous` to zero before it becomes the next row.
    stale: Vec<usize>,
    touched: Vec<usize>,
}

/// A pair of line sequences, each line replaced by an id shared by equal lines.
struct Matcher {
    a: Vec<usize>,
    b: Vec<usize>,
    /// Where each line of `b` occurs, without the popular lines `autojunk` drops.
    b2j: HashMap<usize, Vec<usize>>,
}

impl Matcher {
    fn new(a: Vec<usize>, b: Vec<usize>) -> Self {
        let mut b2j: HashMap<usize, Vec<usize>> = HashMap::new();
        for (j, line) in b.iter().enumerate() {
            b2j.entry(*line).or_default().push(j);
        }
        if b.len() >= 200 {
            let limit = (b.len() / 100).saturating_add(1);
            b2j.retain(|_, places| places.len() <= limit);
        }
        Self { a, b, b2j }
    }

    /// `find_longest_match`. `scratch` holds two zeroed arrays of `len(b) + 1` run lengths:
    /// `[j + 1]` is the length of the match ending at `b[j]` on the previous and current rows.
    fn longest_match(
        &self,
        scratch: &mut Scratch,
        alo: usize,
        ahi: usize,
        blo: usize,
        bhi: usize,
    ) -> (usize, usize, usize) {
        let (mut start_a, mut start_b, mut best) = (alo, blo, 0);
        for i in alo..ahi {
            if let Some(places) = self.a.get(i).and_then(|line| self.b2j.get(line)) {
                for &j in places {
                    if j < blo {
                        continue;
                    }
                    if j >= bhi {
                        break;
                    }
                    let k = scratch.previous.get(j).copied().unwrap_or(0).saturating_add(1);
                    if let Some(slot) = scratch.current.get_mut(add(j, 1)) {
                        *slot = k;
                        scratch.touched.push(add(j, 1));
                    }
                    if k > best {
                        (start_a, start_b, best) = (add(i, 1).saturating_sub(k), add(j, 1).saturating_sub(k), k);
                    }
                }
            }
            for &index in &scratch.stale {
                if let Some(slot) = scratch.previous.get_mut(index) {
                    *slot = 0;
                }
            }
            std::mem::swap(&mut scratch.previous, &mut scratch.current);
            std::mem::swap(&mut scratch.stale, &mut scratch.touched);
            scratch.touched.clear();
        }
        for &index in &scratch.stale {
            if let Some(slot) = scratch.previous.get_mut(index) {
                *slot = 0;
            }
        }
        scratch.stale.clear();
        // Popular lines are not junk: extend the match over equal neighbours.
        while start_a > alo
            && start_b > blo
            && self.a.get(start_a.saturating_sub(1)) == self.b.get(start_b.saturating_sub(1))
        {
            (start_a, start_b, best) = (start_a.saturating_sub(1), start_b.saturating_sub(1), add(best, 1));
        }
        while add(start_a, best) < ahi
            && add(start_b, best) < bhi
            && self.a.get(add(start_a, best)) == self.b.get(add(start_b, best))
        {
            best = add(best, 1);
        }
        (start_a, start_b, best)
    }

    fn matching_blocks(&self) -> Vec<(usize, usize, usize)> {
        let (la, lb) = (self.a.len(), self.b.len());
        let mut queue = vec![(0, la, 0, lb)];
        let mut scratch = Scratch {
            previous: vec![0; add(lb, 1)],
            current: vec![0; add(lb, 1)],
            stale: Vec::new(),
            touched: Vec::new(),
        };
        let mut blocks = Vec::new();
        while let Some((alo, ahi, blo, bhi)) = queue.pop() {
            let (i, j, k) = self.longest_match(&mut scratch, alo, ahi, blo, bhi);
            if k > 0 {
                blocks.push((i, j, k));
                if alo < i && blo < j {
                    queue.push((alo, i, blo, j));
                }
                if add(i, k) < ahi && add(j, k) < bhi {
                    queue.push((add(i, k), ahi, add(j, k), bhi));
                }
            }
        }
        blocks.sort_unstable();
        let mut merged = Vec::new();
        let (mut i1, mut j1, mut k1) = (0, 0, 0);
        for (i2, j2, k2) in blocks {
            if add(i1, k1) == i2 && add(j1, k1) == j2 {
                k1 = add(k1, k2);
            } else {
                if k1 > 0 {
                    merged.push((i1, j1, k1));
                }
                (i1, j1, k1) = (i2, j2, k2);
            }
        }
        if k1 > 0 {
            merged.push((i1, j1, k1));
        }
        merged.push((la, lb, 0));
        merged
    }

    fn opcodes(&self) -> Vec<Opcode> {
        let (mut i, mut j) = (0, 0);
        let mut codes = Vec::new();
        for (ai, bj, size) in self.matching_blocks() {
            let tag = match (i < ai, j < bj) {
                (true, true) => Some(Tag::Replace),
                (true, false) => Some(Tag::Delete),
                (false, true) => Some(Tag::Insert),
                (false, false) => None,
            };
            if let Some(tag) = tag {
                codes.push((tag, i, ai, j, bj));
            }
            (i, j) = (add(ai, size), add(bj, size));
            if size > 0 {
                codes.push((Tag::Equal, ai, i, bj, j));
            }
        }
        codes
    }

    /// `get_grouped_opcodes(n)`: changes with up to `n` lines of context, split where more
    /// than `2n` equal lines separate them.
    fn grouped(&self, n: usize) -> Vec<Vec<Opcode>> {
        let mut codes = self.opcodes();
        if codes.is_empty() {
            codes.push((Tag::Equal, 0, 1, 0, 1));
        }
        if let Some(first) = codes.first_mut()
            && first.0 == Tag::Equal
        {
            let (tag, i1, i2, j1, j2) = *first;
            *first = (tag, i1.max(i2.saturating_sub(n)), i2, j1.max(j2.saturating_sub(n)), j2);
        }
        if let Some(last) = codes.last_mut()
            && last.0 == Tag::Equal
        {
            let (tag, i1, i2, j1, j2) = *last;
            *last = (tag, i1, i2.min(add(i1, n)), j1, j2.min(add(j1, n)));
        }
        let mut groups = Vec::new();
        let mut group = Vec::new();
        for (tag, mut i1, i2, mut j1, j2) in codes {
            if tag == Tag::Equal && i2.saturating_sub(i1) > n.saturating_mul(2) {
                group.push((tag, i1, i2.min(add(i1, n)), j1, j2.min(add(j1, n))));
                groups.push(std::mem::take(&mut group));
                (i1, j1) = (i1.max(i2.saturating_sub(n)), j1.max(j2.saturating_sub(n)));
            }
            group.push((tag, i1, i2, j1, j2));
        }
        // A lone group of equal lines means the inputs are identical.
        if !matches!(group.as_slice(), [] | [(Tag::Equal, ..)]) {
            groups.push(group);
        }
        groups
    }
}

/// Positions never come near `usize::MAX`: they index the lines.
const fn add(a: usize, b: usize) -> usize {
    a.saturating_add(b)
}

fn unified_range(start: usize, stop: usize) -> String {
    match stop.saturating_sub(start) {
        1 => format!("{}", add(start, 1)),
        0 => format!("{start},0"),
        length => format!("{},{length}", add(start, 1)),
    }
}

fn text_arg(value: Option<Value>) -> R<Text> {
    match value {
        None => Ok("".into()),
        Some(Value::Str(text)) => Ok(text),
        Some(_) => unsupported("difflib argument that is not a str"),
    }
}

fn lines(interp: &mut Interp, value: &Value) -> R<Vec<Text>> {
    if let Value::Str(_) = value {
        return unsupported("difflib input that is a str");
    }
    interp
        .collect_values(value)?
        .into_iter()
        .map(|line| match line {
            Value::Str(text) => Ok(text),
            _ => unsupported("difflib lines that are not str"),
        })
        .collect()
}

/// `get_close_matches` among strings.
fn close_matches(interp: &mut Interp, args: &[Value], mut kw: Kw) -> R<Value> {
    let [Value::Str(word), candidates, rest @ ..] = args else { return unsupported("difflib.get_close_matches") };
    let mut rest = rest.iter().cloned();
    let limit = rest.next().or_else(|| take_kw(&mut kw, "n")).map_or(Ok(3), |n| expect_int(&n, "n"))?;
    let cutoff = match rest.next().or_else(|| take_kw(&mut kw, "cutoff")) {
        None => 0.6,
        Some(Value::Float(cutoff)) if (0.0..=1.0).contains(&cutoff) => cutoff,
        Some(_) => return unsupported("difflib.get_close_matches with this cutoff"),
    };
    let Some(limit) = usize::try_from(limit).ok().filter(|limit| *limit > 0 && rest.next().is_none() && kw.is_empty())
    else {
        return unsupported("difflib.get_close_matches with these arguments");
    };
    let candidates = interp.collect_values(candidates)?;
    let texts = candidates.iter().map(|value| if let Value::Str(text) = value { Some(text.as_ref()) } else { None });
    let texts: Option<Vec<&str>> = texts.collect();
    let Some(texts) = texts else { return unsupported("difflib.get_close_matches of other values") };
    Ok(Value::list(closest(word, &texts, limit, cutoff).into_iter().map(Value::str).collect()))
}

/// At most `limit` of the candidates that are like `word`, the most similar first.
pub fn closest<'a>(word: &str, candidates: &[&'a str], limit: usize, cutoff: f64) -> Vec<&'a str> {
    let letters = |text: &str| Vec::from_iter(text.chars().map(|letter| u32::from(letter).as_()));
    let mut found = Vec::new();
    for text in candidates {
        let matcher = Matcher::new(letters(text), letters(word));
        let length: f64 = add(matcher.a.len(), matcher.b.len()).as_();
        let same: f64 = matcher.matching_blocks().iter().map(|(_, _, size)| size).sum::<usize>().as_();
        let ratio = if length == 0.0 { 1.0 } else { 2.0 * same / length };
        if ratio >= cutoff {
            found.push((ratio, *text));
        }
    }
    found.sort_by(|(x, a), (y, b)| y.total_cmp(x).then_with(|| b.cmp(a)));
    found.into_iter().take(limit).map(|(_, text)| text).collect()
}

pub fn function(interp: &mut Interp, name: &str, args: Vec<Value>, mut kw: Kw) -> R<Value> {
    if name == "get_close_matches" {
        return close_matches(interp, &args, kw);
    }
    if name != "unified_diff" {
        return unsupported(format!("difflib.{name}"));
    }
    let mut args = args.into_iter();
    let mut next = |key: &str| args.next().or_else(|| take_kw(&mut kw, key));
    let (Some(a), Some(b)) = (next("a"), next("b")) else { return unsupported("unified_diff arguments") };
    let (fromfile, tofile) = (text_arg(next("fromfile"))?, text_arg(next("tofile"))?);
    let (fromdate, todate) = (text_arg(next("fromfiledate"))?, text_arg(next("tofiledate"))?);
    let n = next("n").map_or(Ok(3), |n| expect_int(&n, "n"))?;
    let lineterm = match next("lineterm") {
        None => "\n".into(),
        Some(Value::Str(text)) => text,
        Some(_) => return unsupported("unified_diff lineterm"),
    };
    if next("color").is_some_and(|color| color.truthy()) || args.next().is_some() || !kw.is_empty() {
        return unsupported("unified_diff arguments");
    }
    let n = usize::try_from(n).map_err(|_| super::interp::Ex::Unsupported("negative context".into()))?;
    let (a, b) = (lines(interp, &a)?, lines(interp, &b)?);
    let mut ids: HashMap<Text, usize> = HashMap::new();
    let mut id = |line: &Text| {
        let next = ids.len();
        *ids.entry(line.clone()).or_insert(next)
    };
    let a_ids = a.iter().map(&mut id).collect();
    let b_ids = b.iter().map(&mut id).collect();
    let mut out = Vec::new();
    for (index, group) in Matcher::new(a_ids, b_ids).grouped(n).iter().enumerate() {
        if index == 0 {
            let date = |d: &str| if d.is_empty() { String::new() } else { format!("\t{d}") };
            out.push(format!("--- {fromfile}{}{lineterm}", date(&fromdate)));
            out.push(format!("+++ {tofile}{}{lineterm}", date(&todate)));
        }
        let (Some(first), Some(last)) = (group.first(), group.last()) else { continue };
        out.push(format!("@@ -{} +{} @@{lineterm}", unified_range(first.1, last.2), unified_range(first.3, last.4)));
        for &(tag, i1, i2, j1, j2) in group {
            let old = a.get(i1..i2).unwrap_or_default();
            let new = b.get(j1..j2).unwrap_or_default();
            if tag == Tag::Equal {
                out.extend(old.iter().map(|line| format!(" {line}")));
                continue;
            }
            if matches!(tag, Tag::Replace | Tag::Delete) {
                out.extend(old.iter().map(|line| format!("-{line}")));
            }
            if matches!(tag, Tag::Replace | Tag::Insert) {
                out.extend(new.iter().map(|line| format!("+{line}")));
            }
        }
    }
    Ok(Interp::make_iter(Iter::Values(out.into_iter().map(Value::string).collect::<Vec<_>>().into_iter(), "generator")))
}
