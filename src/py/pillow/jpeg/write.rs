//! From pixels to a JPEG file: `JpegEncode.c`, `jcsample.c`, `jcdctmgr.c` and `jchuff.c`.

use super::dct::{self, Block};
use super::{Codes, NATURAL, marker};
use crate::py::pillow::raster::{Mode, Raster, vectorised};
use num_traits::AsPrimitive;

/// The largest width and height that the library writes.
const LARGEST: usize = 65500;

/// The tables of Annex K of the standard, which `quality` scales.
const QUANTITIES: [[u16; 64]; 2] = [
    [
        16, 11, 10, 16, 24, 40, 51, 61, 12, 12, 14, 19, 26, 58, 60, 55, 14, 13, 16, 24, 40, 57, 69, 56, 14, 17, 22, 29,
        51, 87, 80, 62, 18, 22, 37, 56, 68, 109, 103, 77, 24, 35, 55, 64, 81, 104, 113, 92, 49, 64, 78, 87, 103, 121,
        120, 101, 72, 92, 95, 98, 112, 100, 103, 99,
    ],
    [
        17, 18, 24, 47, 99, 99, 99, 99, 18, 21, 26, 66, 99, 99, 99, 99, 24, 26, 56, 99, 99, 99, 99, 99, 47, 66, 99, 99,
        99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
        99, 99, 99, 99, 99, 99, 99, 99,
    ],
];

/// How many codes of each length the standard's tables have, for brightness and for differences.
const FIRST_COUNTS: [[u8; 16]; 2] =
    [[0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0], [0, 3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0]];
const OTHER_COUNTS: [[u8; 16]; 2] =
    [[0, 2, 1, 3, 3, 2, 4, 3, 5, 5, 4, 4, 0, 0, 1, 125], [0, 2, 1, 2, 4, 4, 3, 4, 7, 5, 4, 4, 0, 1, 2, 119]];

/// The symbols of the codes for the coefficients after the first one, as hexadecimal digits.
const OTHER_SYMBOLS: [&str; 2] = [
    "01020300041105122131410613516107227114328191a1082342b1c11552d1f02433627282090a161718191a25262728292a3435363738\
     393a434445464748494a535455565758595a636465666768696a737475767778797a838485868788898a92939495969798999aa2a3a4a5\
     a6a7a8a9aab2b3b4b5b6b7b8b9bac2c3c4c5c6c7c8c9cad2d3d4d5d6d7d8d9dae1e2e3e4e5e6e7e8e9eaf1f2f3f4f5f6f7f8f9fa",
    "000102031104052131061241510761711322328108144291a1b1c109233352f0156272d10a162434e125f11718191a262728292a353637\
     38393a434445464748494a535455565758595a636465666768696a737475767778797a82838485868788898a92939495969798999aa2a3\
     a4a5a6a7a8a9aab2b3b4b5b6b7b8b9bac2c3c4c5c6c7c8c9cad2d3d4d5d6d7d8d9dae2e3e4e5e6e7e8e9eaf2f3f4f5f6f7f8f9fa",
];

/// The keyword arguments of `Image.save` that matter to JPEG files.
#[derive(Debug, Default)]
pub struct Options {
    pub quality: Option<i64>,
    /// How many pixels in each direction share the differences of their colour.
    pub sampling: Option<(usize, usize)>,
    pub optimize: bool,
    /// The dots in an inch across and down.
    pub dots: Option<(u16, u16)>,
    /// Segments, each of them a marker and what it holds.
    pub segments: Vec<(u8, Vec<u8>)>,
}

/// The segments for a colour profile, which may need several.
pub fn profile(profile: &[u8]) -> Option<Vec<(u8, Vec<u8>)>> {
    let parts = profile.chunks(65519);
    let count = u8::try_from(parts.len()).ok()?;
    let part = |(number, part): (u8, &[u8])| (marker::PROFILE, [super::ICC, &[number, count], part].concat());
    Some((1..=count).zip(parts).map(part).collect())
}

// ------------------------------------------------------------------ codes

/// The code of each symbol with its length, which is zero for one without.
type Encoding = [(u32, u32); 256];

