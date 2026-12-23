//! From the scans of a JPEG file to pixels: `jdhuff.c`, `jdphuff.c`, `jdsample.c` and `jdcolor.c`.

use super::dct::{self, Block};
use super::{Codes, Component, Header, NATURAL, Tables, marker, segment};
use crate::py::pillow::files::Problem::{self, Foreign, Short};
use crate::py::pillow::raster::{Raster, vectorised};
use num_traits::AsPrimitive;

/// How many bits of a code are looked up at once.
const QUICK: u32 = 9;

/// A Huffman table to decode with.
struct Decoding {
    /// The length and symbol of the code that these bits start with, or zero if it is longer.
    quick: Box<[u16; 1 << QUICK]>,
    /// For the codes of each length, what comes after the last one, on the left of 16 bits, and how
    /// far their symbols are from them.
    ends: [(u32, u32); 16],
    symbols: Vec<u8>,
}

impl Decoding {
    fn new(codes: &Codes) -> Option<Self> {
        let mut quick = Box::new([0; 1 << QUICK]);
        let mut ends = [(0, 0); 16];
        let (mut code, mut at) = (0_u32, 0_u32);
        for ((length, count), end) in (1_u32..).zip(codes.counts).zip(&mut ends) {
            let left = 16_u32.checked_sub(length)?;
            let first = code;
            for symbol in codes.symbols.iter().skip(at.as_()).take(count.into()) {
                if let Some(spare) = QUICK.checked_sub(length) {
                    let start: usize = code.wrapping_shl(spare).as_();
                    let places = quick.iter_mut().skip(start).take(1_usize.wrapping_shl(spare));
                    places.for_each(|entry| *entry = AsPrimitive::<u16>::as_(length << 8) | u16::from(*symbol));
                }
                code = code.checked_add(1)?;
            }
            // No code has ones only.
            if count > 0 && code >= 1_u32.wrapping_shl(length) {
                return None;
            }
            *end = (code.wrapping_shl(left), at.wrapping_sub(first));
            at = at.checked_add(count.into())?;
            code = code.checked_mul(2)?;
        }
        Some(Self { quick, ends, symbols: codes.symbols.clone() })
    }
}

/// The bits of a scan.
struct Bits<'a> {
    data: &'a [u8],
    at: usize,
    /// The next bits, on the left. What is after the first `left` of them does not count.
    buffer: u64,
    left: u32,
    /// How many of these bits come after the end of the scan.
    beyond: u32,
}

impl<'a> Bits<'a> {
    const fn new(data: &'a [u8]) -> Self {
        Self { data, at: 0, buffer: 0, left: 0, beyond: 0 }
    }

    /// Makes sure that there are at least 32 bits.
    #[inline]
    fn fill(&mut self) {
        if self.left >= 32 {
            return;
        }
        if let Some(word) = self.data.get(self.at..).and_then(|rest| rest.first_chunk()) {
            let word = u64::from_be_bytes(*word);
            // Whether no byte is 0xFF.
            if word & !word.wrapping_add(0x0101_0101_0101_0101) & 0x8080_8080_8080_8080 == 0 {
                self.buffer |= word.wrapping_shr(self.left);
                let bytes = 63_u32.wrapping_sub(self.left) >> 3;
                self.at = self.at.wrapping_add(bytes.as_());
                self.left = self.left.wrapping_add(bytes << 3);
                return;
            }
        }
        self.fill_slowly();
    }

    #[cold]
    fn fill_slowly(&mut self) {
        self.buffer &= !u64::MAX.checked_shr(self.left).unwrap_or(0);
        while self.left <= 56 {
            let byte = match self.data.get(self.at..).unwrap_or_default() {
                [0xFF, 0, ..] => {
                    self.at = self.at.wrapping_add(2);
                    0xFF
                }
                [0xFF, ..] | [] => {
                    self.beyond = self.beyond.wrapping_add(8);
                    0
                }
                [byte, ..] => {
                    self.at = self.at.wrapping_add(1);
                    *byte
                }
            };
            self.buffer |= u64::from(byte).wrapping_shl(56_u32.wrapping_sub(self.left));
            self.left = self.left.wrapping_add(8);
        }
    }

