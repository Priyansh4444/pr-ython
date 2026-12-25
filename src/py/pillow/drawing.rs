//! What Pillow's own Python code calls in its C libraries to draw: `Image.core` and `_imagingft`.

use super::filters::Refused;
use super::font::{Engine, Face, Origin, Problem, Style};
use super::raster::{Mode, Pixel, Raster, Source};
use super::shapes::{At, Bounds, Extent, Pen};
use super::{Core, value_error};
use crate::py::builtins::{Kw, arity, no_kw, take_kw};
use crate::py::extension::{Extension, cast, wrap};
use crate::py::interp::{Ex, Interp, R, unsupported};
use crate::py::objects::Obj;
use crate::py::value::{ExcKind, Value};
use num_traits::AsPrimitive;
use std::cell::RefCell;
use std::ffi::CString;
use std::num::Wrapping;
use std::rc::Rc;

/// The names of what these objects have.
pub const ATTRS: &[&str] = &["_ensure_mutable", "im"];

/// Pixels as Pillow's Python code handles them: `ImagingCore`.
#[derive(Debug)]
pub struct Pixels(pub Core);

/// What draws on an image: `ImagingDraw`.
#[derive(Debug)]
struct Drawing {
    core: Core,
    blends: bool,
}

/// `Font` of `_imagingft`.
#[derive(Debug)]
struct Font(Face);

fn type_error(message: &str) -> Ex {
    Interp::exc(ExcKind::TypeError, message)
}

/// The pixels that `value` stands for.
pub fn core_of(value: &Value) -> R<Core> {
    match value {
        Value::Obj(object) if let Some(Pixels(core)) = cast(object) => Ok(core.clone()),
        _ => unsupported("something else than the pixels of an image"),
    }
}

fn integer(value: &Value) -> R<i64> {
    match value {
        Value::Int(number) if i32::try_from(*number).is_ok() => Ok(*number),
        Value::Bool(value) => Ok((*value).into()),
        Value::Float(_) => Err(type_error("'float' object cannot be interpreted as an integer")),
        _ => unsupported("drawing with something else than a number"),
    }
}

fn single(value: &Value) -> R<f32> {
    match value {
        Value::Int(number) => Ok(number.as_()),
        Value::Float(number) => Ok(number.as_()),
        _ => unsupported("drawing with something else than a number"),
    }
}

/// The numbers of a pair.
fn singles(value: &Value) -> R<[f32; 2]> {
    match super::items(value).as_deref() {
        Some([across, down]) => Ok([single(across)?, single(down)?]),
        _ => unsupported("filtering with something else than two numbers"),
    }
}

/// `getink`: the bands of a colour, as four bytes in the order of a pixel of four bands.
fn ink(colour: &Value, mode: Mode) -> R<[u8; 4]> {
    let one;
    let (mut colour, mut given) = (colour, None);
    if let Value::Tuple(items) = colour {
        given = Some(items.to_vec());
        if let [item] = &**items {
            one = item.clone();
            colour = &one;
        }
    }
    let clipped = |number: i64| -> u8 { number.clamp(0, 255).as_() };
    let number = match colour {
        Value::Int(number) => Some(*number),
        Value::Bool(value) => Some((*value).into()),
        Value::BigInt(_) => return unsupported("a colour of that size"),
        _ => None,
    };
    let bands = mode.bands();
    if let Some(number) = number {
        let [red, green, blue, alpha, ..] = number.to_le_bytes();
        return Ok(if bands == 1 { [clipped(number), 0, 0, 0] } else { [red, green, blue, alpha] });
    }
    if bands == 1 {
        return Err(type_error("color must be int or single-element tuple"));
    }
    let Some(given) = given else { return Err(type_error("color must be int or tuple")) };
    let numbers = |given: &[Value]| given.iter().map(integer).collect::<R<Vec<i64>>>();
    let band = |numbers: &[i64], index: usize| numbers.get(index).copied().map_or(255, clipped);
    match (bands, given.len()) {
        (2, 1 | 2) => {
            let numbers = numbers(&given)?;
            let grey = band(&numbers, 0);
            Ok([grey, grey, grey, band(&numbers, 1)])
        }
        (2, _) => Err(type_error("color must be int, or tuple of one or two elements")),
        (_, 3 | 4) => numbers(&given).map(|numbers| std::array::from_fn(|index| band(&numbers, index))),
        _ => Err(type_error("color must be int, or tuple of one, three or four elements")),
    }
}

