//! Pillow's images: `PIL.Image` and `PIL.ImageChops`, ported from Pillow 13.
//!
//! Only where the interpreter that a program would run on has this Pillow is it used, see
//! [`installed`]. PNG and JPEG files are read and written here. Whatever else Pillow does hands the program
//! to `CPython`.

mod colours;
pub mod drawing;
mod files;
mod filters;
mod font;
mod jpeg;
mod png;
mod raster;
mod resample;
mod shapes;

pub use raster::vectorised;

use super::builtins::{Kw, no_kw, take_kw};
use super::extension::{Extension, cast, wrap};
use super::interp::{Ex, Interp, R, unsupported};
use super::library::{Frame, Frames, IMAGE, inside};
use super::numpy::Shown;
use super::objects::{FileKind, Obj};
use super::shared::Text;
use super::value::{ExcKind, Key, Value};
use files::{Info, Problem};
use num_traits::AsPrimitive;
use raster::{Mode, Palette, Pixel, Raster, Source};
use resample::Filter;
use std::cell::{Cell, RefCell};
use std::io::{Read, Write as _};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::OnceLock;

/// The names of what images have.
pub const ATTRS: &[&str] = &[
    "alpha_composite",
    "close",
    "convert",
    "copy",
    "crop",
    "filename",
    "format",
    "get_flattened_data",
    "getbands",
    "getbbox",
    "getchannel",
    "getcolors",
    "getdata",
    "getextrema",
    "getpixel",
    "height",
    "histogram",
    "info",
    "load",
    "merge",
    "mode",
    "paste",
    "point",
    "putalpha",
    "putpixel",
    "resize",
    "rotate",
    "save",
    "size",
    "split",
    "thumbnail",
    "tobytes",
    "transpose",
    "width",
];

/// The most pixels that an image can have without a warning.
const MOST_PIXELS: usize = 89_478_485;

/// How much of a file is read to find out what is in it.
const START: usize = 1 << 16;

/// Pixels that more than one object can refer to.
type Core = Rc<RefCell<Raster>>;

/// The colours of an image, how many of them there are and whether some are transparent.
type Colours = Rc<(Box<Palette>, usize)>;

/// The formats of files, and what the start of a file in each says.
#[derive(Debug)]
enum Header {
    Png(png::Header),
    /// With how many pixels in each direction become one, once that is settled.
    Jpeg(Box<jpeg::Header>, Option<usize>),
}

/// A file whose pixels are not needed yet.
#[derive(Debug)]
struct Unread {
    header: Header,
    /// What was read so far, from the start.
    data: Vec<u8>,
    file: Option<std::fs::File>,
}

#[derive(Debug)]
pub struct Image {
    mode: Cell<Mode>,
    size: Cell<(usize, usize)>,
    core: RefCell<Option<Core>>,
    /// The array whose memory it shows, for as long as nothing changes the image itself.
    shown: RefCell<Option<Rc<Shown>>>,
    unread: RefCell<Option<Unread>>,
    colours: Option<Colours>,
    /// `info`, a dict.
    info: Value,
    /// Whether `info` lacks something that Pillow would have there.
    opaque: Cell<bool>,
    /// The name of the file it was opened from, which is empty for one without a name.
    filename: Option<Value>,
    format: Option<&'static str>,
}

/// The pixels of an image as a sequence, or by their coordinates.
#[derive(Debug)]
struct Pixels {
    core: Core,
    shown: Option<Rc<Shown>>,
    /// The next one of an iteration.
    at: Cell<usize>,
    by_place: bool,
}

// ------------------------------------------------------------------ which Pillow

/// The directory of the installed Pillow, once it is known to be the one ported here.
static PACKAGE: OnceLock<PathBuf> = OnceLock::new();

pub fn package() -> Option<&'static Path> {
    PACKAGE.get().map(PathBuf::as_path)
}

/// The version of Pillow ported here.
pub const VERSION: &str = "13.0.0";

/// Fails unless the first Pillow in these directories is the one ported here, as its makers build
/// it for `CPython` 3.15.
pub fn installed(directories: &[std::path::PathBuf]) -> R<()> {
    let Some(package) = directories.iter().map(|directory| directory.join("PIL")).find(|package| package.exists())
    else {
        return unsupported("module PIL is not installed");
    };
    let version = std::fs::read_to_string(package.join("_version.py")).unwrap_or_default();
    let libraries = package.with_file_name("pillow.libs");
    if version.contains(&format!("__version__ = \"{VERSION}\"")) && (libraries.is_dir() || cfg!(target_os = "macos")) {
        PACKAGE.get_or_init(|| package);
        Ok(())
    } else {
        unsupported("another version of Pillow")
    }
}

// ------------------------------------------------------------------ arguments

fn value_error(message: &str) -> Ex {
    Interp::exc(ExcKind::ValueError, message)
}

fn items(value: &Value) -> Option<Vec<Value>> {
    match value {
        Value::Tuple(items) => Some(items.to_vec()),
        Value::List(items) => Some(items.borrow().to_vec()),
        _ => None,
    }
}

/// `value` as a tuple or list of this many numbers.
fn numbers<const N: usize>(value: &Value) -> R<[f64; N]> {
    let numbers: Option<Vec<f64>> = items(value).and_then(|items| {
        let number = |item: &Value| match item {
            Value::Int(number) => i32::try_from(*number).ok().map(f64::from),
            Value::Float(number) if number.is_finite() => Some(*number),
            _ => None,
        };
        items.iter().map(number).collect()
    });
    let numbers = numbers.and_then(|numbers| numbers.try_into().ok());
    numbers.ok_or_else(|| Ex::Unsupported(format!("an image method without {N} numbers")))
}

/// `value` as a tuple or list of this many integers.
fn integers<const N: usize>(value: &Value) -> R<[i64; N]> {
    let whole = |item: &Value| matches!(item, Value::Int(_));
    if !items(value).is_some_and(|items| items.iter().all(whole)) {
        return unsupported("coordinates that are no integers");
    }
    Ok(numbers::<N>(value)?.map(AsPrimitive::as_))
}

fn size_argument(value: &Value) -> R<(usize, usize)> {
    let [width, height] = integers::<2>(value)?;
    let Some(size) = usize::try_from(width).ok().zip(usize::try_from(height).ok()) else {
        return Err(value_error("Width and height must be >= 0"));
    };
    if size.0.saturating_mul(size.1) > MOST_PIXELS {
        return unsupported("an image of that many pixels");
    }
    Ok(size)
}

/// The arguments of a method by position or name, of which none may be left over.
pub fn arguments<const N: usize>(
    args: Vec<Value>,
    mut kw: Kw,
    names: [&str; N],
    method: &str,
) -> R<[Option<Value>; N]> {
    let mut args = args.into_iter();
    let found = names.map(|name| args.next().or_else(|| take_kw(&mut kw, name)));
    if !kw.is_empty() || args.next().is_some() {
        return unsupported(format!("{method}() with these arguments"));
    }
    // None is the same as nothing for all of them.
    Ok(found.map(|value| value.filter(|value| !matches!(value, Value::None))))
}

pub fn required(value: Option<Value>, method: &str) -> R<Value> {
    value.ok_or_else(|| Ex::Unsupported(format!("{method}() without an argument it needs")))
}

fn with_image<T>(value: &Value, work: impl FnOnce(&Image) -> R<T>) -> R<T> {
    match value {
        Value::Obj(object) if let Some(image) = cast::<Image>(object) => work(image),
        _ => unsupported("something else than an image"),
    }
}

pub fn is_image(value: &Value) -> bool {
    matches!(value, Value::Obj(object) if cast::<Image>(object).is_some())
}

/// The bytes of an image, its size, how many bands there are, and whether they are numbers.
type Samples = (Vec<u8>, (usize, usize), usize, bool);

/// What an array needs of an image. The bytes of one of black and white are 0 or not.
pub fn samples(value: &Value) -> R<Samples> {
    with_image(value, |image| {
        let core = image.load()?;
        let core = core.borrow();
        if matches!(core.mode, Mode::GreyScaled | Mode::RgbaScaled) {
            return unsupported("an array of an image in this mode");
        }
        Ok((core.data.clone(), core.size(), core.mode.bands(), core.mode != Mode::Bit))
    })
}

