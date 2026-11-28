//! Snow that knows nothing about Windows: flake motion and drawing into a
//! premultiplied BGRA pixel buffer.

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
}

pub struct Snow {
    width: i32,
    height: i32,
    scale: f32,
    time: f32,
    rng: Rng,
    flakes: Vec<Flake>,
}

/// Screen area, in 96-dpi pixels, that holds one flake.
const AREA_PER_FLAKE: f32 = 7000.0;
const MAX_STEP: f32 = 0.1;

impl Snow {
    pub fn new(width: i32, height: i32, scale: f32, seed: u32) -> Self {
        let scale = scale.max(0.5);
        let area = width.max(0) as f32 * height.max(0) as f32;
        let count = (area / (AREA_PER_FLAKE * scale * scale)) as usize;
        let mut snow = Snow {
            width,
            height,
            scale,
            time: 0.0,
            rng: Rng(seed | 1),
            flakes: Vec::with_capacity(count),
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
            phase: rng.range(0.0, std::f32::consts::TAU),
            alpha: 0.4 + 0.55 * depth,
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
        for flake in &self.flakes {
            let (x0, y0, x1, y1) = self.bounds(flake);
            for y in y0..y1 {
                let row = (y * self.width) as usize;
                pixels[row + x0 as usize..row + x1 as usize].fill(0);
            }
        }
    }

    fn step(&mut self, dt: f32) {
        let dt = dt.clamp(0.0, MAX_STEP);
        self.time += dt;
        let time = self.time;
        let wind = (18.0 * (time * 0.13).sin() + 9.0 * (time * 0.31 + 1.0).sin()) * self.scale;
        let width = self.width as f32;
        let height = self.height as f32;
        for index in 0..self.flakes.len() {
            let flake = &mut self.flakes[index];
            flake.y += flake.fall * dt;
            let sway = flake.sway * (flake.phase + time * flake.sway_rate).sin();
            flake.x += (wind * (0.5 + flake.depth) + sway) * dt;
            let margin = flake.radius + 2.0;
            if flake.x < -margin {
                flake.x += width + 2.0 * margin;
            } else if flake.x > width + margin {
                flake.x -= width + 2.0 * margin;
            }
            if flake.y - margin > height {
                self.flakes[index] = self.spawn();
            }
        }
    }

    fn draw(&self, pixels: &mut [u32]) {
        for flake in &self.flakes {
            let (x0, y0, x1, y1) = self.bounds(flake);
            for y in y0..y1 {
                let dy = y as f32 + 0.5 - flake.y;
                let row = (y * self.width) as usize;
                for x in x0..x1 {
                    let dx = x as f32 + 0.5 - flake.x;
                    let distance = (dx * dx + dy * dy).sqrt();
                    let cover = (flake.radius + 0.5 - distance).clamp(0.0, 1.0);
                    let alpha = (cover * flake.alpha * 255.0) as u32;
                    let pixel = &mut pixels[row + x as usize];
                    if alpha > *pixel >> 24 {
                        // White, premultiplied: every channel equals alpha.
                        *pixel = alpha * 0x0101_0101;
                    }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn run(width: i32, height: i32, scale: f32, frames: usize) -> (Snow, Vec<u32>) {
        let mut snow = Snow::new(width, height, scale, 12345);
        let mut pixels = vec![0u32; (width * height) as usize];
        for _ in 0..frames {
            snow.frame(&mut pixels, 0.033);
        }
        (snow, pixels)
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
            for _ in 0..3000 {
                snow.frame(&mut pixels, 0.05);
            }
        }
    }

    #[test]
    fn long_pauses_do_not_teleport_flakes() {
        let mut snow = Snow::new(640, 360, 1.0, 9);
        let mut pixels = vec![0u32; 640 * 360];
        snow.frame(&mut pixels, 0.033);
        let before: Vec<f32> = snow.flakes.iter().map(|flake| flake.y).collect();
        snow.frame(&mut pixels, 3600.0);
        for (flake, old) in snow.flakes.iter().zip(before) {
            assert!(flake.y - old <= 130.0 * MAX_STEP + 0.01 || flake.y < 0.0);
        }
    }
}
