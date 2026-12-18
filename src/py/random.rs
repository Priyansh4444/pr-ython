//! `random`: `CPython`'s Mersenne Twister, seeding and integer methods, so a seeded program
//! draws the same numbers as under `CPython`.

use super::ast::BinOp;
use super::bigint::{integer, narrow};
use super::builtins::{Kw, length, no_kw, take_kw};
use super::interp::{Ex, Interp, R, as_float, unsupported};
use super::objects::Obj;
use super::value::{ExcKind, Value};
use num_bigint::{BigInt, BigUint, Sign};
use num_traits::{Signed, ToPrimitive};
use sha2::Digest;
use std::cell::RefCell;
use std::rc::Rc;

const N: usize = 624;
const M: usize = 397;

/// MT19937 state plus the second normal deviate `gauss` keeps for its next call.
#[derive(Clone, Debug)]
pub struct Mt {
    state: [u32; N],
    index: usize,
    gauss_next: Option<f64>,
}

impl Mt {
    fn get(&self, i: usize) -> u32 {
        self.state.get(i).copied().unwrap_or_default()
    }

    fn set(&mut self, i: usize, value: u32) {
        if let Some(slot) = self.state.get_mut(i) {
            *slot = value;
        }
    }

    fn init_genrand(&mut self, seed: u32) {
        self.set(0, seed);
        let mut prev = seed;
        for (i, slot) in (1u32..).zip(self.state.iter_mut().skip(1)) {
            prev = 1_812_433_253u32.wrapping_mul(prev ^ (prev >> 30)).wrapping_add(i);
            *slot = prev;
        }
        self.index = N;
    }

    fn init_by_array(&mut self, key: &[u32]) {
        self.init_genrand(19_650_218);
        let (mut i, mut j) = (1usize, 0usize);
        for _ in 0..N.max(key.len()) {
            let prev = self.get(i.wrapping_sub(1));
            let mixed = (self.get(i) ^ (prev ^ (prev >> 30)).wrapping_mul(1_664_525))
                .wrapping_add(key.get(j).copied().unwrap_or_default())
                .wrapping_add(u32::try_from(j).unwrap_or_default());
            self.set(i, mixed);
            i = i.wrapping_add(1);
            j = j.wrapping_add(1);
            if i >= N {
                self.set(0, self.get(N - 1));
                i = 1;
            }
            if j >= key.len() {
                j = 0;
            }
        }
        for _ in 0..N - 1 {
            let prev = self.get(i.wrapping_sub(1));
            let mixed = (self.get(i) ^ (prev ^ (prev >> 30)).wrapping_mul(1_566_083_941))
                .wrapping_sub(u32::try_from(i).unwrap_or_default());
            self.set(i, mixed);
            i = i.wrapping_add(1);
            if i >= N {
                self.set(0, self.get(N - 1));
                i = 1;
            }
        }
        self.set(0, 0x8000_0000);
        self.gauss_next = None;
    }

    fn twist(&mut self) {
        for k in 0..N {
            let y = (self.get(k) & 0x8000_0000) | (self.get(k.wrapping_add(1) % N) & 0x7fff_ffff);
            let mag = if y & 1 == 0 { 0 } else { 0x9908_b0df };
            self.set(k, self.get(k.wrapping_add(M) % N) ^ (y >> 1) ^ mag);
        }
        self.index = 0;
    }

    fn next_u32(&mut self) -> u32 {
        if self.index >= N {
            self.twist();
        }
        let mut y = self.get(self.index);
        self.index = self.index.wrapping_add(1);
        y ^= y >> 11;
        y ^= (y << 7) & 0x9d2c_5680;
        y ^= (y << 15) & 0xefc6_0000;
        y ^ (y >> 18)
    }

    fn random(&mut self) -> f64 {
        let a = self.next_u32() >> 5;
        let b = self.next_u32() >> 6;
        f64::from(a).mul_add(67_108_864.0, f64::from(b)) * (1.0 / 9_007_199_254_740_992.0)
    }