/// `Image.fromarray`.
fn from_array(value: &Value, asked: Option<&Value>) -> R<Value> {
    let (data, shown) = super::numpy::image_samples(value)?;
    let (mode, (width, height)) = match (shown.shape(), shown.is_whole()) {
        ([height, width], false) => (Mode::Bit, (*width, *height)),
        ([height, width], true) => (Mode::Grey, (*width, *height)),
        ([height, width, 2], true) => (Mode::GreyAlpha, (*width, *height)),
        ([height, width, 3], true) => (Mode::Rgb, (*width, *height)),
        ([height, width, 4], true) => (Mode::Rgba, (*width, *height)),
        _ => return unsupported("an image of an array of this shape"),
    };
    if !matches!(asked, None | Some(Value::None)) && !matches!(asked, Some(Value::Str(name)) if **name == *mode.name())
    {
        return unsupported("an array as an image of another mode");
    }
    if width.saturating_mul(height) > MOST_PIXELS || width == 0 || height == 0 {
        return unsupported("an image of that many pixels");
    }
    let image = Image::made(Raster { mode, width, height, data });
    if matches!(mode, Mode::Grey | Mode::Rgba) {
        image.shown.replace(Some(Rc::new(shown)));
    }
    Ok(wrap(image))
}

/// `ImageColor.getrgb`, with its alpha.
fn named_colour(name: &str) -> R<Pixel> {
    let name = name.to_ascii_lowercase();
    if let Some([red, green, blue]) = colours::named(&name) {
        return Ok([red, green, blue, 255]);
    }
    let digits = name.strip_prefix('#').and_then(|digits| {
        digits.chars().map(|digit| digit.to_digit(16).and_then(|digit| u8::try_from(digit).ok())).collect()
    });
    let mut digits: Vec<u8> = digits.unwrap_or_default();
    if matches!(digits.len(), 3 | 4) {
        digits = digits.into_iter().flat_map(|digit| [digit, digit]).collect();
    }
    let bytes: Vec<u8> = digits.as_chunks().0.iter().map(|[high, low]| (high << 4) | low).collect();
    match bytes[..] {
        [red, green, blue] if digits.len() == 6 => Ok([red, green, blue, 255]),
        [red, green, blue, alpha] if digits.len() == 8 => Ok([red, green, blue, alpha]),
        _ => unsupported("this name of a colour"),
    }
}

/// A colour for an image of this mode: `ImageColor.getcolor` and `getink`.
fn colour(value: &Value, mode: Mode) -> R<Pixel> {
    let clipped = |number: i64| -> u8 { number.clamp(0, 255).as_() };
    let bands = mode.bands();
    let given: Vec<i64> = match value {
        Value::Str(name) => {
            let [red, green, blue, alpha] = named_colour(name)?;
            if matches!(mode, Mode::GreyScaled | Mode::RgbaScaled | Mode::Palette) {
                return unsupported("the name of a colour in this mode");
            }
            let grey = raster::grey([red, green, blue]);
            return Ok(match bands {
                1 => [grey, 0, 0, 0],
                2 => [grey, alpha, 0, 0],
                _ => [red, green, blue, alpha],
            });
        }
        Value::Int(number) if bands == 1 => vec![*number],
        Value::Int(number) => {
            let [red, green, blue, alpha, ..] = number.to_le_bytes();
            return Ok(if bands == 2 { [red, alpha, 0, 0] } else { [red, green, blue, alpha] });
        }
        Value::Tuple(items) => {
            let number = |item: &Value| match item {
                Value::Int(number) => i32::try_from(*number).ok().map(i64::from),
                _ => None,
            };
            let Some(numbers) = items.iter().map(number).collect() else {
                return unsupported("a colour whose bands are no integers");
            };
            numbers
        }
        _ => return unsupported("a colour of this type"),
    };
    let [first, second, third, fourth] = std::array::from_fn(|index| given.get(index).copied().map_or(255, clipped));
    match (bands, given.len()) {
        (1, 1) => Ok([first, 0, 0, 0]),
        (2, 1 | 2) => Ok([first, second, 0, 0]),
        (3 | 4, 3 | 4) => Ok([first, second, third, fourth]),
        _ => unsupported("a colour with another number of bands"),
    }
}

fn pixel_value(mode: Mode, bands: &[u8]) -> Value {
    match bands {
        [value] => Value::Int((*value).into()),
        _ if mode == Mode::Bit => Value::None,
        _ => Value::tuple(bands.iter().map(|band| Value::Int((*band).into())).collect()),
    }
}

fn coordinates(value: &Value) -> R<(i64, i64)> {
    let [x, y] = numbers::<2>(value)?;
    Ok((x.as_(), y.as_()))
}

fn outside() -> Ex {
    Interp::exc(ExcKind::IndexError, "image index out of range")
}

// ------------------------------------------------------------------ files

/// Why an image goes to `CPython`.
fn declined(problem: &Problem) -> Ex {
    Ex::Unsupported(match problem {
        Problem::Short => "an image file that ends too early".into(),
        Problem::Foreign => "an image file of another kind, or a broken one".into(),
    })
}

fn unreadable(_: std::io::Error) -> Ex {
    declined(&Problem::Short)
}

impl Header {
    fn new(data: &[u8]) -> Result<Self, Problem> {
        if data.starts_with(b"\xFF\xD8\xFF") {
            jpeg::header(data).map(|header| Self::Jpeg(Box::new(header), None))
        } else {
            png::header(data).map(Self::Png)
        }
    }

    const fn parts(&self) -> (Mode, (usize, usize), &Info) {
        match self {
            Self::Png(header) => (header.mode, (header.width, header.height), &header.info),
            Self::Jpeg(header, _) => (header.mode, (header.width, header.height), &header.info),
        }
    }
}

impl Unread {
    /// Reads the start of a file, and more if that does not say what is in it.
    fn new(data: Vec<u8>, file: Option<std::fs::File>) -> R<Self> {
        match Header::new(&data) {
            Ok(header) => Ok(Self { header, data, file }),
            Err(Problem::Short) if let Some(mut file) = file => {
                let mut data = data;
                file.read_to_end(&mut data).map_err(unreadable)?;
                Self::new(data, None)
            }
            Err(problem) => Err(declined(&problem)),
        }
    }

    fn load(mut self, info: &mut Info) -> R<Raster> {
        if let Some(file) = &mut self.file {
            let left = file.metadata().map_or(0, |known| known.len()).saturating_sub(self.data.len().as_());
            self.data.reserve_exact(left.as_());
            file.read_to_end(&mut self.data).map_err(unreadable)?;
        }
        let raster = match &self.header {
            Header::Png(header) => header.pixels(&self.data, info),
            Header::Jpeg(header, scale) => header.pixels(&self.data, scale.unwrap_or(1)),
        };
        raster.map_err(|problem| declined(&problem))
    }
}

const OPEN: Frames = &[Frame::statement(IMAGE, "open", "fp = builtins.open(filename, \"rb\")")];
const SAVE: Frames = &[Frame::statement(IMAGE, "save", "fp = builtins.open(filename, \"w+b\")")];

/// `Image.open`.
fn open(args: Vec<Value>, kw: Kw) -> R<Value> {
    let [source, mode, formats] = arguments(args, kw, ["fp", "mode", "formats"], "open")?;
    if mode.is_some_and(|mode| !matches!(&mode, Value::Str(mode) if **mode == *"r")) || formats.is_some() {
        return unsupported("Image.open() with these arguments");
    }
    let source = required(source, "open")?;
    let (unread, filename) = match &source {
        Value::Obj(object) if let Obj::File(file) = &**object => {
            let mut file = file.try_borrow_mut().map_err(|_| Ex::Unsupported("a file in use".into()))?;
            if file.kind != FileKind::Memory || !file.binary || file.closed || !file.reading {
                return unsupported("an image in a file object");
            }
            let data = file.data.clone();
            // It is read from now on, and not to its end if the pixels are never needed.
            file.pos = data.len();
            (Unread::new(data, None)?, Value::str(""))
        }
        _ => {
            let path = super::fs::fspath(&source)?;
            let failed = |error| Interp::os_error(&error, &path);
            let mut file = std::fs::File::open(&path).map_err(failed).map_err(|error| inside(error, OPEN))?;
            if !file.metadata().is_ok_and(|known| known.is_file()) {
                return unsupported("an image that is no regular file");
            }
            let mut data = Vec::with_capacity(START);
            Read::by_ref(&mut file).take(START.as_()).read_to_end(&mut data).map_err(failed)?;
            (Unread::new(data, Some(file))?, Value::string(path))
        }
    };
    let (mode, size, info) = unread.header.parts();
    if size.0.saturating_mul(size.1) > MOST_PIXELS {
        return unsupported("an image of that many pixels");
    }
    let mut entries = super::value::Map::default();
    for (name, value) in &info.entries {
        entries.insert(Key(Value::str(name)), value.clone());
    }
    Ok(wrap(Image {
        mode: Cell::new(mode),
        size: Cell::new(size),
        core: RefCell::new(None),
        shown: RefCell::new(None),
        colours: match &unread.header {
            Header::Png(header) => header.palette.clone().map(Rc::new),
            Header::Jpeg(..) => None,
        },
        format: Some(if matches!(unread.header, Header::Png(_)) { "PNG" } else { "JPEG" }),
        info: Value::dict(entries),
        opaque: Cell::new(info.opaque),
        filename: Some(filename),
        unread: RefCell::new(Some(unread)),
    }))
}

