//! The load test in the tray menu: tries each way of drawing for a few
//! seconds and notes what it costs, so that what makes the snow expensive on
//! a given PC is measured there instead of guessed.

use std::ffi::{c_char, c_void, CStr};
use std::fmt::Write;
use std::mem::transmute;
use std::time::{Duration, Instant};

use windows::core::{s, w, PCSTR};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

use crate::gpu::Show;

/// One way of drawing to try.
pub struct Trial {
    pub name: &'static str,
    pub hidden: bool,
    /// Frames a second; 0 is one for every refresh of the screen.
    pub rate: f32,
    pub show: Show,
    /// Draw one flake in this many.
    pub one_in: usize,
}

const fn trial(name: &'static str, show: Show, one_in: usize) -> Trial {
    Trial { name, hidden: false, rate: 60.0, show, one_in }
}

/// All at 60 frames a second: what showing a frame whole costs against
/// showing only the areas around the flakes, for all flakes and for fewer.
pub const TRIALS: [Trial; 9] = [
    Trial { name: "snow hidden", hidden: true, rate: 60.0, show: Show::Whole, one_in: 1 },
    trial("whole, all flakes", Show::Whole, 1),
    trial("parts, all flakes", Show::AllParts, 1),
    trial("whole, 1 flake in 3", Show::Whole, 3),
    trial("parts, 1 flake in 3", Show::AllParts, 3),
    trial("whole, 1 flake in 10", Show::Whole, 10),
    trial("parts, 1 flake in 10", Show::AllParts, 10),
    trial("parts, 1 flake in 40", Show::AllParts, 40),
    Trial { name: "snow hidden again", hidden: true, rate: 60.0, show: Show::Whole, one_in: 1 },
];

/// Time for the graphics card to settle into a trial, then time measured.
const SETTLE: Duration = Duration::from_secs(2);
const SAMPLE: Duration = Duration::from_secs(5);

type Device = *mut c_void;

/// The NVIDIA driver's own gauges, if the PC has them.
struct Nvidia {
    device: Device,
    load: unsafe extern "C" fn(Device, *mut [u32; 2]) -> u32,
    clock: unsafe extern "C" fn(Device, u32, *mut u32) -> u32,
    power: unsafe extern "C" fn(Device, *mut u32) -> u32,
    name: String,
}

impl Nvidia {
    unsafe fn load() -> Option<Nvidia> {
        let library = LoadLibraryW(w!("nvml.dll")).ok()?;
        let find = |name: PCSTR| GetProcAddress(library, name);
        // SAFETY (all transmutes): the signatures are those of nvml.h.
        let start: unsafe extern "C" fn() -> u32 = transmute(find(s!("nvmlInit_v2"))?);
        let by_index: unsafe extern "C" fn(u32, *mut Device) -> u32 =
            transmute(find(s!("nvmlDeviceGetHandleByIndex_v2"))?);
        let name_of: unsafe extern "C" fn(Device, *mut c_char, u32) -> u32 =
            transmute(find(s!("nvmlDeviceGetName"))?);
        let load = transmute(find(s!("nvmlDeviceGetUtilizationRates"))?);
        let clock = transmute(find(s!("nvmlDeviceGetClockInfo"))?);
        let power = transmute(find(s!("nvmlDeviceGetPowerUsage"))?);

        let mut device: Device = std::ptr::null_mut();
        if start() != 0 || by_index(0, &mut device) != 0 {
            return None;
        }
        let mut name = [0 as c_char; 96];
        let name = if name_of(device, name.as_mut_ptr(), name.len() as u32) == 0 {
            name[name.len() - 1] = 0;
            CStr::from_ptr(name.as_ptr()).to_string_lossy().into_owned()
        } else {
            String::from("NVIDIA graphics card")
        };
        Some(Nvidia { device, load, clock, power, name })
    }

