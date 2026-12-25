//! Lines, polygons and ellipses, drawn on images pixel by pixel as Pillow's C library does.

use super::raster::{Pixel, Raster, blend};
use num_traits::AsPrimitive;
use std::cmp::Ordering;
use std::f64::consts::PI;
use std::num::Wrapping;

/// A coordinate or a length, in pixels.
pub type At = Wrapping<i64>;

const ZERO: At = Wrapping(0);
const ONE: At = Wrapping(1);
const TWO: At = Wrapping(2);

/// What draws on an image.
pub struct Pen<'a> {
    pub raster: &'a mut Raster,
    /// The bands of what is drawn. If it blends, the last is how much of it shows.
    pub ink: Pixel,
    pub blends: bool,
    /// Pixels that are zero here stay as they are.
    pub mask: Option<&'a Raster>,
}

/// The corners of the box around a shape: left, top, right and bottom.
pub type Bounds = [At; 4];

/// How much of a shape is drawn.
#[derive(Clone, Copy)]
pub enum Extent {
    Filled,
    /// The outline, this many pixels wide.
    Outline(At),
}

#[derive(Clone, Copy)]
struct Edge {
    x0: At,
    y0: At,
    x_min: At,
    x_max: At,
    y_min: At,
    y_max: At,
    /// How far it goes to the right with each row.
    slope: f32,
}

/// Half of it, without what is left of an odd number.
const fn halved(number: At) -> At {
    Wrapping(number.0.wrapping_div(2))
}

const fn odd(number: At) -> At {
    Wrapping(number.0.wrapping_rem(2))
}

fn same(first: f32, second: f32) -> bool {
    first.partial_cmp(&second).is_some_and(std::cmp::Ordering::is_eq)
}

/// The length of a vector as C has it, which is no matter of `hypot`.
fn length(across: f64, down: f64) -> f64 {
    let [across, down] = [across, down].map(|side| side * side);
    (across + down).sqrt()
}

fn single(number: At) -> f32 {
    number.0.as_()
}

fn double(number: At) -> f64 {
    number.0.as_()
}

fn whole(number: f64) -> At {
    Wrapping(number.as_())
}

/// The nearest integer, away from zero if there are two.
fn round_up(number: f32) -> At {
    // C adds to a positive number in its own precision.
    whole(if number >= 0.0 { f64::from(number + 0.5).floor() } else { -(f64::from(-number) + 0.5).floor() })
}

/// The nearest integer, towards zero if there are two.
fn round_down(number: f32) -> At {
    whole(if number >= 0.0 { f64::from(number - 0.5).ceil() } else { -(f64::from(-number) - 0.5).ceil() })
}

fn round_down_double(number: f64) -> At {
    whole(if number >= 0.0 { (number - 0.5).ceil() } else { -(-number - 0.5).ceil() })
}

impl Edge {
    fn new((x0, y0): (At, At), (x1, y1): (At, At)) -> Self {
        let slope = if y0 == y1 { 0.0 } else { single(x1 - x0) / single(y1 - y0) };
        Self { x0, y0, x_min: x0.min(x1), x_max: x0.max(x1), y_min: y0.min(y1), y_max: y0.max(y1), slope }
    }

    fn is_level(&self) -> bool {
        self.y_min == self.y_max
    }

    fn spans(&self, y: At) -> bool {
        (self.y_min..=self.y_max).contains(&y)
    }

    fn ends_at(&self, y: At) -> bool {
        y == self.y_min || y == self.y_max
    }

    /// Where it crosses a row.
    fn cross(&self, y: At) -> f32 {
        let moved = single(y - self.y0) * self.slope;
        moved + single(self.x0)
    }