    /// `getrandbits(k)` for `k` up to 64.
    fn bits(&mut self, k: u32) -> u64 {
        match k {
            0 => 0,
            1..=32 => u64::from(self.next_u32() >> 32u32.wrapping_sub(k)),
            _ => {
                let low = u64::from(self.next_u32());
                let high = self.next_u32().checked_shr(64u32.saturating_sub(k)).unwrap_or_default();
                low | (u64::from(high) << 32)
            }
        }
    }

    /// A uniform integer in `0..n`, `n > 0`, drawn as `_randbelow_with_getrandbits` does.
    pub fn below(&mut self, n: u64) -> u64 {
        let k = u64::BITS.wrapping_sub(n.leading_zeros());
        loop {
            let r = self.bits(k);
            if r < n {
                return r;
            }
        }
    }

    /// `getrandbits(k)` for any `k`.
    fn wide_bits(&mut self, k: u32) -> BigInt {
        let words = (0..k.div_ceil(32)).map(|word| self.bits(k.saturating_sub(word.saturating_mul(32)).min(32)));
        let digits = words.map(|word| u32::try_from(word).unwrap_or_default()).collect();
        BigInt::from(BigUint::new(digits))
    }

    /// As `below`, for any positive `n`.
    fn wide_below(&mut self, n: &BigInt) -> Option<BigInt> {
        let k = u32::try_from(n.bits()).ok()?;
        loop {
            let r = self.wide_bits(k);
            if r < *n {
                return Some(r);
            }
        }
    }

    fn seeded(key: &[u32]) -> Box<Self> {
        let mut mt = Box::new(Self { state: [0; N], index: N, gauss_next: None });
        mt.init_by_array(key);
        mt
    }

    pub fn from_entropy() -> Box<Self> {
        let mut bytes = [0u8; 32];
        // SAFETY: the buffer is valid for writes of its whole length, at most 256 bytes.
        let filled = unsafe { libc::getentropy(bytes.as_mut_ptr().cast(), bytes.len()) } == 0;
        let key: Vec<u32> = if filled {
            bytes.as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes(*c)).collect()
        } else {
            let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
            let seconds = u32::try_from(nanos.as_secs() & 0xffff_ffff).unwrap_or_default();
            vec![nanos.subsec_nanos(), seconds, std::process::id()]
        };
        Self::seeded(&key)
    }
}

/// The key `CPython` derives from a seed, or `None` to seed from the operating system.
fn seed_key(seed: &Value) -> R<Option<Vec<u32>>> {
    let seed = &super::bytearray::frozen(seed);
    let magnitude = match seed {
        Value::None => return Ok(None),
        Value::Int(n) => n.unsigned_abs(),
        Value::Bool(b) => u64::from(*b),
        Value::Str(_) | Value::Bytes(_) => {
            let text: &[u8] = match seed {
                Value::Str(s) => s.as_bytes(),
                Value::Bytes(b) => b,
                _ => &[],
            };
            // int.from_bytes(a + sha512(a).digest()), split into 32-bit words, low first.
            let mut whole = text.to_vec();
            whole.extend_from_slice(&sha2::Sha512::digest(text));
            let start = whole.iter().position(|&b| b != 0).unwrap_or(whole.len());
            let digits = whole.get(start..).unwrap_or_default();
            let key: Vec<u32> =
                digits.rchunks(4).map(|chunk| chunk.iter().fold(0u32, |word, &b| (word << 8) | u32::from(b))).collect();
            return Ok(Some(if key.is_empty() { vec![0] } else { key }));
        }
        Value::Float(_) => return unsupported("random.seed with a float"),
        _ => {
            return Err(Interp::type_error(
                "The only supported seed types are:\nNone, int, float, str, bytes, and bytearray.",
            ));
        }
    };
    let low = u32::try_from(magnitude & 0xffff_ffff).unwrap_or_default();
    let high = u32::try_from(magnitude >> 32).unwrap_or_default();
    Ok(Some(if high == 0 { vec![low] } else { vec![low, high] }))
}

