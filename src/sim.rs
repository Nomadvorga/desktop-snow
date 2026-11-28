//! Snow that knows nothing about Windows: flake motion, snow piling up on
//! window tops, and a description of each frame for a renderer to draw: a
//! sheet of flake sprites, where each flake is, a strip of pixels per pile,
//! and which parts of the screen changed. Pixels are premultiplied BGRA.

use std::f32::consts::{PI, TAU};

struct Rng(u32);

impl Rng {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0
    }

    fn unit(&mut self) -> f32 {
        (self.next() >> 8) as f32 / (1u32 << 24) as f32
    }

    fn range(&mut self, low: f32, high: f32) -> f32 {
        low + (high - low) * self.unit()
    }
}

#[derive(Clone, Copy)]
struct Flake {
    x: f32,
    y: f32,
    /// 0 is far away (small, slow, faint), 1 is close.
    depth: f32,
    radius: f32,
    fall: f32,
    sway: f32,
    sway_rate: f32,
    phase: f32,
    /// Extra speed from the mouse, fading out over time. Clumps only use x.
    push_x: f32,
    push_y: f32,
}

impl Flake {
    /// A clump of `area` square pixels of pile snow, knocked loose at rest.
    fn clump(x: f32, y: f32, area: f32, scale: f32, rng: &mut Rng) -> Flake {
        Flake {
            x,
            y,
            depth: 1.0,
            radius: (area / (PI * PACK)).sqrt().clamp(SMALLEST * scale, LARGEST * scale),
            fall: 0.0,
            sway: rng.range(-25.0, 25.0) * scale,
            sway_rate: rng.range(1.0, 3.0),
            phase: rng.range(0.0, TAU),
            push_x: 0.0,
            push_y: 0.0,
        }
    }
}

/// A window on screen, in buffer pixels. `right` and `bottom` are exclusive.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowBox {
    pub id: usize,
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    /// Snow may settle on this window's top edge. Windows that only hide
    /// what is behind them (menus, tooltips) pass false.
    pub ledge: bool,
}

/// A pixel area. `right` and `bottom` are exclusive. Laid out like the
/// Win32 `RECT`, so a renderer can hand a slice of these straight to Windows.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    fn is_empty(&self) -> bool {
        self.right <= self.left || self.bottom <= self.top
    }

    fn touches(&self, other: &Rect) -> bool {
        self.left <= other.right
            && other.left <= self.right
            && self.top <= other.bottom
            && other.top <= self.bottom
    }

    fn around(&self, other: &Rect) -> Rect {
        Rect {
            left: self.left.min(other.left),
            top: self.top.min(other.top),
            right: self.right.max(other.right),
            bottom: self.bottom.max(other.bottom),
        }
    }
}

/// One flake to draw: `sprite` from the sheet, centred on `x`, `y` and
/// reaching `half` pixels to each side.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Dot {
    pub x: f32,
    pub y: f32,
    pub half: f32,
    pub sprite: u16,
}

/// Flake sizes on the sprite sheet, from the smallest to the largest radius.
const SIZES: usize = 25;
const SMALLEST: f32 = 0.8;
const LARGEST: f32 = 3.2;
/// Opacity of the smallest and the largest falling flake, and of clumps.
const FAINTEST: f32 = 0.4;
const CLEAREST: f32 = 0.95;
const CLUMP_ALPHA: f32 = 0.9;

/// Index of the sheet size closest to `radius`.
fn size_of_radius(radius: f32, scale: f32) -> usize {
    let along = (radius / scale - SMALLEST) / (LARGEST - SMALLEST);
    (along * (SIZES - 1) as f32).round().clamp(0.0, (SIZES - 1) as f32) as usize
}

fn radius_of_size(size: usize, scale: f32) -> f32 {
    (SMALLEST + (LARGEST - SMALLEST) * size as f32 / (SIZES - 1) as f32) * scale
}

/// Pixels from a sprite's centre to its edge: the disc, its soft rim, and a
/// clear pixel so that drawing between pixels never picks up a neighbour.
fn half_of_size(size: usize, scale: f32) -> i32 {
    (radius_of_size(size, scale) + 0.5).ceil() as i32 + 1
}

/// Every flake picture the renderer needs, drawn once: a row of falling
/// flakes, faint when small, and a row of clumps knocked off a pile.
pub struct Sprites {
    pub width: i32,
    pub height: i32,
    pub pixels: Vec<u32>,
    scale: f32,
    pitch: i32,
}

impl Sprites {
    /// How many sprites the sheet holds; `Dot::sprite` is below this.
    pub const COUNT: usize = 2 * SIZES;

    pub fn new(scale: f32) -> Sprites {
        let scale = scale.max(0.5);
        let pitch = 2 * half_of_size(SIZES - 1, scale);
        let width = pitch * SIZES as i32;
        let height = pitch * 2;
        let mut pixels = vec![0u32; (width * height) as usize];
        for row in 0..2 {
            for size in 0..SIZES {
                let radius = radius_of_size(size, scale);
                let along = size as f32 / (SIZES - 1) as f32;
                let alpha =
                    if row == 0 { FAINTEST + (CLEAREST - FAINTEST) * along } else { CLUMP_ALPHA };
                let centre_x = (size as i32 * pitch + pitch / 2) as f32;
                let centre_y = (row * pitch + pitch / 2) as f32;
                for y in row * pitch..(row + 1) * pitch {
                    for x in size as i32 * pitch..(size as i32 + 1) * pitch {
                        let dx = x as f32 + 0.5 - centre_x;
                        let dy = y as f32 + 0.5 - centre_y;
                        let cover = (radius + 0.5 - dx.hypot(dy)).clamp(0.0, 1.0);
                        pixels[(y * width + x) as usize] = white(cover * alpha);
                    }
                }
            }
        }
        Sprites { width, height, pixels, scale, pitch }
    }

    /// The part of the sheet that holds `sprite`.
    pub fn source(&self, sprite: u16) -> Rect {
        let size = sprite as usize % SIZES;
        let row = (sprite as usize / SIZES).min(1) as i32;
        let half = half_of_size(size, self.scale);
        let centre_x = size as i32 * self.pitch + self.pitch / 2;
        let centre_y = row * self.pitch + self.pitch / 2;
        Rect {
            left: centre_x - half,
            top: centre_y - half,
            right: centre_x + half,
            bottom: centre_y + half,
        }
    }
}

/// White with opacity `alpha` (0 to 1), premultiplied: every channel equals
/// alpha.
fn white(alpha: f32) -> u32 {
    (alpha * 255.0) as u32 * 0x0101_0101
}

/// What one frame looks like, filled in by `Snow::picture`. Keep the same
/// one from frame to frame: it remembers where the flakes were.
#[derive(Default)]
pub struct Picture {
    pub dots: Vec<Dot>,
    /// The only areas that differ from the frame before, unless
    /// `all_changed` says the whole screen may.
    pub changed: Vec<Rect>,
    pub all_changed: bool,
    /// Draw only one flake in this many; 0 and 1 draw them all. For finding
    /// out what a lighter snowfall would cost without waiting for one.
    pub one_in: usize,
    one_in_before: usize,
    boxes: Vec<Rect>,
    boxes_before: Vec<Rect>,
}

/// One pile's strip of pixels and where it goes on screen. The strip is
/// `width` wide, `Snow::strip_rows` high and ends on the window's top edge;
/// only the `spans` of it (start and end x on screen) are in view.
pub struct Strip<'a> {
    pub id: usize,
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub spans: &'a [(i32, i32)],
}

/// Snow lying on one window's top edge.
struct Pile {
    id: usize,
    left: i32,
    right: i32,
    top: i32,
    /// Snow depth in pixels for every column from `left` to `right`.
    heights: Vec<f32>,
    /// Parts of the edge no other window covers: start and end x.
    spans: Vec<(i32, i32)>,
    seen: bool,
    /// Columns whose depth changed since the strip was last painted: first
    /// and one past the last. Empty when the first is not below the second.
    stale: (usize, usize),
}