    /// Where a corner with one of the edges before it crosses the row `y`, if it is moved next to
    /// where they cross the row beside.
    fn joined(&self, before: &[&Self], y: At, x: f32) -> f32 {
        let beside = if y == self.y_max { y - ONE } else { y + ONE };
        let meets = |other: &&&Self| {
            other.ends_at(y) && other.slope != 0.0 && same(x.round(), other.cross(y).round()) && other.spans(beside)
        };
        let Some(other) = before.iter().find(meets) else { return x };
        let (own, other) = (self.cross(beside), other.cross(beside));
        if x > own + 1.0 && x > other + 1.0 {
            own.max(other).round() + 1.0
        } else if x < own - 1.0 && x < other - 1.0 {
            own.min(other).round() - 1.0
        } else {
            x
        }
    }
}

impl Pen<'_> {
    /// Draws a pixel, whatever the mask.
    fn point(&mut self, x: At, y: At) {
        let mask = self.mask.take();
        self.span(x, y, x);
        self.mask = mask;
    }

    /// Draws a row from `x0` to `x1`, both included.
    fn span(&mut self, x0: At, y: At, x1: At) {
        let (Ok(y), Ok(end)) = (usize::try_from(y.0), usize::try_from((x1 + ONE).0)) else { return };
        let start = usize::try_from(x0.0).unwrap_or(0);
        let (width, bands) = (self.raster.width, self.raster.mode.bands());
        let end = end.min(width);
        if y >= self.raster.height || start >= end {
            return;
        }
        let row = y.saturating_mul(width);
        let at = |x: usize| row.saturating_add(x).saturating_mul(bands);
        let Some(pixels) = self.raster.data.get_mut(at(start)..at(end)) else { return };
        let ink = self.ink.get(..bands).unwrap_or_default();
        let [.., cover] = self.ink;
        let draw = |pixel: &mut [u8]| {
            if self.blends {
                pixel.iter_mut().zip(ink).for_each(|(band, ink)| *band = blend(cover, *band, *ink));
            } else {
                pixel.copy_from_slice(ink);
            }
        };
        let shown = self.mask.and_then(|mask| mask.data.get(row.saturating_add(start)..row.saturating_add(end)));
        match (shown, ink) {
            (Some(mask), _) => {
                let shown = pixels.chunks_exact_mut(bands).zip(mask).filter(|(_, mask)| **mask != 0);
                shown.for_each(|(pixel, _)| draw(pixel));
            }
            (None, [ink]) => pixels.fill(*ink),
            (None, _) => pixels.chunks_exact_mut(bands).for_each(draw),
        }
    }

    /// Draws a line without its last point.
    fn line(&mut self, (mut x, mut y): (At, At), (x1, y1): (At, At)) {
        if y == y1 {
            match x.cmp(&x1) {
                Ordering::Less => self.span(x, y, x1 - ONE),
                Ordering::Greater => self.span(x1 + ONE, y, x),
                Ordering::Equal => {}
            }
            return;
        }
        let sign = |distance: At| if distance < ZERO { -ONE } else { ONE };
        let (step_x, step_y) = (sign(x1 - x), sign(y1 - y));
        let (across, down) = ((x1 - x) * step_x, (y1 - y) * step_y);
        let flat = across > down;
        let (long, short) = if flat { (across, down) } else { (down, across) };
        let mut error = short * TWO - long;
        for _ in 0..long.0 {
            self.point(x, y);
            if error >= ZERO {
                if flat {
                    y += step_y;
                } else {
                    x += step_x;
                }
                error -= long * TWO;
            }
            error += short * TWO;
            if flat { x += step_x } else { y += step_y }
        }
    }

    fn wide_line(&mut self, (x0, y0): (At, At), (x1, y1): (At, At), width: At) {
        let (across, down) = (x1 - x0, y1 - y0);
        if across == ZERO && down == ZERO {
            self.point(x0, y0);
            return;
        }
        let length = double(across).hypot(double(down));
        let half = double(width - ONE) / 2.0;
        let up = if half >= 0.0 { (half + 0.5).floor() } else { -(-half + 0.5).floor() };
        let (least, most) = (double(round_down_double(half)) / length, double(whole(up)) / length);
        let (left, right) = (round_down_double(least * double(down)), round_down_double(most * double(down)));
        let (above, below) = (round_down_double(least * double(across)), round_down_double(most * double(across)));
        let corners =
            [(x0 - left, y0 + below), (x1 - left, y1 + below), (x1 + right, y1 - above), (x0 + right, y0 - above)];
        let ends = corners.iter().cycle().skip(1);
        let edges: Vec<Edge> = corners.iter().zip(ends).map(|(from, to)| Edge::new(*from, *to)).collect();
        self.fill(&edges);
    }

    /// Draws the level edges in the row `y` that start at `x` or before, from there on.
    fn level_edges(&mut self, edges: &[Edge], y: At, x: &mut Option<At>) {
        for edge in edges.iter().filter(|edge| edge.is_level() && edge.y_min == y) {
            let start = match *x {
                Some(x) if x < edge.x_min || x > edge.x_min && edge.x_max < x => continue,
                Some(x) => x,
                None => edge.x_min,
            };
            self.span(start, y, edge.x_max);
            *x = Some(edge.x_max + ONE);
        }
    }

    /// Fills the polygon that has these edges.
    fn fill(&mut self, edges: &[Edge]) {
        let height = Wrapping(self.raster.height.as_());
        let mut sloped = Vec::with_capacity(edges.len());
        for edge in edges {
            if !edge.is_level() {
                sloped.push(edge);
            } else if !self.blends {
                self.span(edge.x_min, edge.y_min, edge.x_max);
            }
        }
        let first = edges.iter().map(|edge| edge.y_min).fold(height - ONE, At::min).max(ZERO);
        let last = edges.iter().map(|edge| edge.y_max).fold(ZERO, At::max).min(height);
        let mut crossed: Vec<f32> = Vec::new();
        for y in (first.0..=last.0).map(Wrapping) {
            crossed.clear();
            for (position, edge) in sloped.iter().enumerate().filter(|(_, edge)| edge.spans(y)) {
                let x = edge.cross(y);
                if y == edge.y_max && y < last {
                    crossed.extend([x, x]);
                } else if edge.ends_at(y) && edge.slope != 0.0 {
                    crossed.push(edge.joined(sloped.get(..position).unwrap_or_default(), y, x));
                } else {
                    crossed.push(x);
                }
            }
            crossed.sort_unstable_by(f32::total_cmp);
            if self.blends {
                self.fill_row_once(edges, y, &crossed);
            } else {
                for [start, end] in crossed.as_chunks().0 {
                    self.span(round_up(*start), y, round_down(*end));
                }
            }
        }
    }

    /// Fills a row between the places where edges cross it, each pixel once.
    fn fill_row_once(&mut self, edges: &[Edge], y: At, crossed: &[f32]) {
        let mut x = (!crossed.is_empty()).then_some(ZERO);
        for [start, end] in crossed.as_chunks().0 {
            let end = round_down(*end);
            let passed = |x: Option<At>| x.is_some_and(|x| end < x);
            if passed(x) {
                continue;
            }
            self.level_edges(edges, y, &mut x);
            if passed(x) {
                continue;
            }
            let start = x.map_or_else(|| round_up(*start), |x| x.max(round_up(*start)));
            self.span(start, y, end);
            x = Some(end + ONE);
        }
        self.level_edges(edges, y, &mut x);
    }

    pub fn points(&mut self, points: &[(At, At)]) {
        for (x, y) in points {
            self.point(*x, *y);
        }
    }

    pub fn lines(&mut self, points: &[(At, At)], width: At) {
        for pair in points.windows(2) {
            let [from, to] = pair else { continue };
            if width == ONE { self.line(*from, *to) } else { self.wide_line(*from, *to, width) }
        }
        if let [_, .., (x, y)] = points
            && width == ONE
        {
            self.point(*x, *y);
        }
    }

    pub fn rectangle(&mut self, [x0, y0, x1, y1]: Bounds, extent: Extent) {
        match extent {
            Extent::Filled => {
                let height: i64 = self.raster.height.as_();
                for y in y0.0.max(0)..=y1.0.min(height) {
                    self.span(x0, Wrapping(y), x1);
                }
            }
            Extent::Outline(width) => {
                let width = if width == ZERO { ONE } else { width };
                for inset in (0..width.0).map(Wrapping) {
                    self.span(x0, y0 + inset, x1);
                    self.span(x0, y1 - inset, x1);
                    for x in [x1 - inset, x0 + inset] {
                        self.line((x, y0 + width), (x, y1 - width + ONE));
                    }
                }
            }
        }
    }

    pub fn polygon(&mut self, points: &[(At, At)], extent: Extent) {
        let (Some(first), Some(last)) = (points.first(), points.last()) else { return };
        let sides = points.windows(2).filter_map(|pair| <[_; 2]>::try_from(pair).ok());
        match extent {
            Extent::Filled => {
                let mut edges: Vec<Edge> = Vec::with_capacity(points.len());
                let mut before: Option<(At, At)> = None;
                for [from, to] in sides {
                    // Level lines that go on in the same direction are one.
                    if let Some(before) = before.replace(from).filter(|before| before.1 == from.1 && from.1 == to.1)
                        && let Some(edge) = edges.last_mut()
                    {
                        if to.0 > from.0 && from.0 > before.0 {
                            edge.x_max = to.0;
                            continue;
                        } else if to.0 < from.0 && from.0 < before.0 {
                            edge.x_min = to.0;
                            continue;
                        }
                    }
                    edges.push(Edge::new(from, to));
                }
                if last != first {
                    edges.push(Edge::new(*last, *first));
                }
                self.fill(&edges);
            }
            Extent::Outline(width) => {
                for [from, to] in sides.chain([[*last, *first]]) {
                    if width == ONE { self.line(from, to) } else { self.wide_line(from, to, width) }
                }
            }
        }
    }

    pub fn ellipse(&mut self, [x0, y0, x1, y1]: Bounds, extent: Extent) {
        let (across, down) = (x1 - x0, y1 - y0);
        let width = if let Extent::Outline(width) = extent { width } else { across + down };
        self.part([x0, y0, x1, y1], width, &Clip::Nothing);
    }

    /// Draws the part of an ellipse that `clip` leaves.
    fn part(&mut self, [x0, y0, x1, y1]: Bounds, width: At, clip: &Clip) {
        let (across, down) = (x1 - x0, y1 - y0);
        if across < ZERO || down < ZERO {
            return;
        }
        for (left, y, right) in Rows::new(across, down, width) {
            for [(start, _), (end, _)] in clip.clip(left, y, right).as_chunks().0 {
                self.span(x0 + halved(*start + across), y0 + halved(y + down), x0 + halved(*end + across));
            }
        }
    }

    pub fn arc(&mut self, bounds: Bounds, angles: [f32; 2], width: At) {
        let [x0, y0, x1, y1] = bounds;
        match Turn::of(angles) {
            Turn::Whole => self.ellipse(bounds, Extent::Outline(width)),
            Turn::Nothing => {}
            Turn::Part(angles) => self.part(bounds, width, &Clip::arc(x1 - x0, y1 - y0, angles)),
        }
    }

    pub fn chord(&mut self, bounds: Bounds, angles: [f32; 2], extent: Extent) {
        let [x0, y0, x1, y1] = bounds;
        let (across, down) = (x1 - x0, y1 - y0);
        match (Turn::of(angles), extent) {
            (Turn::Whole, _) => self.ellipse(bounds, extent),
            (Turn::Nothing, _) => {}
            (Turn::Part(angles), Extent::Filled) => {
                self.part(bounds, across + down + ONE, &Clip::chord(across, down, angles));
            }
            (Turn::Part(angles), Extent::Outline(width)) => {
                self.part(bounds, across + down + ONE, &Clip::chord_line(across, down, width, angles));
                self.part(bounds, width, &Clip::chord(across, down, angles));
            }
        }
    }

    pub fn pie_slice(&mut self, bounds: Bounds, angles: [f32; 2], extent: Extent) {
        let [x0, y0, x1, y1] = bounds;
        let (across, down) = (x1 - x0, y1 - y0);
        match (Turn::of(angles), extent) {
            (Turn::Whole, _) => self.ellipse(bounds, extent),
            (Turn::Nothing, _) => {}
            (Turn::Part(angles), Extent::Filled) => {
                self.part(bounds, across + down, &Clip::pie(across, down, angles));
            }
            (Turn::Part(angles), Extent::Outline(width)) => {
                for angle in angles {
                    self.part(bounds, across + down + ONE, &Clip::pie_side(across, down, width, angle));
                }
                let middle = |low: At, high: At| whole((double(low + high - width) / 2.0).round());
                let (x, y) = (middle(x0, x1), middle(y0, y1));
                self.ellipse([x, y, x + width - ONE, y + width - ONE], Extent::Filled);
                self.part(bounds, width, &Clip::pie(across, down, angles));
            }
        }
    }
}

