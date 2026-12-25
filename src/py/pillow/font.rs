//! Text as pixels, made by the `FreeType` and `HarfBuzz` that come with the installed Pillow, so
//! that every glyph is the same. The libraries are loaded when a program first opens a font.

use super::raster::{Raster, over};
use super::shapes::At;
use num_traits::AsPrimitive;
use std::cell::OnceCell;
use std::ffi::{CStr, CString, c_char, c_int, c_long, c_short, c_uint, c_ushort, c_void};
use std::num::Wrapping;
use std::path::Path;
use std::ptr::{NonNull, null, null_mut};

type Pointer = *mut c_void;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Vector {
    x: c_long,
    y: c_long,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Bounds {
    x_min: c_long,
    y_min: c_long,
    x_max: c_long,
    y_max: c_long,
}

#[repr(C)]
struct SizeRequest {
    kind: c_uint,
    width: c_long,
    height: c_long,
    resolutions: [c_uint; 2],
}

/// The start of `FT_FaceRec`.
#[repr(C)]
struct FaceRecord {
    num_faces: c_long,
    face_index: c_long,
    face_flags: c_long,
    style_flags: c_long,
    num_glyphs: c_long,
    family_name: *const c_char,
    style_name: *const c_char,
    num_fixed_sizes: c_int,
    available_sizes: Pointer,
    num_charmaps: c_int,
    charmaps: Pointer,
    generic: [Pointer; 2],
    bounds: Bounds,
    units_per_em: c_ushort,
    lengths: [c_short; 7],
    glyph: *const Slot,
    size: *const Size,
}

/// The start of `FT_SizeRec`.
#[repr(C)]
struct Size {
    face: Pointer,
    generic: [Pointer; 2],
    x_ppem: c_ushort,
    y_ppem: c_ushort,
    scales: [c_long; 2],
    ascender: c_long,
    descender: c_long,
    height: c_long,
}

/// `FT_Bitmap`.
#[repr(C)]
#[derive(Clone, Copy)]
struct Bitmap {
    rows: c_uint,
    width: c_uint,
    pitch: c_int,
    buffer: *const u8,
    num_grays: c_ushort,
    pixel_mode: u8,
    palette_mode: u8,
    palette: Pointer,
}

/// The start of `FT_GlyphSlotRec`.
#[repr(C)]
struct Slot {
    owners: [Pointer; 3],
    glyph_index: c_uint,
    generic: [Pointer; 2],
    /// `horiAdvance` is the fifth.
    metrics: [c_long; 8],
    linear_advances: [c_long; 2],
    advance: Vector,
    format: c_uint,
    bitmap: Bitmap,
    bitmap_left: c_int,
    bitmap_top: c_int,
}

/// `FT_BitmapGlyphRec`.
#[repr(C)]
struct BitmapGlyph {
    library: Pointer,
    class: Pointer,
    format: c_uint,
    advance: Vector,
    left: c_int,
    top: c_int,
    bitmap: Bitmap,
}

/// `hb_feature_t`: a tag, its value and the characters it applies to.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Feature([u32; 4]);

/// `hb_glyph_info_t` and `hb_glyph_position_t`.
#[repr(C)]
struct GlyphInfo {
    index: u32,
    mask: u32,
    cluster: u32,
    private: [u32; 2],
}

#[repr(C)]
struct GlyphPosition {
    x_advance: i32,
    y_advance: i32,
    x_offset: i32,
    y_offset: i32,
    private: u32,
}

/// Declares the functions of a library, and what looks them up in it.
macro_rules! library {
    ($name:ident { $($function:ident = $symbol:ident($($argument:ty),*) -> $result:ty;)* }) => {
        struct $name {
            $($function: unsafe extern "C" fn($($argument),*) -> $result,)*
        }

        impl $name {
            fn load(file: &Path) -> Option<Self> {
                let library = open(file)?;
                Some(Self {
                    $($function: {
                        let function = symbol(library, stringify!($symbol))?;
                        // SAFETY: this is the type of the function in the library's headers.
                        unsafe { std::mem::transmute::<Pointer, unsafe extern "C" fn($($argument),*) -> $result>(function) }
                    },)*
                })
            }
        }
    };
}

library!(FreeType {
    init = FT_Init_FreeType(*mut Pointer) -> c_int;
    new_face = FT_New_Face(Pointer, *const c_char, c_long, *mut *const FaceRecord) -> c_int;
    new_memory_face = FT_New_Memory_Face(Pointer, *const u8, c_long, c_long, *mut *const FaceRecord) -> c_int;
    done_face = FT_Done_Face(*const FaceRecord) -> c_int;
    request_size = FT_Request_Size(*const FaceRecord, *const SizeRequest) -> c_int;
    select_charmap = FT_Select_Charmap(*const FaceRecord, c_uint) -> c_int;
    get_char_index = FT_Get_Char_Index(*const FaceRecord, std::ffi::c_ulong) -> c_uint;
    load_glyph = FT_Load_Glyph(*const FaceRecord, c_uint, i32) -> c_int;
    get_kerning = FT_Get_Kerning(*const FaceRecord, c_uint, c_uint, c_uint, *mut Vector) -> c_int;
    get_glyph = FT_Get_Glyph(*const Slot, *mut *mut BitmapGlyph) -> c_int;
    glyph_bounds = FT_Glyph_Get_CBox(*const BitmapGlyph, c_uint, *mut Bounds) -> ();
    glyph_to_bitmap = FT_Glyph_To_Bitmap(*mut *mut BitmapGlyph, c_uint, *const Vector, u8) -> c_int;
    glyph_stroke = FT_Glyph_Stroke(*mut *mut BitmapGlyph, Pointer, u8) -> c_int;
    glyph_stroke_border = FT_Glyph_StrokeBorder(*mut *mut BitmapGlyph, Pointer, u8, u8) -> c_int;
    done_glyph = FT_Done_Glyph(*mut BitmapGlyph) -> ();
    stroker_new = FT_Stroker_New(Pointer, *mut Pointer) -> c_int;
    stroker_set = FT_Stroker_Set(Pointer, c_long, c_uint, c_uint, c_long) -> ();
    stroker_done = FT_Stroker_Done(Pointer) -> ();
});

library!(HarfBuzz {
    font_create = hb_ft_font_create_referenced(*const FaceRecord) -> Pointer;
    font_destroy = hb_font_destroy(Pointer) -> ();
    buffer_create = hb_buffer_create() -> Pointer;
    buffer_destroy = hb_buffer_destroy(Pointer) -> ();
    buffer_add_utf32 = hb_buffer_add_utf32(Pointer, *const u32, c_int, c_uint, c_int) -> ();
    buffer_set_script = hb_buffer_set_script(Pointer, u32) -> ();
    buffer_set_language = hb_buffer_set_language(Pointer, Pointer) -> ();
    buffer_set_direction = hb_buffer_set_direction(Pointer, c_uint) -> ();
    buffer_set_flags = hb_buffer_set_flags(Pointer, c_uint) -> ();
    buffer_get_glyph_infos = hb_buffer_get_glyph_infos(Pointer, *mut c_uint) -> *const GlyphInfo;
    buffer_get_glyph_positions = hb_buffer_get_glyph_positions(Pointer, *mut c_uint) -> *const GlyphPosition;
    shape_full = hb_shape_full(Pointer, Pointer, *const Feature, c_uint, *const *const c_char) -> c_int;
    feature_from_string = hb_feature_from_string(*const c_char, c_int, *mut Feature) -> c_int;
    language_get_default = hb_language_get_default() -> Pointer;
    unicode_funcs_get_default = hb_unicode_funcs_get_default() -> Pointer;
    unicode_general_category = hb_unicode_general_category(Pointer, u32) -> c_uint;
    unicode_script = hb_unicode_script(Pointer, u32) -> u32;
});

fn open(file: &Path) -> Option<Pointer> {
    let file = CString::new(file.to_str()?).ok()?;
    // SAFETY: the name ends in NUL. The libraries are never closed.
    let library = unsafe { libc::dlopen(file.as_ptr(), libc::RTLD_LAZY) };
    (!library.is_null()).then_some(library)
}

fn symbol(library: Pointer, name: &str) -> Option<Pointer> {
    let name = CString::new(name).ok()?;
    // SAFETY: the library is open and the name ends in NUL.
    let symbol = unsafe { libc::dlsym(library, name.as_ptr()) };
    (!symbol.is_null()).then_some(symbol)
}

/// Why there is no text.
pub enum Problem {
    /// An error of `FreeType`, by its number.
    Code(c_int),
    /// The text is no single paragraph.
    Paragraph,
    Anchor,
    Feature,
    Unsupported(&'static str),
}

/// The libraries, once they are loaded.
pub struct Engine {
    freetype: FreeType,
    library: Pointer,
    /// What Pillow lays out text with, unless the system lacks `FriBidi`.
    harfbuzz: Option<HarfBuzz>,
}

impl Engine {
    /// The libraries of the installed Pillow.
    pub fn get() -> Option<&'static Self> {
        thread_local!(static ENGINE: OnceCell<Option<&'static Engine>> = const { OnceCell::new() });
        ENGINE.with(|engine| *engine.get_or_init(|| Self::load().map(|engine| &*Box::leak(Box::new(engine)))))
    }

    fn load() -> Option<Self> {
        let package = super::package()?;
        let places = [package.with_file_name("pillow.libs"), package.join(".dylibs")];
        let files: Vec<_> =
            places.iter().filter_map(|place| std::fs::read_dir(place).ok()).flatten().flatten().collect();
        let named = |name: &str| {
            let found = files.iter().find(|file| file.file_name().to_string_lossy().starts_with(name));
            found.map(std::fs::DirEntry::path)
        };
        let freetype = FreeType::load(&named("libfreetype")?)?;
        let mut library = null_mut();
        // SAFETY: this only makes a library object. The language of texts is that of the locale.
        unsafe {
            libc::setlocale(libc::LC_CTYPE, c"".as_ptr());
            if (freetype.init)(&raw mut library) != 0 {
                return None;
            }
        }
        let bidi = [
            "libfribidi.so.0",
            "libfribidi.0.dylib",
            "/opt/homebrew/lib/libfribidi.dylib",
            "/usr/local/lib/libfribidi.dylib",
        ];
        let has_bidi = bidi
            .iter()
            .filter_map(|name| open(Path::new(name)))
            .any(|library| symbol(library, "fribidi_version_info").is_some());
        let harfbuzz = if has_bidi { Some(HarfBuzz::load(&named("libharfbuzz")?)?) } else { None };
        Some(Self { freetype, library, harfbuzz })
    }

    /// Whether text is laid out as `Layout.RAQM` does.
    pub const fn shapes(&self) -> bool {
        self.harfbuzz.is_some()
    }
}

/// A font at one size.
pub struct Face {
    engine: &'static Engine,
    record: NonNull<FaceRecord>,
    /// The font for `HarfBuzz`, once it is needed.
    shaped: OnceCell<Pointer>,
    shapes: bool,
    /// The content of the font, if it was not opened by its name.
    _content: Vec<u8>,
}

impl std::fmt::Debug for Face {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Face")
    }
}

impl Drop for Face {
    fn drop(&mut self) {
        // SAFETY: both were made for this face, and nothing uses them any more.
        unsafe {
            if let (Some(font), Some(harfbuzz)) = (self.shaped.get(), &self.engine.harfbuzz) {
                (harfbuzz.font_destroy)(*font);
            }
            (self.engine.freetype.done_face)(self.record.as_ptr());
        }
    }
}

/// Where a font comes from.
pub enum Origin<'a> {
    File(&'a CStr),
    Content(Vec<u8>),
}

/// How a text looks, besides its font.
pub struct Style<'a> {
    /// Without shades of grey.
    pub mono: bool,
    pub features: &'a [String],
    pub anchor: Option<&'a str>,
    /// The width of the line around the glyphs, and whether they are filled.
    pub stroke: (f32, bool),
    /// Where in a pixel the text starts.
    pub start: (f32, f32),
}