fn new_generator(seed: &Value) -> R<Box<Mt>> {
    Ok(seed_key(seed)?.map_or_else(Mt::from_entropy, |key| Mt::seeded(&key)))
}

/// Which generator a call draws from: the module's hidden one or a `Random` instance.
enum Source {
    Module,
    Instance(Rc<Obj>),
}

impl Source {
    fn draw<T>(&self, interp: &mut Interp, f: impl FnOnce(&mut Mt) -> T) -> R<T> {
        match self {
            Self::Module => Ok(f(interp.rng.get_or_insert_with(Mt::from_entropy))),
            Self::Instance(obj) => match &**obj {
                Obj::Random(cell) => {
                    let mut mt = cell.try_borrow_mut().map_err(|_| Ex::Unsupported("reentrant random".into()))?;
                    Ok(f(&mut mt))
                }
                _ => unsupported("random generator state"),
            },
        }
    }

    fn reseed(&self, interp: &mut Interp, mt: Box<Mt>) -> R<()> {
        match self {
            Self::Module => interp.rng = Some(mt),
            Self::Instance(obj) => match &**obj {
                Obj::Random(cell) => {
                    *cell.try_borrow_mut().map_err(|_| Ex::Unsupported("reentrant random".into()))? = mt;
                }
                _ => return unsupported("random generator state"),
            },
        }
        Ok(())
    }

    /// A number of the range with these bounds and step, unless that is empty.
    fn large(&self, interp: &mut Interp, low: &BigInt, high: &BigInt, step: &BigInt) -> R<Value> {
        let top = high.checked_sub(low).and_then(|width| width.checked_add(step)?.checked_sub(&step.signum()));
        let count = top.and_then(|top| top.checked_div(step)).filter(|count| count.sign() == Sign::Plus);
        let Some(count) = count else { return unsupported("an empty range of large integers") };
        let chosen = self.draw(interp, |mt| mt.wide_below(&count))?;
        narrow(chosen.and_then(|chosen| chosen.checked_mul(step)?.checked_add(low)).ok_or_else(overflow)?)
    }

    fn below(&self, interp: &mut Interp, n: i64) -> R<i64> {
        let n = u64::try_from(n).map_err(|_| Ex::Unsupported("random range".into()))?;
        let r = self.draw(interp, |mt| mt.below(n))?;
        i64::try_from(r).map_err(|_| Ex::Unsupported("random range".into()))
    }
}

/// `operator.index`: ints and bools, anything else is a `TypeError`.
fn index(value: &Value) -> R<i64> {
    match value {
        Value::Int(n) => Ok(*n),
        Value::Bool(b) => Ok(i64::from(*b)),
        other => Err(Interp::not_an_integer(other)),
    }
}

fn overflow() -> Ex {
    Ex::Unsupported("integer overflow in random".into())
}

fn value_error(message: impl Into<String>) -> Ex {
    Interp::exc(ExcKind::ValueError, message)
}

fn int(n: usize) -> R<Value> {
    i64::try_from(n).map(Value::Int).map_err(|_| overflow())
}

fn positional(args: &[Value], kw: &mut Kw, names: &[&str], required: usize, function: &str) -> R<Vec<Option<Value>>> {
    if args.len() > names.len() {
        return unsupported(format!("too many arguments to random.{function}"));
    }
    let mut out = Vec::with_capacity(names.len());
    for (i, name) in names.iter().enumerate() {
        let value = match args.get(i) {
            Some(value) => {
                if take_kw(kw, name).is_some() {
                    return unsupported(format!("random.{function} argument given twice"));
                }
                Some(value.clone())
            }
            None => take_kw(kw, name),
        };
        if value.is_none() && i < required {
            return unsupported(format!("random.{function} missing argument"));
        }
        out.push(value);
    }
    no_kw(kw, function)?;
    Ok(out)
}