/// The bands of a pixel of this mode, from what [`ink`] returned.
const fn pixel(ink: [u8; 4], mode: Mode) -> Pixel {
    let [first, _, _, last] = ink;
    if mode.bands() == 2 { [first, last, 0, 0] } else { ink }
}

/// `PyPath_Flatten`: the numbers of a list of coordinates or of pairs of them.
fn coordinates(value: &Value) -> R<Vec<(f64, f64)>> {
    let Some(items) = super::items(value) else { return unsupported("coordinates of this type") };
    let mut numbers: Vec<f64> = Vec::with_capacity(items.len().saturating_mul(2));
    let exact = |item: &Value| match item {
        Value::Float(number) => Some(*number),
        Value::Int(number) => Some(number.as_()),
        Value::Bool(value) => Some(f64::from(u8::from(*value))),
        _ => None,
    };
    // An integer goes through a number of less precision.
    let rounded = |item: &Value| match item {
        Value::Int(number) => Some(f64::from(AsPrimitive::<f32>::as_(*number))),
        _ => exact(item),
    };
    for item in &items {
        match item {
            Value::Obj(_) | Value::Instance(_) | Value::BigInt(_) => return unsupported("coordinates of this type"),
            Value::List(pair) => {
                let pair = pair.borrow().to_vec();
                if pair.len() != 2 {
                    return Err(value_error("coordinate list must contain exactly 2 coordinates"));
                }
                let Some(pair) = pair.iter().map(rounded).collect::<Option<Vec<_>>>() else {
                    return Err(value_error("coordinate list must contain numbers"));
                };
                numbers.extend(pair);
            }
            Value::Tuple(pair) => {
                let Some(pair) = pair.iter().map(exact).collect::<Option<Vec<_>>>().filter(|pair| pair.len() == 2)
                else {
                    return Err(value_error("incorrect coordinate type"));
                };
                numbers.extend(pair);
            }
            item => numbers.push(rounded(item).ok_or_else(|| value_error("incorrect coordinate type"))?),
        }
    }
    let (pairs, []) = numbers.as_chunks() else { return Err(value_error("wrong number of coordinates")) };
    Ok(pairs.iter().map(|[x, y]| (*x, *y)).collect())
}

fn whole((x, y): &(f64, f64)) -> (At, At) {
    // As C does it, for integers of 32 bits.
    let whole = |number: f64| Wrapping(i64::from(AsPrimitive::<i32>::as_(number)));
    (whole(*x), whole(*y))
}

fn bounds(points: &[(f64, f64)]) -> R<Bounds> {
    let [first, last] = points else { return Err(type_error("coordinate list must contain exactly 2 coordinates")) };
    if last.0 < first.0 {
        return Err(value_error("x1 must be greater than or equal to x0"));
    }
    if last.1 < first.1 {
        return Err(value_error("y1 must be greater than or equal to y0"));
    }
    let ((x0, y0), (x1, y1)) = (whole(first), whole(last));
    Ok([x0, y0, x1, y1])
}

/// The rest of the arguments of a shape that is filled or has a line of some width.
fn extent(rest: &[Value]) -> R<Extent> {
    let filled = rest.first().map_or(Ok(0), integer)? != 0;
    let width = rest.get(1).map_or(Ok(0), integer)?;
    Ok(if filled { Extent::Filled } else { Extent::Outline(Wrapping(width)) })
}

impl Drawing {
    fn draw(&self, name: &str, points: &[(f64, f64)], ink: &Value, rest: &[Value], mask: Option<&Raster>) -> R<()> {
        let mut raster =
            self.core.try_borrow_mut().map_err(|_| Ex::Unsupported("drawing an image on itself".into()))?;
        let ink = pixel(AsPrimitive::<i32>::as_(integer(ink)?).to_le_bytes(), raster.mode);
        let mut pen = Pen { raster: &mut raster, ink, blends: self.blends, mask };
        let whole: Vec<(At, At)> = points.iter().map(whole).collect();
        match name {
            "draw_points" => pen.points(&whole),
            "draw_lines" => pen.lines(&whole, Wrapping(rest.first().map_or(Ok(1), integer)?)),
            "draw_rectangle" => pen.rectangle(bounds(points)?, extent(rest)?),
            "draw_ellipse" => pen.ellipse(bounds(points)?, extent(rest)?),
            _ if whole.len() < 2 => {
                return Err(type_error("coordinate list must contain at least 2 coordinates"));
            }
            _ => pen.polygon(&whole, extent(rest)?),
        }
        Ok(())
    }

