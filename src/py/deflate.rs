//! Compression to the very bytes that zlib gives, which programs measure and compare.

const MIN_MATCH: usize = 3;
const MAX_MATCH: usize = 258;
const WINDOW: usize = 1 << 15;
/// The furthest that a match may start before its copy.
const MAX_DISTANCE: usize = WINDOW - MAX_MATCH - MIN_MATCH - 1;
/// A match of three bytes further back than this takes more room than they do.
const TOO_FAR: usize = 4096;
/// Symbols in a block.
const BLOCK: usize = (1 << 14) - 1;
const MAX_STORED: usize = 0xffff;

const LITERALS: usize = 256;
const END_OF_BLOCK: usize = 256;
const LENGTH_CODES: usize = 29;
const DISTANCE_CODES: usize = 30;
const LITERAL_CODES: usize = LITERALS + 1 + LENGTH_CODES;
const BIT_LENGTH_CODES: usize = 19;

/// The order in which the lengths of the codes for code lengths are sent.
const ORDER: [usize; BIT_LENGTH_CODES] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];

/// How hard a level looks for matches.
struct Effort {
    /// A match of this length makes the search for a longer one shorter.
    good: usize,
    /// A longer match is taken without a look at the next position. The quick levels do not look
    /// there, and enter the positions inside of matches up to this length only.
    lazy: usize,
    nice: usize,
    chain: usize,
    quick: bool,
}

const fn effort(level: u8) -> Effort {
    let (good, lazy, nice, chain) = match level {
        1 => (4, 4, 8, 4),
        2 => (4, 5, 16, 8),
        3 => (4, 6, 32, 32),
        4 => (4, 4, 16, 16),
        5 => (8, 16, 32, 32),
        6 => (8, 16, 128, 128),
        7 => (8, 32, 128, 256),
        8 => (32, 128, 258, 1024),
        _ => (32, 258, 258, 4096),
    };
    Effort { good, lazy, nice, chain, quick: level <= 3 }
}

fn at<T: Copy + Default>(items: &[T], index: usize) -> T {
    items.get(index).copied().unwrap_or_default()
}

fn put<T>(items: &mut [T], index: usize, value: T) {
    if let Some(item) = items.get_mut(index) {
        *item = value;
    }
}

fn add(counts: &mut [u32], index: usize, more: u32) {
    if let Some(count) = counts.get_mut(index) {
        *count = count.wrapping_add(more);
    }
}

/// The length code of a match, the number of extra bits and their value.
fn length_code(length: usize) -> (usize, u32, usize) {
    if length == MAX_MATCH {
        return (LENGTH_CODES - 1, 0, 0);
    }
    split(length.wrapping_sub(MIN_MATCH), 2)
}

/// Finds the code of a value where each group of `1 << bits` codes has twice the range of the last.
fn split(value: usize, bits: u32) -> (usize, u32, usize) {
    let first = 1_usize << bits;
    if value < first.wrapping_mul(2) {
        return (value, 0, 0);
    }
    let extra = usize::BITS.wrapping_sub(value.leading_zeros()).wrapping_sub(bits).wrapping_sub(1);
    let above = value >> extra;
    let group = usize::try_from(extra).unwrap_or(0);
    (group.wrapping_mul(first).wrapping_add(above), extra, value.wrapping_sub(above << extra))
}

fn distance_code(distance: usize) -> (usize, u32, usize) {
    split(distance.wrapping_sub(1), 1)
}

fn literal_extra(code: usize) -> u32 {
    let code = code.wrapping_sub(LITERALS + 1);
    if (8..LENGTH_CODES - 1).contains(&code) { u32::try_from(code >> 2).unwrap_or(0).wrapping_sub(1) } else { 0 }
}

fn distance_extra(code: usize) -> u32 {
    if code < 4 { 0 } else { u32::try_from(code >> 1).unwrap_or(0).wrapping_sub(1) }
}