pub fn function(interp: &mut Interp, name: &str, args: &[Value], mut kw: Kw) -> R<Value> {
    if name == "Random" {
        let [seed] =
            <[Option<Value>; 1]>::try_from(positional(args, &mut kw, &["x"], 0, name)?).map_err(|_| overflow())?;
        let mt = new_generator(&seed.unwrap_or(Value::None))?;
        return Ok(Value::Obj(Rc::new(Obj::Random(RefCell::new(mt)))));
    }
    call(interp, &Source::Module, name, args, kw)
}

pub fn method(interp: &mut Interp, obj: &Rc<Obj>, name: &str, args: &[Value], kw: Kw) -> R<Value> {
    call(interp, &Source::Instance(obj.clone()), name, args, kw)
}

fn call(interp: &mut Interp, source: &Source, name: &str, args: &[Value], mut kw: Kw) -> R<Value> {
    match name {
        "seed" => {
            let [seed, version] =
                <[Option<Value>; 2]>::try_from(positional(args, &mut kw, &["a", "version"], 0, name)?)
                    .map_err(|_| overflow())?;
            if version.is_some_and(|v| !matches!(v, Value::Int(2))) {
                return unsupported("random.seed version");
            }
            let mt = new_generator(&seed.unwrap_or(Value::None))?;
            source.reseed(interp, mt)?;
            Ok(Value::None)
        }
        "random" => {
            no_kw(&kw, name)?;
            if !args.is_empty() {
                return unsupported("random.random arguments");
            }
            source.draw(interp, Mt::random).map(Value::Float)
        }
        "getrandbits" => {
            no_kw(&kw, name)?;
            getrandbits(interp, source, args)
        }
        "randbytes" => randbytes(interp, source, args, kw),
        "randint" => {
            no_kw(&kw, name)?;
            let [a, b] = args else { return unsupported("random.randint arguments") };
            if is_large(a) || is_large(b) {
                let high = integer(b)?.checked_add(&1.into()).ok_or_else(overflow)?;
                return source.large(interp, &integer(a)?, &high, &1.into());
            }
            let (a, b) = (index(a)?, index(b)?);
            if b < a {
                return Err(value_error(format!("empty range in randint({a}, {b})")));
            }
            let width = b.checked_sub(a).and_then(|w| w.checked_add(1)).ok_or_else(overflow)?;
            let r = source.below(interp, width)?;
            a.checked_add(r).map(Value::Int).ok_or_else(overflow)
        }
        "randrange" => randrange(interp, source, args, kw),
        "choice" => {
            no_kw(&kw, name)?;
            let [seq] = args else { return unsupported("random.choice arguments") };
            let n = length(interp, seq)?;
            if n == 0 {
                return Err(Interp::exc(ExcKind::IndexError, "Cannot choose from an empty sequence"));
            }
            let i = source.below(interp, i64::try_from(n).map_err(|_| overflow())?)?;
            interp.get_item(seq, &Value::Int(i))
        }
        "shuffle" => {
            no_kw(&kw, name)?;
            let [Value::List(list)] = args else { return unsupported("random.shuffle of a non-list") };
            let len = list.borrow().len();
            for i in (1..len).rev() {
                let j = source.below(interp, i64::try_from(i).map_err(|_| overflow())?.saturating_add(1))?;
                let j = usize::try_from(j).map_err(|_| overflow())?;
                let mut items = list.borrow_mut();
                if i >= items.len() || j >= items.len() {
                    return unsupported("list changed size during shuffle");
                }
                items.swap(i, j);
            }
            Ok(Value::None)
        }
        "sample" => sample(interp, source, args, kw),
        "choices" => choices(interp, source, args, kw),
        "uniform" => {
            no_kw(&kw, name)?;
            let [a, b] = args else { return unsupported("random.uniform arguments") };
            let u = source.draw(interp, Mt::random)?;
            let width = interp.binop(BinOp::Sub, b.clone(), a.clone())?;
            let scaled = interp.binop(BinOp::Mul, width, Value::Float(u))?;
            interp.binop(BinOp::Add, a.clone(), scaled)
        }
        "gauss" | "normalvariate" => {
            let [mu, sigma] = <[Option<Value>; 2]>::try_from(positional(args, &mut kw, &["mu", "sigma"], 0, name)?)
                .map_err(|_| overflow())?;
            let mu = mu.as_ref().map_or(Ok(0.0), as_float)?;
            let sigma = sigma.as_ref().map_or(Ok(1.0), as_float)?;
            let z = if name == "gauss" { source.draw(interp, gauss)? } else { source.draw(interp, normal)? };
            // Rounded twice, as CPython computes mu + z * sigma.
            let spread = z * sigma;
            Ok(Value::new_float(mu + spread))
        }
        "expovariate" => {
            let [lambd] = <[Option<Value>; 1]>::try_from(positional(args, &mut kw, &["lambd"], 0, name)?)
                .map_err(|_| overflow())?;
            let lambd = lambd.as_ref().map_or(Ok(1.0), as_float)?;
            if lambd == 0.0 {
                return unsupported("expovariate with zero rate");
            }
            let u = source.draw(interp, Mt::random)?;
            Ok(Value::new_float(-(1.0 - u).ln() / lambd))
        }
        _ => unsupported(format!("random.{name}")),
    }
}