/// A glyph of a text, with lengths in 64ths of a pixel.
#[derive(Clone, Copy, Default)]
struct Glyph {
    index: u32,
    x_offset: At,
    y_offset: At,
    advance: At,
}

/// The size of a text and where it starts, in pixels.
#[derive(Clone, Copy)]
pub struct Extent {
    pub width: At,
    pub height: At,
    pub x: At,
    pub y: At,
}

/// The pixels of a glyph.
struct Stamp {
    left: At,
    top: At,
    width: usize,
    shades: Vec<u8>,
}

const ZERO: At = Wrapping(0);
const NO_BITMAP: i32 = 1 << 3;
const RENDER: i32 = 1 << 2;
const TARGET_MONO: i32 = 2 << 16;
const HAS_KERNING: c_long = 1 << 6;

/// 64ths of a pixel as the nearest integer.
fn pixel(length: At) -> At {
    (length + Wrapping(32)) >> 6
}

const fn check(code: c_int) -> Result<(), Problem> {
    if code == 0 { Ok(()) } else { Err(Problem::Code(code)) }
}

const fn at(number: c_long) -> At {
    Wrapping(number)
}

fn small(number: impl Into<i64>) -> At {
    Wrapping(number.into())
}

impl Face {
    pub fn open(
        engine: &'static Engine,
        origin: Origin<'_>,
        size: f32,
        index: i64,
        encoding: &str,
        shapes: bool,
    ) -> Result<Self, Problem> {
        let freetype = &engine.freetype;
        let mut record = null();
        let content = match origin {
            Origin::File(name) => {
                // SAFETY: the name ends in NUL.
                check(unsafe { (freetype.new_face)(engine.library, name.as_ptr(), index, &raw mut record) })?;
                Vec::new()
            }
            Origin::Content(content) => {
                let length = content.len().as_();
                // SAFETY: the content stays where it is as long as the face.
                check(unsafe {
                    (freetype.new_memory_face)(engine.library, content.as_ptr(), length, index, &raw mut record)
                })?;
                content
            }
        };
        let record = NonNull::new(record.cast_mut()).ok_or(Problem::Unsupported("a font without a face"))?;
        let face =
            Self { engine, record, shaped: OnceCell::new(), shapes: shapes && engine.shapes(), _content: content };
        let length = (size * 64.0).as_();
        let request = SizeRequest { kind: 0, width: length, height: length, resolutions: [0; 2] };
        // SAFETY: the face is valid.
        check(unsafe { (freetype.request_size)(record.as_ptr(), &raw const request) })?;
        if let &[a, b, c, d] = encoding.as_bytes() {
            // SAFETY: the face is valid.
            check(unsafe { (freetype.select_charmap)(record.as_ptr(), u32::from_be_bytes([a, b, c, d])) })?;
        }
        Ok(face)
    }