    #[inline]
    const fn skip(&mut self, count: u32) {
        self.buffer = self.buffer.wrapping_shl(count);
        self.left = self.left.wrapping_sub(count);
    }

    /// The next bits, at most 16, as a number.
    #[inline]
    fn number(&mut self, count: u32) -> i32 {
        if count == 0 {
            return 0;
        }
        self.fill();
        let number = self.buffer.wrapping_shr(64_u32.wrapping_sub(count)).as_();
        self.skip(count);
        number
    }

    /// The next bits as a coefficient, for which those that start with zero are negative.
    #[inline]
    fn coefficient(&mut self, count: u32) -> i32 {
        let number = self.number(count);
        let lowest = 1_i32.wrapping_shl(count).wrapping_sub(1);
        if number.wrapping_mul(2) < lowest { number.wrapping_sub(lowest) } else { number }
    }

    #[inline]
    fn symbol(&mut self, table: &Decoding) -> Result<u8, Problem> {
        self.fill();
        let place: usize = self.buffer.wrapping_shr(64_u32.wrapping_sub(QUICK)).as_();
        let entry = table.quick.get(place).copied().unwrap_or(0);
        if entry != 0 {
            self.skip((entry >> 8).into());
            return Ok(entry.as_());
        }
        self.long_symbol(table)
    }

    /// The symbol of a code that is too long to be looked up.
    fn long_symbol(&mut self, table: &Decoding) -> Result<u8, Problem> {
        let bits: u32 = (self.buffer >> 48).as_();
        for (length, (end, distance)) in (1_u32..).zip(table.ends) {
            if bits < end {
                self.skip(length);
                let code = bits.wrapping_shr(16_u32.wrapping_sub(length));
                return table
                    .symbols
                    .get(AsPrimitive::<usize>::as_(code.wrapping_add(distance)))
                    .copied()
                    .ok_or(Foreign);
            }
        }
        Err(Foreign)
    }

    /// Goes to the marker after a part of the scan, and returns what starts there.
    fn finish(&self) -> Result<&'a [u8], Problem> {
        if self.beyond > self.left {
            return Err(Foreign);
        }
        let rest = self.data.get(self.at..).unwrap_or_default();
        let ends = |pair: &[u8]| matches!(pair, [0xFF, next] if *next != 0);
        let end =
            memchr::memchr_iter(0xFF, rest).find(|at| rest.get(*at..).and_then(|rest| rest.get(..2)).is_some_and(ends));
        rest.get(end.ok_or(Short)?..).ok_or(Short)
    }

    /// Goes to the part of the scan after a marker with this number.
    fn restart(&mut self, number: u8) -> Result<(), Problem> {
        let mut rest = self.finish()?;
        while let [0xFF, more @ ..] = rest {
            rest = more;
        }
        let rest = rest.strip_prefix(&[marker::RESTART | number]).ok_or(Foreign)?;
        *self = Self::new(rest);
        Ok(())
    }
}

/// The samples of a component, and its coefficients.
struct Plane {
    across: usize,
    down: usize,
    /// How many blocks the image has of it, and how many are in a row here.
    blocks: (usize, usize),
    stride: usize,
    /// The coefficients of all blocks, or of one row of units.
    coefficients: Vec<Block>,
    quantities: Box<[u16; 64]>,
    /// How many samples a block has in each direction.
    size: usize,
    samples: Vec<u8>,
    /// How many of the samples in each direction are part of the image.
    width: usize,
    height: usize,
    /// How many bits of each coefficient are not known yet, if any are.
    unknown: [Option<u8>; 64],
}