// ------------------------------------------------------------------ images

impl Image {
    /// A new image with the `info` and colours of this one: `Image._new`.
    fn derived(&self, raster: Raster) -> R<Self> {
        let info = match &self.info {
            Value::Dict(info) => {
                let info = info.borrow();
                if info.map.values().any(|value| matches!(value, Value::List(_))) {
                    return unsupported("a list in the info of an image");
                }
                Value::dict(info.map.clone())
            }
            _ => return unsupported("the info of this image"),
        };
        Ok(Self {
            mode: Cell::new(raster.mode),
            size: Cell::new(raster.size()),
            colours: self.colours.clone().filter(|_| raster.mode == Mode::Palette),
            core: RefCell::new(Some(Rc::new(RefCell::new(raster)))),
            shown: RefCell::new(None),
            unread: RefCell::new(None),
            info,
            opaque: self.opaque.clone(),
            filename: None,
            format: None,
        })
    }

    fn made(raster: Raster) -> Self {
        Self {
            mode: Cell::new(raster.mode),
            size: Cell::new(raster.size()),
            core: RefCell::new(Some(Rc::new(RefCell::new(raster)))),
            shown: RefCell::new(None),
            unread: RefCell::new(None),
            colours: None,
            info: Value::dict(super::value::Map::default()),
            opaque: Cell::new(false),
            filename: None,
            format: None,
        }
    }

    /// The pixels, which are read from the file the first time.
    fn load(&self) -> R<Core> {
        if let Some(core) = &*self.core.borrow() {
            refresh(core, self.shown.borrow().as_deref());
            return Ok(core.clone());
        }
        let Some(unread) = self.unread.take() else { return unsupported("the pixels of a closed image") };
        let mut info = Info::default();
        let core = Rc::new(RefCell::new(unread.load(&mut info)?));
        if let Value::Dict(known) = &self.info {
            for (name, value) in info.entries {
                known.borrow_mut().map.insert(Key(Value::string(name)), value);
            }
        }
        self.opaque.set(self.opaque.get() || info.opaque);
        *self.core.borrow_mut() = Some(core.clone());
        Ok(core)
    }

    /// The pixels to change, which are the image's own from then on: `Image._ensure_mutable`.
    fn own(&self) -> R<Core> {
        let core = self.load()?;
        if self.shown.take().is_none() {
            return Ok(core);
        }
        let core = Rc::new(core.as_ref().clone());
        self.core.replace(Some(core.clone()));
        Ok(core)
    }

    /// The pixels as something that Python can go through.
    fn pixels(&self, by_place: bool) -> R<Pixels> {
        Ok(Pixels { core: self.load()?, shown: self.shown.borrow().clone(), at: Cell::new(0), by_place })
    }

    /// What `work` makes of the pixels, as a new image.
    fn derive(&self, work: impl FnOnce(&Raster) -> R<Raster>) -> R<Self> {
        let core = self.load()?;
        let raster = work(&core.borrow())?;
        self.derived(raster)
    }

    fn info_entry(&self, name: &str) -> Option<Value> {
        let Value::Dict(info) = &self.info else { return None };
        info.borrow().map.get(&super::value::TextKey(&Text::from(name))).cloned()
    }

    fn set_transparency(&self, value: Option<Value>) -> R<()> {
        let Value::Dict(info) = &self.info else { return unsupported("the info of this image") };
        let key = Key(Value::str("transparency"));
        let mut info = info.borrow_mut();
        match value {
            Some(value) => {
                info.map.insert(key, value);
            }
            None => {
                info.map.remove(&key);
            }
        }
        Ok(())
    }

    /// The colours, transparent where `info` says so.
    fn clear_palette(&self, transparency: &Value) -> R<Box<Palette>> {
        let Some(colours) = &self.colours else { return unsupported("an image without its colours") };
        let mut palette = colours.0.clone();
        match transparency {
            Value::Bytes(alphas) if alphas.len() <= palette.len() => {
                for (entry, alpha) in palette.iter_mut().zip(alphas.iter()) {
                    entry[3] = *alpha;
                }
            }
            Value::Int(index) => match usize::try_from(*index).ok().and_then(|index| palette.get_mut(index)) {
                Some(entry) => entry[3] = 0,
                None => return unsupported("a transparent colour outside of the palette"),
            },
            _ => return unsupported("the transparency of this image"),
        }
        Ok(palette)
    }

    fn convert(&self, mode: Mode) -> R<Self> {
        use Mode::{Bit, Grey, GreyAlpha, Rgb, Rgba};
        let core = self.load()?;
        let core = core.borrow();
        let known = |raster: Option<Raster>| {
            raster.ok_or_else(|| Ex::Unsupported(format!("converting {} to {}", core.mode.name(), mode.name())))
        };
        if mode == core.mode {
            return self.derived(core.clone());
        }
        let palette = self.colours.as_ref().map(|colours| &*colours.0);
        let transparency = self.info_entry("transparency");
        let Some(transparency) = transparency else { return self.derived(known(core.convert(mode, palette))?) };
        let clear = || -> R<Pixel> {
            // As a pixel of the image would be.
            let value = match &transparency {
                Value::Bytes(_) => return unsupported("a warning about transparent colours"),
                value => colour(value, core.mode)?,
            };
            Ok(value)
        };
        match (core.mode, mode) {
            (Mode::Palette, GreyAlpha | Rgba) => {
                let palette = self.clear_palette(&transparency)?;
                let image = self.derived(known(core.convert(mode, Some(&palette)))?)?;
                image.set_transparency(None)?;
                Ok(image)
            }
            (Grey, GreyAlpha | Rgba) | (Rgb, Rgba) => {
                let low = |value: &Value| if let Value::Int(value) = value { value.to_le_bytes()[0] } else { 0 };
                let clear = match &transparency {
                    Value::Int(_) if core.mode == Grey => [low(&transparency); 3],
                    Value::Tuple(bands) if let [red, green, blue] = &**bands => [low(red), low(green), low(blue)],
                    _ => return unsupported("the transparency of this image"),
                };
                let image = self.derived(known(core.convert_clear(mode, clear))?)?;
                image.set_transparency(None)?;
                Ok(image)
            }
            (Bit | Rgb, GreyAlpha) | (Bit, Rgba) => known(None).and_then(|raster| self.derived(raster)),
            (Mode::Palette | Grey | Rgb, Grey | Rgb) => {
                let clear = Raster::new(core.mode, (1, 1), clear()?);
                let clear = known(clear.convert(mode, palette))?;
                let image = self.derived(known(core.convert(mode, palette))?)?;
                image.set_transparency(Some(pixel_value(mode, &clear.data)))?;
                Ok(image)
            }
            _ => self.derived(known(core.convert(mode, palette))?),
        }
    }

    /// `Image.resize`, of which `gap` is the argument `reducing_gap`.
    fn resize(&self, size: (usize, usize), filter: Filter, area: Option<[f64; 4]>, gap: Option<f64>) -> R<Self> {
        let (width, height) = self.size.get();
        let whole = [0.0, 0.0, width.as_(), height.as_()];
        let area = area.unwrap_or(whole);
        if self.size.get() == size && area.iter().zip(whole).all(|(side, whole)| side - whole == 0.0) {
            return self.derive(|raster| Ok(raster.clone()));
        }
        self.derive(|raster| {
            let filter = if matches!(raster.mode, Mode::Bit | Mode::Palette) { Filter::Nearest } else { filter };
            let scaled = resample::scaled_mode(raster.mode);
            if filter == Filter::Nearest || scaled == raster.mode {
                return resized(raster, size, filter, area, gap);
            }
            let small = raster.convert(scaled, None).map(|raster| resized(&raster, size, filter, area, gap));
            let small = small.ok_or_else(|| Ex::Unsupported("resizing in this mode".into()))??;
            small.convert(raster.mode, None).ok_or_else(|| Ex::Unsupported("resizing in this mode".into()))
        })
    }

    /// `JpegImageFile.draft`: has pixels that are not needed left out when the file is read. Returns
    /// where the whole image is among those that are left.
    fn draft(&self, [across, down]: [usize; 2]) -> Option<[f64; 4]> {
        let mut unread = self.unread.borrow_mut();
        let Header::Jpeg(_, scale @ None) = &mut unread.as_mut()?.header else { return None };
        let (width, height) = self.size.get();
        let most = width.checked_div(across)?.min(height.checked_div(down)?);
        let chosen = [8, 4, 2].into_iter().find(|scale| *scale <= most).unwrap_or(1);
        *scale = Some(chosen);
        self.size.set((width.div_ceil(chosen), height.div_ceil(chosen)));
        let part = |length: usize| -> f64 { AsPrimitive::<f64>::as_(length) / AsPrimitive::<f64>::as_(chosen) };
        Some([0.0, 0.0, part(width), part(height)])
    }