    const fn record(&self) -> &FaceRecord {
        // SAFETY: it is valid as long as the face, and only this thread changes it.
        unsafe { self.record.as_ref() }
    }

    const fn size(&self) -> &Size {
        // SAFETY: every face has a size.
        unsafe { &*self.record().size }
    }

    /// The names of the family and the style.
    pub fn names(&self) -> [Option<String>; 2] {
        [self.record().family_name, self.record().style_name].map(|name| {
            // SAFETY: a name that is there ends in NUL.
            (!name.is_null()).then(|| unsafe { CStr::from_ptr(name) }.to_string_lossy().into_owned())
        })
    }

    pub const fn glyph_count(&self) -> i64 {
        self.record().num_glyphs
    }

    /// How far the font goes above and below the line, and the distance of two lines.
    pub fn heights(&self) -> [i64; 3] {
        let size = self.size();
        [pixel(at(size.ascender)).0, pixel(at(size.descender)).0.wrapping_neg(), pixel(at(size.height)).0]
    }

    pub fn pixels_per_em(&self) -> [i64; 2] {
        [self.size().x_ppem.into(), self.size().y_ppem.into()]
    }

    fn load(&self, index: u32, flags: i32) -> Result<&Slot, Problem> {
        // SAFETY: the face is valid. The slot changes with the next call, which needs another
        // borrow of what this returns to have ended, as all of it is copied before.
        unsafe {
            check((self.engine.freetype.load_glyph)(self.record.as_ptr(), index, flags))?;
            Ok(&*self.record().glyph)
        }
    }

