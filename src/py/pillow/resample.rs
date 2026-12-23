//! Images in other sizes: `Resample.c`, `Reduce.c` and the nearest-pixel case of `Geometry.c`.

use super::raster::{Mode, Raster, vectorised};
use num_traits::AsPrimitive;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    Nearest,
    Lanczos,
    Bilinear,
    Bicubic,
    Box,
    Hamming,
}

/// The bits of a coefficient behind the point.
const PRECISION: u32 = 22;

/// The coefficients with which the pixels of a row or column make up those of another.
struct Weights {
    /// The first pixel that counts for each, and how many do.
    windows: Vec<(usize, usize)>,
    /// `most` coefficients for each.
    factors: Vec<i32>,
    most: usize,
}

/// A sum of a product, which is rounded before, as the C library has it.
const fn plus(product: f64, other: f64) -> f64 {
    product + other
}

impl Filter {
    /// The filter of this number of `Image.Resampling`.
    pub const fn numbered(number: i64) -> Option<Self> {
        Some(match number {
            0 => Self::Nearest,
            1 => Self::Lanczos,
            2 => Self::Bilinear,
            3 => Self::Bicubic,
            4 => Self::Box,
            5 => Self::Hamming,
            _ => return None,
        })
    }

    pub const fn support(self) -> f64 {
        match self {
            Self::Nearest => 0.0,
            Self::Box => 0.5,
            Self::Bilinear | Self::Hamming => 1.0,
            Self::Bicubic => 2.0,
            Self::Lanczos => 3.0,
        }
    }

    /// The weight of a pixel at this distance. The order of the operations decides the last bit.
    fn weight(self, distance: f64) -> f64 {
        let sinc = |x: f64| {
            let x = x * std::f64::consts::PI;
            if x == 0.0 { 1.0 } else { x.sin() / x }
        };
        let x = distance.abs();
        match self {
            Self::Box => f64::from(u8::from(distance > -0.5 && distance <= 0.5)),
            Self::Bilinear if x < 1.0 => 1.0 - x,
            Self::Hamming if x == 0.0 => 1.0,
            Self::Hamming if x < 1.0 => {
                let x = x * std::f64::consts::PI;
                x.sin() / x * plus(f64::from(0.46_f32) * x.cos(), 0.54_f32.into())
            }
            Self::Bicubic if x < 1.0 => plus(plus(1.5 * x, -2.5) * x * x, 1.0),
            Self::Bicubic if x < 2.0 => plus(plus((x - 5.0) * x, 8.0) * x, -4.0) * -0.5,
            Self::Lanczos if (-3.0..3.0).contains(&distance) => sinc(distance) * sinc(distance / 3.0),
            _ => 0.0,
        }
    }

    /// The weights with which the pixels from `start` to `end`, of `size`, become `count` ones.
    fn weights(self, size: usize, start: f32, end: f32, count: usize) -> Weights {
        let scale = f64::from(end - start) / AsPrimitive::<f64>::as_(count);
        let stretch = scale.max(1.0);
        let support = self.support() * stretch;
        let most = AsPrimitive::<usize>::as_(support.ceil()).saturating_mul(2).saturating_add(1);
        let inverse = 1.0 / stretch;
        let mut windows = Vec::with_capacity(count);
        let mut factors = Vec::with_capacity(count.saturating_mul(most));
        let mut row: Vec<f64> = Vec::with_capacity(most);
        for index in 0..count {
            let centre = plus((AsPrimitive::<f64>::as_(index) + 0.5) * scale, start.into());
            // Conversions of negative numbers give 0 here, as the C library has it.
            let first: usize = (centre - support + 0.5).as_();
            let last: usize = AsPrimitive::<usize>::as_(centre + support + 0.5).min(size);
            let length = last.saturating_sub(first);
            row.clear();
            row.extend((0..length).map(|at| {
                let position: f64 = at.saturating_add(first).as_();
                self.weight((position - centre + 0.5) * inverse)
            }));
            let sum: f64 = row.iter().sum();
            factors.extend(row.iter().map(|weight| {
                let weight = if sum == 0.0 { *weight } else { weight / sum };
                let fixed = weight * f64::from(1_u32 << PRECISION);
                AsPrimitive::<i32>::as_(if weight < 0.0 { fixed - 0.5 } else { fixed + 0.5 })
            }));
            factors.resize(windows.len().saturating_add(1).saturating_mul(most), 0);
            windows.push((first, length));
        }
        Weights { windows, factors, most }
    }
}

