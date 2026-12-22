//! `itertools`. Each iterator works out an item when it is asked for one, as in `CPython`, so that
//! endless sources end where the program stops, and a loop that breaks pays for what it used.

use super::ast::{BinOp, CmpOp};
use super::builtins::{Kw, arity, expect_int, no_kw, take_kw};
use super::interp::{Interp, Iter, R, plain_compare, unsupported};
use super::modules::{arg, exact_args, function_name, positional_or_keyword};
use super::shared::Shared;
use super::value::{ExcKind, Value};
use std::cell::RefCell;
use std::rc::Rc;

/// The iterators that ask others for their items. A source that is `None` has ended for good.
pub enum Tool {
    /// What comes next if that is known already, and the total so far.
    Accumulate {
        source: Value,
        function: Option<Value>,
        initial: Option<Value>,
        total: Option<Value>,
    },
    Batched {
        source: Option<Value>,
        size: usize,
        strict: bool,
    },
    Chain {
        sources: Option<Value>,
        current: Option<Value>,
    },
    Compress {
        data: Value,
        selectors: Value,
    },
    Cycle {
        source: Option<Value>,
        saved: Vec<Value>,
        at: usize,
    },
    DropWhile {
        test: Value,
        source: Value,
        dropping: bool,
    },
    FilterFalse {
        test: Value,
        source: Value,
    },
    /// One of the groups, which only gives items until the next one is asked for.
    Group {
        groups: Rc<RefCell<Groups>>,
        number: usize,
    },
    GroupBy(Rc<RefCell<Groups>>),
    Pairwise {
        source: Option<Value>,
        last: Option<Value>,
    },
    Repeat {
        value: Value,
        left: Option<usize>,
    },
    StarMap {
        function: Value,
        source: Value,
    },
    TakeWhile {
        test: Value,
        source: Option<Value>,
    },
    ZipLongest {
        sources: Vec<Option<Value>>,
        fill: Value,
    },
}

/// What a `groupby` shares with its groups.
pub struct Groups {
    source: Value,
    function: Option<Value>,
    /// The key of the last item taken from the source, and the item if no group has given it yet.
    ahead: Option<(Value, Option<Value>)>,
    /// The number of groups so far, and the key of the last.
    number: usize,
    key: Option<Value>,
}