const fn repeat_extra(code: usize) -> u32 {
    match code {
        16 => 2,
        17 => 3,
        18 => 7,
        _ => 0,
    }
}

const fn fixed_length(code: usize) -> u32 {
    match code {
        0..=143 | 280.. => 8,
        144..=255 => 9,
        _ => 7,
    }
}

/// The codes for the symbols of an alphabet.
struct Codes {
    lengths: Vec<u32>,
    bits: Vec<u32>,
    /// The last symbol that has a code.
    last: usize,
}

impl Codes {
    /// The codes that follow from their lengths.
    fn new(lengths: Vec<u32>, last: usize) -> Self {
        let mut next = [0_u32; 17];
        for length in lengths.iter().filter(|length| **length != 0) {
            let above = usize::try_from(*length).unwrap_or(0).wrapping_add(1);
            add(&mut next, above, 1);
        }
        let mut code = 0_u32;
        for count in &mut next {
            code = code.wrapping_add(*count) << 1;
            *count = code >> 1 << 1;
        }
        let bits = lengths.iter().map(|length| {
            if *length == 0 {
                return 0;
            }
            let index = usize::try_from(*length).unwrap_or(0);
            let code = at(&next, index);
            put(&mut next, index, code.wrapping_add(1));
            code.reverse_bits() >> 32_u32.wrapping_sub(*length)
        });
        let bits = bits.collect();
        Self { lengths, bits, last }
    }

    /// The best codes for symbols that are this frequent, none longer than `limit`.
    fn best(frequencies: &[u32], limit: u32) -> Self {
        let mut heap = Heap { nodes: vec![0], weights: Vec::with_capacity(frequencies.len().wrapping_mul(2)) };
        let mut last = 0;
        for (symbol, frequency) in frequencies.iter().enumerate() {
            heap.weights.push((*frequency, 0));
            if *frequency != 0 {
                heap.nodes.push(symbol);
                last = symbol;
            }
        }
        // There must be two codes.
        while heap.nodes.len() < 3 {
            let symbol = if last < 2 { last.wrapping_add(usize::from(heap.nodes.len() > 1 || last > 0)) } else { 0 };
            let symbol = if heap.nodes.len() == 1 { 0 } else { symbol };
            last = last.max(symbol);
            put(&mut heap.weights, symbol, (1, 0));
            heap.nodes.push(symbol);
        }
        for index in (1..=heap.nodes.len().wrapping_sub(1) / 2).rev() {
            heap.sift(index);
        }
        let mut parents = vec![0_usize; heap.weights.len()];
        let mut order = Vec::with_capacity(heap.weights.len().wrapping_mul(2));
        while heap.nodes.len() > 2 {
            let first = at(&heap.nodes, 1);
            let end = heap.nodes.pop().unwrap_or(0);
            put(&mut heap.nodes, 1, end);
            heap.sift(1);
            let second = at(&heap.nodes, 1);
            order.extend([first, second]);
            let node = heap.weights.len();
            let ((a, deep_a), (b, deep_b)) = (at(&heap.weights, first), at(&heap.weights, second));
            heap.weights.push((a.wrapping_add(b), deep_a.max(deep_b).wrapping_add(1)));
            parents.push(0);
            put(&mut parents, first, node);
            put(&mut parents, second, node);
            put(&mut heap.nodes, 1, node);
            heap.sift(1);
        }
        let lengths = limited(&order, &parents, frequencies.len(), limit);
        Self::new(lengths, last)
    }

    fn cost(&self, frequencies: &[u32], extra: impl Fn(usize) -> u32) -> usize {
        let pairs = frequencies.iter().zip(&self.lengths).enumerate();
        let bits = pairs
            .map(|(code, (count, length))| u64::from(*count).wrapping_mul(length.wrapping_add(extra(code)).into()));
        usize::try_from(bits.sum::<u64>()).unwrap_or(usize::MAX)
    }
}