    /// Percent of the time the card was busy, its clock in MHz and its
    /// power draw in milliwatts; 0 for a gauge the card does not have.
    unsafe fn read(&self) -> Option<(u32, u32, u32)> {
        let mut busy = [0u32; 2];
        if (self.load)(self.device, &mut busy) != 0 {
            return None;
        }
        let (mut clock, mut power) = (0, 0);
        // 0 asks for the graphics clock.
        if (self.clock)(self.device, 0, &mut clock) != 0 {
            clock = 0;
        }
        if (self.power)(self.device, &mut power) != 0 {
            power = 0;
        }
        Some((busy[0], clock, power))
    }
}

/// A load test under way. Lives on the main thread.
pub struct Measure {
    trial: usize,
    began: Instant,
    nvidia: Option<Nvidia>,
    /// When sampling began and the processor time used by then.
    sampling: Option<(Instant, u64)>,
    samples: u32,
    busy: u64,
    clock: u64,
    power: u64,
    report: String,
}

/// What a tick of the test asks the caller to do next.
pub enum Step {
    Wait,
    /// Switch to this trial.
    Try(usize),
    /// All done; this is the report.
    Done(String),
}

impl Measure {
    pub unsafe fn begin(about: &str) -> Measure {
        let nvidia = Nvidia::load();
        let mut report = String::from("Snow load test\r\n");
        let _ = write!(report, "{about}\r\n");
        match &nvidia {
            Some(nvidia) => {
                let _ = write!(report, "Graphics card: {}\r\n", nvidia.name);
            }
            None => report.push_str(
                "No NVIDIA gauges found: the graphics card columns are empty. Watch the GPU \
                 graph in Task Manager during a test instead; each line takes 7 seconds.\r\n",
            ),
        }
        let _ = write!(
            report,
            "\r\n{:<24}{:>9}{:>7}{:>13}{:>8}{:>11}{:>8}\r\n",
            "trial", "frames/s", "areas", "processor %", "GPU %", "clock MHz", "watts"
        );
        Measure {
            trial: 0,
            began: Instant::now(),
            nvidia,
            sampling: None,
            samples: 0,
            busy: 0,
            clock: 0,
            power: 0,
            report,
        }
    }

    pub fn trial(&self) -> usize {
        self.trial
    }

    /// Call about ten times a second. `used` is the processor time the
    /// program has used so far, in units of 100 nanoseconds on one core;
    /// `frames` is how many frames a second are being drawn right now and
    /// `areas` how many changed areas the latest one had.
    pub unsafe fn tick(&mut self, used: u64, cores: f32, frames: f32, areas: usize) -> Step {
        let now = Instant::now();
        let passed = now.duration_since(self.began);
        if passed < SETTLE {
            return Step::Wait;
        }
        let (since, used_then) = *self.sampling.get_or_insert((now, used));
        if let Some((busy, clock, power)) = self.nvidia.as_ref().and_then(|nvidia| nvidia.read()) {
            self.samples += 1;
            self.busy += u64::from(busy);
            self.clock += u64::from(clock);
            self.power += u64::from(power);
        }
        if passed < SETTLE + SAMPLE {
            return Step::Wait;
        }

        let trial = &TRIALS[self.trial];
        let seconds = now.duration_since(since).as_secs_f32().max(0.001);
        let share = (used - used_then) as f32 / (seconds * 1e7 * cores) * 100.0;
        let (frames, areas) = if trial.hidden { (0.0, 0) } else { (frames, areas) };
        let _ = write!(self.report, "{:<24}{frames:>9.0}{areas:>7}{share:>13.2}", trial.name);
        if self.samples > 0 {
            let samples = self.samples as f32;
            let _ = write!(
                self.report,
                "{:>8.1}{:>11.0}{:>8.1}",
                self.busy as f32 / samples,
                self.clock as f32 / samples,
                self.power as f32 / samples / 1000.0
            );
        }
        self.report.push_str("\r\n");

        self.trial += 1;
        self.began = now;
        self.sampling = None;
        (self.samples, self.busy, self.clock, self.power) = (0, 0, 0, 0);
        if self.trial < TRIALS.len() {
            Step::Try(self.trial)
        } else {
            Step::Done(std::mem::take(&mut self.report))
        }
    }
}
