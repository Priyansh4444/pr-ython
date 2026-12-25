//! The types of numbers that arrays hold, and conversions between them as C has them.

use num_traits::{AsPrimitive, Float};

/// A `dtype`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Type {
    Bool,
    I8,
    U8,
    I16,
    U16,
    I32,
    U32,
    I64,
    U64,
    F32,
    F64,
}

/// The kinds of types, each of which holds all values of those before.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Bool,
    Unsigned,
    Signed,
    Float,
}

impl Type {
    /// Every type with its name, the class of its scalars in `repr` and the code of its bytes.
    pub const ALL: [(Self, &'static str, &'static str); 11] = [
        (Self::Bool, "bool", "|b1"),
        (Self::I8, "int8", "|i1"),
        (Self::U8, "uint8", "|u1"),
        (Self::I16, "int16", "<i2"),
        (Self::U16, "uint16", "<u2"),
        (Self::I32, "int32", "<i4"),
        (Self::U32, "uint32", "<u4"),
        (Self::I64, "int64", "<i8"),
        (Self::U64, "uint64", "<u8"),
        (Self::F32, "float32", "<f4"),
        (Self::F64, "float64", "<f8"),
    ];

    fn entry(self) -> (Self, &'static str, &'static str) {
        Self::ALL.into_iter().find(|(kind, ..)| *kind == self).unwrap_or((self, "", ""))
    }

    pub fn name(self) -> &'static str {
        self.entry().1
    }

    /// The code of its bytes in the array interface and in files.
    pub fn code(self) -> &'static str {
        self.entry().2
    }

    /// The type of a name or code that a program can give.
    pub fn named(name: &str) -> Option<Self> {
        let bare = name.trim_start_matches(['<', '|', '=']);
        let known = |(_, long, code): &(Self, &str, &str)| *long == name || code.get(1..) == Some(bare);
        if let Some((kind, ..)) = Self::ALL.iter().find(|entry| known(entry)) {
            return Some(*kind);
        }
        Some(match name {
            "bool_" | "?" => Self::Bool,
            "b" | "byte" => Self::I8,
            "B" | "ubyte" => Self::U8,
            "h" | "short" => Self::I16,
            "H" | "ushort" => Self::U16,
            "i" | "intc" => Self::I32,
            "I" | "uintc" => Self::U32,
            "int" | "l" | "q" | "int_" | "intp" | "long" => Self::I64,
            "uint" | "L" | "Q" | "uintp" | "ulong" => Self::U64,
            "f" | "single" => Self::F32,
            "float" | "d" | "double" => Self::F64,
            _ => return None,
        })
    }

    pub const fn kind(self) -> Kind {
        match self {
            Self::Bool => Kind::Bool,
            Self::U8 | Self::U16 | Self::U32 | Self::U64 => Kind::Unsigned,
            Self::I8 | Self::I16 | Self::I32 | Self::I64 => Kind::Signed,
            Self::F32 | Self::F64 => Kind::Float,
        }
    }

    pub const fn is_float(self) -> bool {
        matches!(self, Self::F32 | Self::F64)
    }

    pub const fn is_integer(self) -> bool {
        matches!(self.kind(), Kind::Unsigned | Kind::Signed)
    }

    /// The bytes of a number.
    pub const fn size(self) -> usize {
        match self {
            Self::Bool | Self::I8 | Self::U8 => 1,
            Self::I16 | Self::U16 => 2,
            Self::I32 | Self::U32 | Self::F32 => 4,
            Self::I64 | Self::U64 | Self::F64 => 8,
        }
    }

    /// The least and the greatest integer it holds.
    pub fn bounds(self) -> (i128, i128) {
        let bits = self.size().saturating_mul(8);
        let whole = 1_i128.checked_shl(bits.as_()).unwrap_or(0);
        match self.kind() {
            Kind::Bool => (0, 1),
            Kind::Unsigned => (0, whole.wrapping_sub(1)),
            Kind::Signed | Kind::Float => ((whole / 2).wrapping_neg(), (whole / 2).wrapping_sub(1)),
        }
    }

    /// The type that holds the numbers of both, as `result_type` finds it.
    pub fn joined(self, other: Self) -> Self {
        let (low, high) = if self <= other { (self, other) } else { (other, self) };
        match (low.kind(), high.kind()) {
            (Kind::Unsigned | Kind::Signed, Kind::Float) if high == Self::F32 && low.size() > 2 => Self::F64,
            (Kind::Unsigned, Kind::Signed) | (Kind::Signed, Kind::Unsigned) => {
                let (signed, unsigned) = if low.kind() == Kind::Signed { (low, high) } else { (high, low) };
                let wider = match unsigned {
                    Self::U8 => Self::I16,
                    Self::U16 => Self::I32,
                    Self::U32 => Self::I64,
                    _ => Self::F64,
                };
                if signed.size() > unsigned.size() { signed } else { wider }
            }
            _ => high,
        }
    }
}