/// The iterators over selections of items, in the order of the items' indices.
pub struct Picks {
    kind: Pick,
    /// What each place of a product chooses from. The others choose from one pool.
    pools: Vec<Shared<Value>>,
    /// The index at each place. A permutation has those that it leaves out after them.
    at: Vec<usize>,
    /// How many choices are left at each place of a permutation.
    left: Vec<usize>,
    fresh: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pick {
    Product,
    Permutations,
    Combinations,
    /// `combinations_with_replacement`.
    Repeated,
}

pub fn function(interp: &mut Interp, name: &str, args: &[Value], mut kw: Kw) -> R<Value> {
    let tool = match name {
        "product" | "permutations" | "combinations" | "combinations_with_replacement" => {
            let picks = Picks::new(interp, name, args, kw)?;
            let ended = || Iter::Done(function_name("itertools", name).map_or("", |name| name));
            return Ok(Interp::make_iter(picks.map_or_else(ended, |picks| Iter::Picks(Box::new(picks)))));
        }
        "count" => {
            let start = positional_or_keyword(args, 0, &mut kw, "start").unwrap_or(Value::Int(0));
            let step = positional_or_keyword(args, 1, &mut kw, "step").unwrap_or(Value::Int(1));
            no_kw(&kw, name)?;
            let (Value::Int(start), Value::Int(step)) = (start, step) else { return unsupported("non-integer count") };
            return Ok(Interp::make_iter(Iter::Count(start, step)));
        }
        "islice" => return islice(interp, args, &kw),
        "accumulate" => {
            let function = positional_or_keyword(args, 1, &mut kw, "func").filter(non_none);
            let initial = take_kw(&mut kw, "initial").filter(non_none);
            Tool::Accumulate { source: interp.iter_value(arg(args, 0)?)?, function, initial, total: None }
        }
        "groupby" => {
            let function = positional_or_keyword(args, 1, &mut kw, "key").filter(non_none);
            let source = interp.iter_value(arg(args, 0)?)?;
            Tool::GroupBy(Rc::new(RefCell::new(Groups { source, function, ahead: None, number: 0, key: None })))
        }
        "zip_longest" => {
            let fill = take_kw(&mut kw, "fillvalue").unwrap_or(Value::None);
            let sources = args.iter().map(|arg| interp.iter_value(arg).map(Some)).collect::<R<_>>()?;
            Tool::ZipLongest { sources, fill }
        }
        "repeat" => {
            let times = positional_or_keyword(args, 1, &mut kw, "times");
            let left = times.map(|times| expect_int(&times, "times")).transpose()?;
            let left = left.map(|times| usize::try_from(times).unwrap_or_default());
            Tool::Repeat { value: arg(args, 0)?.clone(), left }
        }
        "chain" => Tool::Chain { sources: Some(interp.iter_value(&Value::tuple(args.to_vec()))?), current: None },
        "from_iterable" | "cycle" | "pairwise" => {
            let [source] = exact_args(args, name)?;
            let source = Some(interp.iter_value(source)?);
            match name {
                "cycle" => Tool::Cycle { source, saved: Vec::new(), at: 0 },
                "pairwise" => Tool::Pairwise { source, last: None },
                _ => Tool::Chain { sources: source, current: None },
            }
        }
        "batched" => {
            let strict = take_kw(&mut kw, "strict").map(|strict| interp.truthy(&strict)).transpose()?;
            let [source, size] = exact_args(args, name)?;
            let size = expect_int(size, "n")?;
            if size < 1 {
                return Err(Interp::exc(ExcKind::ValueError, "n must be at least one"));
            }
            let Ok(size) = usize::try_from(size) else { return unsupported("batched() of this size") };
            Tool::Batched { source: Some(interp.iter_value(source)?), size, strict: strict == Some(true) }
        }
        _ => {
            let [first, second] = exact_args(args, name)?;
            if name == "compress" {
                Tool::Compress { data: interp.iter_value(first)?, selectors: interp.iter_value(second)? }
            } else {
                let (test, source) = (first.clone(), interp.iter_value(second)?);
                match name {
                    "starmap" => Tool::StarMap { function: test, source },
                    "takewhile" => Tool::TakeWhile { test, source: Some(source) },
                    "dropwhile" => Tool::DropWhile { test, source, dropping: true },
                    "filterfalse" => Tool::FilterFalse { test, source },
                    _ => return unsupported(format!("itertools.{name}")),
                }
            }
        }
    };
    no_kw(&kw, name)?;
    Ok(Interp::make_iter(Iter::Tool(Box::new(tool))))
}

/// The items of `pairs` of an item and how often it comes, as `Counter.elements` gives them.
pub fn repeated(pairs: Value) -> Value {
    let make = |tool| Interp::make_iter(Iter::Tool(Box::new(tool)));
    let function = Value::Builtin(&"itertools.repeat");
    make(Tool::Chain { sources: Some(make(Tool::StarMap { function, source: pairs })), current: None })
}

const fn non_none(value: &Value) -> bool {
    !matches!(value, Value::None)
}

fn islice(interp: &mut Interp, args: &[Value], kw: &Kw) -> R<Value> {
    no_kw(kw, "islice")?;
    arity(args, 2, 4, "islice")?;
    let index = |index, default| {
        let Some(value) = args.get(index).filter(|value| non_none(value)) else { return Ok(default) };
        let i = expect_int(value, "islice index")?;
        if i < 0 {
            return Err(Interp::exc_inexact(
                ExcKind::ValueError,
                "Indices for islice() must be None or an integer: 0 <= x <= sys.maxsize.",
            ));
        }
        Ok(i)
    };
    let (start, stop, stride) =
        if args.len() == 2 { (0, index(1, -1)?, 1) } else { (index(1, 0)?, index(2, -1)?, index(3, 1)?) };
    if stride == 0 {
        return Err(Interp::exc_inexact(ExcKind::ValueError, "Step for islice() must be a positive integer or None."));
    }
    let iter = interp.iter_value(arg(args, 0)?)?;
    Ok(Interp::make_iter(Iter::Islice(iter, 0, start, stop, stride)))
}

fn passes(interp: &mut Interp, test: &Value, item: &Value) -> R<bool> {
    let answer = interp.call_one(test.clone(), item.clone())?;
    interp.truthy(&answer)
}

/// The next item of a source, which has ended for good if there is none or it raises.
fn take(interp: &mut Interp, source: &mut Option<Value>) -> R<Option<Value>> {
    let Some(iter) = &*source else { return Ok(None) };
    let item = interp.next(iter);
    if !matches!(item, Ok(Some(_))) {
        *source = None;
    }
    item
}

/// The next tuple of `batched`.
fn batch(interp: &mut Interp, source: &mut Option<Value>, size: usize, strict: bool) -> R<Option<Value>> {
    let mut batch = Vec::new();
    while batch.len() < size {
        let Some(iter) = &*source else { return Ok(None) };
        match interp.next(iter) {
            Ok(Some(item)) => batch.push(item),
            Ok(None) if !batch.is_empty() && !strict => break,
            ended => {
                *source = None;
                ended?;
                if batch.is_empty() {
                    return Ok(None);
                }
                return Err(Interp::exc(ExcKind::ValueError, "batched(): incomplete batch"));
            }
        }
    }
    Ok(Some(Value::tuple(batch)))
}

/// The next item of `chain`, from the current source or one after it.
fn chain(interp: &mut Interp, sources: &mut Option<Value>, current: &mut Option<Value>) -> R<Option<Value>> {
    loop {
        if let Some(iter) = &*current {
            if let Some(item) = interp.next(iter)? {
                return Ok(Some(item));
            }
            *current = None;
        }
        let Some(source) = take(interp, sources)? else { return Ok(None) };
        match interp.iter_value(&source) {
            Ok(iter) => *current = Some(iter),
            Err(error) => {
                *sources = None;
                return Err(error);
            }
        }
    }
}

/// The next tuple of `zip_longest`.
fn zip_longest(interp: &mut Interp, sources: &mut [Option<Value>], fill: &Value) -> R<Option<Value>> {
    let mut items = Vec::with_capacity(sources.len());
    for at in 0..sources.len() {
        let item = sources.get_mut(at).map_or(Ok(None), |source| take(interp, source));
        if item.is_err() {
            sources.fill(None);
        }
        let item = item?;
        if item.is_none() && sources.iter().all(Option::is_none) {
            return Ok(None);
        }
        items.push(item.unwrap_or_else(|| fill.clone()));
    }
    Ok((!items.is_empty()).then(|| Value::tuple(items)))
}

impl Tool {
    pub const fn type_name(&self) -> &'static str {
        match self {
            Self::Accumulate { .. } => "itertools.accumulate",
            Self::Batched { .. } => "itertools.batched",
            Self::Chain { .. } => "itertools.chain",
            Self::Compress { .. } => "itertools.compress",
            Self::Cycle { .. } => "itertools.cycle",
            Self::DropWhile { .. } => "itertools.dropwhile",
            Self::FilterFalse { .. } => "itertools.filterfalse",
            Self::Group { .. } => "itertools._grouper",
            Self::GroupBy(_) => "itertools.groupby",
            Self::Pairwise { .. } => "itertools.pairwise",
            Self::Repeat { .. } => "itertools.repeat",
            Self::StarMap { .. } => "itertools.starmap",
            Self::TakeWhile { .. } => "itertools.takewhile",
            Self::ZipLongest { .. } => "itertools.zip_longest",
        }
    }

