//! `datetime`, following `Modules/_datetimemodule.c`. Times of day by themselves, time zones other
//! than fixed offsets and ISO weeks are left to `CPython`.

use super::ast::{BinOp, CmpOp};
use super::builtins::Kw;
use super::interp::{Ex, Interp, R, unsupported};
use super::objects::Obj;
use super::shared::Text;
use super::timefmt::{self, Stamp};
use super::value::{ExcKind, TypeKind, Value, str_repr};
use super::zones::{Region, Shown};
use num_bigint::BigInt;
use num_traits::{AsPrimitive, ToPrimitive};
use std::cmp::Ordering;
use std::fmt::Write;
use std::hash::{Hash, Hasher};
use std::num::Wrapping as W;
use std::rc::Rc;

pub const DAY: i64 = 86_400_000_000;
const SECOND: i64 = 1_000_000;
/// The seconds from 0001-01-01 to 1970-01-01.
const EPOCH: i64 = 62_135_596_800;
/// The number of days from 0001-01-01 to 9999-12-31, inclusive.
const ALL_DAYS: i64 = 3_652_059;
const MAX_DELTA_DAYS: i64 = 999_999_999;
/// No clock change moves local time by more.
const MAX_FOLD: i64 = 86_400;

#[derive(Debug, Clone)]
pub enum Time {
    Moment(Moment),
    /// A date, as the days since 0001-01-01.
    Date(i64),
    /// A `timedelta`, in microseconds.
    Delta(i128),
    Zone(Rc<Zone>),
    /// A `time.struct_time`.
    Struct(Rc<Stamp>),
}

#[derive(Debug, Clone)]
pub struct Moment {
    /// Local microseconds since 0001-01-01.
    micros: i64,
    zone: Option<Rc<Zone>>,
    fold: bool,
}

/// A `timezone`, whose offset is in microseconds.
#[derive(Debug)]
pub struct Zone {
    offset: i64,
    name: Option<Text>,
    /// The place that has this offset at the time in question, for a `ZoneInfo`.
    region: Option<Rc<Region>>,
}

pub fn of(value: &Value) -> Option<&Time> {
    match value {
        Value::Obj(object) => match &**object {
            Obj::Time(time) => Some(time),
            _ => None,
        },
        _ => None,
    }
}

pub fn wrap(time: Time) -> Value {
    Value::Obj(Rc::new(Obj::Time(time)))
}

fn value_error(message: impl Into<String>) -> Ex {
    Interp::exc(ExcKind::ValueError, message)
}

fn overflow(message: &str) -> Ex {
    Interp::exc(ExcKind::OverflowError, message)
}

// ------------------------------------------------------------------ calendar

pub const fn is_leap(year: i64) -> bool {
    year.trailing_zeros() >= 2 && (year.rem_euclid(100) != 0 || year.rem_euclid(400) == 0)
}