/// A number of one of the types.
pub trait Number: Copy + Default + PartialOrd + std::fmt::Debug + 'static {
    const TYPE: Type;

    fn from_int(value: i64) -> Self;
    fn from_float(value: f64) -> Self;
    /// Without a loss, but for the type of 64 bits without a sign, which keeps its bits.
    fn int(self) -> i64;
    fn float(self) -> f64;
    fn wrap(values: Vec<Self>) -> Numbers;
    fn all(numbers: &Numbers) -> &[Self];
    fn all_mut(numbers: &mut Numbers) -> &mut [Self];
    fn put(self, out: &mut Vec<u8>);
    fn take(bytes: &[u8]) -> Self;
}

/// A float with the operators of its type.
pub trait Real: Number + Float {
    const HALF: Self;

    fn plus(self, other: Self) -> Self;
    fn minus(self, other: Self) -> Self;
    fn times(self, other: Self) -> Self;
    fn over(self, other: Self) -> Self;
    fn remainder(self, other: Self) -> Self;
}

macro_rules! real {
    ($($number:ty)+) => {
        $(impl Real for $number {
            const HALF: Self = 0.5;

            #[inline]
            fn plus(self, other: Self) -> Self {
                self + other
            }

            #[inline]
            fn minus(self, other: Self) -> Self {
                self - other
            }

            #[inline]
            fn times(self, other: Self) -> Self {
                self * other
            }

            #[inline]
            fn over(self, other: Self) -> Self {
                self / other
            }

            #[inline]
            fn remainder(self, other: Self) -> Self {
                self % other
            }
        })+
    };
}

real!(f32 f64);

/// Numbers of one type, side by side.
#[derive(Debug)]
pub enum Numbers {
    Bool(Vec<bool>),
    I8(Vec<i8>),
    U8(Vec<u8>),
    I16(Vec<i16>),
    U16(Vec<u16>),
    I32(Vec<i32>),
    U32(Vec<u32>),
    I64(Vec<i64>),
    U64(Vec<u64>),
    F32(Vec<f32>),
    F64(Vec<f64>),
}

/// A float as an integer of 64 bits, where all that do not fit are the least one.
fn whole(value: f64) -> i64 {
    if (-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0).contains(&value) { value.as_() } else { i64::MIN }
}