    pub fn next(&mut self, interp: &mut Interp) -> R<Option<Value>> {
        match self {
            Self::Accumulate { source, function, initial, total } => {
                let next = if let Some(initial) = initial.take() {
                    initial
                } else {
                    let Some(item) = interp.next(source)? else { return Ok(None) };
                    match (&*total, function) {
                        (None, _) => item,
                        (Some(total), None) => interp.binop(BinOp::Add, total.clone(), item)?,
                        (Some(total), Some(function)) => {
                            interp.call(function.clone(), vec![total.clone(), item], Vec::new())?
                        }
                    }
                };
                *total = Some(next.clone());
                Ok(Some(next))
            }
            Self::Batched { source, size, strict } => batch(interp, source, *size, *strict),
            Self::Chain { sources, current } => chain(interp, sources, current),
            Self::Compress { data, selectors } => {
                while let Some(item) = interp.next(data)? {
                    let Some(selector) = interp.next(selectors)? else { break };
                    if interp.truthy(&selector)? {
                        return Ok(Some(item));
                    }
                }
                Ok(None)
            }
            Self::Cycle { source, saved, at } => {
                if let Some(iter) = &*source {
                    if let Some(item) = interp.next(iter)? {
                        saved.push(item.clone());
                        return Ok(Some(item));
                    }
                    *source = None;
                }
                let item = saved.get(*at).cloned();
                *at = at.saturating_add(1);
                if *at >= saved.len() {
                    *at = 0;
                }
                Ok(item)
            }
            Self::DropWhile { test, source, dropping } => {
                while let Some(item) = interp.next(source)? {
                    if !*dropping || !passes(interp, test, &item)? {
                        *dropping = false;
                        return Ok(Some(item));
                    }
                }
                Ok(None)
            }
            Self::FilterFalse { test, source } => {
                while let Some(item) = interp.next(source)? {
                    let passed =
                        if matches!(test, Value::None) { interp.truthy(&item)? } else { passes(interp, test, &item)? };
                    if !passed {
                        return Ok(Some(item));
                    }
                }
                Ok(None)
            }
            Self::Group { groups, number } => Groups::next(groups, *number, interp),
            Self::GroupBy(groups) => Groups::open(groups, interp),
            Self::Pairwise { source, last } => {
                let first = match last.take() {
                    None => take(interp, source)?,
                    first => first,
                };
                let (Some(first), Some(second)) = (first, take(interp, source)?) else { return Ok(None) };
                *last = Some(second.clone());
                Ok(Some(Value::pair(first, second)))
            }
            Self::Repeat { value, left } => {
                if let Some(left) = left {
                    let Some(less) = left.checked_sub(1) else { return Ok(None) };
                    *left = less;
                }
                Ok(Some(value.clone()))
            }
            Self::StarMap { function, source } => {
                let Some(args) = interp.next(source)? else { return Ok(None) };
                let args = interp.collect_values(&args)?;
                interp.call(function.clone(), args, Vec::new()).map(Some)
            }
            Self::TakeWhile { test, source } => {
                let Some(iter) = &*source else { return Ok(None) };
                let Some(item) = interp.next(iter)? else { return Ok(None) };
                if passes(interp, test, &item)? {
                    return Ok(Some(item));
                }
                *source = None;
                Ok(None)
            }
            Self::ZipLongest { sources, fill } => zip_longest(interp, sources, fill),
        }
    }
}