/// The part of a turn between two angles.
enum Turn {
    Whole,
    Nothing,
    /// Where the first is less than 360 degrees and the second less than a turn after it.
    Part([f32; 2]),
}

/// The angles so that `0 <= start < 360` and `start <= end <= start + 360`.
fn normalized([start, end]: [f32; 2]) -> [f32; 2] {
    if end - start >= 360.0 {
        return [0.0, 360.0];
    }
    let own = f64::from(start);
    let first: f32 = ((if start < 0.0 { 360.0 - (-own % 360.0) } else { own }) % 360.0).as_();
    let distance = if end < first { 360.0 - (f64::from(first - end) % 360.0) } else { f64::from(end - first) };
    [first, (f64::from(first) + distance % 360.0).as_()]
}

impl Turn {
    fn of(angles: [f32; 2]) -> Self {
        let [start, end] = normalized(angles);
        if same(start + 360.0, end) {
            Self::Whole
        } else if same(start, end) {
            Self::Nothing
        } else {
            Self::Part([start, end])
        }
    }
}

/// A quarter of an ellipse around `(0, 0)`, one point wide, on a grid with two steps for a pixel.
struct Quarter {
    x: At,
    y: At,
    last: (At, At),
    x_squared: At,
    y_squared: At,
    finished: bool,
}