impl Codes {
    fn encoding(&self) -> Encoding {
        let mut encoding = [(0, 0); 256];
        let lengths = (1_u32..).zip(self.counts).flat_map(|(length, count)| std::iter::repeat_n(length, count.into()));
        let (mut code, mut last) = (0_u32, 0_u32);
        for (length, symbol) in lengths.zip(&self.symbols) {
            code = code.wrapping_shl(length.wrapping_sub(last));
            last = length;
            if let Some(entry) = encoding.get_mut(usize::from(*symbol)) {
                *entry = (code, length);
            }
            code = code.wrapping_add(1);
        }
        encoding
    }

    /// The tables of the standard for brightness or differences.
    fn standard(kind: usize) -> Option<[Self; 2]> {
        let digits: Vec<u8> = OTHER_SYMBOLS.get(kind)?.bytes().collect();
        let symbol = |[high, low]: &[u8; 2]| {
            let digit = |digit: u8| char::from(digit).to_digit(16).map(AsPrimitive::<u8>::as_);
            Some(digit(*high)? << 4 | digit(*low)?)
        };
        let symbols = digits.as_chunks().0.iter().map(symbol).collect::<Option<_>>()?;
        Some([
            Self { counts: *FIRST_COUNTS.get(kind)?, symbols: (0..12).collect() },
            Self { counts: *OTHER_COUNTS.get(kind)?, symbols },
        ])
    }

    /// The best codes for symbols that are used this often: `jpeg_gen_optimal_table`.
    fn best(uses: &[u32; 256]) -> Option<Self> {
        /// Symbols whose codes start the same way.
        struct Branch {
            uses: u64,
            /// The symbols by their place among the used ones.
            symbols: Vec<usize>,
        }
        let present: Vec<(u8, u32)> = (0..=255).zip(uses.iter().copied()).filter(|(_, uses)| *uses > 0).collect();
        // One more symbol makes sure that no code has ones only.
        let all = present.iter().map(|(_, uses)| *uses).chain([1]).enumerate();
        let mut branches: Vec<Option<Branch>> =
            all.map(|(at, uses)| Some(Branch { uses: uses.into(), symbols: vec![at] })).collect();
        let mut lengths = vec![0_usize; branches.len()];
        for _ in 0..present.len() {
            // Of those used as often, the last one comes first.
            let mut rarest = || {
                let known = branches.iter().enumerate().rev();
                let known = known.filter_map(|(at, branch)| branch.as_ref().map(|branch| (branch.uses, at)));
                let (_, at) = known.min_by_key(|(uses, _)| *uses)?;
                branches.get_mut(at)?.take().map(|branch| (at, branch))
            };
            let ((at, mut branch), (_, other)) = (rarest()?, rarest()?);
            branch.uses = branch.uses.checked_add(other.uses)?;
            branch.symbols.extend(other.symbols);
            for symbol in &branch.symbols {
                let length = lengths.get_mut(*symbol)?;
                *length = length.checked_add(1)?;
            }
            *branches.get_mut(at)? = Some(branch);
        }
        let mut counts = [0_u8; 33];
        for length in &lengths {
            let count = counts.get_mut(*length)?;
            *count = count.checked_add(1)?;
        }
        shorten(&mut counts)?;
        let mut order: Vec<(usize, u8)> =
            lengths.iter().copied().zip(present.iter().map(|(symbol, _)| *symbol)).collect();
        order.sort_by_key(|(length, _)| *length);
        let symbols = order.into_iter().map(|(_, symbol)| symbol).collect();
        Some(Self { counts: *counts.get(1..)?.first_chunk()?, symbols })
    }
}

/// Changes how many codes there are of each length so that none has more than 16 bits, and takes the
/// one away that stands for nothing.
fn shorten(counts: &mut [u8; 33]) -> Option<()> {
    fn change(counts: &mut [u8; 33], length: usize, by: i8) -> Option<()> {
        let count = counts.get_mut(length)?;
        *count = count.checked_add_signed(by)?;
        Some(())
    }
    for length in (17..=32).rev() {
        while *counts.get(length)? > 0 {
            // Two codes become one, and a shorter one becomes two.
            let shorter = counts.get(..length.checked_sub(1)?)?.iter().rposition(|count| *count > 0)?;
            change(counts, length, -2)?;
            change(counts, length.checked_sub(1)?, 1)?;
            change(counts, shorter.checked_add(1)?, 2)?;
            change(counts, shorter, -1)?;
        }
    }
    let longest = counts.iter().rposition(|count| *count > 0)?;
    change(counts, longest, -1)
}

