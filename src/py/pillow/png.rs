//! PNG files: `PngImagePlugin.py`, `ZipDecode.c` and `ZipEncode.c`. zlib-rs is a port of the
//! zlib-ng that Pillow's own builds have, and compresses to the same bytes.

use super::raster::{Mode, Palette, Raster, vectorised};
use crate::py::value::Value;
use num_traits::AsPrimitive;
use zlib_rs::{Deflate, DeflateConfig, DeflateFlush, Inflate, InflateFlush, Method, Status, Strategy};

const SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

/// How much of an image is decompressed at once: little enough to stay in the second cache.
const PART: usize = 1 << 17;

/// The most that Pillow decompresses of a text or colour profile.
const TEXT_LIMIT: usize = 1 << 20;

/// What the chunks before the pixels say.
#[derive(Debug, Clone)]
pub struct Header {
    pub mode: Mode,
    pub width: usize,
    pub height: usize,
    depth: u8,
    /// The samples of a pixel in the file.
    samples: usize,
    /// The colours of an image that has indexes to them, and how many of them the file has.
    pub palette: Option<(Box<Palette>, usize)>,
    pub info: Info,
    /// Where the chunk of the first pixels starts.
    pixels: usize,
}

/// `Image.info`.
#[derive(Debug, Clone, Default)]
pub struct Info {
    pub entries: Vec<(String, Value)>,
    /// Whether there is something in it that has no equivalent here.
    pub opaque: bool,
}

#[derive(Debug)]
pub enum Problem {
    /// The file goes on after what was given.
    Short,
    /// It is broken, or needs what is not ported.
    Foreign,
}

use Problem::{Foreign, Short};

fn number(data: &[u8]) -> Option<(u32, &[u8])> {
    data.split_first_chunk().map(|(number, rest)| (u32::from_be_bytes(*number), rest))
}

fn short(data: &[u8]) -> Option<i64> {
    data.first_chunk().map(|number| u16::from_be_bytes(*number).into())
}

/// The parts of a chunk.
struct Chunk<'a> {
    name: [u8; 4],
    content: &'a [u8],
    checksum: u32,
    /// What follows it.
    rest: &'a [u8],
}

impl<'a> Chunk<'a> {
    fn new(data: &'a [u8]) -> Result<Self, Problem> {
        let (length, data) = number(data).ok_or(Short)?;
        let (name, data) = data.split_first_chunk().ok_or(Short)?;
        let (content, data) = data.split_at_checked(length.as_()).ok_or(Short)?;
        let (checksum, rest) = number(data).ok_or(Short)?;
        Ok(Self { name: *name, content, checksum, rest })
    }
}

fn checksum(name: [u8; 4], content: &[u8]) -> u32 {
    let mut hasher = crc32fast::Hasher::new();
    hasher.update(&name);
    hasher.update(content);
    hasher.finalize()
}

/// `data` decompressed, if it is whole and at most `limit` bytes.
fn inflated(data: &[u8], limit: usize) -> Option<Vec<u8>> {
    miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(data, limit).ok()
}

fn latin(bytes: &[u8]) -> String {
    bytes.iter().copied().map(char::from).collect()
}

impl Info {
    fn set(&mut self, name: &str, value: Value) {
        match self.entries.iter_mut().find(|(known, _)| known == name) {
            Some((_, old)) => *old = value,
            None => self.entries.push((name.into(), value)),
        }
    }