impl Weights {
    fn iter(&self) -> impl Iterator<Item = (usize, &[i32])> {
        self.windows
            .iter()
            .zip(self.factors.chunks_exact(self.most))
            .map(|((first, length), factors)| (*first, factors.get(..*length).unwrap_or_default()))
    }

    /// The first pixel that is used at all, and the one after the last.
    fn range(&self) -> (usize, usize) {
        let first = self.windows.first().map_or(0, |(first, _)| *first);
        (first, self.windows.last().map_or(0, |(start, length)| start.saturating_add(*length)))
    }
}

const HALF: i32 = 1 << (PRECISION - 1);

#[inline]
fn rounded(sum: i32) -> u8 {
    (sum >> PRECISION).clamp(0, 255).as_()
}

fn across<const N: usize>(row: &[u8], weights: &Weights, out: &mut [u8]) {
    let pixels = row.as_chunks::<N>().0;
    vectorised(|| {
        for (to, (first, factors)) in out.as_chunks_mut::<N>().0.iter_mut().zip(weights.iter()) {
            let mut sums = [HALF; N];
            for (pixel, factor) in pixels.get(first..).unwrap_or_default().iter().zip(factors) {
                for (sum, band) in sums.iter_mut().zip(pixel) {
                    *sum = sum.wrapping_add(i32::from(*band).wrapping_mul(*factor));
                }
            }
            *to = sums.map(rounded);
        }
    });
}

/// The rows of `image` from `first` to `last`, each resampled to `width` pixels.
fn horizontal(image: &Raster, weights: &Weights, width: usize, first: usize, last: usize) -> Raster {
    let height = last.saturating_sub(first);
    let mut out = Raster::new(image.mode, (width, height), [0; 4]);
    let stride = out.stride().max(1);
    let resample = match image.mode.bands() {
        1 => across::<1>,
        2 => across::<2>,
        3 => across::<3>,
        _ => across::<4>,
    };
    for (row, to) in image.rows().skip(first).zip(out.data.chunks_exact_mut(stride)) {
        resample(row, weights, to);
    }
    out
}

/// `image` resampled to `height` rows. The weights count them from the row `start`.
fn vertical(image: &Raster, weights: &Weights, height: usize, start: usize) -> Raster {
    let mut out = Raster::new(image.mode, (image.width, height), [0; 4]);
    let stride = out.stride().max(1);
    let mut sums = vec![0_i32; stride];
    for (to, (first, factors)) in out.data.chunks_exact_mut(stride).zip(weights.iter()) {
        sums.fill(HALF);
        vectorised(|| {
            for (row, factor) in image.rows().skip(first.saturating_sub(start)).zip(factors) {
                for (sum, value) in sums.iter_mut().zip(row) {
                    *sum = sum.wrapping_add(i32::from(*value).wrapping_mul(*factor));
                }
            }
            for (to, sum) in to.iter_mut().zip(&sums) {
                *to = rounded(*sum);
            }
        });
    }
    out
}

/// The part of `image` within `area`, its left, upper, right and lower side, in this size.
pub fn resize(image: &Raster, size: (usize, usize), filter: Filter, area: [f32; 4]) -> Raster {
    let (width, height) = size;
    let [left, top, right, bottom] = area;
    let whole = |start: f32, end: f32, count: usize| {
        start.fract() == 0.0 && end - start - AsPrimitive::<f32>::as_(count) == 0.0
    };
    if whole(left, right, width) && whole(top, bottom, height) {
        return image.crop(left.as_(), top.as_(), size);
    }
    if filter == Filter::Nearest {
        return nearest(image, size, area);
    }
    let need = |start: f32, end: f32, from: usize, to: usize| {
        to != from || start != 0.0 || end - AsPrimitive::<f32>::as_(to) != 0.0
    };
    let need_width = need(left, right, image.width, width);
    let need_height = need(top, bottom, image.height, height);
    let columns = filter.weights(image.width, left, right, width);
    let rows = filter.weights(image.height, top, bottom, height);
    // The pass that leaves the fewer pixels to the other one comes first.
    let less = |from: usize, to: usize| AsPrimitive::<i64>::as_(from).saturating_sub(to.as_());
    let height_first =
        less(image.height, height) > 0 && less(image.height, height) > less(image.width, width).saturating_mul(2);
    if height_first {
        let narrowed = if need_height { vertical(image, &rows, height, 0) } else { image.clone() };
        return if need_width { horizontal(&narrowed, &columns, width, 0, height) } else { narrowed };
    }
    if !need_width {
        return if need_height { vertical(image, &rows, height, 0) } else { image.clone() };
    }
    let (first, last) = rows.range();
    let narrowed = horizontal(image, &columns, width, first, last);
    if need_height { vertical(&narrowed, &rows, height, first) } else { narrowed }
}