    /// The shapes between two angles.
    fn draw_part(&self, name: &str, points: &[(f64, f64)], angles: [f32; 2], ink: &Value, rest: &[Value]) -> R<()> {
        let mut raster = self.core.borrow_mut();
        let ink = pixel(AsPrimitive::<i32>::as_(integer(ink)?).to_le_bytes(), raster.mode);
        let mut pen = Pen { raster: &mut raster, ink, blends: self.blends, mask: None };
        let bounds = bounds(points)?;
        match name {
            "draw_arc" => pen.arc(bounds, angles, Wrapping(rest.first().map_or(Ok(0), integer)?)),
            "draw_chord" => pen.chord(bounds, angles, extent(rest)?),
            _ => pen.pie_slice(bounds, angles, extent(rest)?),
        }
        Ok(())
    }
}

impl Extension for Drawing {
    fn type_name(&self) -> &'static str {
        "ImagingDraw"
    }

    fn method(&self, _interp: &mut Interp, _this: &Rc<Obj>, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
        no_kw(&kw, name)?;
        let done = |()| Value::None;
        match (name, args.as_slice()) {
            ("draw_ink", [colour]) => Ok(Value::Int(i32::from_le_bytes(ink(colour, self.core.borrow().mode)?).into())),
            ("draw_bitmap", [place, bitmap, ink]) => {
                let points = coordinates(place)?;
                let [place] = points.as_slice() else {
                    return Err(type_error("coordinate list must contain exactly 1 coordinate"));
                };
                let (x, y) = whole(place);
                let bitmap = core_of(bitmap)?;
                // Drawn on itself, the image is read as it was.
                let bitmap = if Rc::ptr_eq(&bitmap, &self.core) {
                    Rc::new(RefCell::new(bitmap.borrow().clone()))
                } else {
                    bitmap
                };
                let bitmap = bitmap.borrow();
                let mut raster = self.core.borrow_mut();
                let colour = pixel(AsPrimitive::<i32>::as_(integer(ink)?).to_le_bytes(), raster.mode);
                if !matches!(bitmap.mode, Mode::Bit | Mode::Grey | Mode::Rgba) {
                    return Err(value_error("bad transparency mask"));
                }
                raster.paste(&Source::Colour(colour, bitmap.size()), Some(&bitmap), x.0, y.0);
                Ok(Value::None)
            }
            ("draw_arc" | "draw_chord" | "draw_pieslice", [place, start, end, ink, rest @ ..]) if rest.len() <= 2 => {
                self.draw_part(name, &coordinates(place)?, [single(start)?, single(end)?], ink, rest).map(done)
            }
            ("draw_polygon", [place, ink, fill, width, mask]) => {
                let mask = core_of(mask)?;
                let rest = [fill.clone(), width.clone()];
                self.draw(name, &coordinates(place)?, ink, &rest, Some(&mask.borrow())).map(done)
            }
            (
                "draw_points" | "draw_lines" | "draw_rectangle" | "draw_ellipse" | "draw_polygon",
                [place, ink, rest @ ..],
            ) if rest.len() <= 2 => self.draw(name, &coordinates(place)?, ink, rest, None).map(done),
            _ => unsupported(format!("ImagingDraw.{name}()")),
        }
    }
}

impl Extension for Pixels {
    fn type_name(&self) -> &'static str {
        "ImagingCore"
    }

    fn attr(&self, _interp: &mut Interp, name: &str) -> R<Option<Value>> {
        let core = self.0.borrow();
        let (width, height) = core.size();
        Ok(Some(match name {
            "mode" => Value::str(core.mode.name()),
            "size" => Value::pair(Value::Int(width.as_()), Value::Int(height.as_())),
            "bands" => Value::Int(core.mode.bands().as_()),
            _ => return Ok(None),
        }))
    }

    /// What the filters of `PIL.ImageFilter` call.
    fn method(&self, _interp: &mut Interp, _this: &Rc<Obj>, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
        no_kw(&kw, name)?;
        let core = self.0.borrow();
        let natural = |value: &Value| integer(value).map(|number| usize::try_from(number).unwrap_or(0));
        let made = match (name, args.as_slice()) {
            ("copy", []) => Ok(core.clone()),
            ("expand", [margin]) => Ok(core.expand(natural(margin)?)),
            ("box_blur", [radii]) => core.box_blur(singles(radii)?, 1),
            ("gaussian_blur", [radii]) => core.gaussian_blur(singles(radii)?),
            ("unsharp_mask", [radius, percent, threshold]) => {
                core.unsharp_mask(single(radius)?, integer(percent)?.as_(), integer(threshold)?.as_())
            }
            ("rankfilter", [size, rank]) => core.rank(natural(size)?, natural(rank)?),
            ("modefilter", [size]) => core.most_frequent(natural(size)?),
            ("filter", [Value::Tuple(size), scale, offset, kernel]) if let [width, height] = &**size => {
                let size = (integer(width)?, integer(height)?);
                let (scale, offset) = (single(scale)?, single(offset)?);
                let Some(kernel) = super::items(kernel) else { return unsupported("a kernel of this type") };
                if AsPrimitive::<i64>::as_(kernel.len()) != size.0.saturating_mul(size.1) {
                    return Err(value_error("bad kernel size"));
                }
                let kernel = kernel.iter().map(|weight| Ok(single(weight)? / scale)).collect::<R<Vec<_>>>()?;
                core.weigh(size, &kernel, offset)
            }
            _ => return unsupported(format!("ImagingCore.{name}()")),
        };
        match made {
            Ok(raster) => Ok(wrap(Self(Rc::new(RefCell::new(raster))))),
            Err(Refused::Value(message)) => Err(value_error(message)),
            Err(Refused::Unsupported(what)) => unsupported(what),
        }
    }
}