macro_rules! number {
    ($($name:ident: $number:ty, |$float:ident| $from_float:expr;)+) => {
        $(impl Number for $number {
            const TYPE: Type = Type::$name;

            #[inline]
            fn from_int(value: i64) -> Self {
                value.as_()
            }

            #[inline]
            fn from_float($float: f64) -> Self {
                $from_float
            }

            #[inline]
            fn int(self) -> i64 {
                self.as_()
            }

            #[inline]
            fn float(self) -> f64 {
                self.as_()
            }

            number!(common $name);

            fn put(self, out: &mut Vec<u8>) {
                out.extend(self.to_le_bytes());
            }

            fn take(bytes: &[u8]) -> Self {
                bytes.first_chunk().map_or_else(Self::default, |bytes| Self::from_le_bytes(*bytes))
            }
        })+
    };
    (common $name:ident) => {
        fn wrap(values: Vec<Self>) -> Numbers {
            Numbers::$name(values)
        }

        fn all(numbers: &Numbers) -> &[Self] {
            if let Numbers::$name(values) = numbers { values } else { &[] }
        }

        fn all_mut(numbers: &mut Numbers) -> &mut [Self] {
            if let Numbers::$name(values) = numbers { values } else { &mut [] }
        }
    };
}

/// A float as C makes a small integer of it: through one of 32 bits.
#[inline]
fn narrow(value: f64) -> i32 {
    if value > -2_147_483_649.0 && value < 2_147_483_648.0 { value.as_() } else { i32::MIN }
}

number! {
    I8: i8, |value| narrow(value).as_();
    U8: u8, |value| narrow(value).as_();
    I16: i16, |value| narrow(value).as_();
    U16: u16, |value| narrow(value).as_();
    I32: i32, |value| narrow(value);
    U32: u32, |value| whole(value).as_();
    I64: i64, |value| whole(value);
    U64: u64, |value| if value < 0.0 { whole(value).as_() } else { value.as_() };
    F32: f32, |value| value.as_();
    F64: f64, |value| value;
}

impl Number for bool {
    const TYPE: Type = Type::Bool;

    #[inline]
    fn from_int(value: i64) -> Self {
        value != 0
    }

    #[inline]
    fn from_float(value: f64) -> Self {
        value != 0.0
    }

    #[inline]
    fn int(self) -> i64 {
        self.into()
    }

    #[inline]
    fn float(self) -> f64 {
        f64::from(u8::from(self))
    }

    number!(common Bool);

    fn put(self, out: &mut Vec<u8>) {
        out.push(self.into());
    }

    fn take(bytes: &[u8]) -> Self {
        bytes.first().is_some_and(|byte| *byte != 0)
    }
}

/// Runs an expression with the type `$number` that stands for a [`Type`].
macro_rules! with_type {
    ($kind:expr, $number:ident => $run:expr) => {{
        macro_rules! run {
            ($type:ty) => {{
                type $number = $type;
                $run
            }};
        }
        match $kind {
            Type::Bool => run!(bool),
            Type::I8 => run!(i8),
            Type::U8 => run!(u8),
            Type::I16 => run!(i16),
            Type::U16 => run!(u16),
            Type::I32 => run!(i32),
            Type::U32 => run!(u32),
            Type::I64 => run!(i64),
            Type::U64 => run!(u64),
            Type::F32 => run!(f32),
            Type::F64 => run!(f64),
        }
    }};
}
pub(super) use with_type;

impl Numbers {
    pub const fn kind(&self) -> Type {
        match self {
            Self::Bool(_) => Type::Bool,
            Self::I8(_) => Type::I8,
            Self::U8(_) => Type::U8,
            Self::I16(_) => Type::I16,
            Self::U16(_) => Type::U16,
            Self::I32(_) => Type::I32,
            Self::U32(_) => Type::U32,
            Self::I64(_) => Type::I64,
            Self::U64(_) => Type::U64,
            Self::F32(_) => Type::F32,
            Self::F64(_) => Type::F64,
        }
    }

    /// The numbers that `bytes` hold, one after the other.
    pub fn from_bytes(kind: Type, bytes: &[u8]) -> Self {
        with_type!(kind, T => T::wrap(bytes.chunks_exact(kind.size()).map(T::take).collect()))
    }
}

/// `value` as another type.
#[inline]
pub fn cast<A: Number, B: Number>(value: A) -> B {
    if A::TYPE.is_float() || A::TYPE == Type::U64 && B::TYPE.is_float() {
        B::from_float(value.float())
    } else {
        B::from_int(value.int())
    }
}