/// The lengths of the codes of a tree, whose nodes are in this order from the least frequent, when
/// those that are too long are shortened at the cost of others.
fn limited(order: &[usize], parents: &[usize], symbols: usize, limit: u32) -> Vec<u32> {
    let mut lengths = vec![0_u32; parents.len()];
    let mut counts = [0_u32; 17];
    let mut over = 0_i32;
    for node in order.iter().rev() {
        let wanted = at(&lengths, at(parents, *node)).wrapping_add(1);
        let length = wanted.min(limit);
        over = over.wrapping_add(i32::from(wanted > limit));
        put(&mut lengths, *node, length);
        if *node < symbols {
            let index = usize::try_from(length).unwrap_or(0);
            add(&mut counts, index, 1);
        }
    }
    if over > 0 {
        let longest = usize::try_from(limit).unwrap_or(0);
        while over > 0 {
            let mut bits = longest.wrapping_sub(1);
            while bits > 0 && at(&counts, bits) == 0 {
                bits = bits.wrapping_sub(1);
            }
            let below = bits.wrapping_add(1);
            add(&mut counts, bits, u32::MAX);
            add(&mut counts, below, 2);
            add(&mut counts, longest, u32::MAX);
            over = over.wrapping_sub(2);
        }
        let mut leaves = order.iter().filter(|node| **node < symbols);
        for bits in (1..=limit).rev() {
            for _ in 0..at(&counts, usize::try_from(bits).unwrap_or(0)) {
                if let Some(node) = leaves.next() {
                    put(&mut lengths, *node, bits);
                }
            }
        }
    }
    lengths.truncate(symbols);
    lengths
}

/// Nodes of a tree by how frequent they are, then by how deep, the first at index 1.
struct Heap {
    nodes: Vec<usize>,
    weights: Vec<(u32, u32)>,
}

impl Heap {
    fn weight(&self, index: usize) -> (u32, u32) {
        at(&self.weights, at(&self.nodes, index))
    }

    fn sift(&mut self, mut index: usize) {
        let node = at(&self.nodes, index);
        let weight = at(&self.weights, node);
        loop {
            let mut child = index.wrapping_mul(2);
            if child >= self.nodes.len() {
                break;
            }
            let right = child.wrapping_add(1);
            if right < self.nodes.len() && self.weight(right) <= self.weight(child) {
                child = right;
            }
            if weight <= self.weight(child) {
                break;
            }
            let lighter = at(&self.nodes, child);
            put(&mut self.nodes, index, lighter);
            index = child;
        }
        put(&mut self.nodes, index, node);
    }
}

#[derive(Default)]
struct Writer {
    out: Vec<u8>,
    pending: u64,
    count: u32,
}

impl Writer {
    fn bits(&mut self, value: u32, count: u32) {
        self.pending |= u64::from(value) << self.count;
        self.count = self.count.wrapping_add(count);
        while self.count >= 8 {
            let [low, ..] = self.pending.to_le_bytes();
            self.out.push(low);
            self.pending >>= 8;
            self.count = self.count.wrapping_sub(8);
        }
    }

    fn number(&mut self, value: usize, count: u32) {
        self.bits(u32::try_from(value).unwrap_or(0), count);
    }

    fn code(&mut self, codes: &Codes, symbol: usize) {
        self.bits(at(&codes.bits, symbol), at(&codes.lengths, symbol));
    }

    fn align(&mut self) {
        let left = self.count.wrapping_neg() & 7;
        self.bits(0, left);
    }
}