const fn month_days(year: i64, month: i64) -> i64 {
    match month {
        2 if is_leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// The days from 0001-01-01 to a date, counting years from March as if it was the first month.
pub fn days_from(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { W(year) - W(1) } else { W(year) };
    let past_march = W((W(month) + W(9)).0.rem_euclid(12));
    let leaps = W(year.0.div_euclid(4)) - W(year.0.div_euclid(100)) + W(year.0.div_euclid(400));
    let of_year = W((past_march * W(153) + W(2)).0.div_euclid(5));
    (year * W(365) + leaps + of_year + W(day) - W(307)).0
}

/// The date that many days after 0001-01-01.
fn date_of(days: i64) -> (i64, i64, i64) {
    let over = |a: W<i64>, b: i64| W(a.0.div_euclid(b));
    let days = W(days) + W(306);
    let era = over(days, 146_097);
    let of_era = days - era * W(146_097);
    let year_of_era = over(of_era - over(of_era, 1460) + over(of_era, 36_524) - over(of_era, 146_096), 365);
    let of_year = of_era - (year_of_era * W(365) + over(year_of_era, 4) - over(year_of_era, 100));
    let past_march = over(W(5) * of_year + W(2), 153);
    let day = of_year - over(W(153) * past_march + W(2), 5) + W(1);
    let month = if past_march.0 < 10 { past_march + W(3) } else { past_march - W(9) };
    let year = year_of_era + era * W(400) + if month.0 <= 2 { W(1) } else { W(0) };
    (year.0, month.0, day.0)
}

/// The fields of local time and the microseconds behind them.
fn stamp(micros: i64) -> (Stamp, i64) {
    let days = micros.div_euclid(DAY);
    let seconds = micros.rem_euclid(DAY).div_euclid(SECOND);
    let (year, month, day) = date_of(days);
    let stamp = Stamp {
        year,
        month,
        day,
        hour: seconds.div_euclid(3600),
        minute: seconds.div_euclid(60).rem_euclid(60),
        second: seconds.rem_euclid(60),
        weekday: days.rem_euclid(7),
        yearday: (W(days) - W(days_from(year, 1, 1)) + W(1)).0,
        dst: -1,
        offset: None,
        zone: None,
    };
    (stamp, micros.rem_euclid(SECOND))
}

/// Seconds since 0001-01-01 of the fields.
fn seconds_of(stamp: &Stamp) -> i64 {
    let days = W(days_from(stamp.year, stamp.month, stamp.day));
    (days * W(86_400) + W(stamp.hour) * W(3600) + W(stamp.minute) * W(60) + W(stamp.second)).0
}

fn check_date(year: i64, month: i64, day: i64) -> R<()> {
    if !(1..=9999).contains(&year) {
        return Err(value_error(format!("year must be in 1..9999, not {year}")));
    }
    if !(1..=12).contains(&month) {
        return Err(value_error(format!("month must be in 1..12, not {month}")));
    }
    let days = month_days(year, month);
    if !(1..=days).contains(&day) {
        return Err(value_error(format!("day {day} must be in range 1..{days} for month {month} in year {year}")));
    }
    Ok(())
}

fn check_time([hour, minute, second, micro]: [i64; 4]) -> R<()> {
    for (name, value, max) in
        [("hour", hour, 23), ("minute", minute, 59), ("second", second, 59), ("microsecond", micro, 999_999)]
    {
        if !(0..=max).contains(&value) {
            return Err(value_error(format!("{name} must be in 0..{max}, not {value}")));
        }
    }
    Ok(())
}

/// Hours, minutes, seconds and microseconds as microseconds.
fn time_of([hour, minute, second, micro]: [i64; 4]) -> i64 {
    ((W(hour) * W(3600) + W(minute) * W(60) + W(second)) * W(SECOND) + W(micro)).0
}

/// The microseconds since 0001-01-01 of year, month, day, hour, minute, second and microsecond.
fn combine([year, month, day, hour, minute, second, micro]: [i64; 7]) -> R<i64> {
    check_date(year, month, day)?;
    let time = [hour, minute, second, micro];
    check_time(time)?;
    Ok((W(days_from(year, month, day)) * W(DAY) + W(time_of(time))).0)
}

// ------------------------------------------------------------------ local time

/// The Unix time in seconds, and the microseconds after that.
pub fn now() -> R<(i64, i64)> {
    let ns = super::modules::clock_ns(libc::CLOCK_REALTIME)?;
    Ok((ns.div_euclid(1_000_000_000), ns.rem_euclid(1_000_000_000).div_euclid(1000)))
}

/// The local time of a Unix timestamp, or the universal time.
pub fn broken_down(timestamp: i64, local: bool) -> R<Stamp> {
    let mut fields = std::mem::MaybeUninit::<libc::tm>::zeroed();
    let result = unsafe {
        if local {
            libc::localtime_r(&raw const timestamp, fields.as_mut_ptr())
        } else {
            libc::gmtime_r(&raw const timestamp, fields.as_mut_ptr())
        }
    };
    if result.is_null() {
        return unsupported("a timestamp beyond the calendar");
    }
    let fields = unsafe { fields.assume_init() };
    let zone = unsafe { std::ffi::CStr::from_ptr(fields.tm_zone) };
    let Ok(zone) = zone.to_str() else { return unsupported("name of the time zone") };
    Ok(Stamp {
        year: i64::from(fields.tm_year).saturating_add(1900),
        month: i64::from(fields.tm_mon).saturating_add(1),
        day: fields.tm_mday.into(),
        hour: fields.tm_hour.into(),
        minute: fields.tm_min.into(),
        second: fields.tm_sec.min(59).into(),
        weekday: i64::from(fields.tm_wday).saturating_add(6).rem_euclid(7),
        yearday: i64::from(fields.tm_yday).saturating_add(1),
        dst: fields.tm_isdst.into(),
        offset: Some(fields.tm_gmtoff.saturating_mul(SECOND)),
        zone: Some(Text::from(zone)),
    })
}

/// The local time for universal time, both in seconds since 0001-01-01.
fn to_local(seconds: i64) -> R<i64> {
    let fields = broken_down((W(seconds) - W(EPOCH)).0, true)?;
    if !(1..=9999).contains(&fields.year) {
        return unsupported("local time at the ends of the calendar");
    }
    Ok(seconds_of(&fields))
}

/// The universal time for local time, both in seconds since 0001-01-01. `fold` tells which one when
/// clocks were set back.
fn from_local(local: i64, fold: bool) -> R<i64> {
    let difference = |at: i64| Ok((W(to_local(at)?) - W(at)).0);
    let offset = difference(local)?;
    let first = (W(local) - W(offset)).0;
    let found = to_local(first)?;
    let other = if found == local {
        let probe = if fold { W(first) + W(MAX_FOLD) } else { W(first) - W(MAX_FOLD) };
        let other = difference(probe.0)?;
        if other == offset {
            return Ok(first);
        }
        other
    } else {
        (W(found) - W(first)).0
    };
    let second = (W(local) - W(other)).0;
    if to_local(second)? == local {
        Ok(second)
    } else if found == local {
        Ok(first)
    } else if fold {
        Ok(first.min(second))
    } else {
        Ok(first.max(second))
    }
}

/// The time zone in force at a Unix timestamp.
fn local_zone(timestamp: i64) -> R<Rc<Zone>> {
    let fields = broken_down(timestamp, true)?;
    Ok(Rc::new(Zone { offset: fields.offset.unwrap_or_default(), name: fields.zone, region: None }))
}

/// `datetime.fromtimestamp`, the time given in seconds and microseconds.
fn from_timestamp((timestamp, micro): (i64, i64), zone: Option<Rc<Zone>>) -> R<Moment> {
    let fields = broken_down(timestamp, zone.is_none())?;
    check_date(fields.year, fields.month, fields.day)?;
    let seconds = seconds_of(&fields);
    let moment = |seconds: i64, zone, fold| Moment { micros: (W(seconds) * W(SECOND) + W(micro)).0, zone, fold };
    if let Some(zone) = zone {
        return moment(seconds, None, false).arrive(&zone);
    }
    let universal = (W(timestamp) + W(EPOCH)).0;
    let before = to_local((W(universal) - W(MAX_FOLD)).0)?;
    let transition = (W(seconds) - W(before) - W(MAX_FOLD)).0;
    let fold = transition < 0 && to_local((W(universal) + W(transition)).0)? == seconds;
    Ok(moment(seconds, None, fold))
}

/// Seconds given as a number, with the microseconds apart.
fn timestamp_arg(value: &Value) -> R<(i64, i64)> {
    match value {
        Value::Int(n) => Ok((*n, 0)),
        Value::Bool(b) => Ok(((*b).into(), 0)),
        Value::BigInt(_) => Err(overflow("timestamp out of range for platform time_t")),
        Value::Float(n) if n.is_nan() => Err(value_error("Invalid value NaN (not a number)")),
        Value::Float(n) => {
            if n.abs() > 1e19 {
                return Err(overflow("timestamp out of range for platform time_t"));
            }
            if n.abs() > 1e15 {
                return unsupported("a huge timestamp");
            }
            let micros: i64 = (n.fract() * 1e6).round_ties_even().as_();
            let seconds: i64 = n.trunc().as_();
            Ok((seconds.saturating_add(micros.div_euclid(SECOND)), micros.rem_euclid(SECOND)))
        }
        Value::Instance(_) | Value::Obj(_) => unsupported("timestamp from this object"),
        other => Err(Interp::type_error(format!("must be real number, not {}", other.type_name()))),
    }
}

// ------------------------------------------------------------------ arguments

/// Assigns the arguments of a call to `names`, the first `positional` of which need no keyword.
fn bind<const N: usize>(
    function: &str,
    names: [&str; N],
    (required, positional): (usize, usize),
    args: Vec<Value>,
    kw: Kw,
) -> R<[Option<Value>; N]> {
    let mut bound = [const { None }; N];
    if args.len() > positional {
        return unsupported(format!("too many arguments for {function}()"));
    }
    for (slot, arg) in bound.iter_mut().zip(args) {
        *slot = Some(arg);
    }
    let mut unknown = None;
    for (key, value) in kw {
        match names.iter().position(|name| *name == &*key).and_then(|index| bound.get_mut(index)) {
            Some(slot @ None) => *slot = Some(value),
            Some(_) => return unsupported(format!("argument given twice to {function}()")),
            None => unknown = unknown.or(Some(key)),
        }
    }
    if let Some(index) = bound.iter().take(required).position(Option::is_none) {
        // CPython converts those before it first.
        if !bound.iter().take(index).flatten().all(|value| matches!(value, Value::Int(_))) {
            return unsupported(format!("wrong and missing arguments for {function}()"));
        }
        let name = names.get(index).copied().unwrap_or_default();
        let position = index.saturating_add(1);
        return Err(Interp::type_error(format!("{function}() missing required argument '{name}' (pos {position})")));
    }
    unknown.map_or(Ok(bound), |key| {
        Err(Interp::type_error(format!("{function}() got an unexpected keyword argument '{key}'")))
    })
}

/// A C `int`.
fn int_arg(value: &Value) -> R<i64> {
    let too_large = || overflow("Python int too large to convert to C int");
    match value {
        Value::Int(n) => i32::try_from(*n).map(i64::from).map_err(|_| too_large()),
        Value::Bool(b) => Ok((*b).into()),
        Value::BigInt(_) => Err(too_large()),
        Value::Instance(_) => unsupported("an object as an integer"),
        other => Err(Interp::type_error(format!("'{}' object cannot be interpreted as an integer", other.type_name()))),
    }
}

fn int_or(value: Option<&Value>, default: i64) -> R<i64> {
    value.map_or(Ok(default), int_arg)
}

fn zone_arg(value: Option<&Value>) -> R<Option<Rc<Zone>>> {
    match value {
        None | Some(Value::None) => Ok(None),
        Some(value) => match of(value) {
            Some(Time::Zone(zone)) => Ok(Some(zone.clone())),
            _ if matches!(value, Value::Instance(_)) => unsupported("user-defined time zone"),
            _ => Err(Interp::type_error(format!(
                "tzinfo argument must be None or of a tzinfo subclass, not type '{}'",
                value.type_name()
            ))),
        },
    }
}

fn fold_arg(value: Option<&Value>, default: bool) -> R<bool> {
    match int_or(value, default.into())? {
        0 => Ok(false),
        1 => Ok(true),
        fold => Err(value_error(format!("fold must be either 0 or 1, not {fold}"))),
    }
}

fn no_args<const N: usize>(args: Vec<Value>, kw: &Kw, name: &str) -> R<[Value; N]> {
    match <[Value; N]>::try_from(args) {
        Ok(args) if kw.is_empty() => Ok(args),
        _ => unsupported(format!("arguments of {name}()")),
    }
}

// ------------------------------------------------------------------ construction

const DATE_TIME: [&str; 9] = ["year", "month", "day", "hour", "minute", "second", "microsecond", "tzinfo", "fold"];

pub fn construct(kind: TypeKind, args: Vec<Value>, kw: Kw) -> R<Value> {
    match kind {
        TypeKind::DateTime => {
            if matches!(args.as_slice(), [Value::Bytes(_) | Value::Str(_), ..]) && args.len() <= 2 {
                return unsupported("unpickling a datetime");
            }
            let [year, month, day, hour, minute, second, micro, zone, fold] =
                bind("datetime", DATE_TIME, (3, 8), args, kw)?;
            let mut fields = [0; 7];
            for (field, arg) in fields.iter_mut().zip([&year, &month, &day, &hour, &minute, &second, &micro]) {
                *field = int_or(arg.as_ref(), 0)?;
            }
            let fold = fold.as_ref().map_or(Ok(0), int_arg)?;
            let micros = combine(fields)?;
            let fold = fold_arg(Some(&Value::Int(fold)), false)?;
            Ok(wrap(Time::Moment(Moment::new(micros, zone_arg(zone.as_ref())?, fold))))
        }
        TypeKind::Date => {
            if matches!(args.as_slice(), [Value::Bytes(_) | Value::Str(_)]) {
                return unsupported("unpickling a date");
            }
            let [year, month, day] = bind("date", ["year", "month", "day"], (3, 3), args, kw)?;
            new_date([int_or(year.as_ref(), 0)?, int_or(month.as_ref(), 0)?, int_or(day.as_ref(), 0)?])
        }
        TypeKind::TimeDelta => new_delta(args, kw),
        _ => new_zone(args, kw),
    }
}

/// A date that was read from text.
pub fn date_at(date: [i64; 3]) -> R<Value> {
    new_date(date)
}

/// A date with a time, and how many minutes it is ahead of UTC.
pub fn moment_at(
    [year, month, day]: [i64; 3],
    [hour, minute, second, micro]: [i64; 4],
    ahead: Option<i64>,
) -> R<Value> {
    let micros = combine([year, month, day, hour, minute, second, micro])?;
    let zone = ahead.map(|minutes| zone(i128::from(minutes).saturating_mul(60_000_000), None)).transpose()?;
    Ok(wrap(Time::Moment(Moment { micros, zone, fold: false })))
}

fn new_date([year, month, day]: [i64; 3]) -> R<Value> {
    check_date(year, month, day)?;
    Ok(wrap(Time::Date(days_from(year, month, day))))
}

fn new_zone(args: Vec<Value>, kw: Kw) -> R<Value> {
    let [offset, name] = bind("timezone", ["offset", "name"], (1, 2), args, kw)?;
    let Some(offset) = offset else { return unsupported("timezone() without an offset") };
    let Some(Time::Delta(offset)) = of(&offset) else {
        return Err(Interp::type_error(format!(
            "timezone() argument 'offset' must be datetime.timedelta, not {}",
            offset.type_name()
        )));
    };
    let name = match name {
        None => None,
        Some(Value::Str(name)) => Some(name),
        Some(other) => {
            return Err(Interp::type_error(format!(
                "timezone() argument 'name' must be str, not {}",
                if matches!(other, Value::None) { "None" } else { other.type_name() }
            )));
        }
    };
    zone(*offset, name).map(|zone| wrap(Time::Zone(zone)))
}

fn zone(offset: i128, name: Option<Text>) -> R<Rc<Zone>> {
    match i64::try_from(offset) {
        Ok(offset) if offset.abs() < DAY => Ok(Rc::new(Zone { offset, name, region: None })),
        _ => Err(value_error(format!(
            "offset must be a timedelta strictly between -timedelta(hours=24) and timedelta(hours=24), not {}",
            delta_repr(offset)
        ))),
    }
}

/// `zoneinfo.ZoneInfo(key)`.
pub fn zone_info(args: Vec<Value>, kw: Kw) -> R<Value> {
    let [key] = bind("ZoneInfo", ["key"], (0, 1), args, kw)?;
    let Some(Value::Str(key)) = key else { return unsupported("ZoneInfo() without a key") };
    let region = Some(super::zones::load(&key)?);
    Ok(wrap(Time::Zone(Rc::new(Zone { offset: 0, name: None, region }))))
}

fn resolved(region: &Rc<Region>, shown: &Shown) -> Rc<Zone> {
    let offset = shown.offset.saturating_mul(SECOND);
    Rc::new(Zone { offset, name: Some(shown.name.clone()), region: Some(region.clone()) })
}

fn utc() -> Rc<Zone> {
    Rc::new(Zone { offset: 0, name: None, region: None })
}

fn new_delta(args: Vec<Value>, kw: Kw) -> R<Value> {
    let names = ["days", "seconds", "microseconds", "milliseconds", "minutes", "hours", "weeks"];
    let [days, seconds, micros, millis, minutes, hours, weeks] = bind("timedelta", names, (0, 7), args, kw)?;
    let (mut total, mut rest) = (0_i128, 0.0_f64);
    for (name, value, unit) in [
        ("microseconds", micros, 1),
        ("milliseconds", millis, 1000),
        ("seconds", seconds, SECOND),
        ("minutes", minutes, 60 * SECOND),
        ("hours", hours, 3600 * SECOND),
        ("days", days, DAY),
        ("weeks", weeks, 7 * DAY),
    ] {
        let whole = match value {
            None => continue,
            Some(Value::Int(n)) => n.into(),
            Some(Value::Bool(b)) => b.into(),
            Some(Value::Float(n)) if n.is_nan() => {
                return Err(value_error("cannot convert float NaN to integer"));
            }
            Some(Value::Float(n)) if n.is_infinite() => {
                return Err(overflow("cannot convert float infinity to integer"));
            }
            Some(Value::Float(n)) if n.abs() < 1e20 => {
                if n.fract() != 0.0 {
                    let unit: f64 = unit.as_();
                    let part = unit * n.fract();
                    let whole: i128 = part.trunc().as_();
                    total = total.saturating_add(whole);
                    rest += part.fract();
                }
                n.trunc().as_()
            }
            Some(Value::Float(_) | Value::BigInt(_)) => return unsupported("a huge timedelta"),
            Some(Value::Instance(_)) => return unsupported("timedelta of this object"),
            Some(other) => {
                return Err(Interp::type_error(format!(
                    "unsupported type for timedelta {name} component: {}",
                    other.type_name()
                )));
            }
        };
        let whole: i128 = whole;
        total = total.saturating_add(whole.saturating_mul(unit.into()));
    }
    if rest != 0.0 {
        let mut whole = rest.round();
        // Halfway between two integers, the even total wins.
        if (whole - rest).abs().to_bits() == 0.5_f64.to_bits() {
            let odd = if total & 1 == 0 { 0.0 } else { 1.0 };
            whole = 2.0_f64.mul_add(f64::midpoint(rest, odd).round(), -odd);
        }
        let whole: i128 = whole.as_();
        total = total.saturating_add(whole);
    }
    delta(total)
}

fn delta(micros: i128) -> R<Value> {
    let days = micros.div_euclid(DAY.into());
    if i32::try_from(days).is_err() {
        return Err(overflow("Python int too large to convert to C int"));
    }
    if days.unsigned_abs() > MAX_DELTA_DAYS.unsigned_abs().into() {
        return Err(overflow(&format!("days={days}; must have magnitude <= {MAX_DELTA_DAYS}")));
    }
    Ok(wrap(Time::Delta(micros)))
}

/// A moment that much later, in another time zone.
fn shifted(moment: &Moment, by: i128, zone: Option<Rc<Zone>>) -> R<Moment> {
    i64::try_from(i128::from(moment.micros).saturating_add(by))
        .ok()
        .filter(|micros| (0..ALL_DAYS).contains(&micros.div_euclid(DAY)))
        .map(|micros| Moment::new(micros, zone, false))
        .ok_or_else(|| overflow("date value out of range"))
}

fn shifted_date(days: i64, by: i128) -> R<Value> {
    i64::try_from(i128::from(days).saturating_add(by))
        .ok()
        .filter(|days| (0..ALL_DAYS).contains(days))
        .map(|days| wrap(Time::Date(days)))
        .ok_or_else(|| overflow("date value out of range"))
}

pub fn type_attr(kind: TypeKind, name: &str) -> Option<Value> {
    let last = ALL_DAYS.saturating_sub(1);
    let moment = |micros| Time::Moment(Moment { micros, zone: None, fold: false });
    Some(wrap(match (kind, name) {
        (TypeKind::DateTime, "min") => moment(0),
        (TypeKind::DateTime, "max") => moment(ALL_DAYS.saturating_mul(DAY).saturating_sub(1)),
        (TypeKind::Date, "min") => Time::Date(0),
        (TypeKind::Date, "max") => Time::Date(last),
        (TypeKind::TimeDelta, "min") => {
            Time::Delta(i128::from(MAX_DELTA_DAYS.saturating_neg()).saturating_mul(DAY.into()))
        }
        (TypeKind::TimeDelta, "max") => {
            Time::Delta(i128::from(MAX_DELTA_DAYS).saturating_add(1).saturating_mul(DAY.into()).saturating_sub(1))
        }
        (TypeKind::TimeZone, "utc") => Time::Zone(utc()),
        _ => return None,
    }))
}

/// A method called on one of the classes, or `None` for those of their instances.
pub fn type_method(
    interp: &mut Interp,
    kind: TypeKind,
    name: &str,
    args: &mut Vec<Value>,
    kw: &mut Kw,
) -> Option<R<Value>> {
    if !matches!(kind, TypeKind::DateTime | TypeKind::Date)
        || !matches!(name, "now" | "today" | "fromtimestamp" | "fromordinal" | "fromisoformat" | "strptime")
    {
        return None;
    }
    Some(class_method(interp, kind == TypeKind::DateTime, name, std::mem::take(args), std::mem::take(kw)))
}

fn class_method(interp: &mut Interp, moment: bool, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
    let made = |moment| Ok(wrap(Time::Moment(moment)));
    match name {
        "now" if moment => {
            let [zone] = bind("now", ["tz"], (0, 1), args, kw)?;
            let zone = zone_arg(zone.as_ref())?;
            from_timestamp(now()?, zone).and_then(made)
        }
        "today" => {
            let [] = no_args(args, &kw, name)?;
            let now = from_timestamp(now()?, None)?;
            if moment { made(now) } else { Ok(wrap(Time::Date(now.micros.div_euclid(DAY)))) }
        }
        "fromtimestamp" if moment => {
            let [timestamp, zone] = bind(name, ["timestamp", "tz"], (1, 2), args, kw)?;
            let timestamp = timestamp_arg(&timestamp.unwrap_or(Value::None))?;
            from_timestamp(timestamp, zone_arg(zone.as_ref())?).and_then(made)
        }
        "fromtimestamp" => {
            let [timestamp] = no_args(args, &kw, name)?;
            let timestamp = match timestamp {
                Value::Float(n) => timestamp_arg(&Value::Float(n.floor())),
                other => timestamp_arg(&other),
            }?;
            from_timestamp(timestamp, None).map(|now| wrap(Time::Date(now.micros.div_euclid(DAY))))
        }
        "fromordinal" => {
            let [ordinal] = no_args(args, &kw, name)?;
            let ordinal = int_arg(&ordinal)?;
            if ordinal < 1 {
                return Err(value_error("ordinal must be >= 1"));
            }
            let days = ordinal.saturating_sub(1);
            if days >= ALL_DAYS {
                return unsupported("ordinal beyond the calendar");
            }
            if moment {
                made(Moment { micros: days.saturating_mul(DAY), zone: None, fold: false })
            } else {
                Ok(wrap(Time::Date(days)))
            }
        }
        "fromisoformat" => {
            let [text] = no_args(args, &kw, name)?;
            let Value::Str(text) = &text else {
                return Err(Interp::type_error(format!(
                    "fromisoformat() argument must be str, not {}",
                    text.type_name()
                )));
            };
            if moment { moment_from_iso(text).and_then(made) } else { date_from_iso(text) }
        }
        "strptime" if moment => {
            let [text, format] = no_args(args, &kw, name)?;
            let (Value::Str(text), Value::Str(format)) = (&text, &format) else {
                return unsupported("strptime() argument types");
            };
            let parsed = super::modules::through_library(timefmt::parse(interp, text, format).and_then(|parsed| {
                let [year, month, day, ..] = parsed.fields;
                check_date(year, month, day).map(|()| parsed)
            }))?;
            let zone = parsed.offset.map(|offset| zone(offset.into(), None)).transpose()?;
            made(Moment { micros: combine(parsed.fields)?, zone, fold: false })
        }
        _ => unsupported(format!("datetime class method {name}")),
    }
}

// ------------------------------------------------------------------ ISO 8601

/// Reads text as C does, with a NUL behind its end.
struct Reader<'a> {
    text: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn peek(&self) -> u8 {
        self.text.get(self.at).copied().unwrap_or_default()
    }

    fn take(&mut self) -> u8 {
        let byte = self.peek();
        self.at = self.at.saturating_add(1);
        byte
    }

    fn digits(&mut self, count: usize) -> Option<i64> {
        let mut number = W(0);
        for _ in 0..count {
            let digit = self.take();
            if !digit.is_ascii_digit() {
                return None;
            }
            number = number * W(10) + W(i64::from(digit & 15));
        }
        Some(number.0)
    }
}

fn invalid_iso(text: &str) -> Ex {
    let mut repr = String::new();
    str_repr(text, &mut repr);
    value_error(format!("Invalid isoformat string: {repr}"))
}

/// The date in the first `len` bytes.
fn iso_date(text: &[u8], len: usize) -> R<Option<[i64; 3]>> {
    let mut reader = Reader { text, at: 0 };
    let Some(year) = reader.digits(4) else { return Ok(None) };
    let separated = reader.peek() == b'-';
    if separated {
        reader.take();
    }
    if reader.peek() == b'W' {
        return unsupported("ISO week date");
    }
    let Some(month) = reader.digits(2) else { return Ok(None) };
    if separated && reader.take() != b'-' {
        return Ok(None);
    }
    let Some(day) = reader.digits(2) else { return Ok(None) };
    Ok((reader.at == len).then_some([year, month, day]))
}

fn date_from_iso(text: &str) -> R<Value> {
    if matches!(text.len(), 7 | 8 | 10)
        && let Some(date) = iso_date(text.as_bytes(), text.len())?
    {
        return new_date(date);
    }
    Err(invalid_iso(text))
}

/// Hours, minutes, seconds and microseconds, and whether text is left over.
fn iso_time(text: &[u8], end: usize) -> Option<([i64; 4], bool)> {
    let mut reader = Reader { text, at: 0 };
    let mut fields = [0; 4];
    let mut separated = true;
    for index in 0..3 {
        *fields.get_mut(index)? = reader.digits(2)?;
        let byte = reader.take();
        if index == 0 {
            separated = byte == b':';
        }
        if reader.at >= end {
            return (byte != b'.' && byte != b',').then_some((fields, byte != 0));
        }
        match byte {
            b':' if separated => {
                if index == 2 {
                    return None;
                }
            }
            b'.' | b',' => {
                if index < 2 {
                    return None;
                }
                break;
            }
            _ if separated => return None,
            _ => reader.at = reader.at.saturating_sub(1),
        }
    }
    let digits = end.saturating_sub(reader.at).min(6);
    let mut micros = reader.digits(digits)?;
    for _ in digits..6 {
        micros = micros.saturating_mul(10);
    }
    let [.., last] = &mut fields;
    *last = micros;
    while reader.peek().is_ascii_digit() {
        reader.take();
    }
    Some((fields, reader.peek() != 0))
}

/// The sign of a UTC offset and its hours, minutes, seconds and microseconds.
type Offset = (u8, [i64; 4]);

/// A time of day, and the sign and fields of the offset of its time zone.
fn iso_time_and_zone(text: &[u8]) -> Option<([i64; 4], Option<Offset>)> {
    let split = text.iter().position(|byte| matches!(byte, b'+' | b'-' | b'Z')).unwrap_or(text.len());
    let (time, rest) = iso_time(text, split)?;
    let Some((sign, zone)) = text.get(split..)?.split_first() else {
        return (!rest).then_some((time, None));
    };
    if *sign == b'Z' {
        return zone.is_empty().then_some((time, Some((b'+', [0; 4]))));
    }
    let (offset, rest) = iso_time(zone, zone.len())?;
    (!rest).then_some((time, Some((*sign, offset))))
}

fn moment_from_iso(text: &str) -> R<Moment> {
    let invalid = || invalid_iso(text);
    let bytes = text.as_bytes();
    if bytes.len() < 7 {
        return Err(invalid());
    }
    let end = match bytes {
        [_, _, _, _, b'-', b'W', ..] | [_, _, _, _, b'W', ..] => return unsupported("ISO week date"),
        _ if bytes.len() == 7 => 7,
        [_, _, _, _, b'-', ..] => 10,
        _ => 8,
    };
    let [year, month, day] = iso_date(bytes, end)?.ok_or_else(invalid)?;
    let mut rest = text.get(end..).ok_or_else(invalid)?.chars();
    let ([hour, minute, second, micro], offset) = if rest.next().is_some() {
        let Some(parsed) = iso_time_and_zone(rest.as_str().as_bytes()) else {
            // CPython complains about fields of the zone that are out of range before all else.
            let zone = rest.as_str().split_once(['+', '-', 'Z']).map_or("", |(_, zone)| zone);
            let large = |pair: &[u8]| matches!(pair, [b'2', b'4'..=b'9'] | [b'3'..=b'9', b'0'..=b'9']);
            return if zone.as_bytes().windows(2).any(large) {
                unsupported("a bad UTC offset")
            } else {
                Err(invalid())
            };
        };
        parsed
    } else {
        ([0; 4], None)
    };
    let zone = match offset {
        None => None,
        Some((sign, fields)) => {
            check_time(fields)?;
            let offset = W(time_of(fields));
            Some(zone((if sign == b'-' { -offset } else { offset }).0.into(), None)?)
        }
    };
    if hour != 24 || month > 12 {
        let micros = combine([year, month, day, hour, minute, second, micro])?;
        return Ok(Moment { micros, zone, fold: false });
    }
    if (minute, second, micro) != (0, 0, 0) {
        return Err(value_error("minute, second, and microsecond must be 0 when hour is 24"));
    }
    let midnight = Moment { micros: combine([year, month, day, 0, 0, 0, 0])?, zone: None, fold: false };
    if date_of(midnight.micros.div_euclid(DAY)) == (9999, 12, 31) {
        return Err(value_error("year must be in 1..9999, not 10000"));
    }
    shifted(&midnight, DAY.into(), zone)
}

// ------------------------------------------------------------------ attributes and methods

/// Methods of the classes that `CPython` has to run.
fn elsewhere(time: &Time, name: &str) -> bool {
    let class_methods = ["now", "today", "fromtimestamp", "fromordinal", "fromisoformat", "strptime"];
    name.starts_with("__")
        || match time {
            Time::Moment(_) | Time::Date(_) if class_methods.contains(&name) => true,
            Time::Moment(_) => matches!(
                name,
                "time"
                    | "timetz"
                    | "timetuple"
                    | "utctimetuple"
                    | "isocalendar"
                    | "combine"
                    | "utcnow"
                    | "utcfromtimestamp"
                    | "fromisocalendar"
                    | "resolution"
            ),
            Time::Date(_) => matches!(name, "timetuple" | "isocalendar" | "fromisocalendar" | "resolution"),
            Time::Delta(_) => name == "resolution",
            Time::Zone(_) => matches!(name, "fromutc" | "min" | "max"),
            Time::Struct(_) => true,
        }
}

const fn has_method(time: &Time, name: &str) -> bool {
    match time {
        Time::Moment(_) => matches!(
            name.as_bytes(),
            b"isoformat"
                | b"strftime"
                | b"replace"
                | b"weekday"
                | b"isoweekday"
                | b"toordinal"
                | b"ctime"
                | b"astimezone"
                | b"timestamp"
                | b"date"
                | b"utcoffset"
                | b"tzname"
                | b"dst"
        ),
        Time::Date(_) => matches!(
            name.as_bytes(),
            b"isoformat" | b"strftime" | b"replace" | b"weekday" | b"isoweekday" | b"toordinal" | b"ctime"
        ),
        Time::Delta(_) => matches!(name.as_bytes(), b"total_seconds"),
        Time::Zone(_) => matches!(name.as_bytes(), b"utcoffset" | b"tzname" | b"dst"),
        Time::Struct(_) => false,
    }
}

fn no_attribute(time: &Time, name: &str) -> Ex {
    if elsewhere(time, name) {
        return Ex::Unsupported(format!("{}.{name}", time.type_name()));
    }
    Interp::exc(ExcKind::AttributeError, format!("'{}' object has no attribute '{name}'", time.type_name()))
}

/// `None` stands for a method.
pub fn attr(time: &Time, name: &str) -> R<Option<Value>> {
    let kind = match time {
        Time::Moment(moment) => {
            let (fields, micro) = stamp(moment.micros);
            match name {
                "hour" => return Ok(Some(Value::Int(fields.hour))),
                "minute" => return Ok(Some(Value::Int(fields.minute))),
                "second" => return Ok(Some(Value::Int(fields.second))),
                "microsecond" => return Ok(Some(Value::Int(micro))),
                "fold" => return Ok(Some(Value::Int(moment.fold.into()))),
                "tzinfo" => {
                    let zone = moment.zone.clone();
                    return Ok(Some(zone.map_or(Value::None, |zone| wrap(Time::Zone(zone)))));
                }
                _ => {}
            }
            TypeKind::DateTime
        }
        Time::Date(_) => TypeKind::Date,
        Time::Delta(_) => TypeKind::TimeDelta,
        Time::Zone(_) => TypeKind::TimeZone,
        Time::Struct(fields) => {
            let field = match name {
                "tm_year" => fields.year,
                "tm_mon" => fields.month,
                "tm_mday" => fields.day,
                "tm_hour" => fields.hour,
                "tm_min" => fields.minute,
                "tm_sec" => fields.second,
                "tm_wday" => fields.weekday,
                "tm_yday" => fields.yearday,
                "tm_isdst" => fields.dst,
                _ => return Err(no_attribute(time, name)),
            };
            return Ok(Some(Value::Int(field)));
        }
    };
    let days = match time {
        Time::Moment(moment) => Some(moment.micros.div_euclid(DAY)),
        Time::Date(days) => Some(*days),
        _ => None,
    };
    if let Some(days) = days {
        let (year, month, day) = date_of(days);
        match name {
            "year" => return Ok(Some(Value::Int(year))),
            "month" => return Ok(Some(Value::Int(month))),
            "day" => return Ok(Some(Value::Int(day))),
            _ => {}
        }
    }
    if let Time::Delta(micros) = time {
        let (days, seconds, micros) = delta_parts(*micros);
        match name {
            "days" => return Ok(Some(Value::Int(days))),
            "seconds" => return Ok(Some(Value::Int(seconds))),
            "microseconds" => return Ok(Some(Value::Int(micros))),
            _ => {}
        }
    }
    if let Some(value) = type_attr(kind, name) {
        return Ok(Some(value));
    }
    if has_method(time, name) { Ok(None) } else { Err(no_attribute(time, name)) }
}

/// Days, seconds and microseconds as a `timedelta` has them.
fn delta_parts(micros: i128) -> (i64, i64, i64) {
    let part = |value: i128| i64::try_from(value).unwrap_or_default();
    let rest = part(micros.rem_euclid(DAY.into()));
    (part(micros.div_euclid(DAY.into())), rest.div_euclid(SECOND), rest.rem_euclid(SECOND))
}

impl Moment {
    /// A local time, whose offset the time zone may have for a part of the year only.
    fn new(micros: i64, mut zone: Option<Rc<Zone>>, fold: bool) -> Self {
        if let Some(region) = zone.as_ref().and_then(|zone| zone.region.clone()) {
            let year = date_of(micros.div_euclid(DAY)).0;
            zone = Some(resolved(&region, region.at_local((W(micros.div_euclid(SECOND)) - W(EPOCH)).0, year, fold)));
        }
        Self { micros, zone, fold }
    }

    /// The time that clocks in a time zone show at this universal time.
    fn arrive(&self, zone: &Rc<Zone>) -> R<Self> {
        let Some(region) = &zone.region else { return shifted(self, zone.offset.into(), Some(zone.clone())) };
        let year = date_of(self.micros.div_euclid(DAY)).0;
        let (shown, fold) = region.at_universal((W(self.micros.div_euclid(SECOND)) - W(EPOCH)).0, year);
        let zone = resolved(region, shown);
        Ok(Self { fold, zone: Some(zone.clone()), ..shifted(self, zone.offset.into(), None)? })
    }

    /// The local times to compare or subtract if both are in one time zone, else the universal ones.
    fn paired(&self, other: &Self) -> (i128, i128) {
        let region = |moment: &Self| moment.zone.as_ref().and_then(|zone| zone.region.clone());
        match (region(self), region(other)) {
            (Some(a), Some(b)) if Rc::ptr_eq(&a, &b) => (self.micros.into(), other.micros.into()),
            _ => (self.universal(), other.universal()),
        }
    }

    /// Microseconds since 0001-01-01 of universal time, if the time zone is known.
    fn universal(&self) -> i128 {
        i128::from(self.micros).saturating_sub(self.zone.as_ref().map_or(0, |zone| zone.offset).into())
    }

    fn iso(&self, separator: char, spec: &str) -> R<String> {
        let (fields, micro) = stamp(self.micros);
        let mut out = String::new();
        let Stamp { year, month, day, hour, minute, second, .. } = fields;
        let _ = write!(out, "{year:04}-{month:02}-{day:02}{separator}{hour:02}");
        let _ = match spec {
            "auto" if micro == 0 => write!(out, ":{minute:02}:{second:02}"),
            "auto" | "microseconds" => write!(out, ":{minute:02}:{second:02}.{micro:06}"),
            "milliseconds" => write!(out, ":{minute:02}:{second:02}.{:03}", micro.div_euclid(1000)),
            "seconds" => write!(out, ":{minute:02}:{second:02}"),
            "minutes" => write!(out, ":{minute:02}"),
            "hours" => Ok(()),
            _ => return Err(value_error("Unknown timespec value")),
        };
        if let Some(zone) = &self.zone {
            out.push_str(&timefmt::offset(zone.offset, ":"));
        }
        Ok(out)
    }

    fn stamp(&self) -> (Stamp, i64) {
        let (mut fields, micro) = stamp(self.micros);
        if let Some(zone) = &self.zone {
            fields.offset = Some(zone.offset);
            fields.zone = Some(zone.label());
        }
        (fields, micro)
    }

    /// The microseconds since 1970-01-01.
    fn timestamp(&self) -> R<f64> {
        if self.zone.is_some() {
            let micros = self.universal().saturating_sub(i128::from(EPOCH).saturating_mul(SECOND.into()));
            return quotient(&micros.into(), &SECOND.into());
        }
        let seconds = from_local(self.micros.div_euclid(SECOND), self.fold)?;
        let (seconds, micro): (f64, f64) = ((W(seconds) - W(EPOCH)).0.as_(), self.micros.rem_euclid(SECOND).as_());
        Ok(seconds + micro / 1e6)
    }

    fn astimezone(&self, zone: Option<Rc<Zone>>) -> R<Self> {
        let own = if let Some(own) = &self.zone {
            own.clone()
        } else {
            let local = self.micros.div_euclid(SECOND);
            let (at, other) = (from_local(local, self.fold)?, from_local(local, !self.fold)?);
            // The two differ for a time that the clocks skipped or showed twice.
            let at = if at != other && (other > at) == self.fold { other } else { at };
            local_zone((W(at) - W(EPOCH)).0)?
        };
        if zone.as_ref().is_some_and(|zone| same_zone(zone, &own)) && self.zone.is_some() {
            return Ok(self.clone());
        }
        let universal = shifted(self, i128::from(own.offset).saturating_neg(), None)?;
        let zone = match zone {
            Some(zone) => zone,
            None => local_zone((W(universal.micros.div_euclid(SECOND)) - W(EPOCH)).0)?,
        };
        universal.arrive(&zone)
    }
}

impl Zone {
    /// The key of a `ZoneInfo`.
    fn key(&self) -> Option<&Text> {
        self.region.as_ref().map(|region| &region.key)
    }

    /// What `tzname` gives.
    fn label(&self) -> Text {
        match &self.name {
            Some(name) => name.clone(),
            None if self.offset == 0 => Text::from("UTC"),
            None => Text::from(format!("UTC{}", timefmt::offset(self.offset, ":"))),
        }
    }
}

/// Whether both are one object: there is a single `timezone.utc`.
pub fn same_zone(a: &Rc<Zone>, b: &Rc<Zone>) -> bool {
    Rc::ptr_eq(a, b)
        || a.region.is_some() && a.key() == b.key()
        || [a, b].iter().all(|zone| zone.offset == 0 && zone.name.is_none() && zone.region.is_none())
}

/// A new object, as `copy` makes one; only `timezone.utc` is its own copy.
pub fn copied(time: &Time, deep: bool) -> R<Value> {
    let zone = match time {
        Time::Moment(moment) if deep => moment.zone.as_ref(),
        Time::Zone(zone) => Some(zone),
        Time::Struct(_) => return unsupported("copying a struct_time"),
        _ => None,
    };
    if zone.is_some_and(|zone| !same_zone(zone, &utc())) {
        return unsupported("copying a timezone");
    }
    Ok(wrap(time.clone()))
}

fn quotient(a: &BigInt, b: &BigInt) -> R<f64> {
    match super::bigint::calculate(BinOp::Div, a.clone(), b.clone())? {
        Value::Float(n) => Ok(n),
        _ => unsupported("quotient"),
    }
}

pub fn method(time: &Time, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
    if !has_method(time, name) {
        return attr(time, name)?.map_or_else(
            || unsupported(name),
            |value| Err(Interp::type_error(format!("'{}' object is not callable", value.type_name()))),
        );
    }
    match (time, name) {
        (Time::Moment(moment), "isoformat") => {
            let [separator, spec] = bind(name, ["sep", "timespec"], (0, 2), args, kw)?;
            let separator = match separator {
                None => 'T',
                Some(Value::Str(text)) => {
                    let mut chars = text.chars();
                    let (Some(separator), None) = (chars.next(), chars.next()) else {
                        return Err(Interp::type_error(format!(
                            "isoformat(): argument 'sep' must be a unicode character, not a string of length {}",
                            super::builtins::char_len(&text)
                        )));
                    };
                    separator
                }
                Some(other) => {
                    return Err(Interp::type_error(format!(
                        "isoformat() argument 'sep' must be a unicode character, not {}",
                        other.type_name()
                    )));
                }
            };
            match spec {
                None => moment.iso(separator, "auto"),
                Some(Value::Str(spec)) => moment.iso(separator, &spec),
                Some(_) => unsupported("type of timespec"),
            }
            .map(Value::string)
        }
        (Time::Moment(moment), "replace") => {
            let (fields, micro) = stamp(moment.micros);
            let bound = bind(name, DATE_TIME, (0, 8), args, kw)?;
            let mut new = [fields.year, fields.month, fields.day, fields.hour, fields.minute, fields.second, micro];
            for (field, arg) in new.iter_mut().zip(&bound) {
                *field = int_or(arg.as_ref(), *field)?;
            }
            let [.., zone, fold] = &bound;
            let fold = int_or(fold.as_ref(), moment.fold.into())?;
            let micros = combine(new)?;
            let fold = fold_arg(Some(&Value::Int(fold)), false)?;
            let zone = if zone.is_some() { zone_arg(zone.as_ref())? } else { moment.zone.clone() };
            Ok(wrap(Time::Moment(Moment::new(micros, zone, fold))))
        }
        (Time::Date(days), "replace") => {
            let mut new: [i64; 3] = date_of(*days).into();
            let bound = bind(name, ["year", "month", "day"], (0, 3), args, kw)?;
            for (field, arg) in new.iter_mut().zip(&bound) {
                *field = int_or(arg.as_ref(), *field)?;
            }
            new_date(new)
        }
        (_, "strftime") => {
            let [format] = bind(name, ["format"], (1, 1), args, kw)?;
            match format {
                Some(Value::Str(format)) => strftime(time, &format).map(Value::string),
                _ => unsupported("type of a time format"),
            }
        }
        (Time::Moment(moment), "astimezone") => {
            let [zone] = bind(name, ["tz"], (0, 1), args, kw)?;
            moment.astimezone(zone_arg(zone.as_ref())?).map(|moment| wrap(Time::Moment(moment)))
        }
        (Time::Zone(zone), _) => {
            let [moment] = no_args(args, &kw, name)?;
            if zone.region.is_some() {
                return unsupported("a method of a ZoneInfo");
            }
            if !matches!(moment, Value::None) && !matches!(of(&moment), Some(Time::Moment(_))) {
                return unsupported("argument of a timezone method");
            }
            Ok(match name {
                "utcoffset" => wrap(Time::Delta(zone.offset.into())),
                "tzname" => Value::Str(zone.label()),
                _ => Value::None,
            })
        }
        _ => {
            let [] = no_args(args, &kw, name)?;
            plain_method(time, name)
        }
    }
}

/// The methods without arguments.
fn plain_method(time: &Time, name: &str) -> R<Value> {
    let (days, zone) = match time {
        Time::Moment(moment) => (moment.micros.div_euclid(DAY), moment.zone.as_ref()),
        Time::Date(days) => (*days, None),
        Time::Delta(micros) => return quotient(&(*micros).into(), &SECOND.into()).map(Value::Float),
        Time::Zone(_) | Time::Struct(_) => return unsupported(name),
    };
    Ok(match (time, name) {
        (Time::Date(days), "isoformat") => Value::string(iso_day(*days)),
        (Time::Moment(moment), "timestamp") => Value::new_float(moment.timestamp()?),
        (_, "date") => wrap(Time::Date(days)),
        (_, "weekday") => Value::Int(days.rem_euclid(7)),
        (_, "isoweekday") => Value::Int(days.rem_euclid(7).saturating_add(1)),
        (_, "toordinal") => Value::Int(days.saturating_add(1)),
        (_, "ctime") => Value::string(strftime(time, "%a %b %e %H:%M:%S %Y")?),
        (_, "utcoffset") => zone.map_or(Value::None, |zone| wrap(Time::Delta(zone.offset.into()))),
        (_, "tzname") => zone.map_or(Value::None, |zone| Value::Str(zone.label())),
        _ if zone.is_some_and(|zone| zone.region.is_some()) => return unsupported("the summer time of a ZoneInfo"),
        _ => Value::None,
    })
}

/// Formats a date or time, also for `format()` and f-strings.
pub fn strftime(time: &Time, format: &str) -> R<String> {
    match time {
        Time::Moment(moment) => {
            let (fields, micro) = moment.stamp();
            timefmt::format(&fields, Some(micro), format)
        }
        Time::Date(days) => timefmt::format(&stamp(days.saturating_mul(DAY)).0, Some(0), format),
        _ => Err(Interp::type_error(format!("unsupported format string passed to {}.__format__", time.type_name()))),
    }
}

fn iso_day(days: i64) -> String {
    let (year, month, day) = date_of(days);
    format!("{year:04}-{month:02}-{day:02}")
}

// ------------------------------------------------------------------ operators

/// `a / b` to the nearest integer, or the even one halfway between two.
fn nearest(a: i128, b: i128) -> Option<i128> {
    let (whole, rest) = (a.checked_div_euclid(b)?, a.checked_rem_euclid(b)?);
    let up = match rest.checked_mul(2)?.cmp(&b.checked_abs()?) {
        Ordering::Less => false,
        Ordering::Equal => whole & 1 != 0,
        Ordering::Greater => true,
    };
    if !up {
        return Some(whole);
    }
    // The remainder is never negative, so the next multiple lies on the side of the divisor's sign.
    if b > 0 { whole.checked_add(1) } else { whole.checked_sub(1) }
}

/// `a // b` and `a % b` as Python has them.
fn floor(a: i128, b: i128) -> Option<(i128, i128)> {
    let (whole, rest) = (a.checked_div_euclid(b)?, a.checked_rem_euclid(b)?);
    if b > 0 || rest == 0 { Some((whole, rest)) } else { Some((whole.checked_sub(1)?, rest.checked_add(b)?)) }
}

/// A float as a fraction in lowest terms.
fn ratio(number: f64) -> Option<(i128, i128)> {
    let ratio = num_rational::BigRational::from_float(number)?;
    Some((ratio.numer().to_i128()?, ratio.denom().to_i128()?))
}

fn huge() -> Ex {
    Ex::Unsupported("arithmetic on a timedelta beyond 128 bits".into())
}

pub fn binop(op: BinOp, left: &Value, right: &Value) -> R<Value> {
    let result = match (of(left), of(right)) {
        (Some(left), Some(right)) => both(op, left, right),
        (Some(Time::Delta(micros)), None) => scaled(op, *micros, right),
        (None, Some(Time::Delta(_))) if op == BinOp::Mul => return binop(op, right, left),
        _ => None,
    };
    if let Some(result) = result {
        return result;
    }
    let unknown = |value: &Value| {
        matches!(value, Value::Obj(_)) && !matches!(of(value), Some(time) if !matches!(time, Time::Struct(_)))
    };
    let sequence = |value: &Value| matches!(value, Value::Str(_) | Value::List(_) | Value::Tuple(_) | Value::Bytes(_));
    if unknown(left) || unknown(right) || op == BinOp::Mul && (sequence(left) || sequence(right)) {
        return unsupported("operator on library objects");
    }
    Err(Interp::type_error(format!(
        "unsupported operand type(s) for {}: '{}' and '{}'",
        super::interp::binop_symbol(op),
        left.type_name(),
        right.type_name()
    )))
}

fn both(op: BinOp, left: &Time, right: &Time) -> Option<R<Value>> {
    use BinOp::{Add, Div, FloorDiv, Mod, Sub};
    use Time::{Date, Delta, Moment};
    Some(match (op, left, right) {
        (Add, Moment(moment), Delta(by)) | (Add, Delta(by), Moment(moment)) => {
            shifted(moment, *by, moment.zone.clone()).map(|moment| wrap(Moment(moment)))
        }
        (Sub, Moment(moment), Delta(by)) => {
            shifted(moment, by.saturating_neg(), moment.zone.clone()).map(|moment| wrap(Moment(moment)))
        }
        (Add, Date(days), Delta(by)) | (Add, Delta(by), Date(days)) => shifted_date(*days, by.div_euclid(DAY.into())),
        (Sub, Date(days), Delta(by)) => shifted_date(*days, by.div_euclid(DAY.into()).saturating_neg()),
        (Sub, Moment(a), Moment(b)) => {
            if a.zone.is_some() != b.zone.is_some() {
                return Some(Err(Interp::type_error("can't subtract offset-naive and offset-aware datetimes")));
            }
            let (a, b) = a.paired(b);
            Ok(wrap(Delta(a.saturating_sub(b))))
        }
        (Sub, Date(a), Date(b)) => Ok(wrap(Delta(i128::from(a.saturating_sub(*b)).saturating_mul(DAY.into())))),
        (Add, Delta(a), Delta(b)) => delta(a.saturating_add(*b)),
        (Sub, Delta(a), Delta(b)) => delta(a.saturating_sub(*b)),
        (Div | FloorDiv | Mod, Delta(_), Delta(0)) => Err(division_by_zero()),
        (Div, Delta(a), Delta(b)) => quotient(&(*a).into(), &(*b).into()).map(Value::Float),
        (FloorDiv, Delta(a), Delta(b)) => {
            floor(*a, *b).ok_or_else(huge).and_then(|(whole, _)| super::bigint::narrow(whole.into()))
        }
        (Mod, Delta(a), Delta(b)) => floor(*a, *b).ok_or_else(huge).and_then(|(_, rest)| delta(rest)),
        _ => return None,
    })
}

fn division_by_zero() -> Ex {
    Interp::exc(ExcKind::ZeroDivisionError, "division by zero")
}

/// A `timedelta` and a number.
fn scaled(op: BinOp, micros: i128, by: &Value) -> Option<R<Value>> {
    use BinOp::{Div, FloorDiv, Mul};
    let whole = match by {
        Value::Int(n) => Some(i128::from(*n)),
        Value::Bool(b) => Some(i128::from(*b)),
        _ => None,
    };
    let result = match (op, by, whole) {
        (Div | FloorDiv, _, Some(0)) => return Some(Err(division_by_zero())),
        (Mul, _, Some(by)) => micros.checked_mul(by),
        (FloorDiv, _, Some(by)) => floor(micros, by).map(|(whole, _)| whole),
        (Div, _, Some(by)) => nearest(micros, by),
        (Div, Value::Float(by), _) if *by == 0.0 => return Some(Err(division_by_zero())),
        (Mul, Value::Float(by), _) => ratio(*by).and_then(|(a, b)| nearest(micros.checked_mul(a)?, b)),
        (Div, Value::Float(by), _) => ratio(*by).and_then(|(a, b)| nearest(micros.checked_mul(b)?, a)),
        (Mul | Div | FloorDiv, Value::BigInt(_), _) => None,
        _ => return None,
    };
    Some(result.ok_or_else(huge).and_then(delta))
}

/// `-`, `+` and `abs` of a `timedelta`.
pub fn unary(symbol: char, value: &Value) -> Option<R<Value>> {
    let Some(Time::Delta(micros)) = of(value) else { return None };
    Some(delta(match symbol {
        '-' => micros.saturating_neg(),
        '+' => *micros,
        _ => micros.saturating_abs(),
    }))
}

/// How two of them compare, or `None` for those that do not.
pub fn order(left: &Value, right: &Value, op: CmpOp) -> R<Option<Ordering>> {
    Ok(match (of(left), of(right)) {
        (Some(Time::Moment(a)), Some(Time::Moment(b))) => {
            if a.zone.is_some() != b.zone.is_some() {
                return Err(Interp::type_error("can't compare offset-naive and offset-aware datetimes"));
            }
            let (a, b) = a.paired(b);
            Some(a.cmp(&b))
        }
        (Some(Time::Date(a)), Some(Time::Date(b))) => Some(a.cmp(b)),
        (Some(Time::Delta(a)), Some(Time::Delta(b))) => Some(a.cmp(b)),
        (Some(Time::Struct(_)), _) | (_, Some(Time::Struct(_))) => return unsupported("ordering a struct_time"),
        (a, b) => {
            if a.is_none() && matches!(left, Value::Obj(_)) || b.is_none() && matches!(right, Value::Obj(_)) {
                return unsupported("ordering library objects");
            }
            let symbol = match op {
                CmpOp::Lt => "<",
                CmpOp::Le => "<=",
                CmpOp::Gt => ">",
                _ => ">=",
            };
            return Err(Interp::type_error(format!(
                "'{symbol}' not supported between instances of '{}' and '{}'",
                left.type_name(),
                right.type_name()
            )));
        }
    })
}

impl PartialEq for Time {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Moment(a), Self::Moment(b)) => {
                let (first, second) = a.paired(b);
                a.zone.is_some() == b.zone.is_some() && first == second
            }
            (Self::Date(a), Self::Date(b)) => a == b,
            (Self::Delta(a), Self::Delta(b)) => a == b,
            (Self::Zone(a), Self::Zone(b)) => a.offset == b.offset && a.key() == b.key(),
            (Self::Struct(a), Self::Struct(b)) => a.fields() == b.fields(),
            _ => false,
        }
    }
}

