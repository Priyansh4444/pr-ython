//! The discrete cosine transforms of libjpeg-turbo: `jfdctint.c`, `jidctint.c` and `jidctred.c`.
//! Numbers wrap and saturate where they do in its versions for vector instructions.

use num_traits::AsPrimitive;

/// The coefficients or samples of 8 by 8 pixels, row after row.
pub type Block = [i16; 64];

/// The same number of eight rows or columns.
#[derive(Clone, Copy)]
struct Lanes([i32; 8]);

/// How many bits of a constant come after the point.
const CONSTANT: u32 = 13;

/// How many more bits numbers have between the passes.
const EXTRA: u32 = 2;

impl Lanes {
    #[inline]
    fn map(self, change: impl Fn(i32) -> i32) -> Self {
        Self(self.0.map(change))
    }

    #[inline]
    fn with(mut self, other: Self, combine: impl Fn(i32, i32) -> i32) -> Self {
        for (one, other) in self.0.iter_mut().zip(other.0) {
            *one = combine(*one, other);
        }
        self
    }

    #[inline]
    fn plus(self, other: Self) -> Self {
        self.with(other, i32::wrapping_add)
    }

    #[inline]
    fn minus(self, other: Self) -> Self {
        self.with(other, i32::wrapping_sub)
    }

    #[inline]
    fn times(self, factor: i32) -> Self {
        self.map(|value| value.wrapping_mul(factor))
    }

    /// Without `bits` bits, rounded.
    #[inline]
    fn descaled(self, bits: u32) -> Self {
        let half = 1_i32.wrapping_shl(bits.wrapping_sub(1));
        self.map(|value| value.wrapping_add(half).wrapping_shr(bits))
    }

    /// As far as it fits in 16 bits, the rest being cut off.
    #[inline]
    fn wrapped(self) -> Self {
        self.map(|value| AsPrimitive::<i16>::as_(value).into())
    }

    /// The closest number of 16 bits.
    #[inline]
    fn saturated(self) -> Self {
        self.map(|value| value.clamp(i16::MIN.into(), i16::MAX.into()))
    }
}

#[inline]
const fn interleaved(Lanes(a): Lanes, Lanes(b): Lanes) -> (Lanes, Lanes) {
    (Lanes([a[0], b[0], a[1], b[1], a[2], b[2], a[3], b[3]]), Lanes([a[4], b[4], a[5], b[5], a[6], b[6], a[7], b[7]]))
}

/// Makes columns of rows. Each step turns the six bits of a number's place by one.
#[inline]
fn transposed(mut rows: [Lanes; 8]) -> [Lanes; 8] {
    for _ in 0..3 {
        let [r0, r1, r2, r3, r4, r5, r6, r7] = rows;
        let halves = [interleaved(r0, r4), interleaved(r1, r5), interleaved(r2, r6), interleaved(r3, r7)];
        let [(r0, r1), (r2, r3), (r4, r5), (r6, r7)] = halves;
        rows = [r0, r1, r2, r3, r4, r5, r6, r7];
    }
    rows
}

/// The part of both transforms for the coefficients 2 and 6.
#[inline]
fn rotated(near: Lanes, far: Lanes) -> [Lanes; 2] {
    let both = near.plus(far).times(4433);
    [both.plus(near.times(6270)), both.minus(far.times(15137))]
}

/// The part of both transforms for the coefficients 7, 5, 3 and 1.
#[inline]
fn odd([a, b, c, d]: [Lanes; 4]) -> [Lanes; 4] {
    let (outer, inner) = (a.plus(d).times(-7373), b.plus(c).times(-20995));
    let (even, uneven) = (a.plus(c).wrapped(), b.plus(d).wrapped());
    let all = even.plus(uneven).times(9633);
    let even = even.times(-16069).plus(all);
    let uneven = uneven.times(-3196).plus(all);
    [
        a.times(2446).plus(outer).plus(even),
        b.times(16819).plus(inner).plus(uneven),
        c.times(25172).plus(inner).plus(even),
        d.times(12299).plus(outer).plus(uneven),
    ]
}

// ------------------------------------------------------------------ forward