pub struct Snow {
    width: i32,
    height: i32,
    scale: f32,
    time: f32,
    rng: Rng,
    flakes: Vec<Flake>,
    /// Snow knocked off a pile, falling under gravity until it lands or leaves.
    loose: Vec<Flake>,
    piles: Vec<Pile>,
    /// Screen areas of the strip parts painted since the last picture.
    painted: Vec<Rect>,
    /// A pile came, went, moved or was covered differently since the last
    /// picture, or there has been no picture yet.
    rearranged: bool,
    spans_before: Vec<(i32, i32)>,
    /// Mouse position now and at the previous step, and its speed, smoothed
    /// so that it does not jump when the mouse moves a pixel in a short frame.
    cursor: Option<(f32, f32)>,
    cursor_before: Option<(f32, f32)>,
    cursor_speed: (f32, f32),
    /// How many flakes there should be; the list catches up over time.
    wanted: usize,
    /// Wind strength now, drifting towards `wind_wanted`. 1 is a breeze.
    wind: f32,
    wind_wanted: f32,
}

/// Screen area, in 96-dpi pixels, that holds one flake.
const AREA_PER_FLAKE: f32 = 7000.0;
const MAX_DENSITY: f32 = 10.0;
const MAX_STEP: f32 = 0.1;
/// How fast the wind follows a new setting, per second.
const WIND_CHANGE: f32 = 0.8;
/// Share of flakes crossing a window top that settle; the rest fall on in
/// front of the window so it never gets a snow-free shadow.
const LAND_CHANCE: f32 = 0.5;
/// Deepest a pile gets, in 96-dpi pixels.
const PILE_HEIGHT: f32 = 12.0;
/// Pile area one pixel of flake area turns into.
const PACK: f32 = 1.3;
const PILE_ALPHA: f32 = 0.94;
/// Steepest a pile's outline gets, in pixels of height per column.
const MAX_SLOPE: f32 = 0.6;
const MIN_LEDGE_WIDTH: f32 = 80.0;
const MAX_PILES: usize = 64;
const MAX_LOOSE: usize = 800;
const GRAVITY: f32 = 520.0;
const TERMINAL_FALL: f32 = 620.0;
/// How far from the mouse flakes feel it, in 96-dpi pixels.
const CURSOR_REACH: f32 = 70.0;
/// Outward push on a flake touching the mouse, in pixels per second squared.
const CURSOR_REPEL: f32 = 900.0;
/// How fast flakes next to a moving mouse pick up its speed, per second, and
/// the share of that speed they end up with.
const CURSOR_WAKE: f32 = 8.0;
const CURSOR_WAKE_SHARE: f32 = 0.6;
const PUSH_DECAY: f32 = 2.5;
const MAX_CURSOR_SPEED: f32 = 3000.0;
/// Seconds over which the mouse's speed is averaged.
const CURSOR_SPEED_MEMORY: f32 = 0.03;
/// Radius of the mouse as a snow brush, in 96-dpi pixels.
const BRUSH: f32 = 9.0;
/// Pile area, in 96-dpi square pixels, that makes one brushed-off clump.
const CLUMP_AREA: f32 = 16.0;
const MAX_BRUSH_STAMPS: f32 = 24.0;

impl Pile {
    /// Depth at which a column is full. Tapers at both ends and rolls a
    /// little along the edge so a full pile is not a flat bar.
    fn cap(&self, column: usize, scale: f32) -> f32 {
        let full = PILE_HEIGHT * scale;
        let from_end = column.min(self.heights.len() - 1 - column) as f32 + 1.0;
        let taper = (from_end / (full * 1.5)).min(1.0).sqrt();
        let along = column as f32 / scale;
        let offset = (self.id % 1024) as f32;
        let lumps = 0.78 + 0.14 * (along * 0.045 + offset).sin() + 0.08 * (along * 0.17).sin();
        full * taper * lumps
    }

    /// Column under `x`, if that part of the edge is uncovered.
    fn column(&self, x: f32) -> Option<usize> {
        let x = x.floor() as i32;
        self.spans
            .iter()
            .any(|&(start, end)| x >= start && x < end)
            .then(|| (x - self.left) as usize)
    }

    /// Column a flake at `x` lands in when it moves from `before` down to
    /// `after` and crosses the snow surface there.
    fn hit(&self, x: f32, before: f32, after: f32) -> Option<usize> {
        let top = self.top as f32;
        if before >= top || after < top - PILE_HEIGHT * 8.0 {
            return None;
        }
        let column = self.column(x)?;
        let surface = top - self.heights[column];
        (before < surface && after >= surface).then_some(column)
    }

    /// Notes that columns `first..end` need repainting.
    fn touch(&mut self, first: usize, end: usize) {
        let end = end.min(self.heights.len());
        if first >= end {
            return;
        }
        self.stale = if self.stale.0 < self.stale.1 {
            (self.stale.0.min(first), self.stale.1.max(end))
        } else {
            (first, end)
        };
    }

    fn has_room(&self, column: usize, scale: f32) -> bool {
        self.heights[column] + 0.05 < self.cap(column, scale)
    }

    /// Adds `area` square pixels of snow as a small mound around `column`.
    fn deposit(&mut self, column: usize, area: f32, scale: f32) {
        let reach = (5.0 * scale).round().max(1.0) as isize;
        let total = ((reach + 1) * (reach + 1)) as f32;
        for offset in -reach..=reach {
            let index = column as isize + offset;
            if index < 0 || index >= self.heights.len() as isize {
                continue;
            }
            let index = index as usize;
            let weight = (reach + 1 - offset.abs()) as f32 / total;
            let cap = self.cap(index, scale);
            self.heights[index] = (self.heights[index] + area * weight).min(cap);
        }

        // Snow steeper than MAX_SLOPE slides to the lower neighbour, which
        // rounds off peaks and fills narrow gaps.
        let first = (column as isize - 2 * reach).max(0) as usize;
        let last = (column + 2 * reach as usize).min(self.heights.len() - 1);
        self.touch(first, last + 1);
        for _ in 0..3 {
            for low in first..last {
                let step = self.heights[low + 1] - self.heights[low];
                if step.abs() <= MAX_SLOPE {
                    continue;
                }
                let (from, to) = if step > 0.0 { (low + 1, low) } else { (low, low + 1) };
                let room = (self.cap(to, scale) - self.heights[to]).max(0.0);
                let slide = ((step.abs() - MAX_SLOPE) / 2.0).min(room);
                self.heights[from] -= slide;
                self.heights[to] += slide;
            }
        }
    }

    /// Turns the visible snow into falling clumps and empties the pile.
    fn shed(&mut self, loose: &mut Vec<Flake>, rng: &mut Rng, scale: f32) {
        let stride = (3.0 * scale).round().max(2.0) as usize;
        let mut column = rng.next() as usize % stride;
        while column < self.heights.len() {
            let depth = self.heights[column];
            let x = (self.left + column as i32) as f32;
            if depth >= 1.0 && loose.len() < MAX_LOOSE && self.column(x).is_some() {
                let y = self.top as f32 - depth * rng.unit();
                let mut clump = Flake::clump(x + rng.unit(), y, depth * stride as f32, scale, rng);
                clump.fall = rng.range(0.0, 60.0) * scale;
                loose.push(clump);
            }
            column += stride;
        }
        self.heights.fill(0.0);
        self.touch(0, self.heights.len());
    }

    /// Knocks off the snow a round brush at `x`, `y` touches, and everything
    /// lying on top of it, as clumps thrown along `velocity`.
    fn brush(
        &mut self,
        (x, y): (f32, f32),
        velocity: (f32, f32),
        loose: &mut Vec<Flake>,
        rng: &mut Rng,
        scale: f32,
    ) {
        let radius = BRUSH * scale;
        let top = self.top as f32;
        if y - radius >= top || y + radius <= top - PILE_HEIGHT * scale {
            return;
        }
        let mut carried = 0.0;
        let mut throw = |area: f32, at: (f32, f32), rng: &mut Rng| {
            if loose.len() < MAX_LOOSE {
                let mut clump = Flake::clump(at.0, at.1, area, scale, rng);
                clump.fall = velocity.1 * 0.3 - rng.range(30.0, 140.0) * scale;
                clump.push_x = velocity.0 * 0.45 + rng.range(-50.0, 50.0) * scale;
                loose.push(clump);
            }
        };
        let mut last = (x, top);
        for pixel in (x - radius).floor() as i32..=(x + radius).ceil() as i32 {
            let Some(column) = self.column(pixel as f32) else { continue };
            let across = pixel as f32 + 0.5 - x;
            let inside = radius * radius - across * across;
            if inside <= 0.0 {
                continue;
            }
            let keep = (top - (y + inside.sqrt())).max(0.0);
            let depth = self.heights[column];
            if depth <= keep {
                continue;
            }
            self.heights[column] = keep;
            self.touch(column, column + 1);
            carried += depth - keep;
            last = (pixel as f32 + 0.5, top - (keep + depth) / 2.0);
            if carried >= CLUMP_AREA * scale * scale {
                throw(carried, last, rng);
                carried = 0.0;
            }
        }
        if carried >= 1.0 {
            throw(carried, last, rng);
        }
    }
}