fn problem(problem: &Problem, anchor: Option<&str>) -> Ex {
    match problem {
        Problem::Code(code) => super::font::message(*code).map_or_else(
            || Ex::Unsupported("a font that FreeType cannot use".into()),
            |message| Interp::exc(ExcKind::OSError, message),
        ),
        Problem::Paragraph => Interp::exc(ExcKind::RuntimeError, "raqm_layout() failed."),
        Problem::Feature => value_error("raqm_add_font_feature() failed"),
        Problem::Anchor => value_error(&format!("bad anchor specified: {}", anchor.unwrap_or_default())),
        Problem::Unsupported(reason) => Ex::Unsupported((*reason).into()),
    }
}

/// The arguments that say how to lay out a text: mode, direction, features and language.
struct Wanted {
    mono: bool,
    features: Vec<String>,
}

impl Wanted {
    fn new(options: &[Value]) -> R<Self> {
        let [mode, direction, features, language] = options else { return unsupported("text with these arguments") };
        let mode = if let Value::Str(mode) = mode { &**mode } else { "" };
        let left_to_right = match direction {
            Value::None => true,
            Value::Str(direction) => &**direction == "ltr" && Engine::get().is_some_and(Engine::shapes),
            _ => false,
        };
        if mode == "RGBA" || !left_to_right || !matches!(language, Value::None) {
            return unsupported("text with colours, a direction or a language");
        }
        let features = match features {
            Value::None => Some(Vec::new()),
            features => super::items(features).and_then(|features| {
                let name = |feature: &Value| if let Value::Str(name) = feature { Some(name.to_string()) } else { None };
                features.iter().map(name).collect()
            }),
        };
        let Some(features) = features else { return unsupported("font features of this type") };
        Ok(Self { mono: mode == "1", features })
    }

    fn style<'a>(&'a self, anchor: Option<&'a str>) -> Style<'a> {
        Style { mono: self.mono, features: &self.features, anchor, stroke: (0.0, false), start: (0.0, 0.0) }
    }
}

/// The numbers of a text's characters.
fn codes(text: &Value) -> R<Vec<u32>> {
    let Value::Str(text) = text else { return unsupported("text that is no string") };
    Ok(text.chars().map(u32::from).collect())
}

fn anchor_of(value: &Value) -> R<Option<&str>> {
    match value {
        Value::None => Ok(None),
        Value::Str(anchor) => Ok(Some(anchor)),
        _ => unsupported("an anchor of this type"),
    }
}

impl Font {
    fn render(&self, interp: &mut Interp, args: &[Value]) -> R<Value> {
        let [text, fill, mode, direction, features, language, stroke, filled, anchor, _, start] = args else {
            return unsupported("text with these arguments");
        };
        let wanted = Wanted::new(&[mode.clone(), direction.clone(), features.clone(), language.clone()])?;
        let anchor = anchor_of(anchor)?;
        let Value::Tuple(start) = start else { return unsupported("text that starts at this place") };
        let [x, y] = &**start else { return unsupported("text that starts at this place") };
        let style = Style {
            stroke: (single(stroke)?, filled.truthy()),
            start: (single(x)?, single(y)?),
            ..wanted.style(anchor)
        };
        let drawn = self.0.draw(
            &codes(text)?,
            &style,
            |width, height| interp.call(fill.clone(), vec![Value::Int(width), Value::Int(height)], Vec::new()),
            |image, draw| {
                if let Ok(core) = image.as_ref().map_err(|_| ()).and_then(|image| core_of(image).map_err(|_| ())) {
                    draw(&mut core.borrow_mut());
                }
            },
        );
        let (image, x, y) = drawn.map_err(|error| problem(&error, anchor))?;
        Ok(Value::pair(image?, Value::pair(Value::Int(x), Value::Int(y))))
    }
}