// ------------------------------------------------------------------ blocks

/// What takes the symbols of blocks, each with more bits after it.
trait Symbols {
    /// `others` says whether this is a symbol for a coefficient that is not the first one.
    fn add(&mut self, others: bool, symbol: usize, bits: u32, count: u32);
}

/// Counts the uses of each symbol, by whether it is for the first coefficient.
struct Counts([[u32; 256]; 2]);

impl Symbols for Counts {
    fn add(&mut self, others: bool, symbol: usize, _bits: u32, _count: u32) {
        if let Some(uses) = self.0.get_mut(usize::from(others)).and_then(|uses| uses.get_mut(symbol)) {
            *uses = uses.wrapping_add(1);
        }
    }
}

/// The bits of a scan, which go to `out` once there are enough.
struct Bits {
    out: Vec<u8>,
    buffer: u64,
    count: u32,
    /// Whether there was a symbol without a code.
    failed: bool,
}

/// Writes symbols by their codes.
struct Coded<'a>(&'a mut Bits, &'a [Encoding; 2]);

impl Symbols for Coded<'_> {
    #[inline]
    fn add(&mut self, others: bool, symbol: usize, bits: u32, count: u32) {
        let encoding = if others { &self.1[1] } else { &self.1[0] };
        let (code, length) = encoding.get(symbol).copied().unwrap_or((0, 0));
        self.0.failed |= length == 0;
        self.0.put(code.wrapping_shl(count) | bits, length.wrapping_add(count));
    }
}

impl Bits {
    /// Adds at most 32 bits.
    #[inline]
    fn put(&mut self, bits: u32, count: u32) {
        self.buffer = self.buffer.wrapping_shl(count) | u64::from(bits);
        self.count = self.count.wrapping_add(count);
        if self.count < 32 {
            return;
        }
        self.count = self.count.wrapping_sub(32);
        let word: u32 = self.buffer.wrapping_shr(self.count).as_();
        if word & !word.wrapping_add(0x0101_0101) & 0x8080_8080 == 0 {
            self.out.extend_from_slice(&word.to_be_bytes());
        } else {
            word.to_be_bytes().into_iter().for_each(|byte| self.put_byte(byte));
        }
    }

    /// A zero keeps 0xFF from starting a marker.
    fn put_byte(&mut self, byte: u8) {
        self.out.push(byte);
        if byte == 0xFF {
            self.out.push(0);
        }
    }

    /// Fills the last byte with ones.
    fn finish(&mut self) {
        while self.count > 0 {
            let missing = 8_u32.saturating_sub(self.count);
            let ones = 1_u64.wrapping_shl(missing).wrapping_sub(1);
            self.buffer = self.buffer.wrapping_shl(missing) | ones;
            self.count = self.count.wrapping_add(missing).wrapping_sub(8);
            self.put_byte(self.buffer.wrapping_shr(self.count).as_());
        }
    }
}

/// How many bits a coefficient needs, and which.
#[inline]
const fn magnitude(value: i32) -> (u32, u32) {
    let count = 32_u32.wrapping_sub(value.unsigned_abs().leading_zeros());
    let bits = value.wrapping_sub(if value < 0 { 1 } else { 0 }).cast_unsigned();
    (bits & 1_u32.wrapping_shl(count).wrapping_sub(1), count)
}

/// Gives the symbols of a block to `out`. `last` is the first coefficient of the one before.
#[inline]
fn symbols(block: &Block, last: i16, out: &mut impl Symbols) {
    let (bits, count) = magnitude(i32::from(block[0]).wrapping_sub(last.into()));
    out.add(false, count.as_(), bits, count);
    let present = block.iter().rev().fold(0_u64, |present, value| present << 1 | u64::from(*value != 0));
    let mut present = present & !1;
    let mut before = 0_u32;
    while present != 0 {
        let at = present.trailing_zeros();
        present &= present.wrapping_sub(1);
        let mut zeros = at.wrapping_sub(before).wrapping_sub(1);
        before = at;
        while zeros > 15 {
            out.add(true, 0xF0, 0, 0);
            zeros = zeros.wrapping_sub(16);
        }
        let value = block.get(AsPrimitive::<usize>::as_(at)).copied().unwrap_or(0);
        let (bits, count) = magnitude(value.into());
        out.add(true, (zeros << 4 | count).as_(), bits, count);
    }
    if before < 63 {
        out.add(true, 0, 0, 0);
    }
}