/// Removes `from..to` from a list of spans.
fn cut(spans: &mut Vec<(i32, i32)>, from: i32, to: i32) {
    let mut index = 0;
    while index < spans.len() {
        let (start, end) = spans[index];
        if to <= start || from >= end {
            index += 1;
        } else if from <= start && to >= end {
            spans.remove(index);
        } else if from > start && to < end {
            spans[index] = (start, from);
            spans.insert(index + 1, (to, end));
            index += 2;
        } else {
            spans[index] = if from <= start { (to, end) } else { (start, from) };
            index += 1;
        }
    }
}

fn flake_count(width: i32, height: i32, scale: f32, density: f32) -> usize {
    let area = width.max(0) as f32 * height.max(0) as f32;
    (area * density.clamp(0.0, MAX_DENSITY) / (AREA_PER_FLAKE * scale * scale)) as usize
}

fn snow_area(flake: &Flake) -> f32 {
    PI * flake.radius * flake.radius * PACK
}

impl Snow {
    #[cfg(test)]
    fn new(width: i32, height: i32, scale: f32, seed: u32) -> Self {
        Snow::with_density(width, height, scale, seed, 1.0)
    }

    /// Snow already falling all over a `width` x `height` buffer. `scale` is
    /// the display scale (1 at 96 dpi); `density` 1 is the normal amount.
    pub fn with_density(width: i32, height: i32, scale: f32, seed: u32, density: f32) -> Self {
        let scale = scale.max(0.5);
        let count = flake_count(width, height, scale, density);
        let mut snow = Snow {
            width,
            height,
            scale,
            time: 0.0,
            rng: Rng(seed | 1),
            flakes: Vec::with_capacity(count),
            loose: Vec::with_capacity(MAX_LOOSE),
            piles: Vec::with_capacity(MAX_PILES),
            painted: Vec::with_capacity(MAX_PILES),
            rearranged: true,
            spans_before: Vec::with_capacity(8),
            cursor: None,
            cursor_before: None,
            cursor_speed: (0.0, 0.0),
            wanted: count,
            wind: 1.0,
            wind_wanted: 1.0,
        };
        for _ in 0..count {
            let mut flake = snow.spawn();
            flake.y = snow.rng.range(0.0, height as f32);
            snow.flakes.push(flake);
        }
        snow
    }

    fn spawn(&mut self) -> Flake {
        let rng = &mut self.rng;
        let depth = rng.unit() * rng.unit();
        let radius = (SMALLEST + (LARGEST - SMALLEST) * depth) * self.scale;
        Flake {
            x: rng.range(0.0, self.width as f32),
            y: -radius - rng.range(1.0, 40.0) * self.scale,
            depth,
            radius,
            fall: (28.0 + 80.0 * depth) * self.scale * rng.range(0.85, 1.15),
            sway: rng.range(8.0, 28.0) * self.scale,
            sway_rate: rng.range(0.5, 1.6),
            phase: rng.range(0.0, TAU),
            push_x: 0.0,
            push_y: 0.0,
        }
    }

    /// Changes how much snow falls; 1 is the normal amount. New flakes come
    /// in from the top and surplus ones are not replaced when they land or
    /// leave, so the change takes a little while, as in real weather.
    pub fn set_density(&mut self, density: f32) {
        self.wanted = flake_count(self.width, self.height, self.scale, density);
        let height = self.height as f32;
        while self.flakes.len() < self.wanted {
            let mut flake = self.spawn();
            flake.y -= self.rng.range(0.0, height);
            self.flakes.push(flake);
        }
    }

    /// Changes the wind: 0 is still air, 1 a breeze, 8 a gale.
    pub fn set_wind(&mut self, strength: f32) {
        self.wind_wanted = strength.clamp(0.0, 10.0);
    }

    /// Drops all lying snow at once.
    pub fn shake(&mut self) {
        for pile in &mut self.piles {
            pile.shed(&mut self.loose, &mut self.rng, self.scale);
        }
    }

    /// Tells the snow where the mouse is, in buffer pixels. Flakes swerve
    /// around it and follow it when it moves; moving it through a pile
    /// brushes the snow off.
    pub fn set_cursor(&mut self, x: f32, y: f32) {
        self.cursor = (x.is_finite() && y.is_finite()).then_some((x, y));
    }

    /// Tells the snow where the windows are, front-most first. Snow settles
    /// on the uncovered parts of their top edges; a window that moved,
    /// changed size or went away drops its snow.
    pub fn set_windows(&mut self, windows: &[WindowBox]) {
        let reach = (PILE_HEIGHT * self.scale).ceil() as i32;
        let min_width = (MIN_LEDGE_WIDTH * self.scale) as i32;
        for pile in &mut self.piles {
            pile.seen = false;
        }

        for (order, window) in windows.iter().enumerate() {
            let fits = window.ledge
                && window.right - window.left >= min_width
                && window.top >= reach
                && window.top < self.height
                && window.right > 0
                && window.left < self.width;
            if !fits {
                continue;
            }
            let index = match self.piles.iter().position(|pile| pile.id == window.id) {
                Some(index) => index,
                None if self.piles.len() < MAX_PILES => {
                    let columns = (window.right - window.left) as usize;
                    self.piles.push(Pile {
                        id: window.id,
                        left: window.left,
                        right: window.right,
                        top: window.top,
                        heights: vec![0.0; columns],
                        spans: Vec::with_capacity(4),
                        seen: false,
                        stale: (0, columns),
                    });
                    self.rearranged = true;
                    self.piles.len() - 1
                }
                None => continue,
            };
            let pile = &mut self.piles[index];
            if pile.seen {
                continue;
            }
            if (pile.left, pile.right, pile.top) != (window.left, window.right, window.top) {
                pile.shed(&mut self.loose, &mut self.rng, self.scale);
                pile.left = window.left;
                pile.right = window.right;
                pile.top = window.top;
                pile.heights.resize((window.right - window.left) as usize, 0.0);
                pile.stale = (0, pile.heights.len());
                self.rearranged = true;
            }
            pile.seen = true;
            self.spans_before.clear();
            self.spans_before.extend_from_slice(&pile.spans);
            pile.spans.clear();
            pile.spans.push((window.left.max(0), window.right.min(self.width)));
            for front in &windows[..order] {
                if front.top < window.top && front.bottom > window.top - reach {
                    cut(&mut pile.spans, front.left, front.right);
                }
            }
            self.rearranged |= pile.spans != self.spans_before;
        }

        let mut index = 0;
        while index < self.piles.len() {
            if self.piles[index].seen {
                index += 1;
            } else {
                self.piles[index].shed(&mut self.loose, &mut self.rng, self.scale);
                self.piles.swap_remove(index);
                self.rearranged = true;
            }
        }
    }