    /// `Image.thumbnail`, which changes the image itself.
    fn thumbnail(&self, wanted: [f64; 2], filter: Filter, gap: Option<f64>) -> R<()> {
        let [mut x, mut y] = wanted.map(f64::floor);
        let (width, height) = self.size.get();
        let (own_width, own_height): (f64, f64) = (width.as_(), height.as_());
        if x >= own_width && y >= own_height {
            return Ok(());
        }
        if x <= 0.0 || y <= 0.0 {
            return unsupported("a thumbnail of no size");
        }
        let aspect = own_width / own_height;
        // The integer next to `number` that fits the aspect better, the lower one if both do.
        let round = |number: f64, distance: &dyn Fn(f64) -> f64| {
            let (low, high) = (number.floor(), number.ceil());
            if distance(high) < distance(low) { high.max(1.0) } else { low.max(1.0) }
        };
        if x / y >= aspect {
            x = round(y * aspect, &|number| (aspect - number / y).abs());
        } else {
            y = round(x / aspect, &|number| if number == 0.0 { 0.0 } else { (aspect - x / number).abs() });
        }
        let size = (x.as_(), y.as_());
        let area = gap.and_then(|gap| self.draft(wanted.map(|side| AsPrimitive::<usize>::as_(side * gap))));
        if size != self.size.get() {
            let small = self.resize(size, filter, area, gap)?;
            self.core.replace(small.core.take());
            self.shown.take();
            self.size.set(size);
        }
        Ok(())
    }

    /// `Image.paste`.
    fn paste(&self, source: &Value, place: Option<Value>, mask: Option<Value>) -> R<()> {
        let (place, mask) = match place {
            Some(value) if is_image(&value) && mask.is_none() => (None, Some(value)),
            place => (place, mask),
        };
        let mode = self.mode.get();
        let size_of = |value: &Value| with_image(value, |image| Ok(image.size.get()));
        let given = match (is_image(source), &mask) {
            (true, _) => Some(size_of(source)?),
            (false, Some(mask)) => Some(size_of(mask)?),
            _ => None,
        };
        let place = place.unwrap_or_else(|| Value::pair(Value::Int(0), Value::Int(0)));
        let ([left, top], size) = if items(&place).is_some_and(|items| items.len() == 2) {
            let message = "cannot determine region size; use 4-item box";
            (integers::<2>(&place)?, given.ok_or_else(|| value_error(message))?)
        } else {
            let [left, top, right, bottom] = integers::<4>(&place)?;
            let length = |start: i64, end: i64| usize::try_from(end.saturating_sub(start)).unwrap_or(0);
            ([left, top], (length(left, right), length(top, bottom)))
        };
        if given.is_some_and(|given| given != size) {
            return Err(value_error("images do not match"));
        }
        // What is pasted is converted first, and may be this image itself.
        let converted;
        let source = if is_image(source) {
            converted = with_image(source, |image| {
                let core = image.load()?;
                let own = core.borrow().mode;
                if own == mode {
                    return Ok(core.borrow().clone());
                }
                if mode == Mode::Rgb && matches!(own, Mode::GreyAlpha | Mode::Rgba | Mode::RgbaScaled) {
                    let visible = core.borrow().convert(Mode::Rgb, None);
                    return visible.ok_or_else(|| Ex::Unsupported("pasting an image of this mode".into()));
                }
                let core = image.convert(mode)?.load()?;
                let raster = core.borrow().clone();
                Ok(raster)
            })?;
            Source::Image(&converted)
        } else {
            Source::Colour(colour(source, mode)?, size)
        };
        let mask = match mask {
            Some(mask) => {
                let mask = with_image(&mask, |mask| Ok(mask.load()?.borrow().clone()))?;
                if !matches!(mask.mode, Mode::Bit | Mode::Grey | Mode::GreyAlpha | Mode::Rgba) {
                    return Err(value_error("bad transparency mask"));
                }
                Some(mask)
            }
            None => None,
        };
        let core = self.own()?;
        core.borrow_mut().paste(&source, mask.as_ref(), left, top);
        Ok(())
    }

    /// `Image.alpha_composite` of an image, which changes it.
    fn cover(&self, above: &Value, place: Option<Value>, part: Option<Value>) -> R<()> {
        let origin = || Value::pair(Value::Int(0), Value::Int(0));
        let [left, top] = integers::<2>(&place.unwrap_or_else(origin))?;
        let part = part.unwrap_or_else(origin);
        let above = with_image(above, |above| {
            let (width, height) = above.size.get();
            let [x, y, right, bottom] = if items(&part).is_some_and(|part| part.len() == 4) {
                integers::<4>(&part)?
            } else {
                let [x, y] = integers::<2>(&part)?;
                [x, y, width.as_(), height.as_()]
            };
            if x.min(y).min(right).min(bottom) < 0 {
                return Err(value_error("Source must be non-negative"));
            }
            let length = |start: i64, end: i64, side: &str| {
                let wrong = || value_error(&format!("Coordinate '{side}"));
                usize::try_from(end.saturating_sub(start)).map_err(|_| wrong())
            };
            let size =
                (length(x, right, "right' is less than 'left'")?, length(y, bottom, "lower' is less than 'upper'")?);
            Ok(above.load()?.borrow().crop(x, y, size))
        })?;
        let core = self.own()?;
        let below = core.borrow().crop(left, top, above.size());
        let covered = composited(&below, &above)?;
        core.borrow_mut().paste(&Source::Image(&covered), None, left, top);
        Ok(())
    }

    /// `Image.putalpha`.
    fn put_alpha(&self, alpha: &Value) -> R<()> {
        let core = self.own()?;
        let mode = match self.mode.get() {
            Mode::Rgb | Mode::Rgba => Mode::Rgba,
            Mode::Bit | Mode::Grey | Mode::GreyAlpha => Mode::GreyAlpha,
            _ => return unsupported("putalpha() of an image of this mode"),
        };
        let alpha = match alpha {
            Value::Int(alpha) => Raster::new(Mode::Grey, self.size.get(), [(*alpha).clamp(0, 255).as_(), 0, 0, 0]),
            alpha => with_image(alpha, |alpha| {
                let core = alpha.load()?;
                let alpha = core.borrow();
                match alpha.mode {
                    Mode::Bit | Mode::Grey => alpha.convert(Mode::Grey, None),
                    _ => return Err(value_error("illegal image mode")),
                }
                .ok_or_else(|| Ex::Unsupported("this alpha".into()))
            })?,
        };
        if alpha.size() != self.size.get() {
            return Err(value_error("images do not match"));
        }
        let mut changed = core.borrow().convert(mode, None).ok_or_else(|| Ex::Unsupported("this image".into()))?;
        for (pixel, alpha) in changed.data.chunks_exact_mut(mode.bands()).zip(alpha.data) {
            if let Some(last) = pixel.last_mut() {
                *last = alpha;
            }
        }
        // What draws on the image goes on with this one, unless Pillow makes another as well.
        if self.mode.get().bands() == 1 {
            self.core.replace(Some(Rc::new(RefCell::new(changed))));
        } else {
            *core.borrow_mut() = changed;
        }
        self.mode.set(mode);
        Ok(())
    }

    /// The image through one of `PIL.ImageFilter`, which are written in Python.
    fn filtered(&self, interp: &mut Interp, filter: Value) -> R<Self> {
        let filter =
            if super::builtins::callable(&filter) { interp.call(filter, Vec::new(), Vec::new())? } else { filter };
        let Value::Instance(object) = &filter else {
            return unsupported("something else than a filter of ImageFilter");
        };
        let all_bands = object.class.mro.iter().any(|class| &*class.name == "MultibandFilter");
        let mut pass = |raster: Raster| {
            let core = wrap(drawing::Pixels(Rc::new(RefCell::new(raster))));
            let made = super::builtins::call_method(interp, filter.clone(), "filter", vec![core], Vec::new())?;
            drawing::core_of(&made).map(|core| core.borrow().clone())
        };
        let raster = self.load()?.borrow().clone();
        if all_bands || raster.mode.bands() == 1 {
            return self.derived(pass(raster)?);
        }
        let bands = (0..raster.mode.bands()).map(|band| pass(raster.band(band))).collect::<R<Vec<_>>>()?;
        let merged = Raster::merge(raster.mode, &bands.iter().collect::<Vec<_>>());
        merged.map_or_else(|| unsupported("the bands of this image"), |raster| Ok(Self::made(raster)))
    }