/// A table to divide coefficients by, for which they are multiplied and shifted instead.
struct Divisors {
    /// In the natural order.
    quantities: [u16; 64],
    factors: [u16; 64],
    halves: [u16; 64],
    shifts: [u32; 64],
}

impl Divisors {
    fn new(kind: usize, quality: i64) -> Option<Self> {
        let quality: i32 = quality.clamp(1, 100).as_();
        let scale =
            if quality < 50 { 5000_i32.checked_div(quality)? } else { 200_i32.wrapping_sub(quality.wrapping_mul(2)) };
        let scaled = |entry: u16| -> u16 {
            i32::from(entry).wrapping_mul(scale).wrapping_add(50).wrapping_div(100).clamp(1, 255).as_()
        };
        let quantities = QUANTITIES.get(kind)?.map(scaled);
        let parts = quantities.map(|quantity| {
            // The coefficients are eight times too large.
            let divisor = u32::from(quantity).wrapping_mul(8);
            let bits = divisor.checked_ilog2().unwrap_or(0).wrapping_add(16);
            let whole = 1_u32.wrapping_shl(bits);
            let factor = whole.checked_div(divisor).unwrap_or(0);
            let rest = whole.checked_rem(divisor).unwrap_or(0);
            let half = divisor >> 1;
            match rest {
                0 => (factor >> 1, half, bits.wrapping_sub(1)),
                _ if rest <= half => (factor, half.wrapping_add(1), bits),
                _ => (factor.wrapping_add(1), half, bits),
            }
        });
        Some(Self {
            quantities,
            factors: parts.map(|(factor, ..)| factor.as_()),
            halves: parts.map(|(_, half, _)| half.as_()),
            shifts: parts.map(|(.., shift)| shift),
        })
    }

    /// The coefficients of samples as the file has them, in its order.
    #[inline]
    fn block(&self, samples: &Block) -> Block {
        let mut block = dct::forward(samples);
        let parts = self.factors.iter().zip(&self.halves).zip(&self.shifts);
        for (value, ((factor, half), shift)) in block.iter_mut().zip(parts) {
            let sum = u32::from(value.unsigned_abs().wrapping_add(*half));
            let size: i16 = sum.wrapping_mul((*factor).into()).wrapping_shr(*shift).as_();
            *value = if *value < 0 { size.wrapping_neg() } else { size };
        }
        NATURAL.map(|place| block.get(usize::from(place)).copied().unwrap_or(0))
    }
}

// ------------------------------------------------------------------ images

/// A row of units of one component, with a row of samples after the other.
struct Strip {
    /// How many blocks a unit has of it.
    across: usize,
    down: usize,
    stride: usize,
    /// How many blocks of it the image has in each direction.
    blocks: (usize, usize),
    samples: Vec<u8>,
}

struct Writer<'a> {
    image: &'a Raster,
    strips: Vec<Strip>,
    /// How many pixels in each direction a unit has, divided by eight.
    factors: (usize, usize),
    /// How many units there are in each direction.
    units: (usize, usize),
    divisors: [Divisors; 2],
    /// Rows of the differences before pixels share them.
    differences: [Vec<u8>; 2],
}

/// The brightness of a colour, and its differences to blue and red.
#[inline]
fn differences([red, green, blue]: [u8; 3]) -> [u8; 3] {
    let [red, green, blue] = [red, green, blue].map(i32::from);
    let mixed = |a: i32, b: i32, c: i32, base: i32| -> u8 {
        let sum = red.wrapping_mul(a).wrapping_add(green.wrapping_mul(b)).wrapping_add(blue.wrapping_mul(c));
        (sum.wrapping_add(base) >> 16).as_()
    };
    let middle = (128 << 16) + (1 << 15) - 1;
    [mixed(19595, 38470, 7471, 1 << 15), mixed(-11059, -21709, 32768, middle), mixed(32768, -27439, -5329, middle)]
}