/// The lengths of codes as they are sent: a code, the number of its extra bits and their value.
fn runs(lengths: &[u32], out: &mut Vec<(usize, u32, usize)>) {
    let (mut previous, mut index) = (None, 0);
    while let Some(length) = lengths.get(index) {
        // A new length starts a run, and one that goes on does so by repetition only.
        let most = match (*length, previous == Some(*length)) {
            (0, _) => 138,
            (_, true) => 6,
            _ => 7,
        };
        let same = lengths.iter().skip(index).take_while(|other| *other == length).count();
        let mut count = same.min(most);
        let code = usize::try_from(*length).unwrap_or(0);
        match (*length, count) {
            (0, 3..=10) => out.push((17, 3, count.wrapping_sub(3))),
            (0, 11..) => out.push((18, 7, count.wrapping_sub(11))),
            (1.., 3..) if previous == Some(*length) => out.push((16, 2, count.wrapping_sub(3))),
            (1.., 4..) => out.extend([(code, 0, 0), (16, 2, count.wrapping_sub(4))]),
            _ => {
                count = count.min(3);
                out.extend(std::iter::repeat_n((code, 0, 0), count));
            }
        }
        previous = Some(*length);
        index = index.wrapping_add(count);
    }
}

struct Deflater<'a> {
    data: &'a [u8],
    effort: Effort,
    writer: Writer,
    /// The last position with each hash of three bytes, and the one before every position. Zlib has
    /// zero for none, so that nothing ever matches the start.
    heads: Vec<u32>,
    links: Vec<u32>,
    /// Matches as length and distance, and other bytes with a distance of zero.
    symbols: Vec<(u16, u16)>,
    literals: Vec<u32>,
    distances: Vec<u32>,
    /// Where the block starts.
    start: usize,
}

/// The compressed bytes without a header. The level is from 1 to 9.
pub fn compress(data: &[u8], level: u8) -> Vec<u8> {
    let mut deflater = Deflater {
        data,
        effort: effort(level),
        writer: Writer::default(),
        heads: vec![0; WINDOW],
        links: vec![0; WINDOW],
        symbols: Vec::with_capacity(BLOCK),
        literals: vec![0; LITERAL_CODES],
        distances: vec![0; DISTANCE_CODES],
        start: 0,
    };
    if deflater.effort.quick {
        deflater.run_quick();
    } else {
        deflater.run();
    }
    deflater.flush(data.len(), true);
    deflater.writer.align();
    deflater.writer.out
}

