//! JPEG files: `JpegImagePlugin.py`, and the parts of libjpeg-turbo 3 that Pillow uses for them.

mod dct;
mod read;
mod write;

use super::files::Info;
use super::files::Problem::{self, Foreign, Short};
use super::raster::Mode;
use crate::py::value::Value;
pub use write::{Options, profile, write};

/// Where the coefficients of a block belong, in the order in which files have them.
const NATURAL: [u8; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20, 13, 6, 7, 14, 21,
    28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54,
    47, 55, 62, 63,
];

/// The second byte of the markers.
pub mod marker {
    pub const BASELINE: u8 = 0xC0;
    pub const PROGRESSIVE: u8 = 0xC2;
    pub const CODES: u8 = 0xC4;
    pub const RESTART: u8 = 0xD0;
    pub const START: u8 = 0xD8;
    pub const END: u8 = 0xD9;
    pub const SCAN: u8 = 0xDA;
    pub const QUANTITIES: u8 = 0xDB;
    pub const INTERVAL: u8 = 0xDD;
    pub const APPLICATION: u8 = 0xE0;
    /// The settings of a camera, or other data about the image.
    pub const EXIF: u8 = 0xE1;
    /// A colour profile, or more images.
    pub const PROFILE: u8 = 0xE2;
    pub const PHOTOSHOP: u8 = 0xED;
    pub const ADOBE: u8 = 0xEE;
    pub const COMMENT: u8 = 0xFE;
}

const ICC: &[u8] = b"ICC_PROFILE\0";
const XMP: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";

/// The codes of a Huffman table: how many there are of each length from one bit on, and what they
/// stand for.
#[derive(Clone, Debug)]
struct Codes {
    counts: [u8; 16],
    symbols: Vec<u8>,
}

/// What the segments before a scan define for it.
#[derive(Clone, Debug, Default)]
struct Tables {
    /// In the natural order.
    quantities: [Option<Box<[u16; 64]>>; 4],
    /// Those for the first coefficient of blocks, and those for the others.
    codes: [[Option<Codes>; 4]; 2],
    /// After how many units decoding starts anew, if not zero.
    interval: usize,
}

/// One of the colours of an image.
#[derive(Clone, Debug)]
struct Component {
    id: u8,
    /// How many blocks a unit has of it.
    across: usize,
    down: usize,
    quantities: u8,
}

/// What comes before the first scan.
#[derive(Clone, Debug)]
pub struct Header {
    pub mode: Mode,
    pub width: usize,
    pub height: usize,
    pub info: Info,
    progressive: bool,
    components: Vec<Component>,
    /// Whether the components are brightness and two differences rather than red, green and blue.
    differences: bool,
    tables: Tables,
    /// Where the first scan starts.
    scan: usize,
}

fn short(data: &[u8], at: usize) -> Option<u16> {
    data.get(at..)?.first_chunk().map(|number| u16::from_be_bytes(*number))
}

/// The marker that `data` starts with, what its segment holds and what comes after that.
fn segment(data: &[u8]) -> Result<(u8, &[u8], &[u8]), Problem> {
    let mut rest = data.strip_prefix(b"\xFF").ok_or(if data.is_empty() { Short } else { Foreign })?;
    while let Some(more) = rest.strip_prefix(b"\xFF") {
        rest = more;
    }
    let (marker, rest) = rest.split_first().ok_or(Short)?;
    match *marker {
        marker::END => return Ok((*marker, &[], rest)),
        0..marker::BASELINE | marker::RESTART..marker::END => return Err(Foreign),
        _ => {}
    }
    let length = short(rest, 0).ok_or(Short)?;
    let (segment, rest) = rest.split_at_checked(length.into()).ok_or(Short)?;
    Ok((*marker, segment.get(2..).ok_or(Foreign)?, rest))
}