fn gauss(mt: &mut Mt) -> f64 {
    if let Some(z) = mt.gauss_next.take() {
        return z;
    }
    let x2pi = mt.random() * std::f64::consts::TAU;
    let g2rad = (-2.0 * (1.0 - mt.random()).ln()).sqrt();
    mt.gauss_next = Some(x2pi.sin() * g2rad);
    x2pi.cos() * g2rad
}

fn normal(mt: &mut Mt) -> f64 {
    // NV_MAGICCONST = 4 * exp(-0.5) / sqrt(2.0)
    const MAGIC: f64 = 1.715_527_769_921_413_5;
    loop {
        let u1 = mt.random();
        let u2 = 1.0 - mt.random();
        let z = MAGIC * (u1 - 0.5) / u2;
        if z * z / 4.0 <= -u2.ln() {
            return z;
        }
    }
}

fn randbytes(interp: &mut Interp, source: &Source, args: &[Value], mut kw: Kw) -> R<Value> {
    let [count] =
        <[Option<Value>; 1]>::try_from(positional(args, &mut kw, &["n"], 1, "randbytes")?).map_err(|_| overflow())?;
    let count = index(&count.unwrap_or(Value::None))?;
    let bits = u32::try_from(count).ok().and_then(|count| count.checked_mul(8));
    let Some(bits) = bits else { return unsupported("that many random bytes") };
    let drawn = source.draw(interp, |mt| mt.wide_bits(bits))?;
    let mut bytes = drawn.magnitude().to_bytes_le();
    bytes.resize(usize::try_from(count).map_err(|_| overflow())?, 0);
    Ok(Value::Bytes(bytes.into()))
}

fn getrandbits(interp: &mut Interp, source: &Source, args: &[Value]) -> R<Value> {
    let [k] = args else { return unsupported("random.getrandbits arguments") };
    let k = index(k)?;
    if k < 0 {
        // The message differs between CPython versions.
        return Err(Interp::exc_inexact(ExcKind::ValueError, "negative bit count"));
    }
    let k = u32::try_from(k).map_err(|_| overflow())?;
    if k >= 64 {
        return source.draw(interp, |mt| mt.wide_bits(k)).and_then(narrow);
    }
    let bits = source.draw(interp, |mt| mt.bits(k))?;
    i64::try_from(bits).map(Value::Int).map_err(|_| overflow())
}

/// Whether a number, or the difference of it and another that is not, may take more than 64 bits.
const fn is_large(value: &Value) -> bool {
    matches!(value, Value::BigInt(_)) || matches!(value, Value::Int(n) if n.unsigned_abs() >= 1 << 62)
}