impl Quarter {
    fn new(a: At, b: At) -> Self {
        let last = (odd(a), b);
        Self { x: a, y: odd(b), last, x_squared: a * a, y_squared: b * b, finished: a < ZERO || b < ZERO }
    }

    /// How far a point is from the curve.
    fn distance(&self, x: At, y: At) -> i64 {
        let off = self.x_squared * y * y + self.y_squared * x * x - self.x_squared * self.y_squared;
        off.0.wrapping_abs()
    }
}

impl Iterator for Quarter {
    type Item = (At, At);

    fn next(&mut self) -> Option<Self::Item> {
        if self.finished {
            return None;
        }
        let point = (self.x, self.y);
        if point == self.last {
            self.finished = true;
            return Some(point);
        }
        let (x, y) = point;
        let mut next = (x, y + TWO);
        if x > ONE {
            for other in [(x - TWO, y + TWO), (x - TWO, y)] {
                if self.distance(next.0, next.1) > self.distance(other.0, other.1) {
                    next = other;
                }
            }
        }
        (self.x, self.y) = next;
        Some(point)
    }
}

/// The rows of an ellipse, from the left to the right.
struct Rows {
    outer: Quarter,
    inner: Quarter,
    /// The next row on the outer curve, and where it starts on the inner one.
    next: Option<(At, At)>,
    left: At,
    leftmost: At,
    ready: Vec<(At, At, At)>,
}

