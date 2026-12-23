//! The discrete cosine transforms of libjpeg-turbo: `jfdctint.c`, `jidctint.c` and `jidctred.c`.
//! Numbers wrap and saturate where they do in its versions for vector instructions.

mod lanes;

#[cfg(target_arch = "x86_64")]
use crate::py::pillow::raster::has_vectors;
use num_traits::AsPrimitive;

/// The coefficients of 8 by 8 pixels, row after row.
pub type Block = [i16; 64];

/// How many bits of a constant come after the point.
const CONSTANT: i32 = 13;

/// How many more bits numbers have between the passes.
const EXTRA: i32 = 2;

/// What to divide each row of coefficients by: what to add to their sizes, to multiply them by, and
/// by how much to shift them.
pub struct Divisors([[[i32; 8]; 3]; 8]);

impl Divisors {
    pub fn new(quantities: &[u16; 64]) -> Self {
        let parts = |quantity: u16| {
            // The coefficients are eight times too large.
            let divisor = i32::from(quantity).wrapping_mul(8);
            let bits = divisor.checked_ilog2().unwrap_or(0).wrapping_add(16);
            let whole = 1_i32.wrapping_shl(bits);
            let factor = whole.checked_div(divisor).unwrap_or(0);
            let rest = whole.checked_rem(divisor).unwrap_or(0);
            let (half, bits) = (divisor >> 1, bits.cast_signed());
            match rest {
                0 => [half, factor >> 1, bits.wrapping_sub(1)],
                _ if rest <= half => [half.wrapping_add(1), factor, bits],
                _ => [half, factor.wrapping_add(1), bits],
            }
        };
        let mut rows = [[[0; 8]; 3]; 8];
        for ([halves, factors, shifts], quantities) in rows.iter_mut().zip(quantities.as_chunks::<8>().0) {
            let places = halves.iter_mut().zip(factors).zip(shifts);
            for (((half, factor), shift), quantity) in places.zip(quantities) {
                [*half, *factor, *shift] = parts(*quantity);
            }
        }
        Self(rows)
    }
}