/// What a scan has of a component.
struct Member {
    plane: usize,
    across: usize,
    down: usize,
    first: Option<Decoding>,
    others: Option<Decoding>,
    /// The first coefficient of the last block.
    last: i32,
}

/// Which bits of which coefficients a scan has.
#[derive(Clone, Copy)]
struct Band {
    progressive: bool,
    start: usize,
    end: usize,
    /// How many bits were unknown before if this is not the first scan for them.
    refines: bool,
    unknown: u32,
}

struct Scan<'a> {
    bits: Bits<'a>,
    members: Vec<Member>,
    band: Band,
    /// How many units there are in each direction.
    units: (usize, usize),
    interval: usize,
    /// How many units come before the next restart, and its number.
    left: usize,
    restarts: u8,
    /// How many of the next blocks have nothing more in this band.
    empty: u32,
}

fn natural(place: usize) -> usize {
    NATURAL.get(place).copied().unwrap_or(63).into()
}

/// Adds a bit to a coefficient that has some already.
#[inline]
fn refine(bits: &mut Bits<'_>, value: &mut i16, bit: i16) {
    if bits.number(1) == 1 && *value & bit == 0 {
        *value = if *value >= 0 { value.wrapping_add(bit) } else { value.wrapping_sub(bit) };
    }
}

impl Band {
    /// Reads a block of a file that has all coefficients in one scan.
    #[inline]
    fn read_all(bits: &mut Bits<'_>, member: &mut Member, block: &mut Block) -> Result<(), Problem> {
        let (Some(first), Some(others)) = (&member.first, &member.others) else { return Err(Foreign) };
        let length = bits.symbol(first)?;
        member.last = member.last.wrapping_add(bits.coefficient(length.into()));
        block[0] = member.last.as_();
        let mut at = 1_usize;
        while at < 64 {
            let symbol = bits.symbol(others)?;
            let (zeros, length) = (symbol >> 4, symbol & 15);
            at = at.wrapping_add(zeros.into());
            if length != 0 {
                let place = usize::from(*NATURAL.get(at).ok_or(Foreign)?);
                *block.get_mut(place).ok_or(Foreign)? = bits.coefficient(length.into()).as_();
            } else if zeros != 15 {
                break;
            }
            at = at.wrapping_add(1);
        }
        Ok(())
    }

    /// Reads what a scan of a progressive file has of a block.
    fn read(self, bits: &mut Bits<'_>, member: &mut Member, empty: &mut u32, block: &mut Block) -> Result<(), Problem> {
        if self.start == 0 {
            if self.refines {
                block[0] |= AsPrimitive::<i16>::as_(bits.number(1)).wrapping_shl(self.unknown);
            } else {
                let length = bits.symbol(member.first.as_ref().ok_or(Foreign)?)?;
                member.last = member.last.wrapping_add(bits.coefficient(length.into()));
                block[0] = member.last.wrapping_shl(self.unknown).as_();
            }
            return Ok(());
        }
        let table = member.others.as_ref().ok_or(Foreign)?;
        let bit = 1_i16.wrapping_shl(self.unknown);
        let mut at = self.start;
        while *empty == 0 && at <= self.end {
            let symbol = bits.symbol(table)?;
            let (mut zeros, length) = (symbol >> 4, symbol & 15);
            if length == 0 && zeros < 15 {
                *empty = 1_u32.wrapping_shl(zeros.into()) | AsPrimitive::<u32>::as_(bits.number(zeros.into()));
                break;
            }
            if !self.refines {
                at = at.wrapping_add(zeros.into());
                if length != 0 {
                    let value = bits.coefficient(length.into()).wrapping_shl(self.unknown);
                    *block.get_mut(natural(at)).filter(|_| at <= self.end).ok_or(Foreign)? = value.as_();
                }
                at = at.wrapping_add(1);
                continue;
            }
            let new = match length {
                0 => 0,
                1 if bits.number(1) == 1 => bit,
                1 => bit.wrapping_neg(),
                _ => return Err(Foreign),
            };
            // The bits of the coefficients between, and then the new one.
            loop {
                let value = block.get_mut(natural(at)).filter(|_| at <= self.end).ok_or(Foreign)?;
                at = at.wrapping_add(1);
                if *value != 0 {
                    refine(bits, value, bit);
                } else if zeros == 0 {
                    *value = new;
                    break;
                } else {
                    zeros = zeros.wrapping_sub(1);
                }
            }
        }
        if *empty > 0 {
            *empty = empty.wrapping_sub(1);
            if self.refines {
                for at in at..=self.end {
                    let value = block.get_mut(natural(at)).ok_or(Foreign)?;
                    if *value != 0 {
                        refine(bits, value, bit);
                    }
                }
            }
        }
        Ok(())
    }
}