    /// The glyphs of a text next to each other.
    fn line_up(&self, text: &[u32], mono: bool) -> Result<Vec<Glyph>, Problem> {
        let kerns = self.record().face_flags & HAS_KERNING != 0;
        let mut glyphs: Vec<Glyph> = Vec::with_capacity(text.len());
        for code in text {
            // SAFETY: the face is valid.
            let index = unsafe { (self.engine.freetype.get_char_index)(self.record.as_ptr(), (*code).into()) };
            let [.., advance, _, _, _] = self.load(index, if mono { TARGET_MONO } else { 0 })?.metrics;
            if let Some(last) = glyphs.last_mut().filter(|last| kerns && last.index != 0 && index != 0) {
                let mut closer = Vector::default();
                // SAFETY: the face is valid.
                let code = unsafe {
                    (self.engine.freetype.get_kerning)(self.record.as_ptr(), last.index, index, 0, &raw mut closer)
                };
                if code == 0 {
                    last.advance += pixel(at(closer.x));
                }
            }
            glyphs.push(Glyph { index, advance: at(advance), ..Glyph::default() });
        }
        Ok(glyphs)
    }

    fn glyphs(&self, text: &[u32], style: &Style<'_>) -> Result<Vec<Glyph>, Problem> {
        match &self.engine.harfbuzz {
            _ if text.is_empty() => Ok(Vec::new()),
            Some(harfbuzz) if self.shapes => {
                // SAFETY: the face is valid.
                let font = self.shaped.get_or_init(|| unsafe { (harfbuzz.font_create)(self.record.as_ptr()) });
                harfbuzz.shape(*font, text, style.features)
            }
            _ if style.features.is_empty() => self.line_up(text, style.mono),
            _ => Err(Problem::Unsupported("font features without libraqm")),
        }
    }