    fn point(&self, interp: &mut Interp, table: &Value) -> R<Self> {
        let bands = self.mode.get().bands();
        let values = if let Some(values) = items(table) {
            values
        } else {
            let one = (0..256).map(|value| interp.call(table.clone(), vec![Value::Int(value)], Vec::new()));
            let one = one.collect::<R<Vec<_>>>()?;
            std::iter::repeat_n(one, bands).flatten().collect()
        };
        let entry = |value: &Value| -> R<u8> {
            Ok(match value {
                Value::Int(value) => (*value).clamp(0, 255).as_(),
                Value::Bool(value) => u8::from(*value),
                Value::Float(value) if value.is_finite() => value.round_ties_even().clamp(0.0, 255.0).as_(),
                _ => return unsupported("a table for point() of this type"),
            })
        };
        let table = values.iter().map(entry).collect::<R<Vec<_>>>()?;
        if table.len() != bands.saturating_mul(256) {
            return unsupported("a table for point() of this length");
        }
        self.derive(|raster| Ok(raster.point(&table)))
    }

    /// `Image.save`.
    fn save(&self, interp: &mut Interp, target: &Value, format: Option<&Value>, kw: Kw) -> R<()> {
        let path = match target {
            Value::Obj(object) if matches!(&**object, Obj::File(_)) => None,
            _ => Some(super::fs::fspath(target)?),
        };
        let format = match (format, &path) {
            (Some(Value::Str(format)), _) => format.to_ascii_lowercase(),
            (None, Some(path)) => {
                Path::new(path).extension().unwrap_or_default().to_string_lossy().to_ascii_lowercase()
            }
            _ => String::new(),
        };
        let core = self.load()?;
        let raster = core.borrow();
        let data = match &*format {
            "png" => self.png(&raster, kw)?,
            "jpeg" => self.jpeg(&raster, kw)?,
            "jpg" | "jpe" | "jfif" if path.is_some() => self.jpeg(&raster, kw)?,
            _ => return unsupported("saving an image of another format than PNG and JPEG"),
        };
        let Some(path) = path else { return write_to_object(target, &data) };
        let created =
            interp.commit_after(|| std::fs::File::create(&path).map_err(|error| Interp::os_error(&error, &path)));
        let mut file = created.map_err(|error| inside(error, SAVE))?;
        file.write_all(&data).map_err(|error| Interp::os_error_bare(&error))
    }

    /// The image as a PNG file.
    fn png(&self, raster: &Raster, mut kw: Kw) -> R<Vec<u8>> {
        let optimize = take_kw(&mut kw, "optimize").is_some_and(|value| value.truthy());
        let level = match take_kw(&mut kw, "compress_level") {
            None => -1,
            Some(Value::Int(level @ 0..=9)) => level.as_(),
            Some(_) => return unsupported("this level of compression"),
        };
        let dots = match take_kw(&mut kw, "dpi") {
            None => None,
            Some(dots) => {
                let [x, y] = numbers::<2>(&dots)?;
                let metre = |dots: f64| (dots / 0.0254 + 0.5).as_();
                Some((metre(x), metre(y)))
            }
        };
        // Of these, the quality matters to other formats only.
        take_kw(&mut kw, "quality");
        no_kw(&kw, "save").map_err(|_| Ex::Unsupported("saving an image with these arguments".into()))?;
        if self.info_entry("icc_profile").is_some() {
            return unsupported("saving an image with a colour profile");
        }
        let clear = self.info_entry("transparency").map_or(Ok(None), |value| transparent(raster, &value))?;
        let palette = self.colours.as_ref().map(|colours| (&*colours.0, colours.1));
        let options = png::Options { optimize, level, dots, bits: 8, clear };
        png::write(raster, palette, &options)
            .ok_or_else(|| Ex::Unsupported("saving an image of this mode as PNG".into()))
    }

    /// The image as a JPEG file.
    fn jpeg(&self, raster: &Raster, mut kw: Kw) -> R<Vec<u8>> {
        let mut options = jpeg::Options {
            quality: match take_kw(&mut kw, "quality") {
                None | Some(Value::Int(-1)) => None,
                Some(Value::Int(quality)) => Some(quality),
                Some(_) => return unsupported("this quality of an image"),
            },
            sampling: match take_kw(&mut kw, "subsampling") {
                None | Some(Value::Int(-1)) => None,
                Some(Value::Int(0)) => Some((1, 1)),
                Some(Value::Int(1)) => Some((2, 1)),
                Some(Value::Int(2)) => Some((2, 2)),
                Some(Value::Str(name)) if *name == *"4:4:4" => Some((1, 1)),
                Some(Value::Str(name)) if *name == *"4:2:2" => Some((2, 1)),
                Some(Value::Str(name)) if *name == *"4:2:0" => Some((2, 2)),
                Some(_) => return unsupported("this subsampling of an image"),
            },
            optimize: take_kw(&mut kw, "optimize").is_some_and(|value| value.truthy()),
            ..jpeg::Options::default()
        };
        if let Some(dots) = take_kw(&mut kw, "dpi") {
            let [x, y] = numbers::<2>(&dots)?.map(f64::round_ties_even);
            if x.max(y) > f64::from(u16::MAX) {
                return unsupported("this resolution of an image");
            }
            options.dots = (x > 0.0 && y > 0.0).then(|| (x.as_(), y.as_()));
        }
        let mut bytes = |name: &str, inherited: Option<Value>| match take_kw(&mut kw, name).or(inherited) {
            None | Some(Value::None) => Ok(None),
            Some(Value::Bytes(bytes)) => Ok(Some(bytes.to_vec()).filter(|bytes| !bytes.is_empty())),
            Some(_) => unsupported(format!("this {name} of an image")),
        };
        if let Some(exif) = bytes("exif", None)? {
            options.segments.push((jpeg::marker::EXIF, exif));
        }
        if let Some(profile) = bytes("icc_profile", None)? {
            let parts = jpeg::profile(&profile);
            options.segments.extend(parts.ok_or_else(|| Ex::Unsupported("a colour profile of that size".into()))?);
        }
        if let Some(comment) = bytes("comment", self.info_entry("comment"))? {
            options.segments.push((jpeg::marker::COMMENT, comment));
        }
        if take_kw(&mut kw, "progressive").is_some_and(|value| value.truthy()) {
            return unsupported("saving a progressive image");
        }
        no_kw(&kw, "save").map_err(|_| Ex::Unsupported("saving an image with these arguments".into()))?;
        let data = jpeg::write(raster, &options);
        let data = data.ok_or_else(|| Ex::Unsupported("saving an image of this mode as JPEG".into()))?;
        // An optimized one has to fit in memory of this size.
        let better = options.quality.is_none_or(|quality| quality >= 95);
        let room = raster.width.saturating_mul(raster.height).saturating_mul(if better { 2 } else { 1 });
        if options.optimize && data.len().saturating_add(2048) > room.max(1 << 16) {
            return unsupported("saving an image of this size optimized");
        }
        Ok(data)
    }

    fn rotated(&self, angle: &Value, expand: bool) -> R<Self> {
        let angle = match angle {
            Value::Int(angle) => angle.rem_euclid(360),
            Value::Float(angle) if angle.fract() == 0.0 => AsPrimitive::<i64>::as_(angle.rem_euclid(360.0)),
            _ => return unsupported("turning an image by this angle"),
        };
        let square = self.size.get().0 == self.size.get().1;
        let method = match angle {
            0 => return self.derive(|raster| Ok(raster.clone())),
            90 if expand || square => 2,
            180 => 3,
            270 if expand || square => 4,
            _ => return unsupported("turning an image by this angle"),
        };
        self.derive(|raster| turned(raster, method))
    }
}

/// `ImagingBlend`, for a share of any size.
fn blended(first: &Raster, second: &Raster, share: f32) -> R<Raster> {
    if [first, second].iter().any(|image| matches!(image.mode, Mode::Bit | Mode::Palette)) {
        return Err(value_error("image has wrong mode"));
    }
    if first.mode.bands() != second.mode.bands() || first.size() != second.size() {
        return Err(value_error("images do not match"));
    }
    Ok(first.combine(second, |first, second| {
        let (first, second) = (f32::from(first), f32::from(second));
        let change = share * (second - first);
        (first + change).as_()
    }))
}

/// `core.alpha_composite`.
fn composited(below: &Raster, above: &Raster) -> R<Raster> {
    if !matches!(below.mode, Mode::GreyAlpha | Mode::Rgba) {
        return Err(value_error("image has wrong mode"));
    }
    if below.mode != above.mode || below.size() != above.size() {
        return Err(value_error("images do not match"));
    }
    Ok(below.under(above))
}

/// What `work` makes of the pixels of two images, as an image like the first.
fn combined(
    first: Option<Value>,
    second: Option<Value>,
    name: &str,
    work: impl FnOnce(&Raster, &Raster) -> R<Raster>,
) -> R<Value> {
    let second = with_image(&required(second, name)?, Image::load)?;
    with_image(&required(first, name)?, |first| first.derive(|raster| work(raster, &second.borrow()))).map(wrap)
}

fn turned(raster: &Raster, method: i64) -> R<Raster> {
    raster.transpose(method).ok_or_else(|| Ex::Unsupported("this way to turn an image".into()))
}