    /// Adds what a chunk says that holds neither pixels nor colours.
    fn add(&mut self, name: [u8; 4], data: &[u8], mode: Mode) -> Option<()> {
        let hundred_thousandths = |data| number(data).map(|(value, _)| f64::from(value) / 100_000.0);
        match &name {
            b"tRNS" => {
                let clear = match mode {
                    // One transparent colour is given by its index.
                    Mode::Palette if data.iter().filter(|alpha| **alpha != 255).count() == 1 && data.contains(&0) => {
                        Value::Int(data.iter().position(|alpha| *alpha == 0)?.as_())
                    }
                    Mode::Palette => Value::Bytes(data.into()),
                    Mode::Bit => Value::Int(if short(data)? == 0 { 0 } else { 255 }),
                    Mode::Grey => Value::Int(short(data)?),
                    Mode::Rgb => {
                        let band = |at: usize| data.get(at..).and_then(short).map(Value::Int);
                        Value::tuple(vec![band(0)?, band(2)?, band(4)?])
                    }
                    _ => return Some(()),
                };
                self.set("transparency", clear);
            }
            b"gAMA" => self.set("gamma", Value::new_float(hundred_thousandths(data)?)),
            b"cHRM" => {
                let values = data.get(..32)?.as_chunks::<4>().0.iter().filter_map(|value| hundred_thousandths(value));
                self.set("chromaticity", Value::tuple(values.map(Value::new_float).collect()));
            }
            b"sRGB" => self.set("srgb", Value::Int((*data.first()?).into())),
            b"pHYs" => {
                let ((x, rest), unit) = (number(data)?, *data.get(8)?);
                let y = number(rest)?.0;
                match unit {
                    1 => {
                        let inches = |dots: u32| Value::new_float(f64::from(dots) * 0.0254);
                        self.set("dpi", Value::pair(inches(x), inches(y)));
                    }
                    0 => self.set("aspect", Value::pair(Value::Int(x.into()), Value::Int(y.into()))),
                    _ => {}
                }
            }
            b"iCCP" => {
                let end = memchr::memchr(0, data)?;
                let (0, profile) = data.get(end.checked_add(1)?..)?.split_first()? else { return None };
                self.set("icc_profile", Value::Bytes(inflated(profile, TEXT_LIMIT)?.into()));
            }
            b"tEXt" | b"zTXt" => {
                let end = memchr::memchr(0, data)?;
                let (key, text) = (data.get(..end)?, data.get(end.checked_add(1)?..)?);
                let unpacked;
                let text = if name == *b"zTXt" {
                    let (0, text) = text.split_first()? else { return None };
                    unpacked = inflated(text, TEXT_LIMIT)?;
                    &unpacked
                } else {
                    text
                };
                if key == b"exif" {
                    return None;
                }
                if !key.is_empty() {
                    self.set(&latin(key), Value::string(latin(text)));
                }
            }
            // Text that knows its language, or the settings of a camera.
            b"iTXt" | b"eXIf" => self.opaque = true,
            // Animations, and what is out of place.
            b"acTL" | b"fcTL" | b"fdAT" | b"IHDR" | b"PLTE" | b"IEND" if name != *b"PLTE" || mode == Mode::Palette => {
                return None;
            }
            _ => {}
        }
        Some(())
    }
}

/// Reads what comes before the pixels. `data` may be only the start of the file.
pub fn header(data: &[u8]) -> Result<Header, Problem> {
    let mut rest = data.strip_prefix(SIGNATURE).ok_or(Foreign)?;
    let start = Chunk::new(rest)?;
    let (width, sizes) = number(start.content).ok_or(Foreign)?;
    let (height, format) = number(sizes).ok_or(Foreign)?;
    // Neither other methods nor interlaced pixels.
    let &[depth, colours, 0, 0, 0] = format else { return Err(Foreign) };
    let (mode, samples) = match (depth, colours) {
        (1, 0) => (Mode::Bit, 1),
        (2 | 4 | 8, 0) => (Mode::Grey, 1),
        (8 | 16, 2) => (Mode::Rgb, 3),
        (1 | 2 | 4 | 8, 3) => (Mode::Palette, 1),
        (8, 4) => (Mode::GreyAlpha, 2),
        (8 | 16, 6) => (Mode::Rgba, 4),
        _ => return Err(Foreign),
    };
    if &start.name != b"IHDR" || start.checksum != checksum(start.name, start.content) || width == 0 || height == 0 {
        return Err(Foreign);
    }
    let (width, height) = (width.as_(), height.as_());
    let mut header = Header { mode, width, height, depth, samples, palette: None, info: Info::default(), pixels: 0 };
    rest = start.rest;
    // Of the pixels only the name of their chunk has to be there.
    while rest.get(4..8).ok_or(Short)? != b"IDAT" {
        let chunk = Chunk::new(rest)?;
        if chunk.checksum != checksum(chunk.name, chunk.content) {
            return Err(Foreign);
        }
        match &chunk.name {
            b"PLTE" if mode == Mode::Palette => {
                let (colours, []) = chunk.content.as_chunks::<3>() else { return Err(Foreign) };
                if colours.len() > 256 {
                    return Err(Foreign);
                }
                let mut palette = Box::new([[0, 0, 0, 255]; 256]);
                for (entry, [red, green, blue]) in palette.iter_mut().zip(colours) {
                    *entry = [*red, *green, *blue, 255];
                }
                header.palette = Some((palette, colours.len()));
            }
            name => header.info.add(*name, chunk.content, mode).ok_or(Foreign)?,
        }
        rest = chunk.rest;
    }
    header.pixels = data.len().saturating_sub(rest.len());
    Ok(header)
}