impl Rows {
    fn new(a: At, b: At, width: At) -> Self {
        let mut outer = Quarter::new(a, b);
        let next = if width < ONE { None } else { outer.next() };
        let inset = TWO * (width - ONE);
        let leftmost = odd(a);
        Self { outer, inner: Quarter::new(a - inset, b - inset), next, left: leftmost, leftmost, ready: Vec::new() }
    }

    fn prepare(&mut self) -> Option<()> {
        let (right, y) = self.next?;
        self.next = self.outer.find(|(_, next)| *next > y);
        let mut left = self.left;
        self.left = loop {
            match self.inner.next() {
                Some((x, next)) if next <= y => left = x,
                Some((x, _)) => break x,
                None => break self.leftmost,
            }
        };
        let inner = if left == ZERO { TWO } else { left };
        let both = left > ZERO || left < right;
        for y in [y, -y].into_iter().skip(usize::from(y == ZERO)) {
            if both {
                self.ready.push((inner, y, right));
            }
            self.ready.push((-right, y, -left));
        }
        Some(())
    }
}

impl Iterator for Rows {
    type Item = (At, At, At);

    fn next(&mut self) -> Option<Self::Item> {
        if self.ready.is_empty() {
            self.prepare()?;
        }
        self.ready.pop()
    }
}