    /// The length of a text in 64ths of a pixel.
    pub fn length(&self, text: &[u32], style: &Style<'_>) -> Result<i64, Problem> {
        Ok(self.glyphs(text, style)?.iter().map(|glyph| glyph.advance).sum::<At>().0)
    }

    pub fn measure(&self, text: &[u32], style: &Style<'_>) -> Result<Extent, Problem> {
        self.extent(&self.glyphs(text, style)?, style, if style.mono { TARGET_MONO } else { 0 })
    }

    /// The box around a glyph, in pixels.
    fn bounds(&self, index: u32, flags: i32) -> Result<Bounds, Problem> {
        let slot = self.load(index, flags)?;
        let freetype = &self.engine.freetype;
        let (mut glyph, mut bounds) = (null_mut(), Bounds::default());
        // SAFETY: the slot is valid, and the glyph a copy that only this function has.
        unsafe {
            check((freetype.get_glyph)(slot, &raw mut glyph))?;
            (freetype.glyph_bounds)(glyph, 3, &raw mut bounds);
            (freetype.done_glyph)(glyph);
        }
        Ok(bounds)
    }

    fn extent(&self, glyphs: &[Glyph], style: &Style<'_>, flags: i32) -> Result<Extent, Problem> {
        let mut end = ZERO;
        let (mut left, mut right, mut bottom, mut top) = (ZERO, ZERO, ZERO, ZERO);
        for glyph in glyphs {
            let (x, y) = (pixel(end + glyph.x_offset), pixel(glyph.y_offset));
            end += glyph.advance;
            let bounds = self.bounds(glyph.index, flags)?;
            right = right.max(pixel(end)).max(at(bounds.x_max) + x);
            left = left.min(at(bounds.x_min) + x);
            top = top.max(at(bounds.y_max) + y);
            bottom = bottom.min(at(bounds.y_min) + y);
        }
        let (mut x, mut y) = (ZERO, ZERO);
        let &[across, down] = style.anchor.unwrap_or("la").as_bytes() else { return Err(Problem::Anchor) };
        if !glyphs.is_empty() {
            let (ascender, descender) = (at(self.size().ascender), at(self.size().descender));
            x = match across {
                b'l' => ZERO,
                b'm' => pixel(Wrapping(end.0.wrapping_div(2))),
                b'r' => pixel(end),
                _ => return Err(Problem::Anchor),
            };
            y = match down {
                b'a' => pixel(ascender),
                b't' => top,
                b'm' => pixel(Wrapping((ascender + descender).0.wrapping_div(2))),
                b's' => ZERO,
                b'b' => bottom,
                b'd' => pixel(descender),
                _ => return Err(Problem::Anchor),
            };
        }
        Ok(Extent { width: right - left, height: top - bottom, x: left - x, y: y - top })
    }