/// The compressed pixels, which may be in several chunks.
struct Pixels<'a> {
    chunk: &'a [u8],
    rest: &'a [u8],
}

impl Pixels<'_> {
    /// Goes to the next chunk if this one is used up. Returns whether there is something left.
    fn advance(&mut self) -> Result<bool, Problem> {
        while self.chunk.is_empty() {
            let next = Chunk::new(self.rest)?;
            if &next.name != b"IDAT" {
                return Ok(false);
            }
            (self.chunk, self.rest) = (next.content, next.rest);
        }
        Ok(true)
    }

    fn read(&mut self, inflate: &mut Inflate, mut out: &mut [u8]) -> Result<(), Problem> {
        while !out.is_empty() {
            if !self.advance()? {
                return Err(Foreign);
            }
            let (read, written) = (inflate.total_in(), inflate.total_out());
            let status = inflate.decompress(self.chunk, out, InflateFlush::NoFlush).map_err(|_| Foreign)?;
            let read: usize = inflate.total_in().wrapping_sub(read).as_();
            let written: usize = inflate.total_out().wrapping_sub(written).as_();
            self.chunk = self.chunk.get(read..).unwrap_or_default();
            out = out.get_mut(written..).unwrap_or_default();
            if !out.is_empty() && status == Status::StreamEnd || read == 0 && written == 0 {
                return Err(Foreign);
            }
        }
        Ok(())
    }
}

impl Header {
    /// The bits of a pixel in the file.
    fn bits(&self) -> usize {
        self.samples.saturating_mul(self.depth.into())
    }

    /// Reads the pixels of the file, and what its chunks after them add to `info`.
    pub fn pixels(&self, data: &[u8], info: &mut Info) -> Result<Raster, Problem> {
        let mut pixels = Pixels { chunk: &[], rest: data.get(self.pixels..).ok_or(Short)? };
        let stride = self.width.checked_mul(self.bits()).ok_or(Foreign)?.div_ceil(8);
        let line = stride.checked_add(1).ok_or(Foreign)?;
        let lines = PART.div_ceil(line).min(self.height);
        let mut part = vec![0; lines.checked_mul(line).ok_or(Foreign)?];
        let mut out = Raster { mode: self.mode, width: self.width, height: self.height, data: Vec::new() };
        out.data = vec![0; out.stride().checked_mul(self.height).ok_or(Foreign)?];
        let out_stride = out.stride();
        let mut inflate = Inflate::new(true, 15);
        let mut previous = vec![0; stride];
        let step = self.bits().div_ceil(8);
        for rows in out.data.chunks_mut(out_stride.saturating_mul(lines)) {
            let count = rows.len().div_ceil(out_stride);
            let part = part.get_mut(..count.saturating_mul(line)).unwrap_or_default();
            pixels.read(&mut inflate, part)?;
            let mut above = &previous[..];
            for (row, to) in part.chunks_exact_mut(line).zip(rows.chunks_exact_mut(out_stride)) {
                let (filter, row) = row.split_first_mut().ok_or(Foreign)?;
                unfilter(*filter, step, above, row).ok_or(Foreign)?;
                self.unpack(row, to);
                above = row;
            }
            let last = above.to_vec();
            previous = last;
        }
        // Whatever is left of the chunk, and what follows the pixels.
        let mut rest = pixels.rest;
        loop {
            let chunk = Chunk::new(rest)?;
            match &chunk.name {
                b"IEND" => return Ok(out),
                b"IDAT" => {}
                name => info.add(*name, chunk.content, self.mode).ok_or(Foreign)?,
            }
            rest = chunk.rest;
        }
    }