impl Hash for Time {
    fn hash<H: Hasher>(&self, state: &mut H) {
        match self {
            Self::Moment(moment) => moment.universal().hash(state),
            Self::Date(days) => days.hash(state),
            Self::Delta(micros) => micros.hash(state),
            Self::Zone(zone) => zone.offset.hash(state),
            Self::Struct(fields) => fields.fields().hash(state),
        }
    }
}

// ------------------------------------------------------------------ display

fn delta_repr(micros: i128) -> String {
    let (days, seconds, micros) = delta_parts(micros);
    let parts = [("days", days), ("seconds", seconds), ("microseconds", micros)];
    let parts: Vec<_> =
        parts.iter().filter(|(_, value)| *value != 0).map(|(name, value)| format!("{name}={value}")).collect();
    format!("datetime.timedelta({})", if parts.is_empty() { "0".into() } else { parts.join(", ") })
}

impl Time {
    pub const fn type_name(&self) -> &'static str {
        match self {
            Self::Moment(_) => "datetime.datetime",
            Self::Date(_) => "datetime.date",
            Self::Delta(_) => "datetime.timedelta",
            Self::Zone(_) => "datetime.timezone",
            Self::Struct(_) => "time.struct_time",
        }
    }

    pub const fn kind(&self) -> Option<TypeKind> {
        Some(match self {
            Self::Moment(_) => TypeKind::DateTime,
            Self::Date(_) => TypeKind::Date,
            Self::Delta(_) => TypeKind::TimeDelta,
            Self::Zone(_) => TypeKind::TimeZone,
            Self::Struct(_) => return None,
        })
    }

    pub const fn truthy(&self) -> bool {
        !matches!(self, Self::Delta(0))
    }

    /// The text `str` gives.
    pub fn text(&self) -> String {
        match self {
            Self::Moment(moment) => moment.iso(' ', "auto").unwrap_or_default(),
            Self::Date(days) => iso_day(*days),
            Self::Zone(zone) => zone.key().cloned().unwrap_or_else(|| zone.label()).to_string(),
            Self::Delta(micros) => {
                let (days, seconds, micros) = delta_parts(*micros);
                let mut out = match days {
                    0 => String::new(),
                    -1 | 1 => format!("{days} day, "),
                    _ => format!("{days} days, "),
                };
                let (hours, minutes) = (seconds.div_euclid(3600), seconds.div_euclid(60).rem_euclid(60));
                let _ = write!(out, "{hours}:{minutes:02}:{:02}", seconds.rem_euclid(60));
                if micros != 0 {
                    let _ = write!(out, ".{micros:06}");
                }
                out
            }
            Self::Struct(_) => self.repr(),
        }
    }

    pub fn repr(&self) -> String {
        match self {
            Self::Moment(moment) => {
                let (fields, micro) = stamp(moment.micros);
                let Stamp { year, month, day, hour, minute, second, .. } = fields;
                let mut out = format!("datetime.datetime({year}, {month}, {day}, {hour}, {minute}");
                if second != 0 || micro != 0 {
                    let _ = write!(out, ", {second}");
                }
                if micro != 0 {
                    let _ = write!(out, ", {micro}");
                }
                if moment.fold {
                    out.push_str(", fold=1");
                }
                if let Some(zone) = &moment.zone {
                    let _ = write!(out, ", tzinfo={}", Self::Zone(zone.clone()).repr());
                }
                out.push(')');
                out
            }
            Self::Date(days) => {
                let (year, month, day) = date_of(*days);
                format!("datetime.date({year}, {month}, {day})")
            }
            Self::Delta(micros) => delta_repr(*micros),
            Self::Zone(zone) if let Some(key) = zone.key() => {
                format!("zoneinfo.ZoneInfo(key={})", Value::Str(key.clone()).repr_string())
            }
            Self::Zone(zone) => match &zone.name {
                None if zone.offset == 0 => "datetime.timezone.utc".into(),
                name => {
                    let mut out = format!("datetime.timezone({}", delta_repr(zone.offset.into()));
                    if let Some(name) = name {
                        out.push_str(", ");
                        str_repr(name, &mut out);
                    }
                    out.push(')');
                    out
                }
            },
            Self::Struct(fields) => {
                let names = ["year", "mon", "mday", "hour", "min", "sec", "wday", "yday", "isdst"];
                let parts: Vec<_> =
                    names.iter().zip(fields.fields()).map(|(name, value)| format!("tm_{name}={value}")).collect();
                format!("time.struct_time({})", parts.join(", "))
            }
        }
    }
}

