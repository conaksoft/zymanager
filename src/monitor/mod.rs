//! Task Manager side of the app: what the Mac and every process on it are doing.
//!
//! One background thread does all the measuring and hands finished samples to the interface. It works at
//! the chosen speed while something is on screen, and only looks up now and then when it isn't.

pub mod groups;
pub mod history;
pub mod power;
pub mod processes;
pub mod sys;
pub mod system;

use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use processes::{Process, ProcessReader};
use system::{System, SystemReader};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Speed {
    High,
    Normal,
    Low,
    Paused,
}

impl Speed {
    pub const ALL: [Speed; 4] = [Speed::High, Speed::Normal, Speed::Low, Speed::Paused];

    pub fn interval(self) -> Duration {
        match self {
            Speed::High => Duration::from_millis(500),
            Speed::Normal => Duration::from_secs(1),
            Speed::Low => Duration::from_secs(4),
            Speed::Paused => Duration::MAX,
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Speed::High => "high",
            Speed::Normal => "normal",
            Speed::Low => "low",
            Speed::Paused => "paused",
        }
    }

    pub fn from_key(key: &str) -> Speed {
        Speed::ALL.into_iter().find(|s| s.key() == key).unwrap_or(Speed::Normal)
    }
}

#[derive(Clone, Debug)]
pub struct Sample {
    pub system: Arc<System>,
    /// Only when a screen that lists processes is open, or it's time to record the history.
    pub processes: Option<Arc<Vec<Process>>>,
}

/// With nothing on screen: enough for the menu bar figure and the usage history.
const HIDDEN_INTERVAL: Duration = Duration::from_secs(5);
const HISTORY_INTERVAL: Duration = Duration::from_secs(20);

struct Control {
    speed: Speed,
    visible: bool,
    wants_processes: bool,
    now: bool,
}

#[derive(Clone)]
pub struct Monitor(Arc<(Mutex<Control>, Condvar)>);

impl Monitor {
    /// `deliver` is called on the measuring thread.
    pub fn start(speed: Speed, deliver: impl Fn(Sample) + Send + 'static) -> Monitor {
        let control = Control { speed, visible: true, wants_processes: true, now: false };
        let monitor = Monitor(Arc::new((Mutex::new(control), Condvar::new())));
        let shared = monitor.0.clone();
        std::thread::Builder::new().name("monitor".into()).spawn(move || measure(&shared, deliver)).expect("thread");
        monitor
    }

    fn change(&self, f: impl FnOnce(&mut Control)) {
        f(&mut self.0.0.lock().unwrap());
        self.0.1.notify_all();
    }

    pub fn set_speed(&self, speed: Speed) {
        self.change(|c| c.speed = speed);
    }

    /// Whether any figures are on screen, and whether they include the process list.
    pub fn set_visible(&self, visible: bool, wants_processes: bool) {
        self.change(|c| {
            // Something just came on screen: fill it right away.
            c.now |= (visible && !c.visible) || (wants_processes && !c.wants_processes);
            c.visible = visible;
            c.wants_processes = wants_processes;
        });
    }

    pub fn refresh(&self) {
        self.change(|c| c.now = true);
    }
}

fn measure(shared: &(Mutex<Control>, Condvar), deliver: impl Fn(Sample)) {
    let mut system = SystemReader::new();
    let mut processes = ProcessReader::new();
    processes.read();
    let mut last = Instant::now();
    let mut last_processes = Instant::now();
    // The first figures are differences too, so give them a moment to build up.
    std::thread::sleep(Duration::from_millis(400));
    let mut first = true;
    loop {
        let with_processes = {
            let mut c = shared.0.lock().unwrap();
            loop {
                let interval = if c.visible { c.speed.interval() } else { HIDDEN_INTERVAL };
                let waited = last.elapsed();
                // Two readings too close together give nonsense percentages.
                if first || (c.now && waited > Duration::from_millis(150)) || waited >= interval {
                    break;
                }
                let wait = if c.now { Duration::from_millis(150) } else { interval.saturating_sub(waited) };
                c = shared.1.wait_timeout(c, wait.min(Duration::from_secs(60))).unwrap().0;
            }
            c.now = false;
            first || (c.visible && c.wants_processes) || last_processes.elapsed() >= HISTORY_INTERVAL
        };
        first = false;
        last = Instant::now();
        // Objective-C objects made while reading the hardware registry are freed at the end of each round.
        let sample = objc2::rc::autoreleasepool(|_| {
            let mut now = system.read();
            let list = with_processes.then(|| {
                last_processes = Instant::now();
                let list = processes.read();
                now.cpu.processes = list.len() as u32;
                now.cpu.threads = processes::thread_count(&list);
                Arc::new(list)
            });
            Sample { system: Arc::new(now), processes: list }
        });
        deliver(sample);
    }
}
