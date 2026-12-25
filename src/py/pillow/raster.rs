//! Pixels, and what Pillow's C library does to them. Every result is the same to the last bit.

use num_traits::AsPrimitive;
use std::borrow::Cow;

/// The layouts of pixels that Pillow calls modes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Black and white, a byte for each pixel.
    Bit,
    Grey,
    GreyAlpha,
    /// Indexes into a palette.
    Palette,
    Rgb,
    Rgba,
    /// Greys and colours that are multiplied by their alpha.
    GreyScaled,
    RgbaScaled,
}

/// The colours of a palette, with their alphas.
pub type Palette = [[u8; 4]; 256];

/// A pixel of any mode: its bands, and then zeros.
pub type Pixel = [u8; 4];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Raster {
    pub mode: Mode,
    pub width: usize,
    pub height: usize,
    /// The bands of all pixels, row after row, with nothing between them.
    pub data: Vec<u8>,
}

impl Mode {
    pub const ALL: [Self; 8] = [
        Self::Bit,
        Self::Grey,
        Self::GreyAlpha,
        Self::Palette,
        Self::Rgb,
        Self::Rgba,
        Self::GreyScaled,
        Self::RgbaScaled,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Bit => "1",
            Self::Grey => "L",
            Self::GreyAlpha => "LA",
            Self::Palette => "P",
            Self::Rgb => "RGB",
            Self::Rgba => "RGBA",
            Self::GreyScaled => "La",
            Self::RgbaScaled => "RGBa",
        }
    }

    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.name() == name)
    }

    pub const fn bands(self) -> usize {
        match self {
            Self::Bit | Self::Grey | Self::Palette => 1,
            Self::GreyAlpha | Self::GreyScaled => 2,
            Self::Rgb => 3,
            Self::Rgba | Self::RgbaScaled => 4,
        }
    }

    /// Whether the last band is the alpha.
    pub const fn has_alpha(self) -> bool {
        matches!(self, Self::GreyAlpha | Self::Rgba | Self::GreyScaled | Self::RgbaScaled)
    }
}

/// Whether the CPU has AVX2, BMI2 and FMA.
#[cfg(target_arch = "x86_64")]
#[inline]
pub fn has_vectors() -> bool {
    std::arch::is_x86_feature_detected!("avx2")
        && std::arch::is_x86_feature_detected!("bmi2")
        && std::arch::is_x86_feature_detected!("fma")
}

/// Runs `work` with the vector instructions of recent CPUs where there are any. All of it that is
/// inlined here is compiled for them.
#[inline]
pub fn vectorised<T>(work: impl FnOnce() -> T) -> T {
    #[cfg(target_arch = "x86_64")]
    {
        #[target_feature(enable = "avx2,bmi1,bmi2,fma")]
        fn wide<T>(work: impl FnOnce() -> T) -> T {
            work()
        }
        if has_vectors() {
            // SAFETY: the CPU has these instructions. Those with AVX2 and BMI2 have BMI1 too.
            return unsafe { wide(work) };
        }
    }
    work()
}

/// `value / 255`, rounded, for products of two bytes.
#[inline]
fn by_255(value: u16) -> u8 {
    let value = value.wrapping_add(128);
    ((value >> 8).wrapping_add(value) >> 8).as_()
}

#[inline]
fn scaled(value: u8, alpha: u8) -> u8 {
    by_255(u16::from(value).wrapping_mul(alpha.into()))
}

/// `value` before [`scaled`] by `alpha`, as far as it is known.
#[inline]
fn unscaled(value: u8, alpha: u8) -> u8 {
    match alpha {
        0 | 255 => value,
        _ => u32::from(value).wrapping_mul(255).checked_div(alpha.into()).unwrap_or(0).min(255).as_(),
    }
}

/// `below` covered by `above`, which hides all of it where `mask` is 255.
#[inline]
pub fn blend(mask: u8, below: u8, above: u8) -> u8 {
    let below = u16::from(below).wrapping_mul(u16::from(255_u8.wrapping_sub(mask)));
    by_255(below.wrapping_add(u16::from(above).wrapping_mul(mask.into())))
}