// ------------------------------------------------------------------ the time module

/// `time.gmtime`, `time.localtime` and `time.strftime`.
pub fn time_function(name: &str, args: &[Value]) -> R<Value> {
    if name != "strftime" {
        let timestamp = match args {
            [] | [Value::None] => now()?.0,
            [Value::Float(n)] if n.is_finite() && n.abs() < 1e11 => n.floor().to_i64().unwrap_or_default(),
            [Value::Int(n)] if n.unsigned_abs() < 100_000_000_000 => *n,
            [Value::Str(_) | Value::List(_) | Value::Tuple(_) | Value::Dict(_)] => {
                let name = args.first().map_or("", Value::type_name);
                return Err(Interp::type_error(format!("must be real number, not {name}")));
            }
            _ => return unsupported(format!("arguments of {name}()")),
        };
        return broken_down(timestamp, name == "localtime").map(|fields| wrap(Time::Struct(Rc::new(fields))));
    }
    let (format, fields) = match args {
        [format] => (format, Rc::new(broken_down(now()?.0, true)?)),
        [format, fields] => match of(fields) {
            Some(Time::Struct(fields)) => (format, fields.clone()),
            _ if matches!(fields, Value::Tuple(_) | Value::Obj(_)) => return unsupported("tuple as a time"),
            _ => return Err(Interp::type_error("Tuple or struct_time argument required")),
        },
        _ => return unsupported("arguments of strftime()"),
    };
    let Value::Str(format) = format else {
        return Err(Interp::type_error(format!("strftime() argument 1 must be str, not {}", format.type_name())));
    };
    if fields.year < 1000 || fields.offset.is_some_and(|offset| offset.rem_euclid(60 * SECOND) != 0) {
        return unsupported("formatting an ancient time");
    }
    timefmt::format(&fields, None, format).map(Value::string)
}