impl<'a> Scan<'a> {
    /// Starts the scan that `content` describes and `data` has.
    fn new(
        header: &Header,
        tables: &Tables,
        planes: &mut [Plane],
        content: &[u8],
        data: &'a [u8],
        units: (usize, usize),
    ) -> Option<Self> {
        let (count, rest) = content.split_first()?;
        let (entries, rest) = rest.split_at_checked(usize::from(*count).checked_mul(2)?)?;
        let &[start, end, precision] = rest else { return None };
        let (before, unknown) = (precision >> 4, precision & 15);
        let band = Band {
            progressive: header.progressive,
            start: start.into(),
            end: end.into(),
            refines: before != 0,
            unknown: unknown.into(),
        };
        if header.progressive {
            let lone = start > 0 && start <= end && end < 64 && *count == 1;
            if !(lone || start == 0 && end == 0)
                || before != 0 && before.checked_sub(1) != Some(unknown)
                || unknown > 13
            {
                return None;
            }
        } else if (start, end, precision) != (0, 63, 0) {
            return None;
        }
        let mut members = Vec::new();
        for [id, numbers] in entries.as_chunks::<2>().0 {
            let plane = header.components.iter().position(|component| component.id == *id)?;
            let table = |kind: usize, number: u8, needed: bool| {
                let codes = tables.codes.get(kind)?.get(usize::from(number));
                if needed { Decoding::new(codes?.as_ref()?).map(Some) } else { Some(None) }
            };
            let first = table(0, numbers >> 4, start == 0 && !band.refines)?;
            if first.as_ref().is_some_and(|table| table.symbols.iter().any(|symbol| *symbol > 15)) {
                return None;
            }
            let others = table(1, numbers & 15, end > 0)?;
            let known = planes.get_mut(plane)?;
            if start > 0 && known.unknown[0].is_none() {
                return None;
            }
            for bits in known.unknown.get_mut(band.start..=band.end)? {
                if bits.unwrap_or(0) != before {
                    return None;
                }
                *bits = Some(unknown);
            }
            let (across, down) = if *count == 1 { (1, 1) } else { (known.across, known.down) };
            members.push(Member { plane, across, down, first, others, last: 0 });
        }
        let lone = members.first().filter(|_| *count == 1).and_then(|member| planes.get(member.plane));
        let blocks: usize = members.iter().map(|member| member.across.saturating_mul(member.down)).sum();
        if !(1..=10).contains(&blocks) {
            return None;
        }
        Some(Self {
            bits: Bits::new(data),
            members,
            band,
            units: lone.map_or(units, |plane| plane.blocks),
            interval: tables.interval,
            left: tables.interval,
            restarts: 0,
            empty: 0,
        })
    }