impl Groups {
    /// Takes the next item from the source, and says whether there was one.
    fn step(groups: &RefCell<Self>, interp: &mut Interp) -> R<bool> {
        // The source and the function can be code that asks for a group.
        let (source, function) = {
            let groups = groups.borrow();
            (groups.source.clone(), groups.function.clone())
        };
        let Some(item) = interp.next(&source)? else { return Ok(false) };
        let key = function.map_or_else(|| Ok(item.clone()), |function| interp.call_one(function, item.clone()))?;
        groups.borrow_mut().ahead = Some((key, Some(item)));
        Ok(true)
    }

    /// Whether the last item belongs to the last group. `None` if there is no such item yet.
    fn continues(groups: &RefCell<Self>, interp: &mut Interp) -> R<Option<bool>> {
        let (key, next) = {
            let groups = groups.borrow();
            let Some((next, _)) = &groups.ahead else { return Ok(None) };
            let Some(key) = &groups.key else { return Ok(Some(false)) };
            // The same object is equal to itself, but which object it was is not known.
            if matches!((key, next), (Value::Float(a), Value::Float(b)) if a.is_nan() && b.is_nan()) {
                return unsupported("groupby() of nan");
            }
            if let Some(same) = plain_compare(CmpOp::Eq, key, next) {
                return Ok(Some(same));
            }
            (key.clone(), next.clone())
        };
        interp.compare(CmpOp::Eq, &key, &next).map(Some)
    }