/// The content of `tRNS` for `transparency`, if the format has room for it.
fn transparent(raster: &Raster, transparency: &Value) -> R<Option<Vec<u8>>> {
    let two = |value: i64| u16::try_from(value.clamp(0, 65535)).unwrap_or(0).to_be_bytes();
    Ok(Some(match (raster.mode, transparency) {
        (Mode::Palette, Value::Bytes(alphas)) => alphas.to_vec(),
        (Mode::Palette, Value::Int(index)) => {
            let mut alphas = vec![255; (*index).clamp(0, 255).as_()];
            alphas.push(0);
            alphas
        }
        (Mode::Bit | Mode::Grey, Value::Int(value)) => two(*value).to_vec(),
        (Mode::Rgb, Value::Tuple(bands)) if let [Value::Int(r), Value::Int(g), Value::Int(b)] = &**bands => {
            if [r, g, b].iter().any(|band| !(0..=65535).contains(*band)) {
                return unsupported("a transparent colour out of range");
            }
            [two(*r), two(*g), two(*b)].concat()
        }
        (Mode::GreyAlpha | Mode::Rgba, _) => return Ok(None),
        _ => return unsupported("the transparency of this image"),
    }))
}

/// Writes `data` to a `BytesIO`.
fn write_to_object(target: &Value, data: &[u8]) -> R<()> {
    let Value::Obj(object) = target else { return unsupported("saving to this object") };
    let Obj::File(file) = &**object else { return unsupported("saving to this object") };
    let mut file = file.try_borrow_mut().map_err(|_| Ex::Unsupported("a file in use".into()))?;
    if file.kind != FileKind::Memory || !file.binary || file.closed || file.pos != file.data.len() {
        return unsupported("saving to this object");
    }
    file.data.extend_from_slice(data);
    file.pos = file.data.len();
    Ok(())
}

/// The core of `Image.resize`, for an image whose bands can be mixed.
fn resized(raster: &Raster, size: (usize, usize), filter: Filter, mut area: [f64; 4], gap: Option<f64>) -> R<Raster> {
    let mut reduced = None;
    if let Some(gap) = gap
        && filter != Filter::Nearest
    {
        let [left, top, right, bottom] = area;
        let (width, height): (f64, f64) = (size.0.as_(), size.1.as_());
        let factor = |length: f64, wanted: f64| AsPrimitive::<usize>::as_(length / wanted / gap).max(1);
        let factors = (factor(right - left, width), factor(bottom - top, height));
        if factors != (1, 1) {
            let support = filter.support() - 0.5;
            let (around_x, around_y) = (support * ((right - left) / width), support * ((bottom - top) / height));
            let low = |side: f64, around: f64| AsPrimitive::<usize>::as_(side - around);
            let high =
                |side: f64, around: f64, most: usize| AsPrimitive::<usize>::as_((side + around).ceil()).min(most);
            let safe = [
                low(left, around_x),
                low(top, around_y),
                high(right, around_x, raster.width),
                high(bottom, around_y, raster.height),
            ];
            reduced = Some(resample::reduce(raster, factors, safe));
            let (across, down): (f64, f64) = (factors.0.as_(), factors.1.as_());
            let (x, y): (f64, f64) = (safe[0].as_(), safe[1].as_());
            area = [(left - x) / across, (top - y) / down, (right - x) / across, (bottom - y) / down];
        }
    }
    let raster = reduced.as_ref().unwrap_or(raster);
    let area = area.map(AsPrimitive::<f32>::as_);
    if size.0 < 1 || size.1 < 1 {
        return Err(value_error("height and width must be > 0"));
    }
    let [left, top, right, bottom] = area;
    let fits = left >= 0.0 && top >= 0.0 && left <= right && top <= bottom;
    if !fits || right > raster.width.as_() || bottom > raster.height.as_() {
        return unsupported("resizing a box outside of the image");
    }
    Ok(resample::resize(raster, size, filter, area))
}

fn filter_argument(value: Option<&Value>) -> R<Filter> {
    match value {
        None => Ok(Filter::Bicubic),
        Some(Value::Int(number)) if let Some(filter) = Filter::numbered(*number) => Ok(filter),
        Some(_) => unsupported("this resampling filter"),
    }
}

// ------------------------------------------------------------------ methods

impl Extension for Image {
    fn type_name(&self) -> &'static str {
        match self.format {
            Some("PNG") => "PIL.PngImagePlugin.PngImageFile",
            Some(_) => "PIL.JpegImagePlugin.JpegImageFile",
            None => "PIL.Image.Image",
        }
    }

    fn in_python(&self) -> bool {
        true
    }

    fn hashable(&self) -> bool {
        false
    }

    fn equals(&self, other: &Obj) -> bool {
        // Those of files belong to another class.
        let Some(other) = cast::<Self>(other).filter(|other| other.type_name() == self.type_name()) else {
            return false;
        };
        let (Ok(a), Ok(b)) = (self.load(), other.load()) else {
            super::value::mark_unreproducible("comparing broken images");
            return false;
        };
        if self.opaque.get() || other.opaque.get() || self.colours.is_some() || other.colours.is_some() {
            super::value::mark_unreproducible("comparing these images");
        }
        super::value::py_eq(&self.info, &other.info) && *a.borrow() == *b.borrow()
    }

    fn attr(&self, _interp: &mut Interp, name: &str) -> R<Option<Value>> {
        let length = |size: usize| Value::Int(size.as_());
        let (width, height) = self.size.get();
        Ok(Some(match name {
            "size" => Value::pair(length(width), length(height)),
            "width" => length(width),
            "height" => length(height),
            "mode" => Value::str(self.mode.get().name()),
            "format" => self.format.map_or(Value::None, Value::str),
            "filename" if let Some(filename) = &self.filename => filename.clone(),
            "info" if !self.opaque.get() => self.info.clone(),
            "info" => return unsupported("the info of this image"),
            // Pillow asks for it, and no image has it.
            "getdraw" => return Err(Interp::exc_inexact(ExcKind::AttributeError, "getdraw")),
            "im" => wrap(drawing::Pixels(self.load()?)),
            "palette" if self.colours.is_none() && self.mode.get() != Mode::Palette => Value::None,
            _ => return Ok(None),
        }))
    }

    fn method(&self, interp: &mut Interp, this: &Rc<Obj>, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
        match name {
            "load" => self.pixels(true).map(wrap),
            "_ensure_mutable" => {
                self.own()?;
                Ok(Value::None)
            }
            "close" => {
                self.core.take();
                self.unread.take();
                Ok(Value::None)
            }
            "paste" => {
                let [source, place, mask] = arguments(args, kw, ["im", "box", "mask"], name)?;
                self.paste(&required(source, name)?, place, mask)?;
                Ok(Value::None)
            }
            "thumbnail" => {
                let gap = kw.iter().any(|(name, _)| &**name == "reducing_gap") || args.len() > 2;
                let [size, filter, wanted] = arguments(args, kw, ["size", "resample", "reducing_gap"], name)?;
                let gap = match wanted {
                    None if gap => None,
                    None => Some(2.0),
                    Some(Value::Float(gap)) if gap >= 1.0 => Some(gap),
                    Some(_) => return unsupported("this reducing_gap"),
                };
                self.thumbnail(numbers::<2>(&required(size, name)?)?, filter_argument(filter.as_ref())?, gap)?;
                Ok(Value::None)
            }
            "alpha_composite" => {
                let [image, place, part] = arguments(args, kw, ["im", "dest", "source"], name)?;
                self.cover(&required(image, name)?, place, part)?;
                Ok(Value::None)
            }
            "putalpha" => {
                let [alpha] = arguments(args, kw, ["alpha"], name)?;
                self.put_alpha(&required(alpha, name)?)?;
                Ok(Value::None)
            }
            "putpixel" => {
                let [place, value] = arguments(args, kw, ["xy", "value"], name)?;
                let core = self.own()?;
                set_pixel(&core, &required(place, name)?, &required(value, name)?)?;
                Ok(Value::None)
            }
            "save" => {
                let mut kw = kw;
                let mut args = args.into_iter();
                let target = args.next().or_else(|| take_kw(&mut kw, "fp"));
                let format = args.next().or_else(|| take_kw(&mut kw, "format"));
                self.save(interp, &required(target, name)?, format.as_ref(), kw)?;
                Ok(Value::None)
            }
            _ => self
                .changed(interp, name, args.clone(), kw.clone())?
                .map_or_else(|| self.described(interp, this, name, args, kw), |image| Ok(wrap(image))),
        }
    }

    /// Going on without the file is an error for an image whose pixels are still there.
    fn leave(&self, _interp: &mut Interp, _failed: bool) -> R<()> {
        self.unread.take();
        Ok(())
    }

    fn enter(&self) -> R<()> {
        Ok(())
    }
}