fn randrange(interp: &mut Interp, source: &Source, args: &[Value], mut kw: Kw) -> R<Value> {
    let [lower, upper, jump] =
        <[Option<Value>; 3]>::try_from(positional(args, &mut kw, &["start", "stop", "step"], 1, "randrange")?)
            .map_err(|_| overflow())?;
    let first = lower.unwrap_or(Value::None);
    if [Some(&first), upper.as_ref(), jump.as_ref()].into_iter().flatten().any(is_large) {
        let (low, high) = match &upper {
            None | Some(Value::None) if jump.is_none() => (0.into(), integer(&first)?),
            None => return unsupported("a step without a stop"),
            Some(last) => (integer(&first)?, integer(last)?),
        };
        let step = jump.as_ref().map_or_else(|| Ok(1.into()), integer)?;
        return source.large(interp, &low, &high, &step);
    }
    let low = index(&first)?;
    let Some(last) = upper.filter(|v| !matches!(v, Value::None)) else {
        if jump.is_some() {
            return Err(Interp::type_error("Missing a non-None stop argument"));
        }
        if low > 0 {
            return source.below(interp, low).map(Value::Int);
        }
        return Err(value_error("empty range for randrange()"));
    };
    let high = index(&last)?;
    let width = high.checked_sub(low).ok_or_else(overflow)?;
    let stride = jump.unwrap_or(Value::Int(1));
    let increment = index(&stride)?;
    let shown = |interp: &mut Interp, v: &Value| interp.str_value(v);
    if increment == 1 {
        if width > 0 {
            let r = source.below(interp, width)?;
            return low.checked_add(r).map(Value::Int).ok_or_else(overflow);
        }
        let (a, b) = (shown(interp, &first)?, shown(interp, &last)?);
        return Err(value_error(format!("empty range in randrange({a}, {b})")));
    }
    let n = match increment.signum() {
        1 => width.checked_add(increment.wrapping_sub(1)),
        -1 => width.checked_add(increment.wrapping_add(1)),
        _ => return Err(value_error("zero step for randrange()")),
    }
    .and_then(|top| super::interp::floor_divmod(top, increment))
    .map(|(q, _)| q)
    .ok_or_else(overflow)?;
    if n <= 0 {
        let (a, b, c) = (shown(interp, &first)?, shown(interp, &last)?, shown(interp, &stride)?);
        return Err(value_error(format!("empty range in randrange({a}, {b}, {c})")));
    }
    let r = source.below(interp, n)?;
    r.checked_mul(increment).and_then(|offset| low.checked_add(offset)).map(Value::Int).ok_or_else(overflow)
}

fn sample(interp: &mut Interp, source: &Source, args: &[Value], mut kw: Kw) -> R<Value> {
    if take_kw(&mut kw, "counts").is_some_and(|c| !matches!(c, Value::None)) {
        return unsupported("random.sample counts");
    }
    let [population, k] = <[Option<Value>; 2]>::try_from(positional(args, &mut kw, &["population", "k"], 2, "sample")?)
        .map_err(|_| overflow())?;
    let Some(population) = population else { return unsupported("random.sample arguments") };
    let Some(k) = k else { return unsupported("random.sample arguments") };
    match &population {
        Value::List(_) | Value::Tuple(_) | Value::Str(_) | Value::Bytes(_) | Value::Range(_) => {}
        Value::Set(_) | Value::FrozenSet(_) | Value::Dict(_) => {
            return Err(Interp::type_error("Population must be a sequence.  For dicts or sets, use sorted(d)."));
        }
        _ => return unsupported("random.sample population"),
    }
    let n = length(interp, &population)?;
    let k = index(&k)?;
    let k = usize::try_from(k).ok().filter(|&k| k <= n);
    let Some(k) = k else { return Err(value_error("Sample larger than population or is negative")) };
    let mut setsize: u64 = 21;
    if k > 5 {
        let kf = (k.to_f64().ok_or_else(overflow)?) * 3.0;
        let power = kf.log(4.0).ceil().to_u32().ok_or_else(overflow)?;
        setsize = 4u64.checked_pow(power).and_then(|p| p.checked_add(setsize)).ok_or_else(overflow)?;
    }
    let n_i = i64::try_from(n).map_err(|_| overflow())?;
    let mut result = Vec::with_capacity(k);
    if u64::try_from(n).map_err(|_| overflow())? <= setsize {
        let mut pool = Vec::with_capacity(n);
        for i in 0..n_i {
            pool.push(interp.get_item(&population, &Value::Int(i))?);
        }
        for i in 0..k {
            let remaining = n.checked_sub(i).ok_or_else(overflow)?;
            let j = source.below(interp, i64::try_from(remaining).map_err(|_| overflow())?)?;
            let j = usize::try_from(j).map_err(|_| overflow())?;
            let last = pool.get(remaining.saturating_sub(1)).cloned().ok_or_else(overflow)?;
            let slot = pool.get_mut(j).ok_or_else(overflow)?;
            result.push(std::mem::replace(slot, last));
        }
    } else {
        let mut selected = std::collections::HashSet::with_capacity(k);
        for _ in 0..k {
            let mut j = source.below(interp, n_i)?;
            while !selected.insert(j) {
                j = source.below(interp, n_i)?;
            }
            result.push(interp.get_item(&population, &Value::Int(j))?);
        }
    }
    Ok(Value::list(result))
}

