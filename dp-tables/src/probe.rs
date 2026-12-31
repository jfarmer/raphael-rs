//! Experiment only: a log of what a solve does, with the time and an instruction count at each entry.
use std::{
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
};
use web_time::Instant;

/// How a solve treats Contour's plan. All of them are in one program, so that their code is the same.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Base,
    /// Answers questions about the plan with what the last plan of the process gave. Makes a plan only
    /// for a table that is filled.
    Replay,
    /// Horizon asks for a plan only once its work reaches a larger number that is known without a plan.
    Early,
}

/// What a plan answers: the cell updates and the width of the columns (1 narrow, 2 wide), `None` if no
/// table fits, or a proof that there is no solution.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Fits { updates: u64, width: u64 },
    NoTable,
    NoSolution,
}

static MODE: Mutex<Mode> = Mutex::new(Mode::Base);
static ANSWER: Mutex<Option<Answer>> = Mutex::new(None);

pub fn set_mode(mode: Mode) {
    *MODE.lock().unwrap() = mode;
}

pub fn mode() -> Mode {
    *MODE.lock().unwrap()
}

pub fn record(answer: Option<Answer>) {
    *ANSWER.lock().unwrap() = answer;
}

/// The recorded answer with `Mode::Replay`. `None` if there is none, for example in the first solve.
pub fn replayed() -> Option<Answer> {
    if mode() == Mode::Replay {
        *ANSWER.lock().unwrap()
    } else {
        None
    }
}

pub struct Entry {
    pub name: &'static str,
    pub instructions: u64,
    pub time: Instant,
    pub values: Vec<u64>,
}

static COUNTER: OnceLock<fn() -> u64> = OnceLock::new();
static SKETCHES: AtomicBool = AtomicBool::new(false);
static PLANNING: AtomicBool = AtomicBool::new(false);
static LOG: Mutex<Vec<Entry>> = Mutex::new(Vec::new());

/// `counter` returns the instructions of this process so far. With `sketches`, a plan also computes
/// early estimates of its result, in stages of their own.
pub fn start(counter: fn() -> u64, sketches: bool) {
    COUNTER.get_or_init(|| counter);
    SKETCHES.store(sketches, Relaxed);
}

pub fn sketches() -> bool {
    SKETCHES.load(Relaxed) && PLANNING.load(Relaxed)
}

pub fn set_planning(planning: bool) {
    PLANNING.store(planning, Relaxed);
}

pub fn note(name: &'static str, values: &[u64]) {
    let entry = Entry {
        name,
        instructions: COUNTER.get().map_or(0, |counter| counter()),
        time: Instant::now(),
        values: values.to_vec(),
    };
    LOG.lock().unwrap().push(entry);
}

/// The end of a stage of a plan. Horizon's tables use the same code, so this does nothing for them.
pub fn stage(name: &'static str) {
    if PLANNING.load(Relaxed) {
        note(name, &[]);
    }
}

/// What the solve decided. Leaves out `small_work`, which `Mode::Early` changes.
pub fn decisions(log: &[Entry]) -> String {
    let mut text = String::new();
    for Entry { name, values, .. } in log {
        let mut values = values.clone();
        match *name {
            "first_tables" => _ = (values.remove(3), values.remove(1)),
            "wide" | "built" | "filled" | "horizon_end" => {}
            _ => continue,
        }
        text += &format!("{name}{values:?};").replace(' ', "");
    }
    text
}

/// The number of plans and their time in seconds.
pub fn plans(log: &[Entry]) -> (usize, f64) {
    let (mut count, mut seconds, mut start) = (0, 0., None);
    for entry in log {
        match entry.name {
            "plan" => start = Some(entry.time),
            "planned" | "plan_failed" => {
                let start = start.take().expect("a plan has a start");
                seconds += entry.time.duration_since(start).as_secs_f64();
                count += 1;
            }
            _ => {}
        }
    }
    (count, seconds)
}

pub fn take() -> Vec<Entry> {
    std::mem::take(&mut LOG.lock().unwrap())
}