impl Tables {
    /// Adds what a segment defines. Returns whether it is one that defines something.
    fn update(&mut self, marker: u8, mut content: &[u8]) -> Result<bool, Problem> {
        match marker {
            marker::QUANTITIES => {
                while let Some((kind, rest)) = content.split_first() {
                    let wide = kind >> 4 != 0;
                    let (entries, rest) =
                        rest.split_at_checked(if wide { 128 } else { 64 }).filter(|_| kind >> 4 < 2).ok_or(Foreign)?;
                    let mut table = Box::new([0; 64]);
                    for (at, place) in NATURAL.iter().enumerate() {
                        let entry = if wide {
                            short(entries, at.saturating_mul(2))
                        } else {
                            entries.get(at).copied().map(u16::from)
                        };
                        *table.get_mut(usize::from(*place)).ok_or(Foreign)? = entry.ok_or(Foreign)?;
                    }
                    *self.quantities.get_mut(usize::from(kind & 15)).ok_or(Foreign)? = Some(table);
                    content = rest;
                }
            }
            marker::CODES => {
                while let Some((kind, rest)) = content.split_first() {
                    let (counts, rest) = rest.split_first_chunk().ok_or(Foreign)?;
                    let length = counts.iter().copied().map(usize::from).sum();
                    let (symbols, rest) = rest.split_at_checked(length).ok_or(Foreign)?;
                    let tables = self.codes.get_mut(usize::from(kind >> 4)).ok_or(Foreign)?;
                    let table = tables.get_mut(usize::from(kind & 15)).ok_or(Foreign)?;
                    *table = Some(Codes { counts: *counts, symbols: symbols.into() });
                    content = rest;
                }
            }
            marker::INTERVAL => {
                self.interval = short(content, 0).filter(|_| content.len() == 2).ok_or(Foreign)?.into();
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
}

/// What the segments for applications say.
#[derive(Default)]
struct Notes {
    info: Info,
    /// Whether the file is as JFIF has it.
    plain: bool,
    /// How Adobe's programs transformed the colours.
    transform: Option<u8>,
    /// The parts of the colour profile.
    profile: Vec<Vec<u8>>,
}

impl Notes {
    fn add(&mut self, marker: u8, content: &[u8]) -> Option<()> {
        let info = &mut self.info;
        let number = |at: usize| short(content, at).map(|number| Value::Int(number.into()));
        let pair = |one: Value, other: Value| Value::pair(one, other);
        match marker {
            marker::APPLICATION if content.starts_with(b"JFIF") => {
                let (&[major, minor, unit], true) = (content.get(5..8)?, content.len() >= 14) else { return None };
                self.plain = content.get(4) == Some(&0);
                info.set("jfif", number(5)?);
                info.set("jfif_version", pair(Value::Int(major.into()), Value::Int(minor.into())));
                let (x, y) = (short(content, 8)?, short(content, 10)?);
                let inches = |dots: u16| Value::new_float(f64::from(dots) * 2.54);
                match unit {
                    1 => info.set("dpi", pair(number(8)?, number(10)?)),
                    2 => info.set("dpi", pair(inches(x), inches(y))),
                    _ => {}
                }
                info.set("jfif_unit", Value::Int(unit.into()));
                info.set("jfif_density", pair(number(8)?, number(10)?));
            }
            marker::EXIF if content.starts_with(b"Exif\0\0") => {
                if info.has("exif") {
                    return None;
                }
                info.set("exif", Value::Bytes(content.into()));
            }
            marker::EXIF if let Some(text) = content.strip_prefix(XMP) => info.set("xmp", Value::Bytes(text.into())),
            marker::PROFILE if content.starts_with(ICC) => {
                self.profile.push(content.get(12..).filter(|part| part.len() > 1)?.into());
            }
            // Several images in a file, and FlashPix.
            marker::PROFILE if content.starts_with(b"MPF\0") || content.starts_with(b"FPXR\0") => return None,
            marker::PHOTOSHOP if content.starts_with(b"Photoshop 3.0\0") => info.opaque = true,
            marker::ADOBE if content.starts_with(b"Adobe") => {
                self.transform = Some(*content.get(11)?);
                info.set("adobe", number(5)?);
                info.set("adobe_transform", Value::Int((*content.get(11)?).into()));
            }
            // Extensions without a meaning.
            0xF0..marker::COMMENT => return None,
            marker::COMMENT => info.set("comment", Value::Bytes(content.into())),
            _ => {}
        }
        Some(())
    }

    /// Puts the colour profile together, for which the start of the image is the end.
    fn join_profile(&mut self) -> Option<()> {
        let mut parts = std::mem::take(&mut self.profile);
        parts.sort();
        let Some(first) = parts.first() else { return Some(()) };
        if usize::from(*first.get(1)?) != parts.len() {
            return None;
        }
        let profile: Vec<u8> = parts.iter().flat_map(|part| part.iter().skip(2)).copied().collect();
        self.info.set("icc_profile", Value::Bytes(profile.as_slice().into()));
        Some(())
    }
}

/// Reads what comes before the pixels. `data` may be only the start of the file.
pub fn header(data: &[u8]) -> Result<Header, Problem> {
    let mut rest = data.strip_prefix(&[0xFF, marker::START]).ok_or(Foreign)?;
    let mut notes = Notes::default();
    let mut tables = Tables::default();
    let mut frame = None;
    loop {
        let start = data.len().saturating_sub(rest.len());
        let (marker, content, next) = segment(rest)?;
        rest = next;
        match marker {
            marker::SCAN => {
                let (progressive, height, width, components): (_, _, _, Vec<Component>) = frame.ok_or(Foreign)?;
                let ids: Vec<u8> = components.iter().map(|component| component.id).collect();
                let differences = notes.plain || notes.transform.map_or(ids != *b"RGB", |transform| transform != 0);
                // Pillow looks for the resolution in the settings of the camera if it is nowhere else.
                notes.info.opaque |= notes.info.has("exif") && !notes.info.has("dpi");
                return Ok(Header {
                    mode: if components.len() == 1 { Mode::Grey } else { Mode::Rgb },
                    width,
                    height,
                    info: notes.info,
                    progressive,
                    components,
                    differences,
                    tables,
                    scan: start,
                });
            }
            marker::BASELINE..=marker::PROGRESSIVE if frame.is_none() => {
                let progressive = marker == marker::PROGRESSIVE;
                if progressive {
                    notes.info.set("progressive", Value::Int(1));
                    notes.info.set("progression", Value::Int(1));
                }
                notes.join_profile().ok_or(Foreign)?;
                let (height, width) = (short(content, 1).ok_or(Foreign)?, short(content, 3).ok_or(Foreign)?);
                let components = components(content).ok_or(Foreign)?;
                if height == 0 || width == 0 {
                    return Err(Foreign);
                }
                frame = Some((progressive, height.into(), width.into(), components));
            }
            marker::APPLICATION.. => notes.add(marker, content).ok_or(Foreign)?,
            _ => {
                if !tables.update(marker, content)? {
                    return Err(Foreign);
                }
            }
        }
    }
}

/// The components of a frame of eight bits.
fn components(content: &[u8]) -> Option<Vec<Component>> {
    let (&[8, _, _, _, _, count], rest) = content.split_first_chunk()? else { return None };
    let (entries, []) = rest.as_chunks::<3>() else { return None };
    if entries.len() != count.into() || !matches!(count, 1 | 3) {
        return None;
    }
    let component = |[id, factors, quantities]: &[u8; 3]| {
        // For the only one there is, the factors make no difference.
        let factor = |factor: u8| if count == 1 { 1 } else { usize::from(factor) };
        Component { id: *id, across: factor(factors >> 4), down: factor(factors & 15), quantities: *quantities }
    };
    let components: Vec<_> = entries.iter().map(component).collect();
    let known = |factor: usize| (1..=4).contains(&factor);
    components.iter().all(|component| known(component.across) && known(component.down)).then_some(components)
}
