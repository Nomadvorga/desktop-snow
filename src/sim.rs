//! Snow that knows nothing about Windows: flake motion, snow piling up on
//! window tops, and drawing into a premultiplied BGRA pixel buffer.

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
    alpha: f32,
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
            radius: (area / (PI * PACK)).sqrt().clamp(0.8 * scale, 3.2 * scale),
            fall: 0.0,
            sway: rng.range(-25.0, 25.0) * scale,
            sway_rate: rng.range(1.0, 3.0),
            phase: rng.range(0.0, TAU),
            alpha: 0.9,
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
    /// Pile areas drawn by the last frame: x0, y0, x1, y1.
    drawn: Vec<(i32, i32, i32, i32)>,
    /// Mouse position now and at the previous step.
    cursor: Option<(f32, f32)>,
    cursor_before: Option<(f32, f32)>,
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
            drawn: Vec::with_capacity(MAX_PILES * 2),
            cursor: None,
            cursor_before: None,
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
        let radius = (0.8 + 2.4 * depth) * self.scale;
        Flake {
            x: rng.range(0.0, self.width as f32),
            y: -radius - rng.range(1.0, 40.0) * self.scale,
            depth,
            radius,
            fall: (28.0 + 80.0 * depth) * self.scale * rng.range(0.85, 1.15),
            sway: rng.range(8.0, 28.0) * self.scale,
            sway_rate: rng.range(0.5, 1.6),
            phase: rng.range(0.0, TAU),
            alpha: 0.4 + 0.55 * depth,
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
                    self.piles.push(Pile {
                        id: window.id,
                        left: window.left,
                        right: window.right,
                        top: window.top,
                        heights: vec![0.0; (window.right - window.left) as usize],
                        spans: Vec::with_capacity(4),
                        seen: false,
                    });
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
            }
            pile.seen = true;
            pile.spans.clear();
            pile.spans.push((window.left.max(0), window.right.min(self.width)));
            for front in &windows[..order] {
                if front.top < window.top && front.bottom > window.top - reach {
                    cut(&mut pile.spans, front.left, front.right);
                }
            }
        }

        let mut index = 0;
        while index < self.piles.len() {
            if self.piles[index].seen {
                index += 1;
            } else {
                self.piles[index].shed(&mut self.loose, &mut self.rng, self.scale);
                self.piles.swap_remove(index);
            }
        }
    }

    /// Advances the snow by `dt` seconds and redraws it. `pixels` is
    /// `width * height` premultiplied BGRA, top row first, and must be the
    /// buffer the previous call drew into (or all zero).
    pub fn frame(&mut self, pixels: &mut [u32], dt: f32) {
        self.erase(pixels);
        self.step(dt);
        self.draw(pixels);
    }

    pub fn erase(&self, pixels: &mut [u32]) {
        for flake in self.flakes.iter().chain(&self.loose) {
            self.clear(pixels, self.bounds(flake));
        }
        for &area in &self.drawn {
            self.clear(pixels, area);
        }
    }

    fn clear(&self, pixels: &mut [u32], (x0, y0, x1, y1): (i32, i32, i32, i32)) {
        for y in y0..y1 {
            let row = (y * self.width) as usize;
            pixels[row + x0 as usize..row + x1 as usize].fill(0);
        }
    }

    fn step(&mut self, dt: f32) {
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
        let mut cursor_speed = (0.0, 0.0);
        if let (Some(now), Some(from)) = (cursor, cursor_from) {
            if dt > 0.0 {
                let limit = MAX_CURSOR_SPEED * scale;
                cursor_speed.0 = ((now.0 - from.0) / dt).clamp(-limit, limit);
                cursor_speed.1 = ((now.1 - from.1) / dt).clamp(-limit, limit);
            }
            self.brush_along(from, now, cursor_speed);
        }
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

    fn draw(&mut self, pixels: &mut [u32]) {
        let reach = (PILE_HEIGHT * self.scale).ceil() as i32 + 1;
        self.drawn.clear();
        for pile in &self.piles {
            let top = pile.top;
            for &(start, end) in &pile.spans {
                self.drawn.push((start, (top - reach).max(0), end, top));
                for x in start..end {
                    let depth = pile.heights[(x - pile.left) as usize];
                    if depth <= 0.0 {
                        continue;
                    }
                    let whole = depth.floor() as i32;
                    for y in (top - whole).max(0)..top {
                        put(pixels, self.width, x, y, PILE_ALPHA);
                    }
                    // The topmost pixel is as see-through as the column's
                    // leftover fraction, which keeps the outline smooth.
                    let above = top - whole - 1;
                    if above >= 0 {
                        put(pixels, self.width, x, above, PILE_ALPHA * (depth - whole as f32));
                    }
                }
            }
        }

        for flake in self.flakes.iter().chain(&self.loose) {
            let (x0, y0, x1, y1) = self.bounds(flake);
            for y in y0..y1 {
                let dy = y as f32 + 0.5 - flake.y;
                for x in x0..x1 {
                    let dx = x as f32 + 0.5 - flake.x;
                    let distance = (dx * dx + dy * dy).sqrt();
                    let cover = (flake.radius + 0.5 - distance).clamp(0.0, 1.0);
                    put(pixels, self.width, x, y, cover * flake.alpha);
                }
            }
        }
    }

    /// Pixel box a flake can touch, clipped to the buffer: x0, y0, x1, y1.
    fn bounds(&self, flake: &Flake) -> (i32, i32, i32, i32) {
        let reach = flake.radius + 1.0;
        let x0 = ((flake.x - reach).floor() as i32).clamp(0, self.width);
        let x1 = ((flake.x + reach).ceil() as i32).clamp(0, self.width);
        let y0 = ((flake.y - reach).floor() as i32).clamp(0, self.height);
        let y1 = ((flake.y + reach).ceil() as i32).clamp(0, self.height);
        (x0, y0, x1.max(x0), y1.max(y0))
    }
}