/// Compiles the functions twice: for CPUs with AVX2, and for any.
macro_rules! twice {
    ($($function:item)*) => {
        #[cfg(target_arch = "x86_64")]
        mod wide {
            use super::lanes::wide::Lanes;
            use super::{AsPrimitive, Block, CONSTANT, Divisors, EXTRA};
            $(#[target_feature(enable = "avx2")] $function)*
        }
        mod plain {
            use super::lanes::plain::Lanes;
            use super::{AsPrimitive, Block, CONSTANT, Divisors, EXTRA};
            $($function)*
        }
    };
}

twice! {
    /// The part of both transforms for the coefficients 2 and 6.
    #[inline]
    fn rotated(near: Lanes, far: Lanes) -> [Lanes; 2] {
        let pairs = near.paired(far);
        [pairs.times(4433 + 6270, 4433), pairs.times(4433, 4433 - 15137)]
    }

    /// The part of both transforms for the coefficients 7, 5, 3 and 1.
    #[inline]
    fn odd([a, b, c, d]: [Lanes; 4]) -> [Lanes; 4] {
        let (outer, inner) = (a.paired(d), b.paired(c));
        let sums = a.plus(c).paired(b.plus(d));
        let (even, uneven) = (sums.times(9633 - 16069, 9633), sums.times(9633, 9633 - 3196));
        [
            outer.times(2446 - 7373, -7373).plus(even),
            inner.times(16819 - 20995, -20995).plus(uneven),
            inner.times(-20995, 25172 - 20995).plus(even),
            outer.times(-7373, 12299 - 7373).plus(uneven),
        ]
    }

    #[inline]
    fn forward_pass(input: [Lanes; 8], first: bool) -> [Lanes; 8] {
        let [s0, s1, s2, s3, s4, s5, s6, s7] = input;
        let (ends, middle) = (s0.plus(s7), s3.plus(s4));
        let (second, third) = (s1.plus(s6), s2.plus(s5));
        let (even, uneven) = (ends.plus(middle), second.plus(third));
        let [two, six] = rotated(ends.minus(middle), second.minus(third));
        let [seven, five, three, one] = odd([s3.minus(s4), s2.minus(s5), s1.minus(s6), s0.minus(s7)]);
        let whole = |value: Lanes| if first { value.raised::<EXTRA>() } else { value.descaled(EXTRA) };
        let bits = if first { CONSTANT - EXTRA } else { CONSTANT + EXTRA };
        [
            whole(even.plus(uneven)),
            one.descaled(bits),
            two.descaled(bits),
            three.descaled(bits),
            whole(even.minus(uneven)),
            five.descaled(bits),
            six.descaled(bits),
            seven.descaled(bits),
        ]
    }

    /// The coefficients of rows of samples, divided.
    pub fn forward(samples: &[[u8; 8]; 8], divisors: &Divisors) -> Block {
        let columns = Lanes::transposed(Lanes::centred(samples));
        let rows = forward_pass(Lanes::transposed(forward_pass(columns, true)), false);
        let mut out = [0; 64];
        let outs = out.as_chunks_mut::<8>().0.iter_mut();
        for ((out, row), [halves, factors, shifts]) in outs.zip(rows).zip(&divisors.0) {
            *out = row.divided(halves, factors, shifts).numbers();
        }
        out
    }

    /// Eight samples of eight coefficients.
    #[inline]
    fn whole_pass(input: [Lanes; 8], bits: i32) -> [Lanes; 8] {
        let [c0, c1, c2, c3, c4, c5, c6, c7] = input;
        let [near, far] = rotated(c2, c6);
        let ends = c0.plus(c4).paired(c0.minus(c4));
        let (sum, difference) = (ends.times(1 << CONSTANT, 0), ends.times(0, 1 << CONSTANT));
        let [e0, e1, e2, e3] = [sum.plus(near), difference.plus(far), difference.minus(far), sum.minus(near)];
        let [o3, o2, o1, o0] = odd([c7, c5, c3, c1]);
        [
            e0.plus(o0).descaled(bits),
            e1.plus(o1).descaled(bits),
            e2.plus(o2).descaled(bits),
            e3.plus(o3).descaled(bits),
            e3.minus(o3).descaled(bits),
            e2.minus(o2).descaled(bits),
            e1.minus(o1).descaled(bits),
            e0.minus(o0).descaled(bits),
        ]
    }

    /// Four samples of eight coefficients, of which the fifth does not matter.
    #[inline]
    fn half_pass(input: [Lanes; 8], bits: i32) -> [Lanes; 8] {
        let [c0, c1, c2, c3, _, c5, c6, c7] = input;
        let whole = c0.raised::<{ CONSTANT + 1 }>();
        let even = c2.paired(c6).times(15137, -6270);
        let (first, second) = (whole.plus(even), whole.minus(even));
        let (high, low) = (c7.paired(c5), c3.paired(c1));
        let inner = high.times(-1730, 11893).plus(low.times(-17799, 8697));
        let outer = high.times(-4176, -4926).plus(low.times(7373, 20995));
        let out = |value: Lanes| value.descaled(bits.wrapping_add(1));
        let none = Lanes::new(&[0; 8]);
        let ends = (out(first.plus(outer)), out(first.minus(outer)));
        [ends.0, out(second.plus(inner)), out(second.minus(inner)), ends.1, none, none, none, none]
    }

    /// Two samples of eight coefficients, of which only the first and the odd ones matter.
    #[inline]
    fn quarter_pass(input: [Lanes; 8], bits: i32) -> [Lanes; 8] {
        let [c0, c1, _, c3, _, c5, _, c7] = input;
        let whole = c0.raised::<{ CONSTANT + 2 }>();
        let odd = c7.paired(c5).times(-5906, 6967).plus(c3.paired(c1).times(-10426, 29692));
        let out = |value: Lanes| value.descaled(bits.wrapping_add(2));
        let none = Lanes::new(&[0; 8]);
        [out(whole.plus(odd)), out(whole.minus(odd)), none, none, none, none, none, none]
    }

    /// Makes `size` samples of eight coefficients, without a number of bits.
    #[inline]
    fn pass(size: usize, input: [Lanes; 8], bits: i32) -> [Lanes; 8] {
        match size {
            8 => whole_pass(input, bits),
            4 => half_pass(input, bits),
            _ => quarter_pass(input, bits),
        }
    }

    /// Writes the samples of a block, `size` in each direction, into rows that are `stride` apart.
    pub fn inverse(coefficients: &Block, quantities: &[u16; 64], size: usize, out: &mut [u8], stride: usize) {
        let rows = out.chunks_mut(stride).take(size).map(|row| row.get_mut(..size).unwrap_or_default());
        let flat = |sample: i32| sample.wrapping_add(128).clamp(0, 255).as_();
        if size == 1 {
            // The library finds this one in a table of 1024 entries.
            let value = i32::from(coefficients[0]).wrapping_mul(quantities[0].into()).wrapping_add(4) >> 3;
            let value = (value.wrapping_add(512) & 1023).wrapping_sub(512);
            rows.for_each(|row| row.fill(flat(value)));
            return;
        }
        let rest = coefficients.iter().skip(1).fold(0, |all, value| all | value);
        if rest == 0 {
            let quantity: i16 = quantities[0].as_();
            let value = coefficients[0].wrapping_mul(quantity).wrapping_shl(EXTRA.cast_unsigned());
            rows.for_each(|row| row.fill(flat(i32::from(value).wrapping_add(16) >> 5)));
            return;
        }
        let mut input = [Lanes::new(&[0; 8]); 8];
        let pairs = coefficients.as_chunks::<8>().0.iter().zip(quantities.as_chunks::<8>().0);
        for (row, (values, quantities)) in input.iter_mut().zip(pairs) {
            let mut values = *values;
            for (value, quantity) in values.iter_mut().zip(quantities) {
                *value = value.wrapping_mul((*quantity).as_());
            }
            *row = Lanes::new(&values);
        }
        // First the columns, and then the rows.
        let mut samples = pass(size, input, CONSTANT - EXTRA);
        for row in &mut samples {
            *row = row.saturated();
        }
        let samples = Lanes::transposed(pass(size, Lanes::transposed(samples), CONSTANT + EXTRA + 3));
        for (row, samples) in rows.zip(samples) {
            let samples = samples.samples();
            if let Some(row) = row.first_chunk_mut::<8>() {
                *row = samples;
            } else {
                row.iter_mut().zip(samples).for_each(|(to, sample)| *to = sample);
            }
        }
    }
}

/// See [`plain::forward`].
pub fn forward(samples: &[[u8; 8]; 8], divisors: &Divisors) -> Block {
    #[cfg(target_arch = "x86_64")]
    if has_vectors() {
        // SAFETY: the CPU has these instructions.
        return unsafe { wide::forward(samples, divisors) };
    }
    plain::forward(samples, divisors)
}

/// See [`plain::inverse`].
pub fn inverse(coefficients: &Block, quantities: &[u16; 64], size: usize, out: &mut [u8], stride: usize) {
    #[cfg(target_arch = "x86_64")]
    if has_vectors() {
        // SAFETY: the CPU has these instructions.
        return unsafe { wide::inverse(coefficients, quantities, size, out, stride) };
    }
    plain::inverse(coefficients, quantities, size, out, stride);
}

#[cfg(all(test, target_arch = "x86_64"))]
mod tests {
    use super::{AsPrimitive, Divisors, has_vectors, plain, wide};

    /// The functions for any CPU have to do the same as those that nearly all CPUs run.
    #[test]
    fn both_kinds_agree() {
        if !has_vectors() {
            return;
        }
        let mut state = 1_u64;
        let mut random = || {
            state = state.wrapping_mul(0x5851_F42D_4C95_7F2D).wrapping_add(0x1405_7B7E_F767_814F);
            AsPrimitive::<u16>::as_(state >> 40)
        };
        for round in 0..2000 {
            let spread = random() & 15;
            let quantities = [0; 64].map(|_| (random() >> spread).clamp(1, 255));
            let samples = [[0; 8]; 8].map(|row| row.map(|_: u8| (random() >> spread).as_()));
            let divisors = Divisors::new(&quantities);
            // SAFETY: the CPU has these instructions.
            let block = unsafe { wide::forward(&samples, &divisors) };
            assert_eq!(block, plain::forward(&samples, &divisors));

            // Coefficients from a file can be anything.
            let block = if round % 2 == 0 { block } else { block.map(|_| random().cast_signed() >> spread) };
            for size in [1, 2, 4, 8] {
                let mut outs = [[0; 80]; 2];
                // SAFETY: as above.
                unsafe { wide::inverse(&block, &quantities, size, &mut outs[0], 10) };
                plain::inverse(&block, &quantities, size, &mut outs[1], 10);
                assert_eq!(outs[0], outs[1]);
            }
        }
    }
}