    /// Makes pixels of the samples of a row.
    fn unpack(&self, row: &[u8], out: &mut [u8]) {
        let depth = self.depth;
        if depth == 8 {
            out.copy_from_slice(row);
        } else if depth == 16 {
            for (to, from) in out.iter_mut().zip(row.iter().step_by(2)) {
                *to = *from;
            }
        } else {
            // Greys fill the whole range, indexes stay as they are.
            let most = 255_u8.wrapping_shr(8_u32.wrapping_sub(depth.into()));
            let scale = if self.mode == Mode::Palette { 1 } else { 255_u8.checked_div(most).unwrap_or(1) };
            for (to, byte) in out.chunks_mut(8_u8.checked_div(depth).unwrap_or(1).into()).zip(row) {
                let mut byte = *byte;
                for to in to {
                    byte = byte.rotate_left(depth.into());
                    *to = (byte & most).wrapping_mul(scale);
                }
            }
        }
    }
}

/// What the Paeth filter expects of a byte, given those left of it, above and above left.
#[inline]
fn paeth(left: u8, above: u8, corner: u8) -> u8 {
    let [a, b, c] = [left, above, corner].map(i16::from);
    let (by_above, by_corner) = (b.wrapping_sub(c), a.wrapping_sub(c));
    let near = by_above.wrapping_abs();
    let far = by_corner.wrapping_abs();
    let both = by_above.wrapping_add(by_corner).wrapping_abs();
    if near <= far && near <= both {
        left
    } else if far <= both {
        above
    } else {
        corner
    }
}

fn unfilter(filter: u8, step: usize, above: &[u8], row: &mut [u8]) -> Option<()> {
    match filter {
        0 => {}
        2 => vectorised(|| {
            for (byte, above) in row.iter_mut().zip(above) {
                *byte = byte.wrapping_add(*above);
            }
        }),
        1 | 3 | 4 => match step {
            1 => unfilter_pixels::<1>(filter, above, row),
            2 => unfilter_pixels::<2>(filter, above, row),
            3 => unfilter_pixels::<3>(filter, above, row),
            4 => unfilter_pixels::<4>(filter, above, row),
            6 => unfilter_pixels::<6>(filter, above, row),
            _ => unfilter_pixels::<8>(filter, above, row),
        },
        _ => return None,
    }
    Some(())
}

/// Undoes a filter that depends on the pixel to the left.
fn unfilter_pixels<const N: usize>(filter: u8, above: &[u8], row: &mut [u8]) {
    let mut left = [0; N];
    let mut corner = [0; N];
    let mean = |a: u8, b: u8| (a & b).wrapping_add((a ^ b) >> 1);
    for (pixel, above) in row.as_chunks_mut::<N>().0.iter_mut().zip(above.as_chunks::<N>().0) {
        for (((byte, left), above), corner) in pixel.iter_mut().zip(&mut left).zip(above).zip(&mut corner) {
            let expected = match filter {
                1 => *left,
                3 => mean(*left, *above),
                _ => paeth(*left, *above, *corner),
            };
            *byte = byte.wrapping_add(expected);
            *left = *byte;
            *corner = *above;
        }
    }
}

// ------------------------------------------------------------------ writing

/// The keyword arguments of `Image.save` that matter to PNG files.
pub struct Options {
    pub optimize: bool,
    pub level: i32,
    /// The dots in a metre across and down.
    pub dots: Option<(u32, u32)>,
    pub bits: usize,
    /// The content of the chunk `tRNS`.
    pub clear: Option<Vec<u8>>,
}

fn put(out: &mut Vec<u8>, name: [u8; 4], content: &[u8]) {
    out.extend_from_slice(&AsPrimitive::<u32>::as_(content.len()).to_be_bytes());
    out.extend_from_slice(&name);
    out.extend_from_slice(content);
    out.extend_from_slice(&checksum(name, content).to_be_bytes());
}

/// How many bits an image with this many colours has for each pixel.
pub const fn index_bits(colours: usize) -> u8 {
    match colours {
        0..=2 => 1,
        3..=4 => 2,
        5..=16 => 4,
        _ => 8,
    }
}