/// What cuts off parts of rows.
enum Clip {
    Nothing,
    /// Leaves where `a * x + b * y + c >= 0`.
    Side(f64, f64, f64),
    /// Leaves what both do.
    Both(Box<[Self; 2]>),
    /// Leaves what one of them does.
    Either(Box<[Self; 2]>),
}

/// The cosine and sine of an angle.
fn direction(angle: f32) -> (f64, f64) {
    let turned = f64::from(angle) * PI;
    let angle = turned / 180.0;
    (angle.cos(), angle.sin())
}

/// The sines of twice the angle.
fn sine_of_double(angle: f32) -> f64 {
    (f64::from(angle) * PI / 90.0).sin()
}

impl Clip {
    fn both(first: Self, second: Self) -> Self {
        Self::Both(Box::new([first, second]))
    }

    /// What two sides leave of an ellipse between angles this far apart.
    fn sides(first: Self, second: Self, distance: f32) -> Self {
        if distance < 180.0 { Self::both(first, second) } else { Self::Either(Box::new([first, second])) }
    }

    fn mirrored(self) -> Self {
        let mirror = |clips: [Self; 2]| Box::new(clips.map(Self::mirrored));
        match self {
            Self::Nothing => Self::Nothing,
            Self::Side(a, b, c) => Self::Side(b, a, c),
            Self::Both(clips) => Self::Both(mirror(*clips)),
            Self::Either(clips) => Self::Either(mirror(*clips)),
        }
    }

    /// An arc whose ends are at right angles to the curve.
    fn arc(a: At, b: At, [start, end]: [f32; 2]) -> Self {
        if a < b {
            return Self::arc(b, a, [90.0 - end, 90.0 - start]).mirrored();
        }
        let [start, end] = normalized([start, end]);
        if same(end, start + 360.0) {
            return Self::Nothing;
        }
        let (start_turn, end_turn) = (direction(start), direction(end));
        let foci = double(a * a - b * b);
        let first = Self::Side(double(-a) * start_turn.1, double(b) * start_turn.0, foci * sine_of_double(start) / 2.0);
        let second = Self::Side(double(a) * end_turn.1, double(-b) * end_turn.0, -foci * sine_of_double(end) / 2.0);
        let half = |angle: f32| whole((angle / 180.0).trunc().into());
        if start % 180.0 == 0.0 || end % 180.0 == 0.0 {
            Self::sides(first, second, end - start)
        } else if odd(half(start) + half(end)) == ONE {
            let upper = |angle: f32| Self::Side(0.0, if odd(half(angle)) == ZERO { 1.0 } else { -1.0 }, 0.0);
            let halves = [Self::both(upper(start), first), Self::both(upper(end), second)];
            Self::Either(Box::new(halves))
        } else {
            let upper = if end < 180.0 || end > 540.0 { 1.0 } else { -1.0 };
            let distance = end - start;
            Self::sides(Self::sides(first, second, distance), Self::Side(0.0, upper, 0.0), distance)
        }
    }