fn nearest(image: &Raster, size: (usize, usize), area: [f32; 4]) -> Raster {
    let (width, height) = size;
    let [left, top, right, bottom] = area;
    let places = |start: f32, end: f32, count: usize, size: usize| {
        let step = f64::from(end - start) / AsPrimitive::<f64>::as_(count);
        let mut at = plus(step * 0.5, start.into());
        let mut places = Vec::with_capacity(count);
        for _ in 0..count {
            places.push(Some(AsPrimitive::<usize>::as_(at)).filter(|place| at >= 0.0 && *place < size));
            at += step;
        }
        places
    };
    let columns = places(left, right, width, image.width);
    let bands = image.mode.bands();
    let mut data = Vec::with_capacity(width.saturating_mul(height).saturating_mul(bands));
    let empty = [0; 4];
    let empty = empty.get(..bands).unwrap_or_default();
    for row in places(top, bottom, height, image.height) {
        let row = row.and_then(|row| image.rows().nth(row)).unwrap_or_default();
        for column in &columns {
            let start = column.map_or(usize::MAX, |column| column.saturating_mul(bands));
            data.extend_from_slice(row.get(start..start.saturating_add(bands)).unwrap_or(empty));
        }
    }
    Raster { mode: image.mode, width, height, data }
}

/// The means of the blocks of `across` times `down` pixels within `area`, of which the last ones
/// may be smaller.
pub fn reduce(image: &Raster, (across, down): (usize, usize), area: [usize; 4]) -> Raster {
    let [left, top, right, bottom] = area;
    let bands = image.mode.bands();
    let (width, height) = (right.saturating_sub(left), bottom.saturating_sub(top));
    let mut out = Raster::new(image.mode, (width.div_ceil(across.max(1)), height.div_ceil(down.max(1))), [0; 4]);
    let stride = out.stride().max(1);
    let mut sums = vec![0_u32; stride];
    let last = width.checked_rem(across).filter(|rest| *rest > 0);
    let whole = width.checked_div(across).unwrap_or(0).saturating_mul(bands);
    let mut rows = image.rows().skip(top).take(height);
    let part = left.saturating_mul(bands)..right.saturating_mul(bands);
    let mut left_over = height;
    for to in out.data.chunks_exact_mut(stride) {
        let count = down.min(left_over);
        left_over = left_over.saturating_sub(down);
        sums.fill(0);
        for row in rows.by_ref().take(count) {
            let row = row.get(part.clone()).unwrap_or_default();
            match bands {
                1 => add_blocks::<1>(row, across, &mut sums),
                2 => add_blocks::<2>(row, across, &mut sums),
                3 => add_blocks::<3>(row, across, &mut sums),
                _ => add_blocks::<4>(row, across, &mut sums),
            }
        }
        for (index, (to, sum)) in to.iter_mut().zip(&sums).enumerate() {
            let columns = last.filter(|_| index >= whole).unwrap_or(across);
            *to = mean(*sum, columns.saturating_mul(count));
        }
    }
    out
}

fn add_blocks<const N: usize>(row: &[u8], across: usize, sums: &mut [u32]) {
    let pixels = row.as_chunks::<N>().0;
    vectorised(|| {
        for (sums, block) in sums.as_chunks_mut::<N>().0.iter_mut().zip(pixels.chunks(across.max(1))) {
            for pixel in block {
                for (sum, band) in sums.iter_mut().zip(pixel) {
                    *sum = sum.wrapping_add((*band).into());
                }
            }
        }
    });
}

/// `sum / count`, rounded as the C library does: with the inverse as a number of 32 bits.
fn mean(sum: u32, count: usize) -> u8 {
    let count: u32 = count.as_();
    let inverse: u32 = (4_294_967_296.0_f32 / AsPrimitive::<f32>::as_(count.wrapping_mul(256))).as_();
    (sum.wrapping_add(count >> 1).wrapping_mul(inverse) >> 24).as_()
}

/// The mode in which an image with this one is resampled, where its colours count by their alpha.
pub const fn scaled_mode(mode: Mode) -> Mode {
    match mode {
        Mode::GreyAlpha => Mode::GreyScaled,
        Mode::Rgba => Mode::RgbaScaled,
        mode => mode,
    }
}