#[inline]
fn forward_pass(input: [Lanes; 8], first: bool) -> [Lanes; 8] {
    let [s0, s1, s2, s3, s4, s5, s6, s7] = input;
    let (ends, middle) = (s0.plus(s7), s3.plus(s4));
    let (second, third) = (s1.plus(s6), s2.plus(s5));
    let (even, uneven) = (ends.plus(middle), second.plus(third));
    let [two, six] = rotated(ends.minus(middle), second.minus(third));
    let [seven, five, three, one] = odd([s3.minus(s4), s2.minus(s5), s1.minus(s6), s0.minus(s7)]);
    let whole = |value: Lanes| if first { value.times(1 << EXTRA) } else { value.descaled(EXTRA) };
    let bits = if first { CONSTANT.wrapping_sub(EXTRA) } else { CONSTANT.wrapping_add(EXTRA) };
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

/// The coefficients of samples around zero, eight times too large.
#[inline]
pub fn forward(samples: &Block) -> Block {
    let mut rows = [Lanes([0; 8]); 8];
    for (row, samples) in rows.iter_mut().zip(samples.as_chunks::<8>().0) {
        *row = Lanes(samples.map(i32::from));
    }
    let rows = forward_pass(transposed(forward_pass(transposed(rows), true)), false);
    let mut out = [0; 64];
    for (to, from) in out.as_chunks_mut::<8>().0.iter_mut().zip(rows) {
        *to = from.0.map(AsPrimitive::as_);
    }
    out
}

// ------------------------------------------------------------------ inverse

/// Eight samples of eight coefficients.
#[inline]
fn inverse_pass(input: [Lanes; 8], bits: u32) -> [Lanes; 8] {
    let [c0, c1, c2, c3, c4, c5, c6, c7] = input;
    let [near, far] = rotated(c2, c6);
    let (sum, difference) = (c0.plus(c4).wrapped().times(1 << 13), c0.minus(c4).wrapped().times(1 << 13));
    let evens = [sum.plus(near), difference.plus(far), difference.minus(far), sum.minus(near)];
    let [o3, o2, o1, o0] = odd([c7, c5, c3, c1]);
    let out = |even: Lanes, odd: Lanes| even.plus(odd).descaled(bits).saturated();
    let mirrored = |even: Lanes, odd: Lanes| even.minus(odd).descaled(bits).saturated();
    [
        out(evens[0], o0),
        out(evens[1], o1),
        out(evens[2], o2),
        out(evens[3], o3),
        mirrored(evens[3], o3),
        mirrored(evens[2], o2),
        mirrored(evens[1], o1),
        mirrored(evens[0], o0),
    ]
}

/// Four samples of eight coefficients, of which the fifth does not matter.
#[inline]
fn half_pass(input: [Lanes; 8], bits: u32) -> [Lanes; 8] {
    let [c0, c1, c2, c3, _, c5, c6, c7] = input;
    let whole = c0.times(1 << 14);
    let even = c2.times(15137).minus(c6.times(6270));
    let (first, second) = (whole.plus(even), whole.minus(even));
    let inner = c7.times(-1730).plus(c5.times(11893)).minus(c3.times(17799)).plus(c1.times(8697));
    let outer = c7.times(-4176).minus(c5.times(4926)).plus(c3.times(7373)).plus(c1.times(20995));
    let out = |value: Lanes| value.descaled(bits.wrapping_add(1)).saturated();
    let none = Lanes([0; 8]);
    let ends = (out(first.plus(outer)), out(first.minus(outer)));
    [ends.0, out(second.plus(inner)), out(second.minus(inner)), ends.1, none, none, none, none]
}

/// Two samples of eight coefficients, of which only the first and the odd ones matter.
#[inline]
fn quarter_pass(input: [Lanes; 8], bits: u32) -> [Lanes; 8] {
    let [c0, c1, _, c3, _, c5, _, c7] = input;
    let whole = c0.times(1 << 15);
    let odd = c7.times(-5906).plus(c5.times(6967)).minus(c3.times(10426)).plus(c1.times(29692));
    let out = |value: Lanes| value.descaled(bits.wrapping_add(2)).saturated();
    let none = Lanes([0; 8]);
    [out(whole.plus(odd)), out(whole.minus(odd)), none, none, none, none, none, none]
}

#[inline]
fn sample(value: i32) -> u8 {
    value.saturating_add(128).clamp(0, 255).as_()
}

/// Goes over the columns, and then over the rows. `pass` leaves off a number of bits.
#[inline]
fn both(input: [Lanes; 8], pass: impl Fn([Lanes; 8], u32) -> [Lanes; 8]) -> [Lanes; 8] {
    let rows = pass(input, CONSTANT.wrapping_sub(EXTRA));
    transposed(pass(transposed(rows), CONSTANT.wrapping_add(EXTRA).wrapping_add(3)))
}

/// Writes the samples of a block, `size` in each direction, into rows that are `stride` apart.
#[inline]
pub fn inverse(coefficients: &Block, quantities: &[u16; 64], size: usize, out: &mut [u8], stride: usize) {
    let quantity: i16 = quantities[0].as_();
    let first = coefficients[0].wrapping_mul(quantity);
    let rows = out.chunks_mut(stride).take(size).map(|row| row.get_mut(..size).unwrap_or_default());
    if size == 1 {
        // The library finds this one in a table of 1024 entries.
        let value = i32::from(coefficients[0]).wrapping_mul(quantities[0].into()).wrapping_add(4) >> 3;
        let value = (value.wrapping_add(512) & 1023).wrapping_sub(512);
        rows.for_each(|row| row.fill(sample(value)));
        return;
    }
    let rest = coefficients.iter().skip(1).fold(0, |all, value| all | value);
    if rest == 0 {
        let value = first.wrapping_shl(EXTRA);
        rows.for_each(|row| row.fill(sample(i32::from(value).wrapping_add(16) >> 5)));
        return;
    }
    let mut input = [Lanes([0; 8]); 8];
    let pairs = coefficients.as_chunks::<8>().0.iter().zip(quantities.as_chunks::<8>().0);
    for (row, (values, quantities)) in input.iter_mut().zip(pairs) {
        for ((to, value), quantity) in row.0.iter_mut().zip(values).zip(quantities) {
            *to = value.wrapping_mul((*quantity).as_()).into();
        }
    }
    let samples = match size {
        8 => both(input, inverse_pass),
        4 => both(input, half_pass),
        _ => both(input, quarter_pass),
    };
    for (row, samples) in rows.zip(samples) {
        for (to, value) in row.iter_mut().zip(samples.0) {
            *to = sample(value);
        }
    }
}