    /// The next key and its group.
    fn open(groups: &Rc<RefCell<Self>>, interp: &mut Interp) -> R<Option<Value>> {
        let number = {
            let mut groups = groups.borrow_mut();
            groups.number = groups.number.wrapping_add(1);
            groups.number
        };
        while Self::continues(groups, interp)? != Some(false) {
            if !Self::step(groups, interp)? {
                return Ok(None);
            }
        }
        let key = groups.borrow().ahead.as_ref().map(|(key, _)| key.clone());
        groups.borrow_mut().key.clone_from(&key);
        let group = Interp::make_iter(Iter::Tool(Box::new(Tool::Group { groups: groups.clone(), number })));
        Ok(key.map(|key| Value::pair(key, group)))
    }

    /// The next item of the group `number`.
    fn next(groups: &RefCell<Self>, number: usize, interp: &mut Interp) -> R<Option<Value>> {
        if groups.borrow().number != number {
            return Ok(None);
        }
        let given = matches!(groups.borrow().ahead, None | Some((_, None)));
        if given && !Self::step(groups, interp)? || Self::continues(groups, interp)? != Some(true) {
            return Ok(None);
        }
        Ok(groups.borrow_mut().ahead.as_mut().and_then(|(_, item)| item.take()))
    }
}

impl Picks {
    /// `None` if there is nothing to choose.
    fn new(interp: &mut Interp, name: &str, args: &[Value], mut kw: Kw) -> R<Option<Self>> {
        let mut pool = |source: &Value| interp.collect_values(source).map(Shared::from);
        if name == "product" {
            let repeat = take_kw(&mut kw, "repeat").map_or(Ok(1), |times| expect_int(&times, "repeat"))?;
            no_kw(&kw, name)?;
            let Ok(repeat) = usize::try_from(repeat) else { return unsupported("negative repeat") };
            let pools = args.iter().map(pool).collect::<R<Vec<_>>>()?;
            if pools.len().saturating_mul(repeat) > 1 << 20 {
                return unsupported("a product of this many iterables");
            }
            let pools = Vec::from_iter(std::iter::repeat_n(pools, repeat).flatten());
            let at = vec![0; pools.len()];
            let possible = pools.iter().all(|pool| !pool.is_empty());
            return Ok(possible.then_some(Self { kind: Pick::Product, pools, at, left: Vec::new(), fresh: true }));
        }
        let width = positional_or_keyword(args, 1, &mut kw, "r");
        no_kw(&kw, name)?;
        let source = arg(args, 0)?;
        let kind = match name {
            "permutations" => Pick::Permutations,
            "combinations" => Pick::Combinations,
            _ => Pick::Repeated,
        };
        let length = |value: &Value| {
            usize::try_from(expect_int(value, "r")?)
                .map_err(|_| Interp::exc_inexact(ExcKind::ValueError, "r must be non-negative"))
        };
        // Only for permutations do the items come before `r`.
        let (pool, width) = if kind == Pick::Permutations {
            let pool = pool(source)?;
            let width = match &width {
                None | Some(Value::None) => pool.len(),
                Some(value @ (Value::Int(_) | Value::Bool(_) | Value::BigInt(_))) => length(value)?,
                Some(_) => return Err(Interp::exc_inexact(ExcKind::TypeError, "Expected int as r")),
            };
            (pool, width)
        } else {
            let width = length(width.as_ref().unwrap_or(&Value::None))?;
            (pool(source)?, width)
        };
        let len = pool.len();
        if if kind == Pick::Repeated { len == 0 && width > 0 } else { width > len } {
            return Ok(None);
        }
        let (at, left) = match kind {
            Pick::Permutations => ((0..len).collect(), (0..=len).rev().take(width).collect()),
            Pick::Repeated if width > 1 << 20 => return unsupported("combinations of this many items"),
            Pick::Repeated => (vec![0; width], Vec::new()),
            _ => ((0..width).collect(), Vec::new()),
        };
        Ok(Some(Self { kind, pools: vec![pool], at, left, fresh: true }))
    }

