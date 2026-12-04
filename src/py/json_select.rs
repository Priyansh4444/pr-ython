//! Validate JSON while collecting only requested spans, lengths, and reductions.

use super::value::Value;
use std::ops::Range;

const MAX_DEPTH: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step<'a> {
    Field(&'a str),
    Index(usize),
}

#[derive(Clone, Copy)]
pub enum Wanted<'a> {
    Value(&'a [Step<'a>]),
    Length(&'a [Step<'a>]),
    Reduce(&'a [Step<'a>], Option<&'a str>, Reduction),
}

impl<'a> Wanted<'a> {
    fn path(self) -> &'a [Step<'a>] {
        match self {
            Self::Value(path) | Self::Length(path) | Self::Reduce(path, _, _) => path,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Selected<'a> {
    Slice(&'a str),
    Length(usize),
    Integer(i64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reduction {
    Sum,
    Min,
    Max,
}

#[derive(Clone, Copy)]
enum Number {
    Integer(i64),
    Bool(bool),
}

struct ArrayReduction<'a> {
    request: usize,
    field: Option<&'a str>,
    kind: Reduction,
    accumulator: Option<i128>,
    row_value: Option<Number>,
}

impl ArrayReduction<'_> {
    fn push(&mut self, number: Number) -> Option<()> {
        let number = match number {
            Number::Integer(value) => i128::from(value),
            Number::Bool(value) if self.kind == Reduction::Sum => i128::from(value),
            Number::Bool(_) => return None,
        };
        self.accumulator = Some(match (self.kind, self.accumulator) {
            (_, None) => number,
            (Reduction::Sum, Some(current)) => current.checked_add(number)?,
            (Reduction::Min, Some(current)) => current.min(number),
            (Reduction::Max, Some(current)) => current.max(number),
        });
        Some(())
    }

    fn result(&self) -> Option<i64> {
        match (self.kind, self.accumulator) {
            (Reduction::Sum, None) => Some(0),
            (_, value) => value?.try_into().ok(),
        }
    }
}

pub fn select<'s>(source: &'s str, requests: &[Wanted<'_>]) -> Option<Vec<Selected<'s>>> {
    let active = match requests.len() {
        0 | 65.. => return None,
        64 => u64::MAX,
        count => (1u64 << count) - 1,
    };
    let mut found = vec![None; requests.len()];
    let mut cursor = Cursor {
        source,
        bytes: source.as_bytes(),
        pos: 0,
    };
    cursor.ws();
    cursor.visit(0, active, requests, &mut found)?;
    cursor.ws();
    if cursor.pos != source.len() {
        return None;
    }
    found.into_iter().collect()
}

struct Cursor<'s> {
    source: &'s str,
    bytes: &'s [u8],
    pos: usize,
}

impl<'s> Cursor<'s> {
    fn visit(
        &mut self,
        depth: usize,
        active: u64,
        requests: &[Wanted<'_>],
        found: &mut [Option<Selected<'s>>],
    ) -> Option<()> {
        if active == 0 {
            return self.skip(depth);
        }
        if depth >= MAX_DEPTH {
            return None;
        }

        let start = self.pos;
        let mut descendants = 0;
        let mut lengths = 0;
        let mut values = 0;
        let mut reductions = 0;
        each(active, |index, mask| {
            if requests[index].path().len() > depth {
                descendants |= mask;
            } else if matches!(requests[index], Wanted::Length(_)) {
                lengths |= mask;
            } else if matches!(requests[index], Wanted::Reduce(..)) {
                reductions |= mask;
            } else {
                values |= mask;
            }
        });
        match self.peek()? {
            b'{' if descendants != 0 => {
                self.pos += 1;
                self.selected_object(depth + 1, descendants, requests, found)?;
            }
            b'[' if descendants | lengths | reductions != 0 => {
                self.pos += 1;
                let mut reducers = Vec::new();
                each(reductions, |request, _| {
                    let Wanted::Reduce(_, field, kind) = requests[request] else {
                        unreachable!("reduction mask contains only reduction requests");
                    };
                    reducers.push(ArrayReduction {
                        request,
                        field,
                        kind,
                        accumulator: None,
                        row_value: None,
                    });
                });
                let count =
                    self.selected_array(depth + 1, descendants, requests, found, &mut reducers)?;
                each(lengths, |index, _| {
                    found[index] = Some(Selected::Length(count))
                });
                for reducer in reducers {
                    found[reducer.request] = Some(Selected::Integer(reducer.result()?));
                }
            }
            _ => self.skip(depth)?,
        }
        let raw = &self.source[start..self.pos];
        each(values, |index, _| found[index] = Some(Selected::Slice(raw)));
        Some(())
    }

    fn selected_object(
        &mut self,
        depth: usize,
        descendants: u64,
        requests: &[Wanted<'_>],
        found: &mut [Option<Selected<'s>>],
    ) -> Option<()> {
        self.ws();
        if self.take(b'}') {
            return Some(());
        }
        loop {
            let start = self.pos;
            let (span, escaped) = self.string()?;
            let mut children = 0;
            if escaped {
                // Reuse the runtime's full string decoder only for keys that need it.
                let Value::Str(key) = super::json::loads_str(&self.source[start..self.pos]).ok()?
                else {
                    return None;
                };
                each(descendants, |index, mask| {
                    if requests[index].path()[depth - 1] == Step::Field(&key) {
                        children |= mask;
                    }
                });
            } else {
                let key = &self.source[span];
                each(descendants, |index, mask| {
                    if requests[index].path()[depth - 1] == Step::Field(key) {
                        children |= mask;
                    }
                });
            }
            // A later duplicate key replaces the entire prior value, including
            // selected descendants that may be missing in the replacement.
            each(children, |index, _| found[index] = None);
            self.ws();
            if !self.take(b':') {
                return None;
            }
            self.ws();
            self.visit(depth, children, requests, found)?;
            if !self.more(b'}')? {
                return Some(());
            }
        }
    }

    fn reduce_item(&mut self, depth: usize, reducers: &mut [ArrayReduction<'_>]) -> Option<()> {
        if reducers[0].field.is_none() {
            let number = self.scan_number(depth)??;
            for reducer in reducers {
                if reducer.field.is_some() {
                    return None;
                }
                reducer.push(number)?;
            }
            return Some(());
        }
        if depth >= MAX_DEPTH || !self.take(b'{') {
            return None;
        }
        for reducer in &mut *reducers {
            reducer.row_value = None;
        }
        self.ws();
        if self.take(b'}') {
            return None;
        }
        loop {
            let start = self.pos;
            let (span, escaped) = self.string()?;
            let decoded;
            let key = if escaped {
                let Value::Str(key) = super::json::loads_str(&self.source[start..self.pos]).ok()?
                else {
                    return None;
                };
                decoded = key;
                &decoded
            } else {
                &self.source[span]
            };
            self.ws();
            if !self.take(b':') {
                return None;
            }
            self.ws();
            let mut matched = 0;
            for (index, reducer) in reducers.iter().enumerate() {
                if reducer.field == Some(key) {
                    matched |= 1u64 << index;
                }
            }
            if matched == 0 {
                self.skip(depth + 1)?;
            } else {
                let value = self.scan_number(depth + 1)?;
                // Assign even when a value has the wrong type. A later duplicate
                // can replace it, and an invalid last value must replace a valid one.
                each(matched, |index, _| reducers[index].row_value = value);
            }
            if !self.more(b'}')? {
                break;
            }
        }
        for reducer in reducers {
            reducer.push(reducer.row_value?)?;
        }
        Some(())
    }

    /// Consume and validate every value. Return a number only for supported types.
    fn scan_number(&mut self, depth: usize) -> Option<Option<Number>> {
        if depth >= MAX_DEPTH {
            return None;
        }
        if let Some(value) = self.short_integer() {
            return Some(Some(Number::Integer(value)));
        }
        let start = self.pos;
        self.skip(depth)?;
        Some(match &self.bytes[start..self.pos] {
            b"true" => Some(Number::Bool(true)),
            b"false" => Some(Number::Bool(false)),
            [b'-' | b'0'..=b'9', ..] => self.source[start..self.pos]
                .parse::<i64>()
                .ok()
                .map(Number::Integer),
            _ => None,
        })
    }

    // Parse common small integers in one pass. Longer tokens and other JSON
    // values use the same validating scanner as unselected values.
    fn short_integer(&mut self) -> Option<i64> {
        let negative = self.peek()? == b'-';
        let start = self.pos + usize::from(negative);
        let first = *self.bytes.get(start)?;
        if !first.is_ascii_digit() {
            return None;
        }
        let mut value = i64::from(first - b'0');
        let mut end = start + 1;
        if first != b'0' {
            while let Some(&byte @ b'0'..=b'9') = self.bytes.get(end) {
                if end - start == 18 {
                    return None;
                }
                value = 10 * value + i64::from(byte - b'0');
                end += 1;
            }
        }
        if matches!(self.bytes.get(end), Some(b'.' | b'e' | b'E')) {
            return None;
        }
        self.pos = end;
        Some(if negative { -value } else { value })
    }

    fn selected_array(
        &mut self,
        depth: usize,
        mut descendants: u64,
        requests: &[Wanted<'_>],
        found: &mut [Option<Selected<'s>>],
        reducers: &mut [ArrayReduction<'_>],
    ) -> Option<usize> {
        self.ws();
        if self.take(b']') {
            return Some(0);
        }
        let mut count = 0;
        loop {
            let mut children = 0;
            each(descendants, |index, mask| {
                if requests[index].path()[depth - 1] == Step::Index(count) {
                    children |= mask;
                }
            });
            descendants &= !children;
            if reducers.is_empty() {
                self.visit(depth, children, requests, found)?;
            } else if children == 0 {
                self.reduce_item(depth, reducers)?;
            } else {
                // Only requested array indexes take this path. Revisit those
                // items to get their child selections without buffering every row.
                let start = self.pos;
                self.reduce_item(depth, reducers)?;
                self.pos = start;
                self.visit(depth, children, requests, found)?;
            }
            count += 1;
            if !self.more(b']')? {
                return Some(count);
            }
        }
    }

    /// Fully validate an unobserved value without constructing Python objects.
    fn skip(&mut self, depth: usize) -> Option<()> {
        if depth >= MAX_DEPTH {
            return None;
        }
        match self.peek()? {
            b'{' => {
                self.pos += 1;
                self.ws();
                if !self.take(b'}') {
                    loop {
                        self.string()?;
                        self.ws();
                        if !self.take(b':') {
                            return None;
                        }
                        self.ws();
                        self.skip(depth + 1)?;
                        if !self.more(b'}')? {
                            break;
                        }
                    }
                }
            }
            b'[' => {
                self.pos += 1;
                self.ws();
                if !self.take(b']') {
                    loop {
                        self.skip(depth + 1)?;
                        if !self.more(b']')? {
                            break;
                        }
                    }
                }
            }
            b'"' => {
                self.string()?;
            }
            b't' => self.token(b"true")?,
            b'f' => self.token(b"false")?,
            b'n' => self.token(b"null")?,
            b'N' => self.token(b"NaN")?,
            b'I' => self.token(b"Infinity")?,
            b'-' if self.bytes.get(self.pos + 1) == Some(&b'I') => self.token(b"-Infinity")?,
            b'-' | b'0'..=b'9' => self.number()?,
            _ => return None,
        }
        Some(())
    }

    /// Return the content span and whether any escapes need decoding.
    fn string(&mut self) -> Option<(Range<usize>, bool)> {
        if !self.take(b'"') {
            return None;
        }
        let start = self.pos;
        let mut escaped = false;
        let mut i = start;
        loop {
            match *self.bytes.get(i)? {
                b'"' => {
                    self.pos = i + 1;
                    return Some((start..i, escaped));
                }
                b'\\' => {
                    escaped = true;
                    i += 1;
                    match *self.bytes.get(i)? {
                        b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => {}
                        b'u' => {
                            for _ in 0..4 {
                                i += 1;
                                if !self.bytes.get(i)?.is_ascii_hexdigit() {
                                    return None;
                                }
                            }
                        }
                        _ => return None,
                    }
                }
                0..=31 => return None,
                _ => {}
            }
            i += 1;
        }
    }

    fn number(&mut self) -> Option<()> {
        self.take(b'-');
        let integer = self.pos;
        if !self.take(b'0') {
            self.digits()?;
        }
        // Avoid skipping huge integer conversions that CPython may reject.
        if self.pos - integer > 128 {
            return None;
        }
        if self.take(b'.') {
            self.digits()?;
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            self.digits()?;
        }
        Some(())
    }

    fn digits(&mut self) -> Option<()> {
        let start = self.pos;
        while self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
            self.pos += 1;
        }
        (self.pos != start).then_some(())
    }

    fn token(&mut self, word: &[u8]) -> Option<()> {
        if !self.bytes[self.pos..].starts_with(word) {
            return None;
        }
        self.pos += word.len();
        Some(())
    }

    fn more(&mut self, closing: u8) -> Option<bool> {
        self.ws();
        if self.take(closing) {
            Some(false)
        } else if self.take(b',') {
            self.ws();
            Some(true)
        } else {
            None
        }
    }

    fn ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn take(&mut self, byte: u8) -> bool {
        if self.peek() == Some(byte) {
            self.pos += 1;
            true
        } else {
            false
        }
    }
}

fn each(mut mask: u64, mut apply: impl FnMut(usize, u64)) {
    while mask != 0 {
        let index = mask.trailing_zeros();
        let bit = 1 << index;
        apply(index as usize, bit);
        mask &= mask - 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "timing harness; provide PR_YTHON_JSON_FIXTURE"]
    fn measure_projection_scan() {
        use std::hint::black_box;
        use std::time::Instant;

        let file = std::env::var_os("PR_YTHON_JSON_FIXTURE").unwrap();
        let source = std::fs::read_to_string(file).unwrap();
        let requests = [
            Wanted::Length(&[Step::Field("rows")]),
            Wanted::Value(&[Step::Field("rows"), Step::Index(0)]),
        ];
        let mut times = Vec::new();
        for iteration in 0..35 {
            let start = Instant::now();
            assert!(black_box(select(black_box(&source), &requests)).is_some());
            if iteration >= 5 {
                times.push(start.elapsed().as_nanos());
            }
        }
        times.sort_unstable();
        let median = times[times.len() / 2] as f64;
        println!(
            "{:.3} ms, {:.0} ps/input byte, {} input bytes",
            median / 1e6,
            median * 1000.0 / source.len() as f64,
            source.len()
        );
    }

    #[test]
    fn selects_array_length_nested_values_and_exact_spans() {
        let source = r#"{"rows":[{"id": 7},{"id":5}],"meta":{"n":"café 🚀"}}"#;
        assert_eq!(
            select(
                source,
                &[
                    Wanted::Length(&[Step::Field("rows")]),
                    Wanted::Value(&[Step::Field("rows"), Step::Index(0)]),
                    Wanted::Value(&[Step::Field("rows"), Step::Index(1), Step::Field("id")]),
                    Wanted::Value(&[Step::Field("meta"), Step::Field("n")]),
                ],
            ),
            Some(vec![
                Selected::Length(2),
                Selected::Slice(r#"{"id": 7}"#),
                Selected::Slice("5"),
                Selected::Slice(r#""café 🚀""#),
            ]),
        );
    }

    #[test]
    fn duplicate_keys_replace_descendants_and_match_decoded_keys() {
        let request = [Wanted::Value(&[Step::Field("a"), Step::Index(0)])];
        let overwritten = r#"{"a":[0],"\u0061":[2]}"#;
        assert_eq!(
            select(overwritten, &request),
            Some(vec![Selected::Slice("2")])
        );
        assert_eq!(select(r#"{"a":[0],"\u0061":[]}"#, &request), None);
    }

    #[test]
    fn validates_skipped_values_and_trailing_bytes() {
        let request = [Wanted::Value(&[Step::Field("keep")])];
        for malformed in [
            r#"{"keep":1,"skip":[1,]}"#,
            r#"{"keep":1,"skip":["\h"]}"#,
            r#"{"keep":1,"skip":["\uA0µ0"]}"#,
            r#"{"keep":1,"skip":{"bad": -02}}"#,
            r#"{"keep":1,"skip":{"bad": 2.e-4}}"#,
            "{\"keep\":1,\"skip\":\"bad\nnewline\"}",
            r#"{"keep":1,"skip":1}null"#,
            r#"{"keep":1,"skip":{"bad": 0e}}"#,
        ] {
            assert_eq!(select(malformed, &request), None, "{malformed}");
        }
        assert_eq!(
            select(
                r#"{"keep":1,"skip":[-0.3E+2,"\ud83d\ude80","α",NaN,-Infinity]}"#,
                &request
            ),
            Some(vec![Selected::Slice("1")])
        );
    }
}