    /// Reads a row of units into the coefficients of the planes, which start at row `base` of units.
    fn read_row(&mut self, planes: &mut [Plane], row: usize) -> Result<(), Problem> {
        for unit in 0..self.units.0 {
            if self.interval > 0 {
                if self.left == 0 {
                    self.bits.restart(self.restarts)?;
                    self.restarts = self.restarts.wrapping_add(1) & 7;
                    self.members.iter_mut().for_each(|member| member.last = 0);
                    (self.left, self.empty) = (self.interval, 0);
                }
                self.left = self.left.wrapping_sub(1);
            }
            for member in &mut self.members {
                let plane = planes.get_mut(member.plane).ok_or(Foreign)?;
                let first = unit.wrapping_mul(member.across);
                for line in 0..member.down {
                    let line = row.wrapping_mul(member.down).wrapping_add(line).wrapping_mul(plane.stride);
                    let start = line.wrapping_add(first);
                    let blocks = plane.coefficients.get_mut(start..start.wrapping_add(member.across)).ok_or(Foreign)?;
                    for block in blocks {
                        if self.band.progressive {
                            self.band.read(&mut self.bits, member, &mut self.empty, block)?;
                        } else {
                            Band::read_all(&mut self.bits, member, block)?;
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

impl Plane {
    fn new(
        component: &Component,
        header: &Header,
        most: (usize, usize),
        units: (usize, usize),
        least: usize,
    ) -> Option<Self> {
        let quantities = header.tables.quantities.get(usize::from(component.quantities))?.clone()?;
        let Component { across, down, .. } = *component;
        // A component with fewer samples need not be made smaller as much.
        let mut size = least;
        let even = |most: usize, own: usize, size: usize| {
            most.wrapping_mul(least).checked_rem(own.wrapping_mul(size).wrapping_mul(2)) == Some(0)
        };
        while size < 8 && even(most.0, across, size) && even(most.1, down, size) {
            size = size.wrapping_mul(2);
        }
        let part = |length: usize, own: usize, most: usize, size: usize| {
            Some(length.checked_mul(own)?.checked_mul(size)?.div_ceil(most.checked_mul(8)?))
        };
        let stride = units.0.checked_mul(across)?;
        let rows = units.1.checked_mul(down)?;
        Some(Self {
            across,
            down,
            blocks: (part(header.width, across, most.0, 1)?, part(header.height, down, most.1, 1)?),
            stride,
            coefficients: Vec::new(),
            quantities,
            size,
            samples: vec![0; stride.checked_mul(rows)?.checked_mul(size)?.checked_mul(size)?],
            width: part(header.width, across, most.0, size)?,
            height: part(header.height, down, most.1, size)?,
            unknown: [None; 64],
        })
    }

    /// Makes samples of the coefficients, whose first row is `row` of the image.
    fn transform(&mut self, row: usize) {
        let line = self.stride.wrapping_mul(self.size);
        let rows = self.samples.chunks_mut(line.wrapping_mul(self.size)).skip(row);
        for (samples, blocks) in rows.zip(self.coefficients.chunks(self.stride)) {
            for (at, block) in blocks.iter().enumerate() {
                let out = samples.get_mut(at.wrapping_mul(self.size)..).unwrap_or_default();
                dct::inverse(block, &self.quantities, self.size, out, line);
            }
        }
    }

    /// The samples of a row of the image, the last one if there is none.
    #[inline]
    fn row(&self, row: usize) -> &[u8] {
        let line = self.stride.wrapping_mul(self.size);
        let start = row.min(self.height.wrapping_sub(1)).wrapping_mul(line);
        self.samples.get(start..start.wrapping_add(self.width)).unwrap_or_default()
    }
}

// ------------------------------------------------------------------ samples

/// How the samples of a component become as many as the image has pixels.
struct Upsampling {
    /// How many pixels in each direction a sample stands for.
    across: usize,
    down: usize,
    /// Whether pixels are mixed from the samples around them.
    smooth: bool,
    /// Sums of the samples of two rows, with those at the ends twice.
    sums: Vec<u16>,
    out: Vec<u8>,
}

/// Mixes three quarters of each number with one of those next to it, for two pixels each.
#[inline]
fn widen(sums: &[u16], before: u16, after: u16, bits: u32, out: &mut [u8]) {
    let around = sums.iter().zip(sums.iter().skip(1)).zip(sums.iter().skip(2));
    for ([first, second], ((left, own), right)) in out.as_chunks_mut::<2>().0.iter_mut().zip(around) {
        let own = own.wrapping_mul(3);
        *first = own.wrapping_add(*left).wrapping_add(before).wrapping_shr(bits).as_();
        *second = own.wrapping_add(*right).wrapping_add(after).wrapping_shr(bits).as_();
    }
}

impl Upsampling {
    fn new(plane: &Plane, most: (usize, usize), least: usize, width: usize) -> Option<Self> {
        let factor = |most: usize, own: usize| {
            let (whole, part) = (most.checked_mul(least)?, own.checked_mul(plane.size)?);
            (whole.checked_rem(part)? == 0).then(|| whole.checked_div(part)).flatten()
        };
        let (across, down) = (factor(most.0, plane.across)?, factor(most.1, plane.down)?);
        let smooth = least > 1 && matches!((across, down), (2, 1 | 2)) && plane.width > 2;
        Some(Self {
            across,
            down,
            smooth: smooth || least > 1 && (across, down) == (1, 2),
            sums: vec![0; plane.width.checked_add(2)?],
            out: vec![0; width.checked_next_multiple_of(across)?],
        })
    }

    /// The samples of a row of pixels.
    #[inline]
    fn row<'a>(&'a mut self, plane: &'a Plane, row: usize) -> &'a [u8] {
        let own = row.checked_div(self.down).unwrap_or(row);
        let near = plane.row(own);
        if !self.smooth {
            if self.across == 1 {
                return near;
            }
            for (to, from) in self.out.chunks_exact_mut(self.across).zip(near) {
                to.fill(*from);
            }
            return &self.out;
        }
        let above = row & 1 == 0;
        let far = plane.row(if above { own.saturating_sub(1) } else { own.wrapping_add(1) });
        let mixed =
            near.iter().zip(far).map(|(near, far)| u16::from(*near).wrapping_mul(3).wrapping_add((*far).into()));
        if self.across == 1 {
            let half = if above { 1 } else { 2 };
            for (to, sum) in self.out.iter_mut().zip(mixed) {
                *to = (sum.wrapping_add(half) >> 2).as_();
            }
            return &self.out;
        }
        let inner = self.sums.get_mut(1..).unwrap_or_default();
        if self.down == 1 {
            inner.iter_mut().zip(near).for_each(|(to, from)| *to = (*from).into());
        } else {
            inner.iter_mut().zip(mixed).for_each(|(to, from)| *to = from);
        }
        if let [first, second, .., last, end] = &mut self.sums[..] {
            (*first, *end) = (*second, *last);
        }
        if self.down == 1 {
            widen(&self.sums, 1, 2, 2, &mut self.out);
        } else {
            widen(&self.sums, 8, 7, 4, &mut self.out);
        }
        &self.out
    }
}

/// Makes colours of brightnesses and differences to blue and red.
#[inline]
fn colour([brightness, blue, red]: [u8; 3]) -> [u8; 3] {
    let brightness = i32::from(brightness);
    let (blue, red) = (i32::from(blue).wrapping_sub(128), i32::from(red).wrapping_sub(128));
    let band = |change: i32| -> u8 { brightness.wrapping_add(change.wrapping_add(1 << 15) >> 16).clamp(0, 255).as_() };
    [
        band(red.wrapping_mul(91881)),
        band(blue.wrapping_mul(-22554).wrapping_sub(red.wrapping_mul(46802))),
        band(blue.wrapping_mul(116_130)),
    ]
}

impl Header {
    /// Reads the pixels, of which `scale` in each direction become one, as the library makes them.
    pub fn pixels(&self, data: &[u8], scale: usize) -> Result<Raster, Problem> {
        let least = 8_usize.checked_div(scale).ok_or(Foreign)?;
        let factor = |own: fn(&Component) -> usize| self.components.iter().map(own).max().unwrap_or(1);
        let most = (factor(|component| component.across), factor(|component| component.down));
        let units = |length: usize, most: usize| length.div_ceil(most.wrapping_mul(8));
        let units = (units(self.width, most.0), units(self.height, most.1));
        let planes = self.components.iter().map(|component| Plane::new(component, self, most, units, least));
        let mut planes = planes.collect::<Option<Vec<_>>>().ok_or(Foreign)?;
        self.read_scans(data.get(self.scan..).ok_or(Short)?, &mut planes, units)?;

        let (width, height) = (self.width.div_ceil(scale), self.height.div_ceil(scale));
        let ways = planes.iter().map(|plane| Upsampling::new(plane, most, least, width));
        let mut ways = ways.collect::<Option<Vec<_>>>().ok_or(Foreign)?;
        let mut out = Raster::new(self.mode, (width, height), [0; 4]);
        let stride = out.stride();
        let rows = out.data.chunks_exact_mut(stride).enumerate();
        match (&planes[..], &mut ways[..]) {
            ([grey], _) => rows.for_each(|(row, out)| out.copy_from_slice(grey.row(row))),
            ([first, second, third], [one, two, three]) => {
                for (row, out) in rows {
                    let first = vectorised(|| one.row(first, row));
                    let second = vectorised(|| two.row(second, row));
                    let third = vectorised(|| three.row(third, row));
                    let pixels = out.as_chunks_mut::<3>().0.iter_mut().zip(first).zip(second).zip(third);
                    vectorised(|| {
                        for (((pixel, first), second), third) in pixels {
                            let bands = [*first, *second, *third];
                            *pixel = if self.differences { colour(bands) } else { bands };
                        }
                    });
                }
            }
            _ => {}
        }
        Ok(out)
    }

    fn read_scans(&self, mut rest: &[u8], planes: &mut [Plane], units: (usize, usize)) -> Result<(), Problem> {
        let mut tables = self.tables.clone();
        let mut whole = false;
        loop {
            let (marker, content, next) = segment(rest)?;
            rest = next;
            match marker {
                marker::SCAN => {
                    let mut scan = Scan::new(self, &tables, planes, content, next, units).ok_or(Foreign)?;
                    // A file with one scan is read row by row.
                    let single = !whole && !self.progressive && scan.members.len() == planes.len();
                    let rows = if single { 1 } else { units.1 };
                    if !whole {
                        for plane in &mut *planes {
                            let count = rows.checked_mul(plane.down).and_then(|rows| rows.checked_mul(plane.stride));
                            plane.coefficients = vec![[0; 64]; count.ok_or(Foreign)?];
                        }
                        whole = true;
                    }
                    for row in 0..scan.units.1 {
                        if !single {
                            scan.read_row(planes, row)?;
                            continue;
                        }
                        for plane in &mut *planes {
                            plane.coefficients.fill([0; 64]);
                        }
                        scan.read_row(planes, 0)?;
                        for plane in &mut *planes {
                            plane.transform(row.wrapping_mul(plane.down));
                        }
                    }
                    rest = scan.bits.finish()?;
                    if single {
                        return Ok(());
                    }
                }
                marker::END => break,
                marker::APPLICATION.. => {}
                // The library would use tables that the first scan did not have for all of them.
                marker::QUANTITIES => return Err(Foreign),
                _ => {
                    if !tables.update(marker, content)? {
                        return Err(Foreign);
                    }
                }
            }
        }
        // Where something is missing the library guesses it.
        if planes.iter().flat_map(|plane| &plane.unknown).any(|unknown| *unknown != Some(0)) {
            return Err(Foreign);
        }
        for plane in planes {
            plane.transform(0);
        }
        Ok(())
    }
}