    /// Draws a text on an image that `make` returns for its width and height. Returns the image,
    /// and how far it is from where the text was to be.
    pub fn draw<T>(
        &self,
        text: &[u32],
        style: &Style<'_>,
        make: impl FnOnce(i64, i64) -> T,
        on: impl FnOnce(&T, &mut dyn FnMut(&mut Raster)),
    ) -> Result<(T, i64, i64), Problem> {
        let glyphs = self.glyphs(text, style)?;
        let (stroke, filled) = style.stroke;
        let flags = if stroke == 0.0 { 0 } else { NO_BITMAP } | if style.mono { TARGET_MONO } else { 0 };
        let extent = self.extent(&glyphs, style, flags)?;
        let more = |start: f32| Wrapping((stroke + stroke + start).ceil().as_());
        let (width, height) = (extent.width + more(style.start.0), extent.height + more(style.start.1));
        let image = make(width.0, height.0);
        let moved = |offset: At| -> i64 { (AsPrimitive::<f32>::as_(offset.0) - stroke).round().as_() };
        let place = (moved(extent.x), moved(extent.y));
        if glyphs.is_empty() || width == ZERO || height == ZERO {
            return Ok((image, place.0, place.1));
        }
        let mut stamps = Vec::with_capacity(glyphs.len());
        let (mut x, mut left, mut top) = (ZERO, ZERO, ZERO);
        for glyph in &glyphs {
            let stamp = Stamp::of(self.load(glyph.index, flags | RENDER)?)?;
            left = left.min(stamp.left + pixel(x + glyph.x_offset));
            top = top.max(stamp.top + pixel(glyph.y_offset));
            x += glyph.advance;
            stamps.push(stamp);
        }
        if stroke != 0.0 {
            let stroker = Stroker::new(self.engine, stroke)?;
            stamps = glyphs
                .iter()
                .map(|glyph| stroker.stamp(self.load(glyph.index, flags)?, filled))
                .collect::<Result<_, _>>()?;
        }
        let single = |number: At| -> f32 { number.0.as_() };
        let mut x = Wrapping(((-single(left) + stroke + style.start.0) * 64.0).round().as_());
        let y: At = Wrapping(((-single(top) - stroke - style.start.1) * 64.0).round().as_());
        on(&image, &mut |raster| {
            for (glyph, stamp) in glyphs.iter().zip(&stamps) {
                let (column, row) = (pixel(x + glyph.x_offset) + stamp.left, -(pixel(y + glyph.y_offset) + stamp.top));
                stamp.put(raster, column.0, row.0);
                x += glyph.advance;
            }
        });
        Ok((image, place.0, place.1))
    }
}

impl Stamp {
    fn new(bitmap: &Bitmap, left: c_int, top: c_int) -> Result<Self, Problem> {
        let (width, rows): (usize, usize) = (bitmap.width.as_(), bitmap.rows.as_());
        let mut shades = Vec::new();
        if !bitmap.buffer.is_null() {
            // How many pixels a byte has, and what the lightest is.
            let (packed, scale): (usize, u8) = match bitmap.pixel_mode {
                1 => (8, 255),
                2 => (1, 1),
                3 => (4, 85),
                4 => (2, 17),
                _ => return Err(Problem::Unsupported("a font with colours")),
            };
            shades.reserve(rows.wrapping_mul(width));
            let bits = 8_usize.wrapping_div(packed);
            for row in 0..rows {
                let offset = AsPrimitive::<isize>::as_(row).wrapping_mul(bitmap.pitch.as_());
                // SAFETY: each row has as many bytes as its pixels need, at a multiple of the pitch.
                let row = unsafe { std::slice::from_raw_parts(bitmap.buffer.offset(offset), width.div_ceil(packed)) };
                if packed == 1 {
                    shades.extend_from_slice(row);
                } else {
                    let shade = |byte: u8, place: usize| {
                        let high = byte << place.wrapping_mul(bits);
                        (high >> 8_usize.wrapping_sub(bits)).wrapping_mul(scale)
                    };
                    shades.extend(row.iter().flat_map(|byte| (0..packed).map(|place| shade(*byte, place))).take(width));
                }
            }
        }
        Ok(Self { left: small(left), top: small(top), width, shades })
    }

    fn of(slot: &Slot) -> Result<Self, Problem> {
        Self::new(&slot.bitmap, slot.bitmap_left, slot.bitmap_top)
    }

    /// Adds the glyph to an image of one band.
    fn put(&self, raster: &mut Raster, column: i64, row: i64) {
        let skipped: usize = usize::try_from(column.saturating_neg()).unwrap_or(0);
        let first = usize::try_from(column).unwrap_or(0);
        let width = raster.width.max(1);
        for (y, shades) in (row..).zip(self.shades.chunks_exact(self.width.max(1))) {
            let Some(target) = usize::try_from(y).ok().and_then(|y| raster.data.chunks_exact_mut(width).nth(y)) else {
                continue;
            };
            let shades = shades.get(skipped..).unwrap_or_default();
            for (below, above) in target.get_mut(first..).unwrap_or_default().iter_mut().zip(shades) {
                *below = over(*below, *above);
            }
        }
    }
}

