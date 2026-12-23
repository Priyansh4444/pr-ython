//! Eight numbers of 32 bits, which the transforms calculate with at once.

/// For any CPU.
pub mod plain {
    use num_traits::AsPrimitive;

    #[derive(Clone, Copy)]
    pub struct Lanes([i32; 8]);

    /// Two times eight numbers that fit in 16 bits. What they have above those is cut off.
    #[derive(Clone, Copy)]
    pub struct Pairs([i16; 8], [i16; 8]);

    impl Lanes {
        fn map(self, change: impl Fn(i32) -> i32) -> Self {
            Self(self.0.map(change))
        }

        fn with(mut self, other: Self, combine: impl Fn(i32, i32) -> i32) -> Self {
            for (one, other) in self.0.iter_mut().zip(other.0) {
                *one = combine(*one, other);
            }
            self
        }

        pub fn new(numbers: &[i16; 8]) -> Self {
            Self(numbers.map(i32::from))
        }

        /// Rows of samples as numbers around zero.
        pub fn centred(samples: &[[u8; 8]; 8]) -> [Self; 8] {
            samples.map(|row| Self(row.map(|sample| i32::from(sample).wrapping_sub(128))))
        }

        pub fn plus(self, other: Self) -> Self {
            self.with(other, i32::wrapping_add)
        }

        pub fn minus(self, other: Self) -> Self {
            self.with(other, i32::wrapping_sub)
        }

        /// With `bits` more bits.
        pub fn raised<const BITS: i32>(self) -> Self {
            self.map(|value| value.wrapping_shl(BITS.cast_unsigned()))
        }

        /// Without `bits` bits, rounded.
        pub fn descaled(self, bits: i32) -> Self {
            let bits = bits.cast_unsigned();
            let half = 1_i32.wrapping_shl(bits.wrapping_sub(1));
            self.map(|value| value.wrapping_add(half).wrapping_shr(bits))
        }

        pub fn paired(self, other: Self) -> Pairs {
            Pairs(self.0.map(AsPrimitive::as_), other.0.map(AsPrimitive::as_))
        }

        /// Multiplies the size of each number plus `half` by `factor`, and shifts it.
        pub fn divided(self, half: &[i32; 8], factor: &[i32; 8], shift: &[i32; 8]) -> Self {
            let sizes = self.map(i32::wrapping_abs).with(Self(*half), i32::wrapping_add);
            let shifted = sizes
                .with(Self(*factor), i32::wrapping_mul)
                .with(Self(*shift), |size, shift| size.wrapping_shr(shift.cast_unsigned()));
            shifted.with(self, |size, value| size.wrapping_mul(value.signum()))
        }

        /// The closest numbers of 16 bits.
        pub fn saturated(self) -> Self {
            self.map(|value| value.clamp(i16::MIN.into(), i16::MAX.into()))
        }

        pub fn numbers(self) -> [i16; 8] {
            self.0.map(AsPrimitive::as_)
        }

        /// The samples of numbers around zero.
        pub fn samples(self) -> [u8; 8] {
            self.0.map(|value| value.saturating_add(128).clamp(0, 255).as_())
        }

        /// Makes columns of rows. Each step turns the six bits of a number's place by one.
        pub fn transposed(mut rows: [Self; 8]) -> [Self; 8] {
            let mixed = |Self(a): Self, Self(b): Self| {
                let low = Self([a[0], b[0], a[1], b[1], a[2], b[2], a[3], b[3]]);
                (low, Self([a[4], b[4], a[5], b[5], a[6], b[6], a[7], b[7]]))
            };
            for _ in 0..3 {
                let [r0, r1, r2, r3, r4, r5, r6, r7] = rows;
                let [(r0, r1), (r2, r3), (r4, r5), (r6, r7)] =
                    [mixed(r0, r4), mixed(r1, r5), mixed(r2, r6), mixed(r3, r7)];
                rows = [r0, r1, r2, r3, r4, r5, r6, r7];
            }
            rows
        }
    }

    impl Pairs {
        /// The sums of the first numbers times `one` and the second ones times `other`.
        pub fn times(self, one: i16, other: i16) -> Lanes {
            let by = |numbers: [i16; 8], factor: i16| {
                Lanes(numbers.map(|number| i32::from(number).wrapping_mul(factor.into())))
            };
            by(self.0, one).plus(by(self.1, other))
        }
    }
}

/// For CPUs with AVX2. The functions do the same as those above.
#[cfg(target_arch = "x86_64")]
pub mod wide {
    use std::arch::x86_64::{
        __m128i, __m256i, _mm_cvtsi64_si128, _mm_cvtsi128_si64, _mm_loadu_si128, _mm_packus_epi16, _mm_storeu_si128,
        _mm256_abs_epi32, _mm256_add_epi32, _mm256_blend_epi16, _mm256_castsi256_si128, _mm256_cvtepi16_epi32,
        _mm256_cvtepu8_epi32, _mm256_loadu_si256, _mm256_madd_epi16, _mm256_max_epi32, _mm256_min_epi32,
        _mm256_mullo_epi32, _mm256_packs_epi32, _mm256_permute2x128_si256, _mm256_permute4x64_epi64, _mm256_set1_epi32,
        _mm256_sign_epi32, _mm256_slli_epi32, _mm256_srav_epi32, _mm256_sub_epi32, _mm256_unpackhi_epi32,
        _mm256_unpackhi_epi64, _mm256_unpacklo_epi32, _mm256_unpacklo_epi64,
    };

    #[derive(Clone, Copy)]
    pub struct Lanes(__m256i);

    /// The first number of each pair is in the lower half of 32 bits.
    #[derive(Clone, Copy)]
    pub struct Pairs(__m256i);