fn choices(interp: &mut Interp, source: &Source, args: &[Value], mut kw: Kw) -> R<Value> {
    let cum_weights = take_kw(&mut kw, "cum_weights").filter(|v| !matches!(v, Value::None));
    let k = take_kw(&mut kw, "k");
    let [population, weights] =
        <[Option<Value>; 2]>::try_from(positional(args, &mut kw, &["population", "weights"], 1, "choices")?)
            .map_err(|_| overflow())?;
    let Some(population) = population else { return unsupported("random.choices arguments") };
    let weights = weights.filter(|v| !matches!(v, Value::None));
    let k = match k {
        None => 1,
        Some(k) => index(&k)?,
    };
    let n = length(interp, &population)?;
    let count = usize::try_from(k).unwrap_or(0);
    let mut out = Vec::with_capacity(count.min(1 << 20));
    let cum: Vec<Value> = match (weights, cum_weights) {
        (None, None) => {
            let nf = n.to_f64().ok_or_else(overflow)?;
            for _ in 0..count {
                let u = source.draw(interp, Mt::random)?;
                let i = (u * nf).floor().to_i64().ok_or_else(overflow)?;
                out.push(interp.get_item(&population, &Value::Int(i))?);
            }
            return Ok(Value::list(out));
        }
        (Some(Value::Int(given)), None) => {
            return Err(Interp::type_error(format!("The number of choices must be a keyword argument: k={given}")));
        }
        (Some(_), Some(_)) => return Err(Interp::type_error("Cannot specify both weights and cumulative weights")),
        (Some(weights), None) => {
            let mut total: Option<Value> = None;
            let mut cum = Vec::new();
            for w in interp.collect_values(&weights)? {
                let next = match total.take() {
                    None => w,
                    Some(t) => interp.binop(BinOp::Add, t, w)?,
                };
                cum.push(next.clone());
                total = Some(next);
            }
            cum
        }
        (None, Some(cum)) => interp.collect_values(&cum)?,
    };
    if cum.len() != n {
        return Err(value_error("The number of weights does not match the population"));
    }
    let bounds = cum.iter().map(as_float).collect::<R<Vec<f64>>>()?;
    let total = bounds.last().copied().unwrap_or_default() + 0.0;
    if total <= 0.0 {
        return Err(value_error("Total of weights must be greater than zero"));
    }
    if !total.is_finite() {
        return Err(value_error("Total of weights must be finite"));
    }
    let hi = n.saturating_sub(1);
    for _ in 0..count {
        let x = source.draw(interp, Mt::random)? * total;
        // bisect_right(cum_weights, x, 0, hi)
        let (mut lo, mut top) = (0usize, hi);
        while lo < top {
            let mid = lo.midpoint(top);
            if x < bounds.get(mid).copied().unwrap_or_default() {
                top = mid;
            } else {
                lo = mid.saturating_add(1);
            }
        }
        out.push(interp.get_item(&population, &int(lo)?)?);
    }
    Ok(Value::list(out))
}