/// Repeats the last sample of a row after `width` of them.
fn extend(row: &mut [u8], width: usize) {
    let last = row.get(width.wrapping_sub(1)).copied().unwrap_or(0);
    row.get_mut(width..).unwrap_or_default().fill(last);
}

/// Makes one sample of those of `rows` for each of its own.
#[inline]
fn shrink(first: &[u8], second: Option<&[u8]>, out: &mut [u8]) {
    let sum = |[a, b]: &[u8; 2]| u16::from(*a).wrapping_add((*b).into());
    // Halves are rounded up and down in turn.
    if let Some(second) = second {
        let pairs = first.as_chunks::<2>().0.iter().zip(second.as_chunks::<2>().0).zip([1, 2].into_iter().cycle());
        for (to, ((first, second), half)) in out.iter_mut().zip(pairs) {
            *to = (sum(first).wrapping_add(sum(second)).wrapping_add(half) >> 2).as_();
        }
    } else {
        for (to, (pair, half)) in out.iter_mut().zip(first.as_chunks::<2>().0.iter().zip([0, 1].into_iter().cycle())) {
            *to = (sum(pair).wrapping_add(half) >> 1).as_();
        }
    }
}

impl<'a> Writer<'a> {
    fn new(image: &'a Raster, factors: (usize, usize), quality: i64) -> Option<Self> {
        let units = |length: usize, factor: usize| Some(length.div_ceil(factor.checked_mul(8)?));
        let units = (units(image.width, factors.0)?, units(image.height, factors.1)?);
        let strip = |(across, down): (usize, usize)| {
            let stride = units.0.checked_mul(across)?.checked_mul(8)?;
            let samples = vec![0; stride.checked_mul(down)?.checked_mul(8)?];
            let own =
                |length: usize, own: usize, most: usize| Some(length.checked_mul(own)?.div_ceil(most.checked_mul(8)?));
            let blocks = (own(image.width, across, factors.0)?, own(image.height, down, factors.1)?);
            Some(Strip { across, down, stride, blocks, samples })
        };
        let kinds = if image.mode == Mode::Rgb { vec![factors, (1, 1), (1, 1)] } else { vec![factors] };
        let strips = kinds.into_iter().map(strip).collect::<Option<Vec<_>>>()?;
        let shared = strips.first().map_or(0, |strip| strip.samples.len());
        Some(Self {
            image,
            strips,
            factors,
            units,
            divisors: [Divisors::new(0, quality)?, Divisors::new(1, quality)?],
            differences: [vec![0; shared], vec![0; shared]],
        })
    }

    /// Fills the strips with the samples of a row of units.
    fn fill(&mut self, row: usize) {
        let (width, stride) = (self.image.width, self.image.stride());
        let lines = self.factors.1.wrapping_mul(8);
        let first = row.wrapping_mul(lines);
        let rest = self.image.data.get(first.wrapping_mul(stride)..).unwrap_or_default();
        let [brightness, others @ ..] = &mut self.strips[..] else { return };
        let line = brightness.stride;
        let rows = rest.chunks_exact(stride).take(lines);
        let count = rows.len();
        if let [blue, red] = others {
            let [blues, reds] = &mut self.differences;
            let outs = brightness.samples.chunks_exact_mut(line).zip(blues.chunks_exact_mut(line));
            for (pixels, ((ones, blues), reds)) in rows.zip(outs.zip(reds.chunks_exact_mut(line))) {
                vectorised(|| {
                    let outs = ones.iter_mut().zip(blues.iter_mut()).zip(reds.iter_mut());
                    for (pixel, ((one, blue), red)) in pixels.as_chunks::<3>().0.iter().zip(outs) {
                        [*one, *blue, *red] = differences(*pixel);
                    }
                });
                for row in [ones, blues, reds] {
                    extend(row, width);
                }
            }
            let last = count.div_ceil(self.factors.1).wrapping_sub(1);
            for (strip, all) in [(blue, &*blues), (red, &*reds)] {
                let row = |at: usize| {
                    let start = at.min(count.wrapping_sub(1)).wrapping_mul(line);
                    all.get(start..start.wrapping_add(line)).unwrap_or_default()
                };
                for (at, out) in strip.samples.chunks_exact_mut(strip.stride).enumerate() {
                    let at = at.min(last).wrapping_mul(self.factors.1);
                    match self.factors {
                        (1, _) => out.copy_from_slice(row(at)),
                        (_, 1) => vectorised(|| shrink(row(at), None, out)),
                        _ => vectorised(|| shrink(row(at), Some(row(at.wrapping_add(1))), out)),
                    }
                }
            }
        } else {
            let black = self.image.mode == Mode::Bit;
            for (pixels, out) in rows.zip(brightness.samples.chunks_exact_mut(line)) {
                for (to, from) in out.iter_mut().zip(pixels) {
                    *to = if black && *from != 0 { 255 } else { *from };
                }
                extend(out, width);
            }
        }
        // The last row of the image goes on below it.
        let end = count.wrapping_mul(line).min(brightness.samples.len());
        let (above, below) = brightness.samples.split_at_mut(end);
        let last = above.get(end.wrapping_sub(line)..).unwrap_or_default();
        below.chunks_exact_mut(line).for_each(|row| row.copy_from_slice(last));
    }