/// Shades of two things that cover a pixel, `above` the other one.
#[inline]
pub fn over(below: u8, above: u8) -> u8 {
    match (below, above) {
        (_, 0) => below,
        (0, _) => above,
        _ => above.saturating_add(by_255(u16::from(below).wrapping_mul(255_u8.wrapping_sub(above).into()))),
    }
}

/// The brightness of a colour, by ITU-R 601-2.
#[inline]
pub fn grey([red, green, blue]: [u8; 3]) -> u8 {
    let weighted = |band: u8, weight: u32| u32::from(band).wrapping_mul(weight);
    let sum = weighted(red, 19595).wrapping_add(weighted(green, 38470)).wrapping_add(weighted(blue, 7471));
    (sum.wrapping_add(0x8000) >> 16).as_()
}

/// What `change` makes of each pixel of `N` bands.
#[inline]
fn map<const N: usize, const M: usize>(data: &[u8], change: impl Fn([u8; N]) -> [u8; M]) -> Vec<u8> {
    let pixels = data.as_chunks::<N>().0;
    let mut out = vec![0; pixels.len().saturating_mul(M)];
    vectorised(|| {
        for (to, from) in out.as_chunks_mut::<M>().0.iter_mut().zip(pixels) {
            *to = change(*from);
        }
    });
    out
}

/// The part of a row or column of `size` pixels that `length` pixels from `start` cover: how many
/// of those come before it, its first pixel and its length.
fn overlap(start: i64, length: usize, size: usize) -> Option<(usize, usize, usize)> {
    let before = usize::try_from(start.saturating_neg()).unwrap_or(0);
    let first = usize::try_from(start).unwrap_or(0);
    let length = length.checked_sub(before)?.min(size.checked_sub(first)?);
    (length > 0).then_some((before, first, length))
}

/// What is pasted into an image.
pub enum Source<'a> {
    Image(&'a Raster),
    Colour(Pixel, (usize, usize)),
}

impl Raster {
    pub fn new(mode: Mode, (width, height): (usize, usize), colour: Pixel) -> Self {
        let bands = mode.bands();
        let length = width.saturating_mul(height).saturating_mul(bands);
        let colour = colour.get(..bands).unwrap_or_default();
        let data = match colour.split_first() {
            Some((first, rest)) if rest.iter().all(|band| band == first) => vec![*first; length],
            _ => colour.repeat(width.saturating_mul(height)),
        };
        Self { mode, width, height, data }
    }

    /// An image of the same size.
    const fn with(&self, mode: Mode, data: Vec<u8>) -> Self {
        Self { mode, width: self.width, height: self.height, data }
    }

    pub const fn size(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    pub const fn stride(&self) -> usize {
        self.width.saturating_mul(self.mode.bands())
    }

    pub fn rows(&self) -> std::slice::ChunksExact<'_, u8> {
        self.data.chunks_exact(self.stride().max(1))
    }

