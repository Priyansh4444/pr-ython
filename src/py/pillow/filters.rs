//! The filters of Pillow's C library, which make each pixel from those around it. Every result is
//! the same to the last bit.

use super::raster::{Mode, Raster, vectorised};
use num_traits::AsPrimitive;

/// Why Pillow has no result.
#[derive(Debug)]
pub enum Refused {
    /// It is a `ValueError` with this message.
    Value(&'static str),
    /// It is nothing that is ported here.
    Unsupported(&'static str),
}

type Filtered = Result<Raster, Refused>;

const WRONG_MODE: Refused = Refused::Value("image has wrong mode");

/// How far a blur reaches in one direction, and what the pixels count.
struct Reach {
    radius: usize,
    /// Of those that are within the radius.
    whole: u32,
    /// Of the two that come next.
    edge: u32,
}

impl Reach {
    fn new(radius: f32) -> Result<Self, Refused> {
        // Where the sums of any larger ones do not fit, C has no defined result.
        if radius >= 1_048_576.0 {
            return Err(Refused::Unsupported("a blur this large"));
        }
        let within: u32 = radius.as_();
        let whole: u32 = (16_777_216.0 / (radius + radius + 1.0)).as_();
        let covered = within.wrapping_mul(2).wrapping_add(1).wrapping_mul(whole);
        Ok(Self { radius: within.as_(), whole, edge: (1_u32 << 24).wrapping_sub(covered) / 2 })
    }

    /// Mixes each byte with those above and below, in rows of `stride` bytes.
    fn blur(&self, data: &[u8], stride: usize) -> Vec<u8> {
        let last = data.len().checked_div(stride).unwrap_or(0).saturating_sub(1);
        // Past the ends of the image, its first and last rows repeat.
        let row = |at: usize| {
            let start = at.min(last).saturating_mul(stride);
            data.get(start..start.saturating_add(stride)).unwrap_or_default()
        };
        let mut sums = vec![0_u32; stride];
        let mut add = |row: &[u8], times: usize| {
            let times: u32 = times.as_();
            for (sum, value) in sums.iter_mut().zip(row) {
                *sum = sum.wrapping_add(u32::from(*value).wrapping_mul(times));
            }
        };
        // What the sums are one row before the first.
        let inside = self.radius.min(last);
        add(row(0), self.radius.saturating_add(1));
        (0..inside).for_each(|at| add(row(at), 1));
        add(row(last), self.radius.saturating_sub(inside));
        let mut out = vec![0; data.len()];
        vectorised(|| {
            for (at, out) in out.chunks_exact_mut(stride.max(1)).enumerate() {
                let before = row(at.saturating_sub(self.radius.saturating_add(1)));
                let ahead = at.saturating_add(self.radius);
                let (joining, after) = (row(ahead), row(ahead.saturating_add(1)));
                let values = before.iter().zip(joining).zip(after);
                for ((out, sum), ((before, joining), after)) in out.iter_mut().zip(&mut sums).zip(values) {
                    let (before, after) = (u32::from(*before), u32::from(*after));
                    *sum = sum.wrapping_add((*joining).into()).wrapping_sub(before);
                    let edges = before.wrapping_add(after).wrapping_mul(self.edge);
                    *out = (sum.wrapping_mul(self.whole).wrapping_add(edges).wrapping_add(1 << 23) >> 24).as_();
                }
            }
        });
        out
    }
}

/// The radius of the box that comes near this Gaussian curve when it is applied `passes` times.
fn box_radius(radius: f32, passes: u8) -> f32 {
    let variance = radius * radius / f32::from(passes);
    let scaled = 12.0 * f64::from(variance);
    let length: f32 = (scaled + 1.0).sqrt().as_();
    let whole: f32 = ((f64::from(length) - 1.0) / 2.0).floor().as_();
    let (next, triple) = (whole + 1.0, 3.0 * variance);
    let [product, square] = [whole, next].map(|side| side * next);
    let part = (whole + next) * (product - triple);
    whole + part / (6.0 * (variance - square))
}

/// The rows of `size` lines of `raster`, for each place where all of them are inside.
fn windows(raster: &Raster, size: usize) -> impl Iterator<Item = &[u8]> {
    let stride = raster.stride().max(1);
    raster.data.windows(stride.saturating_mul(size)).step_by(stride)
}

impl Raster {
    pub fn box_blur(&self, [across, down]: [f32; 2], passes: u8) -> Filtered {
        if self.data.is_empty() {
            return Ok(self.clone());
        }
        if !(across >= 0.0 && down >= 0.0) {
            return Err(Refused::Value("radius must be >= 0"));
        }
        if matches!(self.mode, Mode::Bit | Mode::Palette) {
            return Err(WRONG_MODE);
        }
        let blurred = |raster: &Self, radius: f32| -> Filtered {
            let reach = Reach::new(radius)?;
            let mut out = raster.clone();
            for _ in 0..passes {
                out.data = reach.blur(&out.data, out.stride());
            }
            Ok(out)
        };
        let turned = |raster: &Self| raster.transpose(5).ok_or(WRONG_MODE);
        let out = if across > 0.0 { turned(&blurred(&turned(self)?, across)?)? } else { self.clone() };
        if down > 0.0 { blurred(&out, down) } else { Ok(out) }
    }

    pub fn gaussian_blur(&self, radii: [f32; 2]) -> Filtered {
        const PASSES: u8 = 3;
        self.box_blur(radii.map(|radius| box_radius(radius, PASSES)), PASSES)
    }

    pub fn unsharp_mask(&self, radius: f32, percent: i32, threshold: i32) -> Filtered {
        let mut out = self.gaussian_blur([radius; 2])?;
        vectorised(|| {
            for (to, from) in out.data.iter_mut().zip(&self.data) {
                let value = i32::from(*from);
                let change = value.wrapping_sub((*to).into());
                let sharper = value.wrapping_add(change.wrapping_mul(percent) / 100);
                *to = if change.wrapping_abs() > threshold { sharper.clamp(0, 255).as_() } else { *from };
            }
        });
        Ok(out)
    }

    /// Adds up the pixels around each one, times what `kernel` has for them: a square of numbers.
    pub fn weigh(&self, size: (i64, i64), kernel: &[f32], offset: f32) -> Filtered {
        let fits = |length: usize, wanted: i64| AsPrimitive::<i64>::as_(length) >= wanted;
        if !fits(self.width, size.0) || !fits(self.height, size.1) {
            return Ok(self.clone());
        }
        let length = match size {
            (3, 3) => 3,
            (5, 5) => 5_usize,
            _ => return Err(Refused::Value("bad kernel size")),
        };
        let (bands, stride) = (self.mode.bands(), self.stride());
        // The pixels at the edges stay as they are.
        let margin = length / 2;
        let edge = margin.wrapping_mul(bands);
        let inner = stride.saturating_sub(edge.wrapping_mul(2));
        let (mut sums, mut part) = (vec![0.0_f32; inner], vec![0.0_f32; inner]);
        let mut out = self.clone();
        let rows = out.data.chunks_exact_mut(stride.max(1)).skip(margin);
        vectorised(|| {
            for (out, window) in rows.zip(windows(self, length)) {
                sums.fill(offset + 0.5);
                for (row, weights) in window.chunks_exact(stride.max(1)).rev().zip(kernel.chunks_exact(length)) {
                    part.fill(0.0);
                    for (place, weight) in weights.iter().enumerate() {
                        let values = row.get(place.wrapping_mul(bands)..).unwrap_or_default();
                        for (part, value) in part.iter_mut().zip(values) {
                            *part += f32::from(*value) * weight;
                        }
                    }
                    sums.iter_mut().zip(&part).for_each(|(sum, part)| *sum += part);
                }
                for (out, sum) in out.iter_mut().skip(edge).zip(&sums) {
                    *out = sum.clamp(0.0, 255.0).as_();
                }
            }
        });
        Ok(out)
    }

    /// The image with `margin` more pixels on each side, which repeat those at its edges.
    pub fn expand(&self, margin: usize) -> Self {
        let bands = self.mode.bands();
        let grown = |size: usize| size.saturating_add(margin.saturating_mul(2));
        let size = (grown(self.width), grown(self.height));
        let (Some(first), Some(last)) = (self.rows().next(), self.rows().next_back()) else {
            return Self::new(self.mode, size, [0; 4]);
        };
        let mut data = Vec::with_capacity(size.0.saturating_mul(size.1).saturating_mul(bands));
        let edge = std::iter::repeat_n(first, margin);
        for row in edge.chain(self.rows()).chain(std::iter::repeat_n(last, margin)) {
            let ends = [row.get(..bands), row.rchunks_exact(bands).next()];
            let [before, after] = ends.map(|pixel| std::iter::repeat_n(pixel.unwrap_or_default(), margin).flatten());
            data.extend(before);
            data.extend_from_slice(row);
            data.extend(after);
        }
        Self { mode: self.mode, width: size.0, height: size.1, data }
    }

    /// The value at the place `rank` among all in each square of `size` by `size` pixels.
    pub fn rank(&self, size: usize, rank: usize) -> Filtered {
        if self.mode.bands() != 1 {
            return Err(WRONG_MODE);
        }
        let inside = |length: usize| length.saturating_sub(size.saturating_sub(1));
        let (width, height) = (inside(self.width), inside(self.height));
        let mut data = Vec::with_capacity(width.saturating_mul(height));
        let last = size.saturating_mul(size).saturating_sub(1);
        if rank == 0 || rank == last {
            let mut row = vec![0; self.width];
            for window in windows(self, size) {
                extremes(&mut row, rank != 0, window.chunks_exact(self.width.max(1)));
                let start = data.len();
                data.resize(start.saturating_add(width), 0);
                let shifted = (0..size).filter_map(|first| row.get(first..));
                extremes(data.get_mut(start..).unwrap_or_default(), rank != 0, shifted);
            }
        } else {
            let mut values = Vec::with_capacity(size.saturating_mul(size));
            for window in windows(self, size) {
                for x in 0..width {
                    values.clear();
                    let rows = window.chunks_exact(self.width.max(1));
                    values.extend(rows.filter_map(|row| row.get(x..x.saturating_add(size))).flatten());
                    data.push(*values.select_nth_unstable(rank).1);
                }
            }
        }
        Ok(Self { mode: self.mode, width, height, data })
    }

    /// The most frequent value around each pixel, or the pixel's own if none occurs three times.
    pub fn most_frequent(&self, size: usize) -> Filtered {
        if self.mode.bands() != 1 {
            return Err(WRONG_MODE);
        }
        let margin = size / 2;
        let around = |at: usize| at.saturating_sub(margin)..at.saturating_add(margin).saturating_add(1);
        let mut counts = [0_u32; 256];
        let mut out = self.clone();
        for (y, line) in out.data.chunks_exact_mut(self.width.max(1)).enumerate() {
            let rows = around(y);
            let rows = || self.rows().take(rows.end).skip(rows.start);
            for (x, value) in line.iter_mut().enumerate() {
                let columns = around(x);
                let seen = || rows().flat_map(|row| row.iter().take(columns.end).skip(columns.start));
                let (mut most, mut found) = (2, *value);
                for near in seen() {
                    let Some(count) = counts.get_mut(usize::from(*near)) else { continue };
                    *count = count.wrapping_add(1);
                    if *count > most || (*count == most && most > 2 && *near < found) {
                        (most, found) = (*count, *near);
                    }
                }
                *value = found;
                for near in seen() {
                    counts.get_mut(usize::from(*near)).into_iter().for_each(|count| *count = 0);
                }
            }
        }
        Ok(out)
    }
}

/// The least or the greatest values of `rows`, side by side.
fn extremes<'a>(out: &mut [u8], greatest: bool, rows: impl Iterator<Item = &'a [u8]>) {
    out.fill(if greatest { 0 } else { 255 });
    vectorised(|| {
        for row in rows {
            let pairs = out.iter_mut().zip(row);
            if greatest {
                pairs.for_each(|(out, value)| *out = (*out).max(*value));
            } else {
                pairs.for_each(|(out, value)| *out = (*out).min(*value));
            }
        }
    });
}