    /// Advances the snow by `dt` seconds.
    pub fn step(&mut self, dt: f32) {
        let dt = dt.clamp(0.0, MAX_STEP);
        self.time += dt;
        let time = self.time;
        let scale = self.scale;
        self.wind += (self.wind_wanted - self.wind) * (WIND_CHANGE * dt).min(1.0);
        let gusts = 18.0 * (time * 0.13).sin() + 9.0 * (time * 0.31 + 1.0).sin();
        let wind = gusts * self.wind * scale;
        let width = self.width as f32;
        let height = self.height as f32;

        let cursor = self.cursor;
        let cursor_from = self.cursor_before.or(cursor);
        self.cursor_before = cursor;
        if let (Some(now), Some(from)) = (cursor, cursor_from) {
            if dt > 0.0 {
                let limit = MAX_CURSOR_SPEED * scale;
                let follow = 1.0 - (-dt / CURSOR_SPEED_MEMORY).exp();
                let speed_x = ((now.0 - from.0) / dt).clamp(-limit, limit);
                let speed_y = ((now.1 - from.1) / dt).clamp(-limit, limit);
                self.cursor_speed.0 += (speed_x - self.cursor_speed.0) * follow;
                self.cursor_speed.1 += (speed_y - self.cursor_speed.1) * follow;
            }
            self.brush_along(from, now, self.cursor_speed);
        } else {
            self.cursor_speed = (0.0, 0.0);
        }
        let cursor_speed = self.cursor_speed;
        let reach = CURSOR_REACH * scale;
        let fade = (-PUSH_DECAY * dt).exp();

        let mut index = 0;
        while index < self.flakes.len() {
            let mut flake = self.flakes[index];
            let before = flake.y;
            if let Some((cursor_x, cursor_y)) = cursor {
                let (away_x, away_y) = (flake.x - cursor_x, flake.y - cursor_y);
                let distance = (away_x * away_x + away_y * away_y).sqrt().max(1.0);
                if distance < reach {
                    let near = (1.0 - distance / reach) * (1.0 - distance / reach);
                    let follow = (CURSOR_WAKE * near * dt).min(1.0);
                    let repel = CURSOR_REPEL * scale * near * dt / distance;
                    flake.push_x += (cursor_speed.0 * CURSOR_WAKE_SHARE - flake.push_x) * follow
                        + away_x * repel;
                    flake.push_y += (cursor_speed.1 * CURSOR_WAKE_SHARE - flake.push_y) * follow
                        + away_y * repel;
                }
            }
            flake.push_x *= fade;
            flake.push_y *= fade;
            flake.y += (flake.fall + flake.push_y) * dt;
            let sway = flake.sway * (flake.phase + time * flake.sway_rate).sin();
            flake.x += (wind * (0.5 + flake.depth) + sway + flake.push_x) * dt;
            let margin = flake.radius + 2.0;
            if flake.x < -margin {
                flake.x += width + 2.0 * margin;
            } else if flake.x > width + margin {
                flake.x -= width + 2.0 * margin;
            }

            let mut gone = flake.y - margin > height;
            if !gone {
                for pile in &mut self.piles {
                    let Some(column) = pile.hit(flake.x, before, flake.y) else { continue };
                    if pile.has_room(column, scale) && self.rng.unit() < LAND_CHANCE {
                        pile.deposit(column, snow_area(&flake), scale);
                        gone = true;
                        break;
                    }
                }
            }
            if gone && self.flakes.len() > self.wanted {
                // The flake swapped into this slot still needs its step.
                self.flakes.swap_remove(index);
                continue;
            }
            self.flakes[index] = if gone { self.spawn() } else { flake };
            index += 1;
        }

        let mut index = 0;
        while index < self.loose.len() {
            let mut flake = self.loose[index];
            let before = flake.y;
            flake.fall = (flake.fall + GRAVITY * scale * dt).min(TERMINAL_FALL * scale);
            flake.y += flake.fall * dt;
            flake.push_x *= fade;
            let sway = flake.sway * (flake.phase + time * flake.sway_rate).sin();
            flake.x += (sway + flake.push_x) * dt;

            let margin = flake.radius + 2.0;
            let mut gone =
                flake.y - margin > height || flake.x < -margin || flake.x > width + margin;
            if !gone {
                for pile in &mut self.piles {
                    let Some(column) = pile.hit(flake.x, before, flake.y) else { continue };
                    if pile.has_room(column, scale) {
                        pile.deposit(column, snow_area(&flake), scale);
                        gone = true;
                        break;
                    }
                }
            }
            if gone {
                self.loose.swap_remove(index);
            } else {
                self.loose[index] = flake;
                index += 1;
            }
        }
    }

    /// Brushes every pile along the mouse's path since the last step.
    fn brush_along(&mut self, from: (f32, f32), to: (f32, f32), speed: (f32, f32)) {
        let (move_x, move_y) = (to.0 - from.0, to.1 - from.1);
        let distance = (move_x * move_x + move_y * move_y).sqrt();
        // A mouse at rest brushes nothing, so snow can settle around it.
        if distance < 0.5 {
            return;
        }
        let stamps = (distance / (BRUSH * self.scale)).ceil().clamp(1.0, MAX_BRUSH_STAMPS);
        for stamp in 1..=stamps as u32 {
            let along = stamp as f32 / stamps;
            let at = (from.0 + move_x * along, from.1 + move_y * along);
            for pile in &mut self.piles {
                pile.brush(at, speed, &mut self.loose, &mut self.rng, self.scale);
            }
        }
    }

    /// Height of every pile strip in pixels.
    pub fn strip_rows(&self) -> i32 {
        (PILE_HEIGHT * self.scale).ceil() as i32 + 1
    }

    pub fn strip_count(&self) -> usize {
        self.piles.len()
    }