/// Lays white with opacity `alpha` (0 to 1) over a pixel, keeping whatever is
/// more opaque. White premultiplied: every channel equals alpha.
fn put(pixels: &mut [u32], width: i32, x: i32, y: i32, alpha: f32) {
    let alpha = (alpha * 255.0) as u32;
    let pixel = &mut pixels[(y * width + x) as usize];
    if alpha > *pixel >> 24 {
        *pixel = alpha * 0x0101_0101;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DT: f32 = 0.033;

    fn run(width: i32, height: i32, scale: f32, frames: usize) -> (Snow, Vec<u32>) {
        let mut snow = Snow::new(width, height, scale, 12345);
        let mut pixels = vec![0u32; (width * height) as usize];
        for _ in 0..frames {
            snow.frame(&mut pixels, DT);
        }
        (snow, pixels)
    }

    fn window(id: usize, left: i32, top: i32, right: i32, bottom: i32) -> WindowBox {
        WindowBox { id, left, top, right, bottom, ledge: true }
    }

    /// 640 x 360 snow that has fallen on `windows` for `frames` frames.
    fn settle(windows: &[WindowBox], frames: usize) -> (Snow, Vec<u32>) {
        let mut snow = Snow::new(640, 360, 1.0, 4242);
        let mut pixels = vec![0u32; 640 * 360];
        snow.set_windows(windows);
        for _ in 0..frames {
            snow.frame(&mut pixels, DT);
        }
        (snow, pixels)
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
        let (_, pixels) = run(640, 360, 1.0, 50);
        let lit: Vec<u32> = pixels.iter().copied().filter(|&pixel| pixel != 0).collect();
        assert!(lit.len() > 50, "only {} lit pixels", lit.len());
        for pixel in lit {
            let alpha = pixel >> 24;
            assert_eq!(pixel, alpha * 0x0101_0101);
        }
    }

    #[test]
    fn erase_leaves_nothing_behind() {
        let (snow, mut pixels) = run(640, 360, 1.5, 2000);
        snow.erase(&mut pixels);
        assert!(pixels.iter().all(|&pixel| pixel == 0));
    }

    #[test]
    fn flakes_keep_falling_and_stay_near_the_screen() {
        let (snow, _) = run(640, 360, 1.0, 5000);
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
            let mut pixels = vec![0u32; (width * height) as usize];
            for round in 0..3000 {
                if round % 100 == 0 {
                    let shift = round / 100;
                    snow.set_windows(&[window(1, -40 + shift, height / 2, width + 40, height)]);
                }
                snow.frame(&mut pixels, 0.05);
            }
        }
    }

    #[test]
    fn long_pauses_do_not_teleport_flakes() {
        let mut snow = Snow::new(640, 360, 1.0, 9);
        let mut pixels = vec![0u32; 640 * 360];
        snow.frame(&mut pixels, DT);
        let before: Vec<f32> = snow.flakes.iter().map(|flake| flake.y).collect();
        snow.frame(&mut pixels, 3600.0);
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
        let (snow, pixels) = settle(&[window(1, 100, 200, 500, 300)], 4000);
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
        let (snow, _) = settle(&[window(1, 100, 200, 500, 300)], 300);
        let deepest = snow.piles[0].heights.iter().copied().fold(0.0, f32::max);
        assert!(deepest > 0.0, "nothing landed in ten seconds");
        assert!(deepest < PILE_HEIGHT * 0.6, "pile is {deepest} deep after ten seconds");
    }

    #[test]
    fn snow_still_falls_in_front_of_windows() {
        let (snow, _) = settle(&[window(1, 0, 100, 640, 360)], 3000);
        let below = snow.flakes.iter().filter(|flake| flake.y > 120.0).count();
        assert!(below > snow.flakes.len() / 4, "only {below} flakes below the window top");
    }

    #[test]
    fn a_window_in_front_hides_part_of_the_edge() {
        let back = window(1, 100, 200, 500, 300);
        let front = window(2, 250, 150, 350, 320);
        let (snow, _) = settle(&[front, back], 3000);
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
        let (mut snow, mut pixels) = settle(&[window(1, 100, 100, 500, 150)], 4000);
        let lying = pile_area(&snow);
        assert!(lying > 1000.0, "pile area {lying}");

        snow.set_windows(&[window(1, 300, 240, 700, 290)]);
        assert_eq!(pile_area(&snow), 0.0);
        assert!(snow.loose.len() > 50, "only {} clumps", snow.loose.len());
        let pile = &snow.piles[0];
        assert_eq!((pile.left, pile.top, pile.spans.as_slice()), (300, 240, &[(300, 640)][..]));

        for _ in 0..200 {
            snow.frame(&mut pixels, DT);
        }
        assert!(snow.loose.is_empty(), "{} clumps never came down", snow.loose.len());
        // Clumps that fell onto the window's new place landed there.
        assert!(snow.piles[0].heights[..200].iter().any(|&depth| depth > 2.0));
        snow.erase(&mut pixels);
        assert!(pixels.iter().all(|&pixel| pixel == 0));
    }

    #[test]
    fn closing_a_window_drops_its_snow_and_forgets_the_pile() {
        let (mut snow, mut pixels) = settle(&[window(1, 100, 100, 500, 150)], 4000);
        snow.set_windows(&[]);
        assert!(snow.piles.is_empty());
        assert!(snow.loose.len() > 50);
        assert!(snow.loose.len() <= MAX_LOOSE);
        for _ in 0..200 {
            snow.frame(&mut pixels, DT);
        }
        assert!(snow.loose.is_empty());
        snow.erase(&mut pixels);
        assert!(pixels.iter().all(|&pixel| pixel == 0));
    }

    fn loose_area(snow: &Snow) -> f32 {
        snow.loose.iter().map(|flake| PI * flake.radius * flake.radius * PACK).sum()
    }

    /// Flakes within `radius` of a point, summed over `frames` frames.
    fn crowd(snow: &mut Snow, pixels: &mut [u32], at: (f32, f32), radius: f32, frames: usize) -> usize {
        let mut total = 0;
        for _ in 0..frames {
            snow.frame(pixels, DT);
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
        let mut pixels = vec![0u32; 640 * 360];
        let mut calm = Snow::new(640, 360, 1.0, 77);
        let without = crowd(&mut calm, &mut pixels, at, 25.0, 3000);

        let mut pixels = vec![0u32; 640 * 360];
        let mut snow = Snow::new(640, 360, 1.0, 77);
        snow.set_cursor(at.0, at.1);
        let with = crowd(&mut snow, &mut pixels, at, 25.0, 3000);
        assert!(without > 200, "baseline is only {without}");
        assert!(with * 4 < without, "{with} flake sightings near the mouse, {without} without it");
    }

    #[test]
    fn a_moving_mouse_drags_flakes_along_and_the_push_fades() {
        let mut snow = Snow::new(640, 360, 1.0, 5);
        let mut pixels = vec![0u32; 640 * 360];
        // Sweep right along the middle, fast.
        for frame in 0..20 {
            snow.set_cursor(20.0 + frame as f32 * 30.0, 180.0);
            snow.frame(&mut pixels, DT);
        }
        let pushed: Vec<f32> = snow.flakes.iter().map(|flake| flake.push_x).collect();
        let rightward = pushed.iter().filter(|&&push| push > 20.0).count();
        let leftward = pushed.iter().filter(|&&push| push < -20.0).count();
        assert!(rightward >= 3 && rightward > leftward * 2, "{rightward} right, {leftward} left");
        let limit = MAX_CURSOR_SPEED;
        assert!(snow.flakes.iter().all(|flake| flake.push_x.abs() < limit && flake.x.is_finite()));

        snow.set_cursor(-5000.0, -5000.0);
        for _ in 0..150 {
            snow.frame(&mut pixels, DT);
        }
        assert!(snow.flakes.iter().all(|flake| flake.push_x.abs() < 1.0 && flake.push_y.abs() < 1.0));
    }

    #[test]
    fn moving_the_mouse_through_a_pile_brushes_it_off() {
        let (mut snow, mut pixels) = settle(&[window(1, 100, 200, 500, 300)], 5000);
        let before = pile_area(&snow);
        let untouched: Vec<f32> = snow.piles[0].heights[230..].to_vec();
        assert!(snow.piles[0].heights[60..190].iter().all(|&depth| depth > 1.0));

        // Sweep along the edge from x 150 to 300, just above the window top.
        // Stepping by hand skips drawing, so start from a clean buffer.
        snow.erase(&mut pixels);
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
            snow.frame(&mut pixels, DT);
        }
        assert!(snow.loose.is_empty());
        snow.erase(&mut pixels);
        assert!(pixels.iter().all(|&pixel| pixel == 0));
    }

    #[test]
    fn a_resting_mouse_brushes_nothing_and_keeps_a_clear_spot() {
        let mut snow = Snow::new(640, 360, 1.0, 4242);
        let mut pixels = vec![0u32; 640 * 360];
        snow.set_windows(&[window(1, 100, 200, 500, 300)]);
        snow.set_cursor(300.0, 196.0);
        for _ in 0..5000 {
            snow.frame(&mut pixels, DT);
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
            let (mut snow, _) = settle(&[window(1, 100, 200, 500, 300)], 3000);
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
        let mut pixels = vec![0u32; 640 * 360];
        snow.frame(&mut pixels, DT);
        let normal = snow.flakes.len();

        snow.set_density(4.0);
        let heavy = snow.flakes.len();
        assert_eq!(heavy, flake_count(640, 360, 1.0, 4.0));
        assert!(heavy > normal * 3);
        // The newcomers start above the screen instead of popping up on it.
        assert!(snow.flakes[normal..].iter().all(|flake| flake.y < 0.0));
        for _ in 0..600 {
            snow.frame(&mut pixels, DT);
        }
        let on_screen = snow.flakes.iter().filter(|flake| flake.y > 0.0).count();
        assert!(on_screen > normal * 3, "{on_screen} of {heavy} flakes on screen");

        snow.set_density(0.5);
        assert_eq!(snow.flakes.len(), heavy, "flakes vanished at once");
        for _ in 0..1500 {
            snow.frame(&mut pixels, DT);
        }
        assert_eq!(snow.flakes.len(), normal / 2);
        snow.erase(&mut pixels);
        assert!(pixels.iter().all(|&pixel| pixel == 0));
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
    fn drift(snow: &mut Snow, pixels: &mut [u32], frames: usize) -> f32 {
        let mut total = 0.0;
        for _ in 0..frames {
            let before: Vec<(f32, f32)> = snow.flakes.iter().map(|flake| (flake.x, flake.y)).collect();
            snow.frame(pixels, DT);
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
        let mut pixels = vec![0u32; 640 * 360];
        let mut speeds = Vec::new();
        for strength in [0.0, 1.0, 8.0] {
            let mut snow = Snow::new(640, 360, 1.0, 33);
            snow.set_wind(strength);
            snow.erase(&mut pixels);
            // Let the wind reach its new strength first.
            for _ in 0..300 {
                snow.frame(&mut pixels, DT);
            }
            speeds.push(drift(&mut snow, &mut pixels, 600));
            snow.erase(&mut pixels);
        }
        assert!(speeds[0] < speeds[1] && speeds[1] * 3.0 < speeds[2], "{speeds:?}");
    }

    #[test]
    fn wind_changes_gradually() {
        let mut snow = Snow::new(640, 360, 1.0, 33);
        let mut pixels = vec![0u32; 640 * 360];
        snow.set_wind(5.0);
        snow.frame(&mut pixels, DT);
        assert!(snow.wind < 1.2, "wind jumped to {}", snow.wind);
        for _ in 0..300 {
            snow.frame(&mut pixels, DT);
        }
        assert!((snow.wind - 5.0).abs() < 0.05, "wind is {}", snow.wind);
    }

    #[test]
    fn shake_drops_all_lying_snow() {
        let boxes = [window(1, 100, 100, 500, 150), window(2, 0, 300, 640, 360)];
        let (mut snow, mut pixels) = settle(&boxes, 4000);
        assert!(pile_area(&snow) > 1000.0);
        snow.shake();
        assert_eq!(pile_area(&snow), 0.0);
        assert_eq!(snow.piles.len(), 2);
        assert!(snow.loose.len() > 100);
        for _ in 0..300 {
            snow.frame(&mut pixels, DT);
        }
        assert!(snow.loose.is_empty());
        // What fell from the upper window landed on the lower one.
        let lower = snow.piles.iter().find(|pile| pile.id == 2).unwrap();
        assert!(lower.heights[100..500].iter().sum::<f32>() > 500.0);
    }

    #[test]
    fn a_still_window_keeps_its_snow_across_updates() {
        let boxes = [window(1, 100, 200, 500, 300)];
        let (mut snow, _) = settle(&boxes, 2000);
        let lying = pile_area(&snow);
        snow.set_windows(&boxes);
        assert_eq!(pile_area(&snow), lying);
        assert!(snow.loose.is_empty());
    }
}