    /// Adds the blocks of a row of units, in the order of the file.
    #[inline]
    fn blocks(&self, row: usize, out: &mut Vec<Block>) {
        for unit in 0..self.units.0 {
            for (index, strip) in self.strips.iter().enumerate() {
                let divisors = if index == 0 { &self.divisors[0] } else { &self.divisors[1] };
                for y in 0..strip.down {
                    let below = row.wrapping_mul(strip.down).wrapping_add(y) >= strip.blocks.1;
                    for x in 0..strip.across {
                        let column = unit.wrapping_mul(strip.across).wrapping_add(x);
                        if below || column >= strip.blocks.0 {
                            // One outside of the image is as flat as can be.
                            let mut block = [0; 64];
                            block[0] = out.last().map_or(0, |last| last[0]);
                            out.push(block);
                            continue;
                        }
                        let start = y.wrapping_mul(strip.stride).wrapping_add(column).wrapping_mul(8);
                        let mut samples = [0; 64];
                        let from = strip.samples.get(start..);
                        let rows = from.unwrap_or_default().chunks(strip.stride);
                        for (to, from) in samples.as_chunks_mut::<8>().0.iter_mut().zip(rows) {
                            if let Some(from) = from.first_chunk::<8>() {
                                *to = from.map(|sample| i16::from(sample).wrapping_sub(128));
                            }
                        }
                        out.push(divisors.block(&samples));
                    }
                }
            }
        }
    }

    /// Which component each block of a unit belongs to.
    fn members(&self) -> Vec<usize> {
        let count = |strip: &Strip| strip.across.wrapping_mul(strip.down);
        self.strips.iter().enumerate().flat_map(|(at, strip)| std::iter::repeat_n(at, count(strip))).collect()
    }
}

/// Calls `take` for each block with its component and the first coefficient of the one before.
fn walk(blocks: &[Block], members: &[usize], last: &mut [i16; 3], mut take: impl FnMut(&Block, usize, i16)) {
    for (block, member) in blocks.iter().zip(members.iter().cycle()) {
        if let Some(last) = last.get_mut(*member) {
            take(block, *member, std::mem::replace(last, block[0]));
        }
    }
}

fn put(out: &mut Vec<u8>, marker: u8, content: &[u8]) -> Option<()> {
    out.extend_from_slice(&[0xFF, marker]);
    out.extend_from_slice(&u16::try_from(content.len().checked_add(2)?).ok()?.to_be_bytes());
    out.extend_from_slice(content);
    Some(())
}