    pub fn strip(&self, index: usize) -> Strip<'_> {
        let pile = &self.piles[index];
        Strip {
            id: pile.id,
            left: pile.left,
            top: pile.top - self.strip_rows(),
            width: pile.right - pile.left,
            spans: &pile.spans,
        }
    }

    /// Paints the columns of a strip that changed since they were last
    /// painted into `pixels`, top row first, and returns the first of them
    /// and how many there are. None if the strip is up to date. A new or
    /// resized pile's strip is painted whole.
    pub fn paint_strip(&mut self, index: usize, pixels: &mut Vec<u32>) -> Option<(i32, i32)> {
        let rows = self.strip_rows();
        let pile = &mut self.piles[index];
        let (first, end) = (pile.stale.0, pile.stale.1.min(pile.heights.len()));
        pile.stale = (0, 0);
        if first >= end {
            return None;
        }
        let columns = end - first;
        pixels.clear();
        pixels.resize(columns * rows as usize, 0);
        for (offset, &depth) in pile.heights[first..end].iter().enumerate() {
            if depth <= 0.0 {
                continue;
            }
            let whole = (depth.floor() as i32).min(rows);
            for row in rows - whole..rows {
                pixels[row as usize * columns + offset] = white(PILE_ALPHA);
            }
            // The topmost pixel is as see-through as the column's leftover
            // fraction, which keeps the outline smooth.
            let above = rows - whole - 1;
            if above >= 0 {
                pixels[above as usize * columns + offset] =
                    white(PILE_ALPHA * (depth - whole as f32));
            }
        }
        let left = pile.left + first as i32;
        let top = pile.top - rows;
        self.painted.push(Rect { left, top, right: left + columns as i32, bottom: pile.top });
        Some((first as i32, columns as i32))
    }

    /// Marks every strip as needing paint, for a renderer that lost its
    /// copies.
    pub fn repaint_strips(&mut self) {
        for pile in &mut self.piles {
            pile.touch(0, pile.heights.len());
        }
        self.rearranged = true;
    }

    /// Describes the frame to draw now. Call it once per drawn frame, after
    /// painting the strips.
    pub fn picture(&mut self, picture: &mut Picture) {
        std::mem::swap(&mut picture.boxes, &mut picture.boxes_before);
        picture.boxes.clear();
        picture.dots.clear();
        picture.changed.clear();
        let one_in = picture.one_in.max(1);
        picture.all_changed = self.rearranged || one_in != picture.one_in_before;
        picture.one_in_before = one_in;
        self.rearranged = false;

        let screen = Rect { left: 0, top: 0, right: self.width, bottom: self.height };
        let clip = |area: Rect| Rect {
            left: area.left.clamp(0, screen.right),
            top: area.top.clamp(0, screen.bottom),
            right: area.right.clamp(0, screen.right),
            bottom: area.bottom.clamp(0, screen.bottom),
        };
        let mut place = 0;
        for (row, flakes) in [&self.flakes, &self.loose].into_iter().enumerate() {
            for flake in flakes {
                place += 1;
                if (place - 1) % one_in != 0 {
                    continue;
                }
                let size = size_of_radius(flake.radius, self.scale);
                let half = half_of_size(size, self.scale) as f32;
                let area = clip(Rect {
                    left: (flake.x - half).floor() as i32,
                    top: (flake.y - half).floor() as i32,
                    right: (flake.x + half).ceil() as i32,
                    bottom: (flake.y + half).ceil() as i32,
                });
                picture.boxes.push(area);
                if !area.is_empty() {
                    let sprite = (row * SIZES + size) as u16;
                    picture.dots.push(Dot { x: flake.x, y: flake.y, half, sprite });
                }
            }
        }

        // A flake usually keeps its place in the list, so where it was and
        // where it is now mostly make one small area.
        let count = picture.boxes.len().max(picture.boxes_before.len());
        for index in 0..count {
            let now = picture.boxes.get(index).copied().unwrap_or_default();
            let before = picture.boxes_before.get(index).copied().unwrap_or_default();
            match (now.is_empty(), before.is_empty()) {
                (true, true) => {}
                (false, true) => picture.changed.push(now),
                (true, false) => picture.changed.push(before),
                (false, false) if now.touches(&before) => picture.changed.push(now.around(&before)),
                (false, false) => picture.changed.extend([now, before]),
            }
        }
        for area in self.painted.drain(..) {
            let area = clip(area);
            if !area.is_empty() {
                picture.changed.push(area);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DT: f32 = 0.033;

    fn run(width: i32, height: i32, scale: f32, frames: usize) -> Snow {
        let mut snow = Snow::new(width, height, scale, 12345);
        for _ in 0..frames {
            snow.step(DT);
        }
        snow
    }

    /// Draws frames the way a renderer is meant to: it keeps a copy of every
    /// pile strip, repaints only the columns it is told to, and lays the
    /// strips' visible spans and then the flake sprites over a clear screen.
    struct Screen {
        width: i32,
        height: i32,
        sheet: Sprites,
        picture: Picture,
        /// Pile id, width and pixels of each strip.
        strips: Vec<(usize, i32, Vec<u32>)>,
        paint: Vec<u32>,
        pixels: Vec<u32>,
    }

    impl Screen {
        fn new(width: i32, height: i32, scale: f32) -> Screen {
            Screen {
                width,
                height,
                sheet: Sprites::new(scale),
                picture: Picture::default(),
                strips: Vec::new(),
                paint: Vec::new(),
                pixels: vec![0; (width * height) as usize],
            }
        }

        fn over(&mut self, x: i32, y: i32, colour: u32) {
            if x < 0 || y < 0 || x >= self.width || y >= self.height {
                return;
            }
            let under = &mut self.pixels[(y * self.width + x) as usize];
            let rest = 255 - (colour >> 24);
            let mut mixed = 0;
            for shift in [0, 8, 16, 24] {
                let channel = (colour >> shift & 255) + (*under >> shift & 255) * rest / 255;
                mixed |= channel.min(255) << shift;
            }
            *under = mixed;
        }

        /// Sheet colour at a point between pixels, as a smooth sampler sees it.
        fn sample(&self, x: f32, y: f32) -> u32 {
            let (x, y) = (x - 0.5, y - 0.5);
            let (left, top) = (x.floor(), y.floor());
            let mut alpha = 0.0;
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let (column, row) = (left as i32 + dx, top as i32 + dy);
                if column < 0 || row < 0 || column >= self.sheet.width || row >= self.sheet.height {
                    continue;
                }
                let weight_x = if dx == 0 { 1.0 - (x - left) } else { x - left };
                let weight_y = if dy == 0 { 1.0 - (y - top) } else { y - top };
                let texel = self.sheet.pixels[(row * self.sheet.width + column) as usize];
                alpha += (texel >> 24) as f32 * weight_x * weight_y;
            }
            alpha.round() as u32 * 0x0101_0101
        }

        fn draw(&mut self, snow: &mut Snow) {
            let rows = snow.strip_rows();
            let mut kept = Vec::new();
            for index in 0..snow.strip_count() {
                let strip = snow.strip(index);
                let (id, width) = (strip.id, strip.width);
                let old = self.strips.iter().position(|&(known, ..)| known == id);
                let mut entry = old.map(|old| self.strips.swap_remove(old));
                if entry.as_ref().is_some_and(|&(_, known, _)| known != width) {
                    entry = None;
                }
                let fresh = entry.is_none();
                // Rubbish, as a new texture holds, so a missed repaint shows.
                let mut entry =
                    entry.unwrap_or_else(|| (id, width, vec![0x1234_5678; (width * rows) as usize]));
                if let Some((first, columns)) = snow.paint_strip(index, &mut self.paint) {
                    assert!(!fresh || (first, columns) == (0, width), "new strip painted in part");
                    assert_eq!(self.paint.len(), (columns * rows) as usize);
                    for row in 0..rows {
                        for column in 0..columns {
                            entry.2[(row * width + first + column) as usize] =
                                self.paint[(row * columns + column) as usize];
                        }
                    }
                } else {
                    assert!(!fresh, "new strip not painted");
                }
                kept.push(entry);
            }
            self.strips = kept;
            snow.picture(&mut self.picture);

            self.pixels.fill(0);
            for index in 0..snow.strip_count() {
                let strip = snow.strip(index);
                let (left, top, width) = (strip.left, strip.top, strip.width);
                let spans = strip.spans.to_vec();
                let pixels = self.strips[index].2.clone();
                for (start, end) in spans {
                    for row in 0..rows {
                        for x in start..end {
                            self.over(x, top + row, pixels[(row * width + x - left) as usize]);
                        }
                    }
                }
            }
            for dot in self.picture.dots.clone() {
                let source = self.sheet.source(dot.sprite);
                assert_eq!((source.right - source.left) as f32, dot.half * 2.0);
                assert_eq!((source.bottom - source.top) as f32, dot.half * 2.0);
                let (left, top) = (dot.x - dot.half, dot.y - dot.half);
                for y in top.floor() as i32..(dot.y + dot.half).ceil() as i32 {
                    for x in left.floor() as i32..(dot.x + dot.half).ceil() as i32 {
                        let colour = self.sample(
                            source.left as f32 + x as f32 + 0.5 - left,
                            source.top as f32 + y as f32 + 0.5 - top,
                        );
                        self.over(x, y, colour);
                    }
                }
            }
        }
    }

    fn window(id: usize, left: i32, top: i32, right: i32, bottom: i32) -> WindowBox {
        WindowBox { id, left, top, right, bottom, ledge: true }
    }

    /// 640 x 360 snow that has fallen on `windows` for `frames` frames.
    fn settle(windows: &[WindowBox], frames: usize) -> Snow {
        let mut snow = Snow::new(640, 360, 1.0, 4242);
        snow.set_windows(windows);
        for _ in 0..frames {
            snow.step(DT);
        }
        snow
    }

    fn pile_area(snow: &Snow) -> f32 {
        snow.piles.iter().flat_map(|pile| &pile.heights).sum()
    }

    #[test]
    fn flake_count_follows_area_and_scale() {
        assert_eq!(Snow::new(1920, 1080, 1.0, 1).flakes.len(), 296);
        assert_eq!(Snow::new(3840, 2160, 2.0, 1).flakes.len(), 296);
        assert_eq!(Snow::new(0, 0, 1.0, 1).flakes.len(), 0);
    }

    #[test]
    fn draws_visible_premultiplied_white() {
        let mut snow = run(640, 360, 1.0, 50);
        let mut screen = Screen::new(640, 360, 1.0);
        screen.draw(&mut snow);
        assert!(screen.picture.dots.len() > 15);
        let lit: Vec<u32> = screen.pixels.iter().copied().filter(|&pixel| pixel != 0).collect();
        assert!(lit.len() > 50, "only {} lit pixels", lit.len());
        for pixel in lit {
            let alpha = pixel >> 24;
            assert_eq!(pixel, alpha * 0x0101_0101);
        }
    }

    #[test]
    fn sprite_sheet_holds_every_flake_size_with_a_clear_rim() {
        for scale in [1.0, 1.25, 1.5, 2.0, 3.0] {
            let sheet = Sprites::new(scale);
            assert_eq!(sheet.pixels.len(), (sheet.width * sheet.height) as usize);
            let at = |x: i32, y: i32| sheet.pixels[(y * sheet.width + x) as usize] >> 24;
            let mut lit = 0;
            for sprite in 0..2 * SIZES as u16 {
                let source = sheet.source(sprite);
                assert!(source.left >= 0 && source.top >= 0, "{source:?}");
                assert!(source.right <= sheet.width && source.bottom <= sheet.height, "{source:?}");
                for x in source.left..source.right {
                    assert_eq!(at(x, source.top) + at(x, source.bottom - 1), 0);
                }
                for y in source.top..source.bottom {
                    assert_eq!(at(source.left, y) + at(source.right - 1, y), 0);
                }
                let middle = at((source.left + source.right) / 2, (source.top + source.bottom) / 2);
                assert!(middle > 40, "sprite {sprite} at scale {scale} is {middle} in the middle");
                lit += (source.top..source.bottom)
                    .flat_map(|y| (source.left..source.right).map(move |x| (x, y)))
                    .filter(|&(x, y)| at(x, y) > 0)
                    .count();
            }
            // Nothing is drawn outside the areas the sprites are taken from.
            assert_eq!(lit, sheet.pixels.iter().filter(|&&pixel| pixel != 0).count());
        }
    }

    #[test]
    fn a_flake_looks_as_big_and_as_clear_as_it_is() {
        let snow = Snow::new(640, 360, 2.0, 3);
        let sheet = Sprites::new(2.0);
        for flake in &snow.flakes {
            let size = size_of_radius(flake.radius, 2.0);
            assert!((radius_of_size(size, 2.0) - flake.radius).abs() <= 0.11);
            let source = sheet.source(size as u16);
            let x = (source.left + source.right) / 2;
            let y = (source.top + source.bottom) / 2;
            let alpha = (sheet.pixels[(y * sheet.width + x) as usize] >> 24) as f32 / 255.0;
            let meant = FAINTEST + (CLEAREST - FAINTEST) * flake.depth;
            assert!((alpha - meant).abs() < 0.03, "{alpha} drawn, {meant} meant");
        }
    }

    /// Checks that the frame `screen` draws next differs from its last one
    /// only where the picture says it does.
    fn draw_and_check_changes(screen: &mut Screen, snow: &mut Snow) -> bool {
        let before = screen.pixels.clone();
        screen.draw(snow);
        if screen.picture.all_changed {
            return true;
        }
        let mut may_change = vec![false; before.len()];
        for area in &screen.picture.changed {
            assert!(!area.is_empty(), "{area:?}");
            assert!(area.left >= 0 && area.top >= 0, "{area:?}");
            assert!(area.right <= screen.width && area.bottom <= screen.height, "{area:?}");
            for y in area.top..area.bottom {
                let row = (y * screen.width) as usize;
                may_change[row + area.left as usize..row + area.right as usize].fill(true);
            }
        }
        for (index, (old, new)) in before.iter().zip(&screen.pixels).enumerate() {
            let (x, y) = (index as i32 % screen.width, index as i32 / screen.width);
            assert!(old == new || may_change[index], "pixel {x},{y} changed unannounced");
        }
        false
    }

    #[test]
    fn changed_areas_cover_every_difference_between_frames() {
        for (scale, dt) in [(1.0, DT), (1.5, 1.0 / 300.0)] {
            let mut snow = Snow::with_density(640, 360, scale, 99, 3.0);
            let mut screen = Screen::new(640, 360, scale);
            // The second round draws every third flake only.
            screen.picture.one_in = if scale == 1.0 { 1 } else { 3 };
            let mut whole_frames = 0;
            let mut small = 0;
            for frame in 0..1500 {
                let shift = frame / 500 * 30;
                if frame % 100 == 0 {
                    snow.set_windows(&[
                        window(3, 300, 150, 420, 330),
                        window(1, 100 + shift, 200, 500 + shift, 300),
                        window(2, 0, 320, 640, 360),
                    ]);
                }
                if frame == 800 {
                    snow.shake();
                }
                if frame == 1200 {
                    snow.set_density(0.5);
                }
                // A mouse that sweeps along the lower pile now and then.
                let sweep = (frame % 400) as f32;
                snow.set_cursor(sweep * 4.0 - 200.0, 316.0);
                snow.step(dt);
                if draw_and_check_changes(&mut screen, &mut snow) {
                    whole_frames += 1;
                } else {
                    let area: i32 = screen
                        .picture
                        .changed
                        .iter()
                        .map(|area| (area.right - area.left) * (area.bottom - area.top))
                        .sum();
                    small += usize::from(area < 640 * 360 / 3);
                }
            }
            // The first frame and the two window moves.
            assert_eq!(whole_frames, 3);
            assert!(small > 1400, "only {small} frames changed a small part of the screen");
        }
    }

    #[test]
    fn drawing_one_flake_in_a_few_starts_with_a_whole_frame() {
        let mut snow = Snow::with_density(640, 360, 1.0, 99, 3.0);
        let mut screen = Screen::new(640, 360, 1.0);
        screen.draw(&mut snow);
        let all = screen.picture.dots.len();
        snow.step(DT);
        screen.draw(&mut snow);
        assert!(!screen.picture.all_changed);

        screen.picture.one_in = 4;
        snow.step(DT);
        screen.draw(&mut snow);
        assert!(screen.picture.all_changed);
        let some = screen.picture.dots.len();
        assert!(some * 3 < all && some * 5 > all, "{some} of {all} flakes drawn");
        snow.step(DT);
        screen.draw(&mut snow);
        assert!(!screen.picture.all_changed);
        assert!(screen.picture.changed.len() <= some * 2);
    }

    #[test]
    fn a_strip_is_repainted_only_where_snow_changed() {
        let mut snow = settle(&[window(1, 100, 200, 500, 300)], 2000);
        let mut paint = Vec::new();
        assert_eq!(snow.paint_strip(0, &mut paint), Some((0, 400)));
        assert_eq!(paint.len(), 400 * snow.strip_rows() as usize);
        assert_eq!(snow.paint_strip(0, &mut paint), None);

        snow.piles[0].deposit(200, 20.0, 1.0);
        let (first, columns) = snow.paint_strip(0, &mut paint).unwrap();
        assert!(first <= 195 && first + columns > 205, "{first} + {columns}");
        assert!(columns < 40, "{columns} columns repainted for one flake");

        snow.repaint_strips();
        assert_eq!(snow.paint_strip(0, &mut paint), Some((0, 400)));
    }

    #[test]
    fn snow_piles_up_the_same_at_any_frame_rate() {
        let mut areas = Vec::new();
        for rate in [30.0, 300.0] {
            let mut snow = Snow::new(640, 360, 1.0, 4242);
            snow.set_windows(&[window(1, 100, 200, 500, 300)]);
            for _ in 0..(20.0 * rate) as usize {
                snow.step(1.0 / rate);
            }
            areas.push(pile_area(&snow));
        }
        assert!(areas[0] > 150.0, "{areas:?}");
        assert!((areas[0] - areas[1]).abs() < areas[0] * 0.3, "{areas:?}");
    }

    #[test]
    fn a_slow_mouse_brushes_the_same_at_any_frame_rate() {
        let swept = |snow: &Snow| snow.piles[0].heights[60..190].iter().sum::<f32>();
        let mut left = Vec::new();
        // 150 pixels a second for one second. Seen 300 times a second, the
        // mouse moves a whole pixel in one frame and stands still the next.
        for (rate, pixels) in [(30, 5.0), (300, 0.5)] {
            let mut snow = settle(&[window(1, 100, 200, 500, 300)], 5000);
            let before = swept(&snow);
            for frame in 0..rate {
                snow.set_cursor(150.0 + (frame as f32 * pixels).floor(), 197.0);
                snow.step(1.0 / rate as f32);
            }
            // Thrown about as fast as the mouse went, not as fast as one
            // pixel in one short frame would be.
            assert!(snow.loose.iter().all(|flake| flake.push_x.abs() < 150.0));
            // A slow sweep throws the snow just ahead, so part of it has
            // come down on the edge again.
            let after = swept(&snow);
            assert!(after < before * 0.85, "{before} lying before the sweep, {after} after");
            left.push(after / before);
        }
        assert!((left[0] - left[1]).abs() < 0.2, "{left:?}");
    }

    #[test]
    fn flakes_keep_falling_and_stay_near_the_screen() {
        let snow = run(640, 360, 1.0, 5000);
        for flake in &snow.flakes {
            assert!(flake.x >= -10.0 && flake.x <= 650.0, "x = {}", flake.x);
            assert!(flake.y >= -60.0 && flake.y <= 370.0, "y = {}", flake.y);
        }
        let top = snow.flakes.iter().filter(|flake| flake.y < 180.0).count();
        let share = top as f32 / snow.flakes.len() as f32;
        assert!((0.25..0.75).contains(&share), "top half holds {share}");
    }

    #[test]
    fn tiny_and_odd_sizes_do_not_panic() {
        for (width, height) in [(1, 1), (3, 200), (200, 3), (97, 89)] {
            let mut snow = Snow::new(width, height, 1.0, 7);
            let flake = snow.spawn();
            snow.flakes.push(flake);
            let mut screen = Screen::new(width, height, 1.0);
            for round in 0..3000 {
                if round % 100 == 0 {
                    let shift = round / 100;
                    snow.set_windows(&[window(1, -40 + shift, height / 2, width + 40, height)]);
                }
                snow.step(0.05);
                draw_and_check_changes(&mut screen, &mut snow);
            }
        }
    }

    #[test]
    fn long_pauses_do_not_teleport_flakes() {
        let mut snow = Snow::new(640, 360, 1.0, 9);
        snow.step(DT);
        let before: Vec<f32> = snow.flakes.iter().map(|flake| flake.y).collect();
        snow.step(3600.0);
        for (flake, old) in snow.flakes.iter().zip(before) {
            assert!(flake.y - old <= 130.0 * MAX_STEP + 0.01 || flake.y < 0.0);
        }
    }

    #[test]
    fn cut_removes_ranges_from_spans() {
        let mut spans = vec![(0, 100)];
        cut(&mut spans, 40, 60);
        assert_eq!(spans, [(0, 40), (60, 100)]);
        cut(&mut spans, -5, 10);
        assert_eq!(spans, [(10, 40), (60, 100)]);
        cut(&mut spans, 30, 70);
        assert_eq!(spans, [(10, 30), (70, 100)]);
        cut(&mut spans, 100, 200);
        assert_eq!(spans, [(10, 30), (70, 100)]);
        cut(&mut spans, 0, 35);
        assert_eq!(spans, [(70, 100)]);
        cut(&mut spans, 0, 500);
        assert!(spans.is_empty());
    }

    #[test]
    fn snow_settles_on_a_window_top_and_stops_at_the_cap() {
        let mut snow = settle(&[window(1, 100, 200, 500, 300)], 4000);
        let mut screen = Screen::new(640, 360, 1.0);
        screen.draw(&mut snow);
        let pixels = &screen.pixels;
        let pile = &snow.piles[0];
        let filled = pile.heights.iter().filter(|&&depth| depth > 1.0).count();
        assert!(filled > 300, "only {filled} of 400 columns hold snow");
        for (column, &depth) in pile.heights.iter().enumerate() {
            assert!(depth <= pile.cap(column, 1.0) + 0.001);
            assert!(depth <= PILE_HEIGHT);
        }
        // The row just above the window top shows the pile, the row at the
        // top itself belongs to the window and stays clear of pile pixels.
        let above = &pixels[199 * 640 + 100..199 * 640 + 500];
        let solid = (PILE_ALPHA * 255.0) as u32;
        assert!(above.iter().filter(|&&pixel| pixel >> 24 == solid).count() > 300);
    }

    #[test]
    fn pile_grows_slowly_enough_to_watch() {
        let snow = settle(&[window(1, 100, 200, 500, 300)], 300);
        let deepest = snow.piles[0].heights.iter().copied().fold(0.0, f32::max);
        assert!(deepest > 0.0, "nothing landed in ten seconds");
        assert!(deepest < PILE_HEIGHT * 0.6, "pile is {deepest} deep after ten seconds");
    }

    #[test]
    fn snow_still_falls_in_front_of_windows() {
        let snow = settle(&[window(1, 0, 100, 640, 360)], 3000);
        let below = snow.flakes.iter().filter(|flake| flake.y > 120.0).count();
        assert!(below > snow.flakes.len() / 4, "only {below} flakes below the window top");
    }

    #[test]
    fn a_window_in_front_hides_part_of_the_edge() {
        let back = window(1, 100, 200, 500, 300);
        let front = window(2, 250, 150, 350, 320);
        let snow = settle(&[front, back], 3000);
        let pile = snow.piles.iter().find(|pile| pile.id == 1).unwrap();
        assert_eq!(pile.spans, [(100, 250), (350, 500)]);
        assert!(pile.heights[160..240].iter().all(|&depth| depth == 0.0));
        assert!(pile.heights[20..140].iter().any(|&depth| depth > 1.0));
        // The front window sits above and gets its own pile.
        let front_pile = snow.piles.iter().find(|pile| pile.id == 2).unwrap();
        assert_eq!(front_pile.spans, [(250, 350)]);
    }

    #[test]
    fn windows_that_cannot_hold_snow_get_no_pile() {
        let mut snow = Snow::new(640, 360, 1.0, 1);
        snow.set_windows(&[
            window(1, 0, 0, 640, 360),
            window(2, 0, 5, 640, 360),
            window(3, 100, 200, 150, 300),
            window(4, 700, 200, 900, 300),
            window(5, 100, 400, 500, 500),
            WindowBox { ledge: false, ..window(6, 100, 200, 500, 300) },
        ]);
        assert!(snow.piles.is_empty());
    }

    #[test]
    fn moving_a_window_drops_its_snow() {
        let mut snow = settle(&[window(1, 100, 100, 500, 150)], 4000);
        let lying = pile_area(&snow);
        assert!(lying > 1000.0, "pile area {lying}");

        snow.set_windows(&[window(1, 300, 240, 700, 290)]);
        assert_eq!(pile_area(&snow), 0.0);
        assert!(snow.loose.len() > 50, "only {} clumps", snow.loose.len());
        let pile = &snow.piles[0];
        assert_eq!((pile.left, pile.top, pile.spans.as_slice()), (300, 240, &[(300, 640)][..]));

        for _ in 0..200 {
            snow.step(DT);
        }
        assert!(snow.loose.is_empty(), "{} clumps never came down", snow.loose.len());
        // Clumps that fell onto the window's new place landed there.
        assert!(snow.piles[0].heights[..200].iter().any(|&depth| depth > 2.0));
    }

    #[test]
    fn closing_a_window_drops_its_snow_and_forgets_the_pile() {
        let mut snow = settle(&[window(1, 100, 100, 500, 150)], 4000);
        snow.set_windows(&[]);
        assert!(snow.piles.is_empty());
        assert!(snow.loose.len() > 50);
        assert!(snow.loose.len() <= MAX_LOOSE);
        for _ in 0..200 {
            snow.step(DT);
        }
        assert!(snow.loose.is_empty());
    }

    fn loose_area(snow: &Snow) -> f32 {
        snow.loose.iter().map(|flake| PI * flake.radius * flake.radius * PACK).sum()
    }

    /// Flakes within `radius` of a point, summed over `frames` frames.
    fn crowd(snow: &mut Snow, at: (f32, f32), radius: f32, frames: usize) -> usize {
        let mut total = 0;
        for _ in 0..frames {
            snow.step(DT);
            total += snow
                .flakes
                .iter()
                .filter(|flake| (flake.x - at.0).hypot(flake.y - at.1) < radius)
                .count();
        }
        total
    }

    #[test]
    fn flakes_swerve_around_a_resting_mouse() {
        let at = (320.0, 180.0);
        let mut calm = Snow::new(640, 360, 1.0, 77);
        let without = crowd(&mut calm, at, 25.0, 3000);

        let mut snow = Snow::new(640, 360, 1.0, 77);
        snow.set_cursor(at.0, at.1);
        let with = crowd(&mut snow, at, 25.0, 3000);
        assert!(without > 200, "baseline is only {without}");
        assert!(with * 4 < without, "{with} flake sightings near the mouse, {without} without it");
    }

    #[test]
    fn a_moving_mouse_drags_flakes_along_and_the_push_fades() {
        let mut snow = Snow::new(640, 360, 1.0, 5);
        // Sweep right along the middle, fast.
        for frame in 0..20 {
            snow.set_cursor(20.0 + frame as f32 * 30.0, 180.0);
            snow.step(DT);
        }
        let pushed: Vec<f32> = snow.flakes.iter().map(|flake| flake.push_x).collect();
        let rightward = pushed.iter().filter(|&&push| push > 20.0).count();
        let leftward = pushed.iter().filter(|&&push| push < -20.0).count();
        assert!(rightward >= 3 && rightward > leftward * 2, "{rightward} right, {leftward} left");
        let limit = MAX_CURSOR_SPEED;
        assert!(snow.flakes.iter().all(|flake| flake.push_x.abs() < limit && flake.x.is_finite()));

        snow.set_cursor(-5000.0, -5000.0);
        for _ in 0..150 {
            snow.step(DT);
        }
        assert!(snow.flakes.iter().all(|flake| flake.push_x.abs() < 1.0 && flake.push_y.abs() < 1.0));
    }

    #[test]
    fn moving_the_mouse_through_a_pile_brushes_it_off() {
        let mut snow = settle(&[window(1, 100, 200, 500, 300)], 5000);
        let before = pile_area(&snow);
        let untouched: Vec<f32> = snow.piles[0].heights[230..].to_vec();
        assert!(snow.piles[0].heights[60..190].iter().all(|&depth| depth > 1.0));

        // Sweep along the edge from x 150 to 300, just above the window top.
        snow.set_cursor(150.0, 197.0);
        snow.step(0.0);
        snow.set_cursor(300.0, 197.0);
        snow.step(DT);
        let pile = &snow.piles[0];
        // Under the brush centre nothing above the brush's bottom survives.
        assert!(pile.heights[50..200].iter().all(|&depth| depth <= 0.001), "{:?}", &pile.heights[50..200]);
        let kept = pile.heights[230..].iter().zip(&untouched).all(|(now, was)| now >= was);
        assert!(kept, "snow away from the path was lost");
        let removed = before - pile_area(&snow);
        let flying = loose_area(&snow);
        assert!(removed > 800.0, "only {removed} brushed off");
        assert!((flying - removed).abs() < removed * 0.25, "{removed} removed, {flying} flying");
        // Thrown the way the mouse went.
        let thrown_right = snow.loose.iter().filter(|flake| flake.push_x > 0.0).count();
        assert!(thrown_right * 10 > snow.loose.len() * 9);

        for _ in 0..300 {
            snow.step(DT);
        }
        assert!(snow.loose.is_empty());
    }

    #[test]
    fn a_resting_mouse_brushes_nothing_and_keeps_a_clear_spot() {
        let mut snow = Snow::new(640, 360, 1.0, 4242);
        snow.set_windows(&[window(1, 100, 200, 500, 300)]);
        snow.set_cursor(300.0, 196.0);
        for _ in 0..5000 {
            snow.step(DT);
        }
        assert!(snow.loose.is_empty());
        // Flakes swerve around the mouse, so it stays clear underneath like
        // under an umbrella, and snow settles on both sides of it.
        let heights = &snow.piles[0].heights;
        assert!(heights[195..205].iter().all(|&depth| depth == 0.0));
        assert!(heights[20..120].iter().sum::<f32>() > 300.0);
        assert!(heights[280..380].iter().sum::<f32>() > 300.0);
    }

    #[test]
    fn a_mouse_inside_the_window_or_high_above_leaves_the_pile_alone() {
        for y in [150.0, 215.0, 290.0] {
            let mut snow = settle(&[window(1, 100, 200, 500, 300)], 3000);
            let before = pile_area(&snow);
            snow.set_cursor(120.0, y);
            snow.step(0.0);
            snow.set_cursor(480.0, y);
            snow.step(0.0);
            assert_eq!(pile_area(&snow), before, "mouse at y {y}");
            assert!(snow.loose.is_empty());
        }
    }

    #[test]
    fn more_snow_arrives_from_the_top_and_less_snow_thins_out() {
        let mut snow = Snow::new(640, 360, 1.0, 21);
        snow.step(DT);
        let normal = snow.flakes.len();

        snow.set_density(4.0);
        let heavy = snow.flakes.len();
        assert_eq!(heavy, flake_count(640, 360, 1.0, 4.0));
        assert!(heavy > normal * 3);
        // The newcomers start above the screen instead of popping up on it.
        assert!(snow.flakes[normal..].iter().all(|flake| flake.y < 0.0));
        for _ in 0..600 {
            snow.step(DT);
        }
        let on_screen = snow.flakes.iter().filter(|flake| flake.y > 0.0).count();
        assert!(on_screen > normal * 3, "{on_screen} of {heavy} flakes on screen");

        snow.set_density(0.5);
        assert_eq!(snow.flakes.len(), heavy, "flakes vanished at once");
        for _ in 0..1500 {
            snow.step(DT);
        }
        assert_eq!(snow.flakes.len(), normal / 2);
    }

    #[test]
    fn starts_with_the_asked_density() {
        let light = Snow::with_density(1920, 1080, 1.0, 1, 0.4);
        assert_eq!(light.flakes.len(), 118);
        assert!(light.flakes.iter().filter(|flake| flake.y > 0.0).count() > 100);
        assert_eq!(Snow::with_density(1920, 1080, 1.0, 1, -3.0).flakes.len(), 0);
        assert_eq!(Snow::with_density(1920, 1080, 1.0, 1, 1e9).flakes.len(), 2962);
    }

    /// Average sideways speed of the flakes over `frames` frames.
    fn drift(snow: &mut Snow, frames: usize) -> f32 {
        let mut total = 0.0;
        for _ in 0..frames {
            let before: Vec<(f32, f32)> = snow.flakes.iter().map(|flake| (flake.x, flake.y)).collect();
            snow.step(DT);
            for (flake, (x, y)) in snow.flakes.iter().zip(before) {
                // Skip flakes that wrapped around or started over.
                if (flake.x - x).abs() < 100.0 && flake.y > y {
                    total += (flake.x - x).abs() / DT;
                }
            }
        }
        total / (frames * snow.flakes.len()) as f32
    }

    #[test]
    fn wind_setting_changes_how_far_flakes_drift() {
        let mut speeds = Vec::new();
        for strength in [0.0, 1.0, 8.0] {
            let mut snow = Snow::new(640, 360, 1.0, 33);
            snow.set_wind(strength);
            // Let the wind reach its new strength first.
            for _ in 0..300 {
                snow.step(DT);
            }
            speeds.push(drift(&mut snow, 600));
        }
        assert!(speeds[0] < speeds[1] && speeds[1] * 3.0 < speeds[2], "{speeds:?}");
    }

    #[test]
    fn wind_changes_gradually() {
        let mut snow = Snow::new(640, 360, 1.0, 33);
        snow.set_wind(5.0);
        snow.step(DT);
        assert!(snow.wind < 1.2, "wind jumped to {}", snow.wind);
        for _ in 0..300 {
            snow.step(DT);
        }
        assert!((snow.wind - 5.0).abs() < 0.05, "wind is {}", snow.wind);
    }

    #[test]
    fn shake_drops_all_lying_snow() {
        let boxes = [window(1, 100, 100, 500, 150), window(2, 0, 300, 640, 360)];
        let mut snow = settle(&boxes, 4000);
        assert!(pile_area(&snow) > 1000.0);
        snow.shake();
        assert_eq!(pile_area(&snow), 0.0);
        assert_eq!(snow.piles.len(), 2);
        assert!(snow.loose.len() > 100);
        for _ in 0..300 {
            snow.step(DT);
        }
        assert!(snow.loose.is_empty());
        // What fell from the upper window landed on the lower one.
        let lower = snow.piles.iter().find(|pile| pile.id == 2).unwrap();
        assert!(lower.heights[100..500].iter().sum::<f32>() > 500.0);
    }

    #[test]
    fn a_still_window_keeps_its_snow_across_updates() {
        let boxes = [window(1, 100, 200, 500, 300)];
        let mut snow = settle(&boxes, 2000);
        let lying = pile_area(&snow);
        snow.set_windows(&boxes);
        assert_eq!(pile_area(&snow), lying);
        assert!(snow.loose.is_empty());
    }
}