impl Deflater<'_> {
    /// Enters the three bytes at a position and gives the last position with the same hash.
    fn enter(&mut self, position: usize) -> usize {
        let Some([a, b, c]) = self.data.get(position..).and_then(|rest| rest.first_chunk::<3>()) else { return 0 };
        let hash = (usize::from(*a) << 10 ^ usize::from(*b) << 5 ^ usize::from(*c)) & (WINDOW - 1);
        let Ok(short) = u32::try_from(position) else { return 0 };
        let Some(head) = self.heads.get_mut(hash) else { return 0 };
        let last = std::mem::replace(head, short);
        put(&mut self.links, position & (WINDOW - 1), last);
        usize::try_from(last).unwrap_or(0)
    }

    /// Looks for a match that is longer than `length` from `candidate` backwards, and gives its
    /// length and start.
    fn longest(&self, position: usize, mut candidate: usize, mut length: usize, mut start: usize) -> (usize, usize) {
        let Some(rest) = self.data.get(position..) else { return (0, 0) };
        let rest = rest.get(..MAX_MATCH).unwrap_or(rest);
        let mut chain = if length >= self.effort.good { self.effort.chain >> 2 } else { self.effort.chain };
        let nice = self.effort.nice.min(rest.len());
        let limit = position.saturating_sub(MAX_DISTANCE);
        loop {
            if let Some(other) = self.data.get(candidate..candidate.wrapping_add(rest.len()))
                && other.get(length) == rest.get(length)
                && other.get(length.wrapping_sub(1)) == rest.get(length.wrapping_sub(1))
            {
                let found = common(rest, other);
                if found > length {
                    (length, start) = (found, candidate);
                    if found >= nice {
                        break;
                    }
                }
            }
            candidate = usize::try_from(at(&self.links, candidate & (WINDOW - 1))).unwrap_or(0);
            chain = chain.wrapping_sub(1);
            if chain == 0 || candidate <= limit {
                break;
            }
        }
        (length.min(rest.len()), start)
    }

    fn literal(&mut self, position: usize) -> bool {
        let byte = at(self.data, position);
        self.symbols.push((byte.into(), 0));
        add(&mut self.literals, usize::from(byte), 1);
        self.symbols.len() == BLOCK
    }

    fn copy(&mut self, length: usize, distance: usize) -> bool {
        self.symbols.push((u16::try_from(length).unwrap_or(0), u16::try_from(distance).unwrap_or(0)));
        add(&mut self.literals, length_code(length).0.wrapping_add(LITERALS + 1), 1);
        add(&mut self.distances, distance_code(distance).0, 1);
        self.symbols.len() == BLOCK
    }

    /// Takes every match that it finds.
    fn run_quick(&mut self) {
        let mut position = 0;
        while position < self.data.len() {
            let candidate = self.enter(position);
            let (length, start) =
                if near(position, candidate) { self.longest(position, candidate, MIN_MATCH - 1, 0) } else { (0, 0) };
            let full = if length >= MIN_MATCH {
                let full = self.copy(length, position.wrapping_sub(start));
                let end = position.wrapping_add(length);
                if length <= self.effort.lazy && self.data.len().wrapping_sub(end) >= MIN_MATCH {
                    for inside in position.wrapping_add(1)..end {
                        self.enter(inside);
                    }
                }
                position = end;
                full
            } else {
                let full = self.literal(position);
                position = position.wrapping_add(1);
                full
            };
            if full {
                self.flush(position, false);
            }
        }
    }

    /// Takes a match only if there is no longer one at the next position.
    fn run(&mut self) {
        let (mut position, mut length, mut start) = (0, MIN_MATCH - 1, 0);
        let mut waiting = false;
        while position < self.data.len() {
            let candidate = self.enter(position);
            let (before, before_start) = (length, start);
            length = MIN_MATCH - 1;
            if before < self.effort.lazy && near(position, candidate) {
                (length, start) = self.longest(position, candidate, before, start);
                if length == MIN_MATCH && position.wrapping_sub(start) > TOO_FAR {
                    length = MIN_MATCH - 1;
                }
            }
            if before >= MIN_MATCH && length <= before {
                let from = position.wrapping_sub(1);
                let full = self.copy(before, from.wrapping_sub(before_start));
                let end = from.wrapping_add(before);
                for inside in position.wrapping_add(1)..end {
                    self.enter(inside);
                }
                (position, length, waiting) = (end, MIN_MATCH - 1, false);
                if full {
                    self.flush(position, false);
                }
                continue;
            }
            if std::mem::replace(&mut waiting, true) && self.literal(position.wrapping_sub(1)) {
                self.flush(position, false);
            }
            position = position.wrapping_add(1);
        }
        if waiting {
            self.literal(position.wrapping_sub(1));
        }
    }

    /// Writes the block that ends before `end` in the shortest way.
    fn flush(&mut self, end: usize, last: bool) {
        put(&mut self.literals, END_OF_BLOCK, 1);
        let literals = Codes::best(&self.literals, 15);
        let distances = Codes::best(&self.distances, 15);
        let mut lengths = Vec::new();
        for codes in [&literals, &distances] {
            runs(codes.lengths.get(..=codes.last).unwrap_or_default(), &mut lengths);
        }
        let mut counts = vec![0_u32; BIT_LENGTH_CODES];
        for (code, ..) in &lengths {
            add(&mut counts, *code, 1);
        }
        let repeats = Codes::best(&counts, 7);
        let sent = ORDER.iter().rposition(|code| at(&repeats.lengths, *code) != 0).unwrap_or(0).max(3).wrapping_add(1);
        let fixed = Codes::new((0..LITERAL_CODES.wrapping_add(2)).map(fixed_length).collect(), LITERAL_CODES);
        let fixed_distances = Codes::new(vec![5; DISTANCE_CODES], DISTANCE_CODES);
        let cost = |literals: &Codes, distances: &Codes| {
            literals.cost(&self.literals, literal_extra).wrapping_add(distances.cost(&self.distances, distance_extra))
        };
        let head = repeats.cost(&counts, repeat_extra).wrapping_add(sent.wrapping_mul(3)).wrapping_add(14);
        let bytes = |bits: usize| bits.wrapping_add(3 + 7) >> 3;
        let best = bytes(cost(&literals, &distances).wrapping_add(head));
        let plain = bytes(cost(&fixed, &fixed_distances));
        let raw = self.data.get(self.start..end).unwrap_or_default();
        let kind = |kind: u32| kind << 1 | u32::from(last);
        if raw.len().wrapping_add(4) <= best.min(plain) && raw.len() <= MAX_STORED {
            self.writer.bits(kind(0), 3);
            self.writer.align();
            let length = u16::try_from(raw.len()).unwrap_or(0);
            self.writer.out.extend(length.to_le_bytes());
            self.writer.out.extend((!length).to_le_bytes());
            self.writer.out.extend_from_slice(raw);
        } else if plain <= best {
            self.writer.bits(kind(1), 3);
            self.write_symbols(&fixed, &fixed_distances);
        } else {
            self.writer.bits(kind(2), 3);
            self.writer.number(literals.last.wrapping_sub(256), 5);
            self.writer.number(distances.last, 5);
            self.writer.number(sent.wrapping_sub(4), 4);
            for code in ORDER.iter().take(sent) {
                self.writer.bits(at(&repeats.lengths, *code), 3);
            }
            for (code, extra, value) in lengths {
                self.writer.code(&repeats, code);
                self.writer.number(value, extra);
            }
            self.write_symbols(&literals, &distances);
        }
        self.symbols.clear();
        self.literals.fill(0);
        self.distances.fill(0);
        self.start = end;
    }

    fn write_symbols(&mut self, literals: &Codes, distances: &Codes) {
        for (length, distance) in &self.symbols {
            if *distance == 0 {
                self.writer.code(literals, (*length).into());
                continue;
            }
            let (code, extra, value) = length_code((*length).into());
            self.writer.code(literals, code.wrapping_add(LITERALS + 1));
            self.writer.number(value, extra);
            let (code, extra, value) = distance_code((*distance).into());
            self.writer.code(distances, code);
            self.writer.number(value, extra);
        }
        self.writer.code(literals, END_OF_BLOCK);
    }
}

const fn near(position: usize, candidate: usize) -> bool {
    candidate != 0 && position.wrapping_sub(candidate) <= MAX_DISTANCE
}

/// How many bytes two slices have in common at their starts.
fn common(a: &[u8], b: &[u8]) -> usize {
    let mut same = 0_usize;
    for (a, b) in a.as_chunks().0.iter().zip(b.as_chunks().0) {
        let (a, b) = (u64::from_le_bytes(*a), u64::from_le_bytes(*b));
        if a != b {
            return same.wrapping_add(usize::try_from((a ^ b).trailing_zeros() >> 3).unwrap_or(0));
        }
        same = same.wrapping_add(8);
    }
    let rest = a.iter().zip(b).skip(same).take_while(|(a, b)| a == b).count();
    same.wrapping_add(rest)
}

/// The checksum at the end of a zlib stream.
pub fn adler(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1_u32, 0_u32);
    for chunk in data.chunks(5552) {
        for byte in chunk {
            a = a.wrapping_add((*byte).into());
            b = b.wrapping_add(a);
        }
        (a, b) = (a.wrapping_rem(65521), b.wrapping_rem(65521));
    }
    b << 16 | a
}