impl Image {
    /// The methods that return another image.
    fn changed(&self, interp: &mut Interp, name: &str, args: Vec<Value>, kw: Kw) -> R<Option<Self>> {
        Ok(Some(match name {
            "copy" => {
                let [] = arguments(args, kw, [], name)?;
                self.derive(|raster| Ok(raster.clone()))?
            }
            "convert" => {
                let [mode] = arguments(args, kw, ["mode"], name)?;
                let Some(Value::Str(mode)) = mode else { return unsupported("convert() without a mode") };
                let Some(mode) = Mode::named(&mode) else { return unsupported("converting to this mode") };
                self.convert(mode)?
            }
            "crop" => {
                let [area] = arguments(args, kw, ["box"], name)?;
                let (width, height) = self.size.get();
                let whole = [0.0, 0.0, width.as_(), height.as_()];
                let [left, top, right, bottom] = area.map_or(Ok(whole), |area| numbers::<4>(&area))?;
                if right < left {
                    return Err(value_error("Coordinate 'right' is less than 'left'"));
                }
                if bottom < top {
                    return Err(value_error("Coordinate 'lower' is less than 'upper'"));
                }
                let [left, top, right, bottom] =
                    [left, top, right, bottom].map(|side| AsPrimitive::<i64>::as_(side.round_ties_even()));
                let length = |start: i64, end: i64| usize::try_from(end.saturating_sub(start)).unwrap_or(0);
                let size = (length(left, right), length(top, bottom));
                if size.0.max(1).saturating_mul(size.1.max(1)) > MOST_PIXELS {
                    return unsupported("an image of that many pixels");
                }
                self.derive(|raster| Ok(raster.crop(left, top, size)))?
            }
            "resize" => {
                let [size, filter, area, gap] = arguments(args, kw, ["size", "resample", "box", "reducing_gap"], name)?;
                let area = area.map(|area| numbers::<4>(&area)).transpose()?;
                if gap.is_some() {
                    return unsupported("resize() with a reducing_gap");
                }
                self.resize(size_argument(&required(size, name)?)?, filter_argument(filter.as_ref())?, area, None)?
            }
            "transpose" => {
                let [method] = arguments(args, kw, ["method"], name)?;
                let Some(Value::Int(method)) = method else { return unsupported("this way to turn an image") };
                self.derive(|raster| turned(raster, method))?
            }
            "rotate" => {
                let [angle, _, expand] = arguments(args, kw, ["angle", "resample", "expand"], name)?;
                self.rotated(&required(angle, name)?, expand.is_some_and(|expand| expand.truthy()))?
            }
            "point" => {
                let [table] = arguments(args, kw, ["lut"], name)?;
                self.point(interp, &required(table, name)?)?
            }
            "filter" => {
                let [filter] = arguments(args, kw, ["filter"], name)?;
                self.filtered(interp, required(filter, name)?)?
            }
            "getchannel" => {
                let [band] = arguments(args, kw, ["channel"], name)?;
                let bands = band_names(self.mode.get());
                let band = match band {
                    Some(Value::Int(band)) => usize::try_from(band).ok(),
                    Some(Value::Str(band)) => bands.iter().position(|known| **known == *band),
                    _ => None,
                };
                let Some(band) = band.filter(|band| *band < bands.len()) else {
                    return unsupported("this band of an image");
                };
                self.derive(|raster| Ok(raster.band(band)))?
            }
            _ => return Ok(None),
        }))
    }

    /// The methods that return something else than one image.
    fn described(&self, interp: &mut Interp, this: &Rc<Obj>, name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
        let count = |number: i64| Value::Int(number);
        match name {
            "getpixel" => {
                let [place] = arguments(args, kw, ["xy"], name)?;
                pixel_at(&self.load()?, &required(place, name)?)
            }
            "getbands" => {
                let [] = arguments(args, kw, [], name)?;
                Ok(Value::tuple(band_names(self.mode.get()).iter().map(|band| Value::str(band)).collect()))
            }
            "getbbox" => {
                let by_alpha = kw.iter().all(|(_, value)| value.truthy());
                let [] =
                    arguments(args, kw.into_iter().filter(|(name, _)| &**name != "alpha_only").collect(), [], name)?;
                let bounds = self.load()?.borrow().bounds(by_alpha);
                Ok(bounds.map_or(Value::None, |bounds| {
                    Value::tuple(bounds.iter().map(|side| Value::Int((*side).as_())).collect())
                }))
            }
            "getdata" | "get_flattened_data" => {
                let [] = arguments(args, kw, [], name)?;
                if name == "getdata" {
                    interp.deprecated(
                        "Image.Image.getdata is deprecated and will be removed in Pillow 14 (2027-10-15). \
                         Use get_flattened_data instead.",
                    )?;
                }
                let pixels = self.pixels(false)?;
                if name == "getdata" {
                    return Ok(wrap(pixels));
                }
                let core = pixels.core.borrow();
                let all = core.data.chunks_exact(core.mode.bands()).map(|bands| pixel_value(core.mode, bands));
                Ok(Value::tuple(all.collect()))
            }
            "histogram" => {
                let [mask] = arguments(args, kw, ["mask"], name)?;
                let mask = mask.map(|mask| with_image(&mask, Self::load)).transpose()?;
                let core = self.load()?;
                let counts = match mask {
                    None => core.borrow().histogram(None),
                    Some(mask) if mask.borrow().size() != core.borrow().size() => {
                        return Err(value_error("images do not match"));
                    }
                    Some(mask) if !matches!(mask.borrow().mode, Mode::Bit | Mode::Grey) => {
                        return Err(value_error("bad transparency mask"));
                    }
                    Some(mask) => core.borrow().histogram(Some(&mask.borrow())),
                };
                Ok(Value::list(counts.iter().flatten().copied().map(count).collect()))
            }
            "getextrema" => {
                let [] = arguments(args, kw, [], name)?;
                let counts = self.load()?.borrow().histogram(None);
                let ends = |counts: &[i64; 256]| {
                    let (first, last) = (counts.iter().position(|n| *n > 0)?, counts.iter().rposition(|n| *n > 0)?);
                    Some(Value::pair(count(first.as_()), count(last.as_())))
                };
                let Some(mut ends) = counts.iter().map(ends).collect::<Option<Vec<_>>>() else {
                    return unsupported("the extremes of an empty image");
                };
                Ok(if ends.len() == 1 { ends.swap_remove(0) } else { Value::tuple(ends) })
            }
            "getcolors" => {
                let [most] = arguments(args, kw, ["maxcolors"], name)?;
                let core = self.load()?;
                let ([counts], Value::Int(most)) = (&*core.borrow().histogram(None), most.unwrap_or(Value::Int(256)))
                else {
                    return unsupported("the colours of an image of several bands");
                };
                let used = (0_i64..).zip(counts).filter(|(_, count)| **count > 0);
                let used: Vec<_> = used.map(|(value, n)| Value::pair(count(*n), count(value))).collect();
                Ok(if AsPrimitive::<i64>::as_(used.len()) > most { Value::None } else { Value::list(used) })
            }
            "split" => {
                let [] = arguments(args, kw, [], name)?;
                let bands = self.mode.get().bands();
                if bands == 1 {
                    return Ok(Value::tuple(vec![wrap(self.derive(|raster| Ok(raster.clone()))?)]));
                }
                let band = |band| self.derive(|raster| Ok(raster.band(band))).map(wrap);
                (0..bands).map(band).collect::<R<_>>().map(Value::tuple)
            }
            "tobytes" => {
                let [] = arguments(args, kw, [], name)?;
                let core = self.load()?;
                let core = core.borrow();
                Ok(Value::Bytes((*core.packed()).into()))
            }
            _ => super::builtins::no_method(interp, &Value::Obj(this.clone()), name),
        }
    }
}

const fn band_names(mode: Mode) -> &'static [&'static str] {
    match mode {
        Mode::Bit => &["1"],
        Mode::Grey => &["L"],
        Mode::GreyAlpha => &["L", "A"],
        Mode::Palette => &["P"],
        Mode::Rgb => &["R", "G", "B"],
        Mode::Rgba => &["R", "G", "B", "A"],
        Mode::GreyScaled => &["L", "a"],
        Mode::RgbaScaled => &["R", "G", "B", "a"],
    }
}

/// Takes over what a program wrote to the array that an image shows.
fn refresh(core: &Core, shown: Option<&Shown>) {
    if let Some(data) = shown.and_then(Shown::news) {
        core.borrow_mut().data = data;
    }
}

fn pixel_at(core: &Core, place: &Value) -> R<Value> {
    let (x, y) = coordinates(place)?;
    let core = core.borrow();
    core.pixel(x, y).map(|bands| pixel_value(core.mode, bands)).ok_or_else(outside)
}