/// The image as a PNG file.
pub fn write(image: &Raster, palette: Option<(&Palette, usize)>, options: &Options) -> Option<Vec<u8>> {
    let colours = palette.map_or(0, |(_, colours)| colours).min(1_usize.checked_shl(options.bits.as_())?).clamp(1, 256);
    let (depth, kind) = match image.mode {
        Mode::Bit => (1, 0),
        Mode::Grey => (8, 0),
        Mode::GreyAlpha => (8, 4),
        Mode::Rgb => (8, 2),
        Mode::Rgba => (8, 6),
        Mode::Palette => (index_bits(colours), 3),
        Mode::GreyScaled | Mode::RgbaScaled => return None,
    };
    let mut out = Vec::with_capacity(image.data.len() >> 2);
    out.extend_from_slice(SIGNATURE);
    let mut start = Vec::with_capacity(13);
    start.extend_from_slice(&u32::try_from(image.width).ok()?.to_be_bytes());
    start.extend_from_slice(&u32::try_from(image.height).ok()?.to_be_bytes());
    start.extend_from_slice(&[depth, kind, 0, 0, 0]);
    put(&mut out, *b"IHDR", &start);
    if image.mode == Mode::Palette {
        let entries = palette.map_or(&[][..], |(palette, known)| palette.get(..known).unwrap_or_default());
        let mut content: Vec<u8> =
            entries.iter().take(colours).flat_map(|[red, green, blue, _]| [*red, *green, *blue]).collect();
        if content.is_empty() {
            content = vec![0; 3];
        }
        put(&mut out, *b"PLTE", &content);
    }
    if let Some(clear) = &options.clear {
        let limit = if image.mode == Mode::Palette { colours } else { usize::MAX };
        put(&mut out, *b"tRNS", clear.get(..limit).unwrap_or(clear));
    }
    if let Some((x, y)) = options.dots {
        let mut content = x.to_be_bytes().to_vec();
        content.extend_from_slice(&y.to_be_bytes());
        content.push(1);
        put(&mut out, *b"pHYs", &content);
    }
    write_pixels(image, depth, options, &mut out)?;
    put(&mut out, *b"IEND", &[]);
    Some(out)
}

/// Compresses into chunks of one size.
struct Packer<'a> {
    deflate: Deflate,
    /// What the next chunk holds, and how much of that is written.
    chunk: Vec<u8>,
    filled: usize,
    out: &'a mut Vec<u8>,
}

impl Packer<'_> {
    fn compress(&mut self, mut data: &[u8], flush: DeflateFlush) -> Option<()> {
        loop {
            let (read, written) = (self.deflate.total_in(), self.deflate.total_out());
            let status = self.deflate.compress(data, self.chunk.get_mut(self.filled..)?, flush).ok()?;
            data = data.get(self.deflate.total_in().wrapping_sub(read).as_()..)?;
            let written: usize = self.deflate.total_out().wrapping_sub(written).as_();
            self.filled = self.filled.wrapping_add(written);
            let done = if flush == DeflateFlush::Finish { status == Status::StreamEnd } else { data.is_empty() };
            if self.filled == self.chunk.len() || done && flush == DeflateFlush::Finish {
                put(self.out, *b"IDAT", self.chunk.get(..self.filled)?);
                self.filled = 0;
            }
            if done {
                return Some(());
            }
        }
    }
}

fn write_pixels(image: &Raster, depth: u8, options: &Options, out: &mut Vec<u8>) -> Option<()> {
    let filtered = image.mode != Mode::Palette || depth != 8;
    let strategy = if filtered { Strategy::Filtered } else { Strategy::Default };
    let level = if options.optimize { 9 } else { options.level };
    let config = DeflateConfig { level, method: Method::Deflated, window_bits: 15, mem_level: 9, strategy };
    let size = image.width.checked_mul(4)?.max(1 << 16);
    let mut packer = Packer { deflate: Deflate::new_with_config(config), chunk: vec![0; size], filled: 0, out };
    let mut row = Vec::with_capacity(image.stride());
    let mut filters = Filters::new(image.stride().checked_mul(depth.into())?.div_ceil(8), options.optimize);
    let step = image.mode.bands();
    for pixels in image.rows() {
        row.clear();
        pack(pixels, depth, &mut row);
        let line = if filtered { filters.best(&row, step) } else { filters.unfiltered(&row) };
        packer.compress(line, DeflateFlush::NoFlush)?;
    }
    packer.compress(&[], DeflateFlush::Finish)
}

/// Puts pixels of a byte into `depth` bits each. One bit says whether a pixel is not zero.
fn pack(pixels: &[u8], depth: u8, out: &mut Vec<u8>) {
    if depth == 8 {
        out.extend_from_slice(pixels);
        return;
    }
    let count = 8_u8.checked_div(depth).unwrap_or(1);
    let most = 255_u8.wrapping_shr(8_u32.wrapping_sub(depth.into()));
    out.extend(pixels.chunks(count.into()).map(|pixels| {
        let whole = pixels.iter().chain(std::iter::repeat(&0)).take(count.into());
        whole.fold(0_u8, |byte, pixel| {
            let bits = if depth == 1 { u8::from(*pixel != 0) } else { *pixel & most };
            byte.wrapping_shl(depth.into()) | bits
        })
    }));
}