/// What draws lines around glyphs.
struct Stroker(&'static Engine, Pointer);

impl Stroker {
    fn new(engine: &'static Engine, width: f32) -> Result<Self, Problem> {
        let mut stroker = null_mut();
        // SAFETY: the library is valid, and the stroker once it is made.
        unsafe {
            check((engine.freetype.stroker_new)(engine.library, &raw mut stroker))?;
            (engine.freetype.stroker_set)(stroker, (width * 64.0).round().as_(), 1, 0, 0);
        }
        Ok(Self(engine, stroker))
    }

    fn stamp(&self, slot: &Slot, filled: bool) -> Result<Stamp, Problem> {
        let freetype = &self.0.freetype;
        let mut glyph = null_mut();
        let origin = Vector::default();
        // SAFETY: the glyph is a copy that only this function has. It is a bitmap at the end.
        unsafe {
            check((freetype.get_glyph)(slot, &raw mut glyph))?;
            let mut code = if filled {
                (freetype.glyph_stroke_border)(&raw mut glyph, self.1, 0, 1)
            } else {
                (freetype.glyph_stroke)(&raw mut glyph, self.1, 1)
            };
            if code == 0 {
                code = (freetype.glyph_to_bitmap)(&raw mut glyph, 0, &raw const origin, 1);
            }
            let stamp = check(code).and_then(|()| Stamp::new(&(*glyph).bitmap, (*glyph).left, (*glyph).top));
            (freetype.done_glyph)(glyph);
            stamp
        }
    }
}

impl Drop for Stroker {
    fn drop(&mut self) {
        // SAFETY: it was made for this value, and nothing uses it any more.
        unsafe { (self.0.freetype.stroker_done)(self.1) }
    }
}

/// The scripts of characters that many scripts have.
const COMMON: u32 = u32::from_be_bytes(*b"Zyyy");
const INHERITED: u32 = u32::from_be_bytes(*b"Zinh");

/// Characters that come in pairs, of which the second takes the script of the first.
const PAIRED: &str = "()<>[]{}«»‘’“”‹›〈〉《》「」『』【】〔〕〖〗〘〙〚〛";

/// Whether text with this character may run from the right to the left.
const fn may_turn(code: u32) -> bool {
    matches!(code, 0x590..=0x8FF | 0x200E..=0x200F | 0x202A..=0x202E | 0x2066..=0x2069 | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFE | 0x1_0800..=0x1_0FFF | 0x1_E800..=0x1_EFFF)
}

/// Whether a paragraph ends with this character.
const fn ends_paragraph(code: u32) -> bool {
    matches!(code, 0xA | 0xD | 0x1C..=0x1E | 0x85 | 0x2029)
}

impl HarfBuzz {
    /// The script of each character. Those of many scripts take that of what is around them.
    fn scripts(&self, text: &[u32]) -> Vec<u32> {
        const MARK: c_uint = 12;
        // SAFETY: these functions only look something up.
        let own = |code: &u32| unsafe {
            let functions = (self.unicode_funcs_get_default)();
            let mark = (self.unicode_general_category)(functions, *code) == MARK;
            if mark { INHERITED } else { (self.unicode_script)(functions, *code) }
        };
        let mut open: Vec<(usize, u32)> = Vec::new();
        let mut last = None;
        let mut scripts: Vec<u32> = Vec::with_capacity(text.len());
        for code in text {
            let script = own(code);
            let resolved = match last {
                Some(last_script) if script == COMMON => {
                    let pair = char::from_u32(*code).and_then(|code| PAIRED.chars().position(|paired| paired == code));
                    match pair {
                        Some(pair) if pair % 2 == 0 => {
                            open.push((pair, last_script));
                            last_script
                        }
                        Some(pair) => {
                            let start = open.iter().rposition(|(start, _)| start.wrapping_add(1) == pair);
                            open.truncate(start.map_or(0, |start| start.wrapping_add(1)));
                            let script = open.last().map_or(last_script, |(_, script)| *script);
                            last = Some(script);
                            script
                        }
                        None => last_script,
                    }
                }
                Some(last_script) if script == INHERITED => last_script,
                Some(_) => {
                    last = Some(script);
                    script
                }
                None => {
                    // Whatever came before had no script of its own, whether this has one or not.
                    scripts.fill(script);
                    last = Some(script);
                    script
                }
            };
            scripts.push(resolved);
        }
        let mut next = None;
        for script in scripts.iter_mut().rev() {
            if let Some(next) = next.filter(|_| matches!(*script, COMMON | INHERITED)) {
                *script = next;
            }
            next = Some(*script);
        }
        scripts
    }

    /// The glyphs of a text that runs from the left to the right.
    fn shape(&self, font: Pointer, text: &[u32], features: &[String]) -> Result<Vec<Glyph>, Problem> {
        if text.iter().any(|code| ends_paragraph(*code)) {
            return Err(Problem::Paragraph);
        }
        if text.iter().any(|code| may_turn(*code)) {
            return Err(Problem::Unsupported("text that runs from the right to the left"));
        }
        let mut wanted = Vec::with_capacity(features.len());
        for name in features {
            let mut feature = Feature::default();
            // SAFETY: the name is valid for its length.
            let known =
                unsafe { (self.feature_from_string)(name.as_ptr().cast(), name.len().as_(), &raw mut feature) != 0 };
            if !known {
                return Err(Problem::Feature);
            }
            wanted.push(feature);
        }
        let mut glyphs = Vec::with_capacity(text.len());
        let mut start = 0_usize;
        for run in self.scripts(text).chunk_by(|a, b| a == b) {
            self.shape_run(
                font,
                text,
                (start, run.len()),
                run.first().copied().unwrap_or(COMMON),
                &wanted,
                &mut glyphs,
            );
            start = start.wrapping_add(run.len());
        }
        Ok(glyphs)
    }

    fn shape_run(
        &self,
        font: Pointer,
        text: &[u32],
        (start, length): (usize, usize),
        script: u32,
        features: &[Feature],
        glyphs: &mut Vec<Glyph>,
    ) {
        // It starts and ends the text.
        const FLAGS: c_uint = 1 | 2;
        const LEFT_TO_RIGHT: c_uint = 4;
        // SAFETY: the buffer is only used here, and the text and features are valid for their
        // lengths. The arrays of the buffer have as many items as it says.
        unsafe {
            let buffer = (self.buffer_create)();
            (self.buffer_add_utf32)(buffer, text.as_ptr(), text.len().as_(), start.as_(), length.as_());
            (self.buffer_set_script)(buffer, script);
            (self.buffer_set_language)(buffer, (self.language_get_default)());
            (self.buffer_set_direction)(buffer, LEFT_TO_RIGHT);
            (self.buffer_set_flags)(buffer, FLAGS);
            (self.shape_full)(font, buffer, features.as_ptr(), features.len().as_(), null());
            let mut count = 0;
            let positions = (self.buffer_get_glyph_positions)(buffer, &raw mut count);
            let infos = (self.buffer_get_glyph_infos)(buffer, &raw mut count);
            if count > 0 && !positions.is_null() && !infos.is_null() {
                let count = count.as_();
                let positions = std::slice::from_raw_parts(positions, count);
                glyphs.extend(std::slice::from_raw_parts(infos, count).iter().zip(positions).map(
                    |(info, position)| Glyph {
                        index: info.index,
                        x_offset: small(position.x_offset),
                        y_offset: small(position.y_offset),
                        advance: small(position.x_advance),
                    },
                ));
            }
            (self.buffer_destroy)(buffer);
        }
    }
}

/// What Pillow says about an error of `FreeType`.
pub const fn message(code: c_int) -> Option<&'static str> {
    Some(match code {
        0x01 => "cannot open resource",
        0x02 => "unknown file format",
        0x03 => "broken file",
        0x06 => "invalid argument",
        0x07 => "unimplemented feature",
        0x08 => "broken table",
        0x10 => "invalid glyph index",
        0x11 => "invalid character code",
        0x12 => "unsupported glyph image format",
        0x17 => "invalid pixel size",
        0x24 => "invalid size handle",
        0x26 => "invalid charmap handle",
        0x55 => "invalid stream operation",
        _ => return None,
    })
}