/// The image as a JPEG file.
pub fn write(image: &Raster, options: &Options) -> Option<Vec<u8>> {
    let colours = match image.mode {
        Mode::Bit | Mode::Grey => 1,
        Mode::Rgb => 3,
        _ => return None,
    };
    let side = |length: usize| u16::try_from(length).ok().filter(|_| (1..=LARGEST).contains(&length));
    let (width, height) = (side(image.width)?, side(image.height)?);
    let quality = options.quality.unwrap_or(75);
    // The only component there is has no other to share with, but its factors are written.
    let named = options.sampling.unwrap_or(if colours == 1 { (1, 1) } else { (2, 2) });
    let mut writer = Writer::new(image, if colours == 1 { (1, 1) } else { named }, quality)?;

    let mut out = Vec::with_capacity(image.data.len() >> 3);
    out.extend_from_slice(&[0xFF, marker::START]);
    let (unit, (x, y)) = options.dots.map_or((0, (1, 1)), |dots| (1, dots));
    let start = [b"JFIF\0\x01\x01", &[unit][..], &x.to_be_bytes(), &y.to_be_bytes(), &[0, 0]].concat();
    put(&mut out, marker::APPLICATION, &start)?;
    for (marker, content) in &options.segments {
        put(&mut out, *marker, content)?;
    }
    for (kind, divisors) in (0..).zip(&writer.divisors).take(colours) {
        let entries = NATURAL.iter().filter_map(|place| divisors.quantities.get(usize::from(*place)));
        let table: Vec<u8> = std::iter::once(kind).chain(entries.map(|entry| (*entry).as_())).collect();
        put(&mut out, marker::QUANTITIES, &table)?;
    }
    let factors: u8 = (named.0.wrapping_shl(4) | named.1).as_();
    let [[high, low], [left, right]] = [height.to_be_bytes(), width.to_be_bytes()];
    let mut frame = vec![8, high, low, left, right, colours.as_(), 1, factors, 0];
    let mut scan = vec![colours.as_(), 1, 0];
    if colours == 3 {
        frame.extend_from_slice(&[2, 0x11, 1, 3, 0x11, 1]);
        scan.extend_from_slice(&[2, 0x11, 3, 0x11]);
    }
    scan.extend_from_slice(&[0, 63, 0]);
    put(&mut out, marker::BASELINE, &frame)?;
    write_scan(&mut writer, &scan, options.optimize, out)
}

/// Writes the codes, the scan and the end of the file after `out`.
fn write_scan(writer: &mut Writer<'_>, scan: &[u8], optimize: bool, mut out: Vec<u8>) -> Option<Vec<u8>> {
    let members = writer.members();
    let kinds = writer.strips.len().min(2);
    let kind = |member: usize| member.min(1);
    let row = writer.units.0.checked_mul(members.len())?;
    let mut blocks = Vec::with_capacity(if optimize { row.checked_mul(writer.units.1)? } else { row });
    let mut codes = (0..kinds).map(Codes::standard).collect::<Option<Vec<_>>>()?;
    if optimize {
        for row in 0..writer.units.1 {
            writer.fill(row);
            vectorised(|| writer.blocks(row, &mut blocks));
        }
        let mut counts = [Counts([[0; 256]; 2]), Counts([[0; 256]; 2])];
        walk(&blocks, &members, &mut [0; 3], |block, member, last| {
            if let Some(counts) = counts.get_mut(kind(member)) {
                symbols(block, last, counts);
            }
        });
        for (codes, Counts([first, others])) in codes.iter_mut().zip(&counts) {
            *codes = [Codes::best(first)?, Codes::best(others)?];
        }
    }
    for (number, codes) in (0..).zip(&codes) {
        for (table, codes) in [0, 0x10].into_iter().zip(codes) {
            let content = [&[table | number][..], &codes.counts, &codes.symbols].concat();
            put(&mut out, marker::CODES, &content)?;
        }
    }
    put(&mut out, marker::SCAN, scan)?;

    let encodings: Vec<[Encoding; 2]> = codes.iter().map(|codes| codes.each_ref().map(Codes::encoding)).collect();
    let mut bits = Bits { out, buffer: 0, count: 0, failed: false };
    let mut last = [0; 3];
    let mut code = |blocks: &[Block], bits: &mut Bits| {
        walk(blocks, &members, &mut last, |block, member, last| {
            if let Some(encoding) = encodings.get(kind(member)) {
                symbols(block, last, &mut Coded(bits, encoding));
            }
        });
    };
    if optimize {
        code(&blocks, &mut bits);
    } else {
        for row in 0..writer.units.1 {
            blocks.clear();
            writer.fill(row);
            vectorised(|| writer.blocks(row, &mut blocks));
            code(&blocks, &mut bits);
        }
    }
    bits.finish();
    bits.out.extend_from_slice(&[0xFF, marker::END]);
    (!bits.failed).then_some(bits.out)
}