impl Extension for Font {
    fn type_name(&self) -> &'static str {
        "Font"
    }

    fn attr(&self, _interp: &mut Interp, name: &str) -> R<Option<Value>> {
        let [family, style] = self.0.names();
        let [ascent, descent, height] = self.0.heights();
        let [x_ppem, y_ppem] = self.0.pixels_per_em();
        Ok(Some(match name {
            "family" => family.map_or(Value::None, Value::string),
            "style" => style.map_or(Value::None, Value::string),
            "ascent" => Value::Int(ascent),
            "descent" => Value::Int(descent),
            "height" => Value::Int(height),
            "x_ppem" => Value::Int(x_ppem),
            "y_ppem" => Value::Int(y_ppem),
            "glyphs" => Value::Int(self.0.glyph_count()),
            _ => return Ok(None),
        }))
    }

    fn method(&self, interp: &mut Interp, _this: &Rc<Obj>, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
        no_kw(&kw, name)?;
        match (name, args.as_slice()) {
            ("getlength", [text, options @ ..]) => {
                let wanted = Wanted::new(options)?;
                let length = self.0.length(&codes(text)?, &wanted.style(None));
                length.map(Value::Int).map_err(|error| problem(&error, None))
            }
            ("getsize", [text, options @ .., anchor]) => {
                let (wanted, anchor) = (Wanted::new(options)?, anchor_of(anchor)?);
                let extent = self.0.measure(&codes(text)?, &wanted.style(anchor));
                let extent = extent.map_err(|error| problem(&error, anchor))?;
                let pair = |a: At, b: At| Value::pair(Value::Int(a.0), Value::Int(b.0));
                Ok(Value::pair(pair(extent.width, extent.height), pair(extent.x, extent.y)))
            }
            ("render", args) => self.render(interp, args),
            _ => unsupported(format!("Font.{name}()")),
        }
    }
}

/// A function of `Image.core`.
pub fn function(name: &str, args: &[Value], kw: &Kw) -> R<Value> {
    no_kw(kw, name)?;
    match (name, args) {
        ("draw", [core, blends]) => Ok(wrap(Drawing { core: core_of(core)?, blends: integer(blends)? != 0 })),
        ("fill", [Value::Str(mode), size]) => {
            let Some(mode) = Mode::named(mode) else { return unsupported("an image of this mode") };
            let raster = Raster::new(mode, super::size_argument(size)?, [0; 4]);
            Ok(wrap(Pixels(Rc::new(RefCell::new(raster)))))
        }
        _ => unsupported(format!("Image.core.{name}()")),
    }
}

/// `_imagingft.getfont`.
pub fn font(args: &[Value], mut kw: Kw) -> R<Value> {
    arity(args, 4, 6, "getfont")?;
    let Some(engine) = Engine::get() else { return unsupported("the FreeType of the installed Pillow") };
    let layout = take_kw(&mut kw, "layout_engine");
    no_kw(&kw, "getfont")?;
    let [name, size, index, encoding, rest @ ..] = args else { return unsupported("getfont()") };
    let layout = layout.as_ref().or_else(|| rest.get(1)).map_or(Ok(0), integer)?;
    let Value::Str(encoding) = encoding else { return unsupported("a font with this encoding") };
    let file;
    let origin = match (rest.first(), name) {
        (Some(Value::Bytes(content)), _) if !content.is_empty() => Origin::Content(content.to_vec()),
        (None, Value::Str(name)) => {
            file = CString::new(name.as_bytes()).map_err(|_| Ex::Unsupported("the name of this font".into()))?;
            Origin::File(&file)
        }
        _ => return unsupported("a font of this type"),
    };
    let face = Face::open(engine, origin, single(size)?, integer(index)?, encoding, layout == 1);
    face.map(|face| wrap(Font(face))).map_err(|error| problem(&error, None))
}

/// `_imagingft.HAVE_RAQM`.
pub fn has_raqm() -> Value {
    Value::Bool(Engine::get().is_some_and(Engine::shapes))
}