    /// The side of the line between the ends of an arc that the arc is on.
    fn chord_side(a: At, b: At, [start, end]: [f32; 2]) -> (f64, f64, f64) {
        let (start, end) = (direction(start), direction(end));
        let (left, right) = (double(a) * start.0, double(a) * end.0);
        let (top, bottom) = (double(b) * start.1, double(b) * end.1);
        let (across, down) = (bottom - top, left - right);
        let (first, second) = (across * left, down * top);
        (across, down, -(first + second))
    }

    fn chord(a: At, b: At, angles: [f32; 2]) -> Self {
        let (across, down, off) = Self::chord_side(a, b, angles);
        Self::Side(across, down, off)
    }

    fn chord_line(a: At, b: At, width: At, angles: [f32; 2]) -> Self {
        let (across, down, off) = Self::chord_side(a, b, angles);
        let whole = double(TWO * width) * length(across, down);
        let far = whole - off;
        Self::both(Self::Side(across, down, off), Self::Side(-across, -down, far))
    }

    /// The line from the middle to where an angle is.
    fn pie_side(a: At, b: At, width: At, angle: f32) -> Self {
        let (cosine, sine) = direction(angle);
        let (across, down) = (-(double(b) * sine), double(a) * cosine);
        let off = double(width) * length(across, down);
        let line = Self::both(Self::Side(across, down, off), Self::Side(-across, -down, off));
        Self::both(line, Self::Side(down, -across, 0.0))
    }

    fn pie(a: At, b: At, [start, end]: [f32; 2]) -> Self {
        let distance = end - start;
        let (start, end) = (direction(start), direction(end));
        let (left, right) = (double(a) * start.0, double(a) * end.0);
        let (top, bottom) = (double(b) * start.1, double(b) * end.1);
        let clip = Self::sides(Self::Side(-top, left, 0.0), Self::Side(bottom, -right, 0.0), distance);
        if distance < 90.0 {
            // Without spikes on the other side.
            Self::both(clip, Self::Side(left.midpoint(right), top.midpoint(bottom), 0.0))
        } else {
            clip
        }
    }

    /// The starts and ends of what is left of a row.
    fn clip(&self, mut left: At, y: At, mut right: At) -> Vec<(At, bool)> {
        const NEAR: f64 = 1e-9;
        let (parts, needed) = match self {
            Self::Nothing => return vec![(left, true), (right, false)],
            Self::Side(a, b, c) => {
                let level = b * double(y) + c;
                if a.abs() < NEAR {
                    return if level < -NEAR { Vec::new() } else { vec![(left, true), (right, false)] };
                }
                let cross = -level / a;
                let outside = |x: At| a * double(x) + b * double(y) + c < NEAR;
                if outside(left) {
                    left = whole(double(left).max(cross).round());
                }
                if outside(right) {
                    right = whole(double(right).min(cross).round());
                }
                return if left <= right { vec![(left, true), (right, false)] } else { Vec::new() };
            }
            Self::Both(parts) => (parts, 2),
            Self::Either(parts) => (parts, 1),
        };
        let mut events: Vec<(At, bool)> = parts.iter().flat_map(|part| part.clip(left, y, right)).collect();
        // Where one part ends and another starts, they overlap.
        events.sort_by_key(|(x, starts)| (*x, !starts));
        let mut open = 0_usize;
        events.retain(|(_, starts)| {
            if *starts {
                open = open.wrapping_add(1);
                open == needed
            } else {
                open = open.wrapping_sub(1);
                open == needed.wrapping_sub(1)
            }
        });
        events
    }
}