    #[inline]
    #[target_feature(enable = "avx2")]
    fn load(numbers: &[i32; 8]) -> __m256i {
        // SAFETY: the array has all 32 bytes.
        unsafe { _mm256_loadu_si256(numbers.as_ptr().cast()) }
    }

    impl Lanes {
        #[inline]
        #[target_feature(enable = "avx2")]
        pub fn new(numbers: &[i16; 8]) -> Self {
            // SAFETY: the array has all 16 bytes.
            Self(_mm256_cvtepi16_epi32(unsafe { _mm_loadu_si128(numbers.as_ptr().cast()) }))
        }

        #[inline]
        #[target_feature(enable = "avx2")]
        pub fn centred(samples: &[[u8; 8]; 8]) -> [Self; 8] {
            samples.map(|row| {
                let row = _mm256_cvtepu8_epi32(_mm_cvtsi64_si128(i64::from_le_bytes(row)));
                Self(_mm256_sub_epi32(row, _mm256_set1_epi32(128)))
            })
        }

        #[inline]
        #[target_feature(enable = "avx2")]
        pub fn plus(self, other: Self) -> Self {
            Self(_mm256_add_epi32(self.0, other.0))
        }

        #[inline]
        #[target_feature(enable = "avx2")]
        pub fn minus(self, other: Self) -> Self {
            Self(_mm256_sub_epi32(self.0, other.0))
        }

        #[inline]
        #[target_feature(enable = "avx2")]
        pub fn raised<const BITS: i32>(self) -> Self {
            Self(_mm256_slli_epi32::<BITS>(self.0))
        }

        #[inline]
        #[target_feature(enable = "avx2")]
        pub fn descaled(self, bits: i32) -> Self {
            let half = _mm256_set1_epi32(1_i32.wrapping_shl(bits.wrapping_sub(1).cast_unsigned()));
            Self(_mm256_srav_epi32(_mm256_add_epi32(self.0, half), _mm256_set1_epi32(bits)))
        }

        #[inline]
        #[target_feature(enable = "avx2")]
        pub fn paired(self, other: Self) -> Pairs {
            Pairs(_mm256_blend_epi16::<0b1010_1010>(self.0, _mm256_slli_epi32::<16>(other.0)))
        }

        #[inline]
        #[target_feature(enable = "avx2")]
        pub fn divided(self, half: &[i32; 8], factor: &[i32; 8], shift: &[i32; 8]) -> Self {
            let sizes = _mm256_add_epi32(_mm256_abs_epi32(self.0), load(half));
            let sizes = _mm256_srav_epi32(_mm256_mullo_epi32(sizes, load(factor)), load(shift));
            Self(_mm256_sign_epi32(sizes, self.0))
        }

        #[inline]
        #[target_feature(enable = "avx2")]
        pub fn saturated(self) -> Self {
            let most = _mm256_set1_epi32(i16::MAX.into());
            Self(_mm256_max_epi32(_mm256_min_epi32(self.0, most), _mm256_set1_epi32(i16::MIN.into())))
        }

        /// The numbers in 16 bits each.
        #[inline]
        #[target_feature(enable = "avx2")]
        fn halved(self) -> __m128i {
            _mm256_castsi256_si128(_mm256_permute4x64_epi64::<0b1000>(_mm256_packs_epi32(self.0, self.0)))
        }

        #[inline]
        #[target_feature(enable = "avx2")]
        pub fn numbers(self) -> [i16; 8] {
            let mut numbers = [0; 8];
            // SAFETY: the array has all 16 bytes.
            unsafe { _mm_storeu_si128(numbers.as_mut_ptr().cast(), self.halved()) };
            numbers
        }

        #[inline]
        #[target_feature(enable = "avx2")]
        pub fn samples(self) -> [u8; 8] {
            let numbers = Self(_mm256_add_epi32(self.0, _mm256_set1_epi32(128))).halved();
            _mm_cvtsi128_si64(_mm_packus_epi16(numbers, numbers)).to_le_bytes()
        }

        #[inline]
        #[target_feature(enable = "avx2")]
        pub fn transposed(rows: [Self; 8]) -> [Self; 8] {
            // Four numbers of a column at a time, first those of rows 0 to 3 and then of 4 to 7.
            let quarters = |a: Self, b: Self, c: Self, d: Self| {
                let (low, high) = (_mm256_unpacklo_epi32(a.0, b.0), _mm256_unpackhi_epi32(a.0, b.0));
                let (lower, higher) = (_mm256_unpacklo_epi32(c.0, d.0), _mm256_unpackhi_epi32(c.0, d.0));
                [
                    _mm256_unpacklo_epi64(low, lower),
                    _mm256_unpackhi_epi64(low, lower),
                    _mm256_unpacklo_epi64(high, higher),
                    _mm256_unpackhi_epi64(high, higher),
                ]
            };
            let [r0, r1, r2, r3, r4, r5, r6, r7] = rows;
            let ([a0, a1, a2, a3], [b0, b1, b2, b3]) = (quarters(r0, r1, r2, r3), quarters(r4, r5, r6, r7));
            let near = |a, b| Self(_mm256_permute2x128_si256::<0x20>(a, b));
            let far = |a, b| Self(_mm256_permute2x128_si256::<0x31>(a, b));
            [near(a0, b0), near(a1, b1), near(a2, b2), near(a3, b3), far(a0, b0), far(a1, b1), far(a2, b2), far(a3, b3)]
        }
    }

    impl Pairs {
        #[inline]
        #[target_feature(enable = "avx2")]
        pub fn times(self, one: i16, other: i16) -> Lanes {
            let factors = i32::from(other).wrapping_shl(16) | i32::from(one.cast_unsigned());
            Lanes(_mm256_madd_epi16(self.0, _mm256_set1_epi32(factors)))
        }
    }
}