    pub const fn type_name(&self) -> &'static str {
        match self.kind {
            Pick::Product => "itertools.product",
            Pick::Permutations => "itertools.permutations",
            Pick::Combinations => "itertools.combinations",
            Pick::Repeated => "itertools.combinations_with_replacement",
        }
    }

    /// The next selection. After the last one, this must not be asked again.
    pub fn next(&mut self) -> Option<Value> {
        if !std::mem::take(&mut self.fresh) && !self.step() {
            return None;
        }
        let item = |(pool, &at): (&Shared<Value>, &usize)| pool.get(at).cloned().unwrap_or(Value::Undef);
        Some(Value::Tuple(match (self.kind, self.pools.as_slice()) {
            (Pick::Product, pools) => pools.iter().zip(&self.at).map(item).collect(),
            (Pick::Permutations, [pool]) => self.at.iter().take(self.left.len()).map(|at| item((pool, at))).collect(),
            (_, [pool]) => self.at.iter().map(|at| item((pool, at))).collect(),
            _ => return None,
        }))
    }

    /// Goes on to the next indices, if there are any.
    fn step(&mut self) -> bool {
        let len = self.pools.first().map_or(0, |pool| pool.len());
        // The last place that can go up, after which the others start as low as they may.
        let place = match self.kind {
            Pick::Product => {
                return self.at.iter_mut().zip(&self.pools).rev().any(|(at, pool)| {
                    let next = at.saturating_add(1);
                    *at = if next < pool.len() { next } else { 0 };
                    *at != 0
                });
            }
            Pick::Permutations => return self.permute(len),
            Pick::Combinations => {
                let highest = len.saturating_sub(self.at.len())..len;
                self.at.iter().zip(highest).rposition(|(at, highest)| *at != highest)
            }
            Pick::Repeated => self.at.iter().rposition(|at| at.saturating_add(1) != len),
        };
        let Some(rest) = place.and_then(|place| self.at.get_mut(place..)) else { return false };
        let next = rest.first().map_or(0, |at| at.saturating_add(1));
        if self.kind == Pick::Repeated {
            rest.fill(next);
        } else {
            rest.iter_mut().zip(next..).for_each(|(at, next)| *at = next);
        }
        true
    }

    fn permute(&mut self, len: usize) -> bool {
        for (place, left) in self.left.iter_mut().enumerate().rev() {
            *left = left.saturating_sub(1);
            if *left != 0 {
                self.at.swap(place, len.saturating_sub(*left));
                return true;
            }
            *left = len.saturating_sub(place);
            if let Some(rest) = self.at.get_mut(place..) {
                rest.rotate_left(1);
            }
        }
        false
    }
}