fn set_pixel(core: &Core, place: &Value, value: &Value) -> R<()> {
    let (x, y) = coordinates(place)?;
    let mut core = core.borrow_mut();
    if core.mode == Mode::Palette && !matches!(value, Value::Int(_)) {
        return unsupported("a new colour in an image with a palette");
    }
    let value = colour(value, core.mode)?;
    let pixel = core.pixel_mut(x, y).ok_or_else(outside)?;
    for (to, from) in pixel.iter_mut().zip(value) {
        *to = from;
    }
    Ok(())
}

impl Extension for Pixels {
    fn type_name(&self) -> &'static str {
        if self.by_place { "PixelAccess" } else { "ImagingCore" }
    }

    fn item(&self, _interp: &mut Interp, index: &Value) -> R<Value> {
        refresh(&self.core, self.shown.as_deref());
        if self.by_place {
            return pixel_at(&self.core, index);
        }
        let core = self.core.borrow();
        let (Value::Int(index), bands) = (index, core.mode.bands()) else {
            return unsupported("this index of the pixels of an image");
        };
        let length = core.width.saturating_mul(core.height);
        let index = if *index < 0 { index.saturating_add_unsigned(length.as_()) } else { *index };
        let index = usize::try_from(index).ok().filter(|index| *index < length).ok_or_else(outside)?;
        let start = index.saturating_mul(bands);
        core.data.get(start..start.saturating_add(bands)).map(|bands| pixel_value(core.mode, bands)).ok_or_else(outside)
    }

    fn set_item(&self, _interp: &mut Interp, index: &Value, value: &Value) -> R<()> {
        if !self.by_place {
            return unsupported("assigning to these pixels");
        }
        if self.shown.is_some() {
            return Err(value_error("image is readonly"));
        }
        set_pixel(&self.core, index, value)
    }

    fn len(&self) -> R<usize> {
        let core = self.core.borrow();
        if self.by_place { unsupported("len() of these pixels") } else { Ok(core.width.saturating_mul(core.height)) }
    }

    fn iterate(&self, _interp: &mut Interp, _this: &Rc<Obj>) -> R<Value> {
        if self.by_place {
            return unsupported("iterating these pixels");
        }
        Ok(wrap(Self { core: self.core.clone(), shown: self.shown.clone(), at: Cell::new(0), by_place: false }))
    }

    fn next(&self, _interp: &mut Interp, _this: &Rc<Obj>) -> R<Option<Value>> {
        refresh(&self.core, self.shown.as_deref());
        let core = self.core.borrow();
        let bands = core.mode.bands();
        let end = self.at.get().saturating_add(bands);
        let pixel = core.data.get(self.at.get()..end).map(|bands| pixel_value(core.mode, bands));
        if pixel.is_some() {
            self.at.set(end);
        }
        Ok(pixel)
    }
}

// ------------------------------------------------------------------ modules

/// A function of the module `PIL.Image`.
pub fn function(name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
    match name {
        "open" => open(args, kw),
        "new" => {
            let [mode, size, ink] = arguments(args, kw, ["mode", "size", "color"], name)?;
            let Some(Value::Str(mode)) = mode else { return unsupported("an image without a mode") };
            let Some(mode) = Mode::named(&mode) else { return unsupported("an image of this mode") };
            let size = size_argument(&required(size, name)?)?;
            let ink = ink.map_or(Ok([0; 4]), |ink| colour(&ink, mode))?;
            if mode == Mode::Palette {
                return unsupported("a new image with a palette");
            }
            Ok(wrap(Image::made(Raster::new(mode, size, ink))))
        }
        "merge" => {
            let [mode, bands] = arguments(args, kw, ["mode", "bands"], name)?;
            let (Some(Value::Str(mode)), Some(bands)) = (mode, bands.as_ref().and_then(items)) else {
                return unsupported("Image.merge() with these arguments");
            };
            let Some(mode) = Mode::named(&mode).filter(|mode| *mode != Mode::Palette) else {
                return unsupported("merging to this mode");
            };
            if bands.len() != mode.bands() {
                return Err(value_error("wrong number of bands"));
            }
            let Some(first) = bands.first() else { return unsupported("merging nothing") };
            let cores = bands.iter().map(|band| with_image(band, Image::load)).collect::<R<Vec<_>>>()?;
            let cores: Vec<_> = cores.iter().map(|core| core.borrow()).collect();
            if cores.iter().skip(1).any(|core| core.mode != Mode::Grey) {
                return Err(value_error("mode mismatch"));
            }
            if cores.iter().any(|core| core.size() != cores.first().map_or((0, 0), |first| first.size())) {
                return Err(value_error("size mismatch"));
            }
            if cores.iter().any(|core| core.mode != Mode::Grey) {
                return unsupported("merging these images");
            }
            let rasters: Vec<&Raster> = cores.iter().map(|core| &**core).collect();
            let Some(raster) = Raster::merge(mode, &rasters) else { return unsupported("merging nothing") };
            with_image(first, |first| first.derived(raster)).map(wrap)
        }
        "alpha_composite" => {
            let [below, above] = arguments(args, kw, ["im1", "im2"], name)?;
            combined(below, above, name, composited)
        }
        "blend" => {
            let [first, second, share] = arguments(args, kw, ["im1", "im2", "alpha"], name)?;
            let share: f32 = match required(share, name)? {
                Value::Float(share) => share.as_(),
                Value::Int(share) => share.as_(),
                _ => return unsupported("this share of an image"),
            };
            combined(first, second, name, |first, second| blended(first, second, share))
        }
        "composite" => {
            let [above, below, mask] = arguments(args, kw, ["image1", "image2", "mask"], name)?;
            let image = with_image(&required(below, name)?, |below| below.derive(|raster| Ok(raster.clone())))?;
            image.paste(&required(above, name)?, None, Some(required(mask, name)?))?;
            Ok(wrap(image))
        }
        "frombytes" => {
            let [mode, size, data, decoder] = arguments(args, kw, ["mode", "size", "data", "decoder_name"], name)?;
            let (Some(Value::Str(mode)), Some(Value::Bytes(data)), None) = (mode, data, decoder) else {
                return unsupported("Image.frombytes() with these arguments");
            };
            let mode = Mode::named(&mode).filter(|mode| !matches!(mode, Mode::Bit | Mode::Palette));
            let Some(mode) = mode else { return unsupported("an image of this mode") };
            let (width, height) = size_argument(&required(size, name)?)?;
            let length = width.saturating_mul(height).saturating_mul(mode.bands());
            let Some(data) = data.get(..length) else { return Err(value_error("not enough image data")) };
            Ok(wrap(Image::made(Raster { mode, width, height, data: data.to_vec() })))
        }
        "fromarray" => {
            let [array, mode] = arguments(args, kw, ["obj", "mode"], name)?;
            from_array(&required(array, name)?, mode.as_ref())
        }
        "getmodebase" => {
            let [mode] = arguments(args, kw, ["mode"], name)?;
            Ok(Value::str(match required(mode, name)? {
                Value::Str(mode) => match &*mode {
                    "1" | "L" | "LA" | "La" | "I" | "F" => "L",
                    "RGB" | "RGBA" | "RGBa" | "CMYK" | "HSV" | "YCbCr" | "LAB" => "RGB",
                    "P" => "P",
                    _ => return unsupported("the base of this mode"),
                },
                _ => return unsupported("the base of this mode"),
            }))
        }
        "_decompression_bomb_check" => {
            let [size] = arguments(args, kw, ["size"], name)?;
            size_argument(&required(size, name)?).map(|_| Value::None)
        }
        _ => unsupported(format!("Image.{name}()")),
    }
}

/// A function of the module `PIL.ImageChops`.
pub fn chops_function(name: &str, args: Vec<Value>, kw: Kw) -> R<Value> {
    if name == "invert" {
        let [image] = arguments(args, kw, ["image"], name)?;
        return with_image(&required(image, name)?, |image| {
            image.derive(|raster| Ok(raster.combine(raster, |value, _| !value)))
        })
        .map(wrap);
    }
    let [first, second] = arguments(args, kw, ["image1", "image2"], name)?;
    let second = with_image(&required(second, name)?, Image::load)?;
    let second = second.borrow();
    with_image(&required(first, name)?, |first| {
        first.derive(|raster| {
            if raster.mode.bands() != second.mode.bands() {
                return Err(value_error("images do not match"));
            }
            let product = |a: u8, b: u8| -> u8 { u16::from(a).wrapping_mul(b.into()).wrapping_div(255).as_() };
            Ok(match name {
                "difference" => raster.combine(&second, u8::abs_diff),
                "lighter" => raster.combine(&second, u8::max),
                "darker" => raster.combine(&second, u8::min),
                "multiply" => raster.combine(&second, product),
                "screen" => raster.combine(&second, |a, b| !product(!a, !b)),
                "add" => raster.combine(&second, u8::saturating_add),
                "subtract" => raster.combine(&second, u8::saturating_sub),
                _ => return unsupported(format!("ImageChops.{name}()")),
            })
        })
    })
    .map(wrap)
}