/// A row as each filter leaves it, after the number of the filter, and the row above.
struct Filters {
    above: Vec<u8>,
    plain: Vec<u8>,
    up: Vec<u8>,
    left: Vec<u8>,
    mean: Vec<u8>,
    paeth: Vec<u8>,
    optimize: bool,
}

/// How far the bytes are from zero in all, taken as signed.
#[inline]
fn distance(bytes: &[u8]) -> u32 {
    bytes.iter().map(|byte| u32::from(byte.cast_signed().unsigned_abs())).fold(0, u32::wrapping_add)
}

impl Filters {
    fn new(stride: usize, optimize: bool) -> Self {
        let line = |filter: u8| {
            let mut line = vec![0; stride.saturating_add(1)];
            line.iter_mut().take(1).for_each(|first| *first = filter);
            line
        };
        Self {
            above: vec![0; stride],
            plain: line(0),
            up: line(2),
            left: line(1),
            mean: line(3),
            paeth: line(4),
            optimize,
        }
    }

    fn unfiltered(&mut self, row: &[u8]) -> &[u8] {
        self.plain.get_mut(1..).unwrap_or_default().copy_from_slice(row);
        &self.plain
    }

    /// `row` after the filter that brings it closest to zero, as Pillow and libpng choose it.
    fn best(&mut self, row: &[u8], step: usize) -> &[u8] {
        fn body(line: &mut [u8]) -> &mut [u8] {
            line.get_mut(1..).unwrap_or_default()
        }
        let above = &self.above[..];
        body(&mut self.plain).copy_from_slice(row);
        let start = row.get(..step).unwrap_or(row);
        let above_start = above.get(..start.len()).unwrap_or_default();
        let (tail, above_tail) = (row.get(step..).unwrap_or_default(), above.get(step..).unwrap_or_default());
        let mut least = vectorised(|| distance(row));
        let mut best = &self.plain;
        if least > 0 {
            let sum = vectorised(|| {
                let out = body(&mut self.up);
                for ((out, byte), above) in out.iter_mut().zip(row).zip(above) {
                    *out = byte.wrapping_sub(*above);
                }
                distance(out)
            });
            if sum < least {
                (least, best) = (sum, &self.up);
            }
        }
        if least > 0 {
            let sum = vectorised(|| {
                let out = body(&mut self.left);
                let (first, out_tail) = out.split_at_mut(start.len());
                first.copy_from_slice(start);
                for ((out, byte), left) in out_tail.iter_mut().zip(tail).zip(row) {
                    *out = byte.wrapping_sub(*left);
                }
                distance(out)
            });
            if sum < least {
                (least, best) = (sum, &self.left);
            }
        }
        if self.optimize && least > 0 {
            let sum = vectorised(|| {
                let out = body(&mut self.mean);
                let (first, out_tail) = out.split_at_mut(start.len());
                for ((out, byte), above) in first.iter_mut().zip(start).zip(above_start) {
                    *out = byte.wrapping_sub(above >> 1);
                }
                for (((out, byte), left), above) in out_tail.iter_mut().zip(tail).zip(row).zip(above_tail) {
                    *out = byte.wrapping_sub((left & above).wrapping_add((left ^ above) >> 1));
                }
                distance(out)
            });
            if sum < least {
                (least, best) = (sum, &self.mean);
            }
        }
        if least > 0 {
            let sum = vectorised(|| {
                let out = body(&mut self.paeth);
                let (first, out_tail) = out.split_at_mut(start.len());
                for ((out, byte), above) in first.iter_mut().zip(start).zip(above_start) {
                    *out = byte.wrapping_sub(*above);
                }
                let around = row.iter().zip(above_tail).zip(above);
                for ((out, byte), ((left, above), corner)) in out_tail.iter_mut().zip(tail).zip(around) {
                    *out = byte.wrapping_sub(paeth(*left, *above, *corner));
                }
                distance(out)
            });
            if sum < least {
                best = &self.paeth;
            }
        }
        self.above.copy_from_slice(row);
        best
    }
}