    /// The pixels as Pillow gives them away: eight to a byte if they are black and white.
    pub fn packed(&self) -> Cow<'_, [u8]> {
        if self.mode != Mode::Bit {
            return Cow::Borrowed(&self.data);
        }
        let byte = |pixels: &[u8]| {
            let bit = |(place, value): (u8, &u8)| if *value == 0 { 0 } else { 0x80_u8 >> place };
            (0..8).zip(pixels).map(bit).fold(0, |byte, bit| byte | bit)
        };
        Cow::Owned(self.rows().flat_map(|row| row.chunks(8).map(byte)).collect())
    }

    /// Where the bands of a pixel are. Negative coordinates count from the end.
    fn position(&self, x: i64, y: i64) -> Option<std::ops::Range<usize>> {
        let within = |at: i64, size: usize| {
            let at = if at < 0 { at.checked_add_unsigned(size.as_())? } else { at };
            usize::try_from(at).ok().filter(|at| *at < size)
        };
        let (x, y) = (within(x, self.width)?, within(y, self.height)?);
        let bands = self.mode.bands();
        let start = y.checked_mul(self.width)?.checked_add(x)?.checked_mul(bands)?;
        Some(start..start.checked_add(bands)?)
    }

    pub fn pixel(&self, x: i64, y: i64) -> Option<&[u8]> {
        self.data.get(self.position(x, y)?)
    }

    pub fn pixel_mut(&mut self, x: i64, y: i64) -> Option<&mut [u8]> {
        let position = self.position(x, y)?;
        self.data.get_mut(position)
    }

    /// The image in another mode, or `None` if Pillow has no exact rule for that or it is no part
    /// of this port.
    pub fn convert(&self, mode: Mode, palette: Option<&Palette>) -> Option<Self> {
        use Mode::{Bit, Grey, GreyAlpha, GreyScaled, Rgb, Rgba, RgbaScaled};
        let data = &self.data[..];
        let level = |value: u8| if value == 0 { 0 } else { 255 };
        let grey_of = |[red, green, blue, _]: Pixel| grey([red, green, blue]);
        let out = match (self.mode, mode) {
            (from, to) if from == to => data.to_vec(),
            (Mode::Palette, _) => {
                let palette = palette?;
                let at = |index: u8| palette.get(usize::from(index)).copied().unwrap_or_default();
                match mode {
                    Grey => map(data, |[index]| [grey_of(at(index))]),
                    GreyAlpha => map(data, |[index]| [grey_of(at(index)), at(index)[3]]),
                    Rgb => map(data, |[index]| {
                        let [red, green, blue, _] = at(index);
                        [red, green, blue]
                    }),
                    Rgba => map(data, |[index]| at(index)),
                    _ => return None,
                }
            }
            (Bit, Grey) => map(data, |[value]| [level(value)]),
            (Bit, GreyAlpha) => map(data, |[value]| [level(value), 255]),
            (Bit, Rgb) => map(data, |[value]| [level(value); 3]),
            (Bit, Rgba) => map(data, |[value]| [level(value), level(value), level(value), 255]),
            (Grey, GreyAlpha) => map(data, |[value]| [value, 255]),
            (Grey, Rgb) => map(data, |[value]| [value; 3]),
            (Grey, Rgba) => map(data, |[value]| [value, value, value, 255]),
            (GreyAlpha, Grey) => map(data, |[value, _]| [value]),
            (GreyAlpha, Rgb) => map(data, |[value, _]| [value; 3]),
            (GreyAlpha, Rgba) => map(data, |[value, alpha]| [value, value, value, alpha]),
            (GreyAlpha, GreyScaled) => map(data, |[value, alpha]| [scaled(value, alpha), alpha]),
            (GreyScaled, GreyAlpha) => map(data, |[value, alpha]| [unscaled(value, alpha), alpha]),
            (Rgb, Grey) => map(data, |colour| [grey(colour)]),
            (Rgb, GreyAlpha) => map(data, |colour| [grey(colour), 255]),
            (Rgb, Rgba) => map(data, |[red, green, blue]| [red, green, blue, 255]),
            (Rgba, Grey) => map(data, |pixel| [grey_of(pixel)]),
            (Rgba, GreyAlpha) => map(data, |pixel| [grey_of(pixel), pixel[3]]),
            (Rgba, Rgb) => map(data, |[red, green, blue, _]| [red, green, blue]),
            (Rgba, RgbaScaled) => map(data, |[red, green, blue, alpha]| {
                [scaled(red, alpha), scaled(green, alpha), scaled(blue, alpha), alpha]
            }),
            (RgbaScaled, Rgba) => map(data, |[red, green, blue, alpha]| {
                [unscaled(red, alpha), unscaled(green, alpha), unscaled(blue, alpha), alpha]
            }),
            _ => return None,
        };
        Some(self.with(mode, out))
    }

    /// The image with an alpha band, in which pixels of the colour `clear` are transparent.
    pub fn convert_clear(&self, mode: Mode, clear: [u8; 3]) -> Option<Self> {
        let alpha = |hidden: bool| if hidden { 0 } else { 255 };
        let data = match (self.mode, mode) {
            (Mode::Grey, Mode::GreyAlpha) => map(&self.data, |[value]| [value, alpha([value; 3] == clear)]),
            (Mode::Grey, Mode::Rgba) => map(&self.data, |[value]| [value, value, value, alpha([value; 3] == clear)]),
            (Mode::Rgb, Mode::Rgba) => map(&self.data, |colour: [u8; 3]| {
                let [red, green, blue] = colour;
                [red, green, blue, alpha(colour == clear)]
            }),
            _ => return None,
        };
        Some(self.with(mode, data))
    }

    /// The part from `(left, top)` of this size. What is outside of the image is black.
    pub fn crop(&self, left: i64, top: i64, size: (usize, usize)) -> Self {
        let (width, height) = size;
        let bands = self.mode.bands();
        if left == 0 && width == self.width && height <= self.height && top >= 0 {
            let start = usize::try_from(top).unwrap_or(0).saturating_mul(self.stride());
            let end = start.saturating_add(self.stride().saturating_mul(height));
            if let Some(data) = self.data.get(start..end) {
                return Self { mode: self.mode, width, height, data: data.to_vec() };
            }
        }
        let mut out = Self::new(self.mode, size, [0; 4]);
        let columns = overlap(left.saturating_neg(), self.width, width);
        let rows = overlap(top.saturating_neg(), self.height, height);
        let (Some((skipped, x, length)), Some((above, y, count))) = (columns, rows) else { return out };
        let (from, to) = (skipped.saturating_mul(bands), x.saturating_mul(bands));
        let stride = out.stride().max(1);
        for (row, source) in out.data.chunks_exact_mut(stride).skip(y).zip(self.rows().skip(above)).take(count) {
            let bytes = length.saturating_mul(bands);
            if let (Some(row), Some(source)) = (row.get_mut(to..), source.get(from..))
                && let (Some(row), Some(source)) = (row.get_mut(..bytes), source.get(..bytes))
            {
                row.copy_from_slice(source);
            }
        }
        out
    }

    /// This image covered by one of the same mode and size: `ImagingAlphaComposite`.
    pub fn under(&self, above: &Self) -> Self {
        let mut out = self.clone();
        let bands = self.mode.bands();
        for (below, above) in out.data.chunks_exact_mut(bands).zip(above.data.chunks_exact(bands)) {
            let (Some((alpha, below)), Some((cover, above))) = (below.split_last_mut(), above.split_last()) else {
                continue;
            };
            if *cover == 0 {
                continue;
            }
            let (cover, clear) = (u32::from(*cover), u32::from(!*cover));
            let whole = cover.wrapping_mul(255).wrapping_add(u32::from(*alpha).wrapping_mul(clear));
            let share = cover.wrapping_mul(255 * 255 * 128).checked_div(whole).unwrap_or(0);
            let rest = (255_u32 * 128).wrapping_sub(share);
            let divided = |value: u32| (value >> 8).wrapping_add(value) >> 8;
            for (below, above) in below.iter_mut().zip(above) {
                let sum = u32::from(*above).wrapping_mul(share).wrapping_add(u32::from(*below).wrapping_mul(rest));
                *below = (divided(sum.wrapping_add(0x80 << 7)) >> 7).as_();
            }
            *alpha = divided(whole.wrapping_add(0x80)).as_();
        }
        out
    }

    /// Puts `source` at `(left, top)`, seen through `mask`. An image must have this one's mode, and
    /// the mask the source's size.
    pub fn paste(&mut self, source: &Source<'_>, mask: Option<&Self>, left: i64, top: i64) {
        let (width, height) = match source {
            Source::Image(image) => image.size(),
            Source::Colour(_, size) => *size,
        };
        let columns = overlap(left, width, self.width);
        let rows = overlap(top, height, self.height);
        let (Some((before, x, length)), Some((above, y, count))) = (columns, rows) else { return };
        match self.mode.bands() {
            1 => self.paste_pixels::<1>(source, mask, (before, above), (x, y), (length, count)),
            2 => self.paste_pixels::<2>(source, mask, (before, above), (x, y), (length, count)),
            3 => self.paste_pixels::<3>(source, mask, (before, above), (x, y), (length, count)),
            _ => self.paste_pixels::<4>(source, mask, (before, above), (x, y), (length, count)),
        }
    }

    fn paste_pixels<const N: usize>(
        &mut self,
        source: &Source<'_>,
        mask: Option<&Self>,
        (before, above): (usize, usize),
        (x, y): (usize, usize),
        (length, count): (usize, usize),
    ) {
        let stride = self.stride().max(1);
        let alpha = self.mode.has_alpha();
        let mut masks = mask.map(|mask| (mask.mode, mask.rows().skip(above)));
        let mut cover = vec![0_u8; length];
        let (colour, mut images) = match source {
            Source::Image(image) => ([0; N], Some(image.rows().skip(above))),
            Source::Colour(colour, _) => (colour.first_chunk().copied().unwrap_or([0; N]), None),
        };
        for row in self.data.chunks_exact_mut(stride).skip(y).take(count) {
            let Some(row) = row.as_chunks_mut::<N>().0.get_mut(x..).and_then(|row| row.get_mut(..length)) else {
                return;
            };
            let image = images.as_mut().and_then(Iterator::next).and_then(|row| row.as_chunks::<N>().0.get(before..));
            if let Some((mode, rows)) = &mut masks {
                let Some(mask) = rows.next() else { return };
                cover_from(*mode, mask, before, &mut cover);
            }
            match (image, masks.is_some()) {
                (Some(image), false) => image.iter().zip(row).for_each(|(from, to)| *to = *from),
                (None, false) => row.fill(colour),
                (Some(image), true) => vectorised(|| {
                    for ((to, from), cover) in row.iter_mut().zip(image).zip(&cover) {
                        for (to, from) in to.iter_mut().zip(from) {
                            *to = blend(*cover, *to, *from);
                        }
                    }
                }),
                (None, true) => {
                    let opaque = alpha && mask.is_some_and(|mask| mask.mode == Mode::Grey);
                    for (to, cover) in row.iter_mut().zip(&cover) {
                        // The colour of a transparent pixel is not mixed in.
                        let bare = opaque && *cover != 0 && to.last() == Some(&0);
                        let last = N.wrapping_sub(1);
                        for (band, (to, from)) in to.iter_mut().zip(&colour).enumerate() {
                            *to = blend(if bare && band != last { 255 } else { *cover }, *to, *from);
                        }
                    }
                }
            }
        }
    }

    /// The smallest box around the pixels that are not zero, or not transparent if `by_alpha`: its
    /// sides, of which the last two are outside.
    pub fn bounds(&self, by_alpha: bool) -> Option<[usize; 4]> {
        match (self.mode.bands(), by_alpha && self.mode.has_alpha()) {
            (1, _) => self.bounds_of(|[value]| value),
            (2, true) => self.bounds_of(|[_, alpha]| alpha),
            (2, false) => self.bounds_of(|[value, alpha]| value | alpha),
            (3, _) => self.bounds_of(|[red, green, blue]| red | green | blue),
            (_, true) => self.bounds_of(|[_, _, _, alpha]| alpha),
            _ => self.bounds_of(|[red, green, blue, alpha]| red | green | blue | alpha),
        }
    }

    #[inline]
    fn bounds_of<const N: usize>(&self, bits: impl Fn([u8; N]) -> u8) -> Option<[usize; 4]> {
        let any = |row: &[[u8; N]]| {
            vectorised(|| {
                // In parts, so that a row with something in it is not read to the end.
                row.chunks(256).any(|part| part.iter().fold(0, |all, pixel| all | bits(*pixel)) != 0)
            })
        };
        let rows = || self.rows().map(|row| row.as_chunks::<N>().0);
        let top = rows().position(any)?;
        let bottom = self.height.saturating_sub(rows().rev().position(any)?);
        let (mut left, mut right) = (self.width, 0);
        for row in rows().take(bottom).skip(top) {
            let filled = |pixel: &[u8; N]| bits(*pixel) != 0;
            if let Some(start) = row.get(..left).filter(|start| any(start)) {
                left = start.iter().position(filled).unwrap_or(left);
            }
            if let Some(end) = row.get(right..).filter(|end| any(end)) {
                right = end.iter().rposition(filled).map_or(right, |last| last.saturating_add(right).saturating_add(1));
            }
        }
        Some([left, top, right, bottom])
    }

    /// What `mix` makes of each two bands. The result is as large as the smaller image.
    pub fn combine(&self, other: &Self, mix: impl Fn(u8, u8) -> u8) -> Self {
        let size = (self.width.min(other.width), self.height.min(other.height));
        let whole = |image: &Self| if image.size() == size { image.clone() } else { image.crop(0, 0, size) };
        let mut out = whole(self);
        let cropped;
        let second = if other.size() == size {
            &other.data
        } else {
            cropped = whole(other);
            &cropped.data
        };
        vectorised(|| {
            for (to, from) in out.data.iter_mut().zip(second) {
                *to = mix(*to, *from);
            }
        });
        out
    }

    /// The image with each band looked up in its own 256 entries of `table`.
    pub fn point(&self, table: &[u8]) -> Self {
        let bands = self.mode.bands();
        let mut data = self.data.clone();
        for (band, table) in table.as_chunks::<256>().0.iter().take(bands).enumerate() {
            for value in data.iter_mut().skip(band).step_by(bands) {
                *value = table.get(usize::from(*value)).copied().unwrap_or(0);
            }
        }
        self.with(self.mode, data)
    }

    pub fn band(&self, band: usize) -> Self {
        let data = self.data.iter().skip(band).step_by(self.mode.bands()).copied().collect();
        self.with(Mode::Grey, data)
    }

    /// An image of `mode` with these bands, which have the same size.
    pub fn merge(mode: Mode, bands: &[&Self]) -> Option<Self> {
        let first = bands.first()?;
        let mut data = vec![0; first.data.len().checked_mul(mode.bands())?];
        for (band, source) in bands.iter().enumerate() {
            for (to, from) in data.iter_mut().skip(band).step_by(mode.bands()).zip(&source.data) {
                *to = *from;
            }
        }
        Some(first.with(mode, data))
    }

    /// How often each value of each band occurs, where a mask of the same size is not zero.
    pub fn histogram(&self, mask: Option<&Self>) -> Vec<[i64; 256]> {
        let bands = self.mode.bands();
        let mut counts = vec![[0_i64; 256]; bands];
        let mut mask = mask.map(|mask| mask.data.iter());
        for pixel in self.data.chunks_exact(bands) {
            if let Some(mask) = &mut mask
                && mask.next() == Some(&0)
            {
                continue;
            }
            for (value, counts) in pixel.iter().zip(&mut counts) {
                if let Some(count) = counts.get_mut(usize::from(*value)) {
                    *count = count.wrapping_add(1);
                }
            }
        }
        counts
    }

    /// The image turned or mirrored by the method of this number of `Image.Transpose`.
    pub fn transpose(&self, method: i64) -> Option<Self> {
        // Whether rows become columns, and whether those of the source are read backwards.
        let (turned, mirror_x, mirror_y) = match method {
            0 => (false, true, false),
            1 => (false, false, true),
            2 => (true, true, false),
            3 => (false, true, true),
            4 => (true, false, true),
            5 => (true, false, false),
            6 => (true, true, true),
            _ => return None,
        };
        let bands = self.mode.bands();
        let (width, height) = if turned { (self.height, self.width) } else { self.size() };
        let mut data = Vec::with_capacity(self.data.len());
        let from = |at: usize, size: usize, mirror: bool| {
            if mirror { size.wrapping_sub(1).wrapping_sub(at) } else { at }
        };
        for y in 0..height {
            for x in 0..width {
                let (x, y) = if turned { (y, x) } else { (x, y) };
                let (x, y) = (from(x, self.width, mirror_x), from(y, self.height, mirror_y));
                let start = y.wrapping_mul(self.width).wrapping_add(x).wrapping_mul(bands);
                data.extend_from_slice(self.data.get(start..start.wrapping_add(bands))?);
            }
        }
        Some(Self { mode: self.mode, width, height, data })
    }
}

/// How much of a source shows in a row through a mask: `mask`'s row from the pixel `before` on.
fn cover_from(mode: Mode, mask: &[u8], before: usize, cover: &mut [u8]) {
    let bands = mode.bands();
    let last = before.saturating_mul(bands).saturating_add(bands).saturating_sub(1);
    for (cover, value) in cover.iter_mut().zip(mask.iter().skip(last).step_by(bands)) {
        *cover = if mode == Mode::Bit && *value != 0 { 255 } else { *value };
    }
}
