// Copyright (c) 2026 Mikko Tanner. All rights reserved.

/*!
Progress on stderr via indicatif: the parts every program with a
progress display writes again. The bars themselves, their templates and
what they count stay with the program.

stderr on purpose: stdout carries the program's output, so progress
must never land in a redirected file or a parsed pipeline.

- [Show] is the three-way switch behind a `--progress` / `--no-progress`
  pair: bars on a terminal unless turned off, and for an explicit
  `--progress` off a terminal a heartbeat instead, one plain line every
  [HEARTBEAT_EVERY] with no escapes, so a run under nohup or systemd
  can be watched in its log.
- [Ticker] is the thread that refreshes what the bars cannot know by
  themselves (live counters, rates) and prints that heartbeat.
- [average_rate], [remaining] and [clock] are the rate and ETA numbers,
  silent until there is something to go by.
- [SuspendWriter] writes log lines around a [MultiProgress] instead of
  through its bars.
*/

use std::fmt;
use std::io::{self, IsTerminal, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use indicatif::{HumanDuration, MultiProgress, ProgressBar, ProgressDrawTarget, ProgressState, ProgressStyle};
#[cfg(feature = "tracing")]
use tracing_subscriber::fmt::MakeWriter;

/* ===== consts and statics ================================================= */

/// How often a [Ticker] refreshes the live numbers.
pub const TICK: Duration = Duration::from_millis(150);
/// How often an explicit `--progress` off a terminal prints its plain line.
pub const HEARTBEAT_EVERY: Duration = Duration::from_secs(30);
/// What a heartbeat line starts with.
pub const HEARTBEAT_PREFIX: &str = "progress: ";

/// A bar as `[=====>    ]`.
static BAR_CHARS: &str = "=> ";
static THREAD_NAME: &str = "progress-ticker";
/// What an ETA says before anything is done.
static NO_ETA: &str = "—";

/// Rates and ETAs say nothing for this long: the first figures are many times the sustained ones.
const SETTLE: Duration = Duration::from_secs(1);

/* ===== types ============================================================== */

/**
Whether progress is shown: the value of a `--progress` /
`--no-progress` pair, which as an `Option<bool>` converts with `From`.
*/
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Show {
    /// Neither flag: bars if stderr is a terminal, nothing otherwise.
    #[default]
    Auto,
    /// `--progress`: bars on a terminal, a heartbeat anywhere else.
    On,
    /// `--no-progress`, `-q`: nothing, on a terminal too.
    Off,
}

/// One round of a [Ticker]: whether the heartbeat line is due in it.
#[derive(Debug, Clone, Copy)]
pub struct Beat {
    due: bool,
}

/**
A thread that calls back every [TICK] until stopped: where a display
refreshes the messages its bars cannot derive from position and length,
and where the heartbeat line of a run off a terminal is printed.

```no_run
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use miniappkit::progress::{Show, Ticker};

let show = Show::from(Some(true));
let files = Arc::new(AtomicU64::new(0));
let bar = show.bar(None, "  {prefix:<9} {spinner}  {msg}");
bar.set_prefix("walking");
let ticker = Ticker::spawn(show, {
    let (bar, files) = (bar.clone(), files.clone());
    move |beat| {
        let msg = format!("{} files", files.load(Ordering::Relaxed));
        beat.line(|| format!("walking  {msg}"));
        bar.set_message(msg);
        bar.tick();
    }
});
// ... the work, counting into `files` ...
ticker.stop();
bar.finish_and_clear();
```
*/
#[must_use = "a ticker runs until it is stopped or dropped"]
pub struct Ticker {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

/// Which stream a [SuspendWriter] writes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stream {
    Stderr,
    Stdout,
}

/**
A writer for log lines while bars are up: each write happens with the
draw area of the [MultiProgress] suspended and is flushed before the
bars come back, so a line lands above them instead of between two
redraws. A direct write under live bars desyncs indicatif's cursor
bookkeeping, and every later redraw then repeats the bar lines. That
holds for stdout as much as stderr when both are one terminal.

With the feature `tracing` it is a `MakeWriter`, to hand to
`logging::Logging::writer` as it is.
*/
#[derive(Debug, Clone)]
pub struct SuspendWriter {
    multi: MultiProgress,
    stream: Stream,
}

/* ===== Show =============================================================== */

impl From<Option<bool>> for Show {
    fn from(flag: Option<bool>) -> Self {
        match flag {
            None => Self::Auto,
            Some(true) => Self::On,
            Some(false) => Self::Off,
        }
    }
}

impl Show {
    /**
    The draw target: hidden when off, else stderr, where indicatif
    draws only on a terminal. [`Show::On`] differs from [`Show::Auto`]
    in intent alone (see [`heartbeat`](Self::heartbeat)), never by
    forcing the bars' cursor escapes into a file.
    */
    pub fn target(self) -> ProgressDrawTarget {
        match self {
            Self::Off => ProgressDrawTarget::hidden(),
            Self::Auto | Self::On => ProgressDrawTarget::stderr(),
        }
    }

    /// Bars are drawn: not off, and stderr is a terminal.
    pub fn draws(self) -> bool {
        self != Self::Off && io::stderr().is_terminal()
    }

    /// Progress was asked for by name and stderr is not a terminal: heartbeat lines instead of bars.
    pub fn heartbeat(self) -> bool {
        self == Self::On && !io::stderr().is_terminal()
    }

    /// A bar on this switch's target, of `len` units (a spinner without), styled by `template`.
    pub fn bar(self, len: Option<u64>, template: &str) -> ProgressBar {
        let bar = ProgressBar::with_draw_target(len, self.target());
        bar.set_style(style(template));
        bar
    }

    /// A stack of bars on this switch's target.
    pub fn multi(self) -> MultiProgress {
        MultiProgress::with_draw_target(self.target())
    }
}

/**
The style of `template`, bars drawn as `[=====>    ]`. Panics on a
template that does not parse: templates are constants of the program.
*/
pub fn style(template: &str) -> ProgressStyle {
    ProgressStyle::with_template(template).expect("progress template").progress_chars(BAR_CHARS)
}

/**
An `{eta}` that says `—` until the first unit is done, for
[`ProgressStyle::with_key`]. indicatif's own prints `0s` at position 0,
which is wrong for as long as a slow first unit takes.
*/
pub fn eta_once_moving(state: &ProgressState, w: &mut dyn fmt::Write) {
    let _ = match state.pos() {
        0 => w.write_str(NO_ETA),
        _ => write!(w, "{:#}", HumanDuration(state.eta())),
    };
}

/* ===== Ticker ============================================================= */

impl Beat {
    /// The heartbeat line is due in this round.
    pub fn is_due(self) -> bool {
        self.due
    }

    /// Print `line()` to stderr after [HEARTBEAT_PREFIX], if the heartbeat is due.
    pub fn line(self, line: impl FnOnce() -> String) {
        if self.due {
            eprintln!("{HEARTBEAT_PREFIX}{}", line());
        }
    }
}

impl Ticker {
    /**
    Call `tick` every [TICK], with the heartbeat due every
    [HEARTBEAT_EVERY] if `show` asks for one. No thread is started when
    nothing would show for it: no bars drawn and no heartbeat.
    */
    pub fn spawn<F>(show: Show, tick: F) -> Self
    where
        F: FnMut(Beat) + Send + 'static,
    {
        match (show.draws(), show.heartbeat()) {
            (false, false) => Self::idle(),
            (_, heartbeat) => Self::spawn_every(TICK, heartbeat.then_some(HEARTBEAT_EVERY), tick),
        }
    }

    /// Call `tick` every `every`, with the heartbeat due every `heartbeat` if there is to be one.
    pub fn spawn_every<F>(every: Duration, heartbeat: Option<Duration>, mut tick: F) -> Self
    where
        F: FnMut(Beat) + Send + 'static,
    {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let run = move || {
            let mut last_beat = Instant::now();
            loop {
                thread::sleep(every);
                if stopped.load(Ordering::Relaxed) {
                    break;
                }
                let due: bool = heartbeat.is_some_and(|gap| last_beat.elapsed() >= gap);
                if due {
                    last_beat = Instant::now();
                }
                tick(Beat { due });
            }
        };
        // out of threads: the work goes on without its live numbers
        let thread = thread::Builder::new().name(THREAD_NAME.into()).spawn(run).ok();
        Self { stop, thread }
    }

    /// A ticker that never ticks.
    pub fn idle() -> Self {
        Self { stop: Arc::new(AtomicBool::new(true)), thread: None }
    }

    /// Whether a thread is ticking.
    pub fn is_running(&self) -> bool {
        self.thread.is_some()
    }

    /// Stop and wait for the thread: no tick is under way once this returns.
    pub fn stop(mut self) {
        self.halt();
    }

    fn halt(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Ticker {
    fn drop(&mut self) {
        self.halt();
    }
}

/* ===== rates and ETAs ===================================================== */

/**
Units per second on average so far; [None] for the first second and
while nothing is done. The first tick comes a fraction of a second in,
and a rate from that is many times the sustained one, which is the one
the eye keeps.
*/
pub fn average_rate(done: u64, elapsed: Duration) -> Option<u64> {
    (elapsed >= SETTLE && done > 0).then(|| (done as f64 / elapsed.as_secs_f64()) as u64)
}

/// The time left at the average rate so far; [None] where [average_rate] is, and once done.
pub fn remaining(done: u64, total: u64, elapsed: Duration) -> Option<Duration> {
    if elapsed < SETTLE || done == 0 || total <= done {
        return None;
    }
    Some(Duration::from_secs_f64((total - done) as f64 * elapsed.as_secs_f64() / done as f64))
}

/// A duration as a clock reads: `m:ss`, or `h:mm:ss` from an hour on.
pub fn clock(time: Duration) -> String {
    let secs: u64 = time.as_secs();
    match secs / 3600 {
        0 => format!("{}:{:02}", secs / 60, secs % 60),
        hours => format!("{hours}:{:02}:{:02}", secs % 3600 / 60, secs % 60),
    }
}

/* ===== SuspendWriter ====================================================== */

impl SuspendWriter {
    /// Lines to stderr, around the bars of `multi`.
    pub fn stderr(multi: &MultiProgress) -> Self {
        Self { multi: multi.clone(), stream: Stream::Stderr }
    }

    /// Lines to stdout, around the bars of `multi`.
    pub fn stdout(multi: &MultiProgress) -> Self {
        Self { multi: multi.clone(), stream: Stream::Stdout }
    }
}

impl Stream {
    fn write_all(self, buf: &[u8]) -> io::Result<()> {
        match self {
            Self::Stderr => {
                let mut out = io::stderr().lock();
                out.write_all(buf)?;
                out.flush()
            }
            Self::Stdout => {
                let mut out = io::stdout().lock();
                out.write_all(buf)?;
                out.flush()
            }
        }
    }
}

impl Write for SuspendWriter {
    /*
    A log layer hands over one whole line per write, so one suspend per
    line; flushing inside keeps the line from trailing the redraw out of
    the stream's buffer.
    */
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let stream: Stream = self.stream;
        self.multi.suspend(|| stream.write_all(buf))?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        match self.stream {
            Stream::Stderr => io::stderr().flush(),
            Stream::Stdout => io::stdout().flush(),
        }
    }
}

#[cfg(feature = "tracing")]
impl MakeWriter<'_> for SuspendWriter {
    type Writer = Self;

    fn make_writer(&self) -> Self {
        self.clone()
    }
}

/* ===== tests ============================================================== */

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicU32;

    use super::*;

    const SHORT: Duration = Duration::from_millis(2);
    const LIMIT: Duration = Duration::from_secs(10);

    /// Wait for `rounds` to reach `want`, within [LIMIT].
    fn wait_for(rounds: &AtomicU32, want: u32) {
        let start = Instant::now();
        while rounds.load(Ordering::Relaxed) < want {
            assert!(start.elapsed() < LIMIT, "the ticker never got to {want} rounds");
            thread::sleep(SHORT);
        }
    }

    #[test]
    fn the_switch_is_the_flag_pair() {
        assert_eq!(Show::from(None), Show::Auto);
        assert_eq!(Show::from(Some(true)), Show::On);
        assert_eq!(Show::from(Some(false)), Show::Off);
        assert!(Show::Off.target().is_hidden());
        assert!(!Show::Off.draws() && !Show::Off.heartbeat());
        assert!(!Show::Auto.heartbeat(), "a heartbeat is asked for by name");
        // on a terminal or off one, an explicit switch does one of the two
        assert_ne!(Show::On.draws(), Show::On.heartbeat());
        assert_eq!(Show::Auto.draws(), Show::On.draws());
        assert!(Show::Off.bar(Some(3), "{prefix} [{bar:8}] {pos}/{len}").is_hidden());
        assert!(Show::Off.multi().is_hidden());
    }

    #[test]
    fn a_ticker_ticks_until_stopped_and_not_after() {
        let rounds = Arc::new(AtomicU32::new(0));
        let counted = Arc::clone(&rounds);
        let ticker = Ticker::spawn_every(SHORT, None, move |beat| {
            assert!(!beat.is_due(), "no heartbeat was asked for");
            counted.fetch_add(1, Ordering::Relaxed);
        });
        assert!(ticker.is_running());
        wait_for(&rounds, 3);
        ticker.stop();
        let after: u32 = rounds.load(Ordering::Relaxed);
        thread::sleep(SHORT * 5);
        assert_eq!(rounds.load(Ordering::Relaxed), after);
    }

    #[test]
    fn the_heartbeat_is_due_at_its_own_pace() {
        let (rounds, beats) = (Arc::new(AtomicU32::new(0)), Arc::new(AtomicU32::new(0)));
        let (counted, beaten) = (Arc::clone(&rounds), Arc::clone(&beats));
        let ticker = Ticker::spawn_every(SHORT, Some(SHORT * 10), move |beat| {
            if beat.is_due() {
                beaten.fetch_add(1, Ordering::Relaxed);
            }
            counted.fetch_add(1, Ordering::Relaxed);
        });
        wait_for(&beats, 2);
        drop(ticker);
        let (rounds, beats) = (rounds.load(Ordering::Relaxed), beats.load(Ordering::Relaxed));
        assert!(beats < rounds, "{beats} beats in {rounds} rounds");
    }

    #[test]
    fn nothing_to_show_starts_no_thread() {
        let ticker = Ticker::spawn(Show::Off, |_| panic!("never called"));
        assert!(!ticker.is_running());
        ticker.stop();
        assert!(!Ticker::idle().is_running());
    }

    #[test]
    fn rates_and_etas_wait_for_evidence() {
        let secs = Duration::from_secs;
        assert_eq!(average_rate(1_000, Duration::from_millis(150)), None, "the first second");
        assert_eq!(average_rate(0, secs(5)), None);
        assert_eq!(average_rate(1_000, secs(4)), Some(250));
        assert_eq!(remaining(100, 400, secs(10)), Some(secs(30)));
        assert_eq!(remaining(0, 400, secs(10)), None);
        assert_eq!(remaining(100, 400, Duration::from_millis(900)), None);
        assert_eq!(remaining(400, 400, secs(10)), None, "done");
        assert_eq!(remaining(500, 400, secs(10)), None, "past the total");
    }

    #[test]
    fn a_clock_has_hours_only_when_it_needs_them() {
        let clock = |secs: u64| clock(Duration::from_secs(secs));
        assert_eq!(clock(0), "0:00");
        assert_eq!(clock(15), "0:15");
        assert_eq!(clock(9 * 60 + 5), "9:05");
        assert_eq!(clock(3599), "59:59");
        assert_eq!(clock(3600), "1:00:00");
        assert_eq!(clock(26 * 3600 + 61), "26:01:01");
    }

    #[test]
    fn a_suspending_writer_writes_through_a_hidden_stack() {
        let multi: MultiProgress = Show::Off.multi();
        let mut out = SuspendWriter::stderr(&multi);
        assert_eq!(out.write(b"").unwrap(), 0);
        out.flush().unwrap();
        assert_eq!(SuspendWriter::stdout(&multi).stream, Stream::Stdout);
    }

    #[test]
    fn the_eta_key_and_the_bar_characters_render() {
        let template = "[{bar:4}] {eta}";
        let bar = ProgressBar::with_draw_target(Some(4), ProgressDrawTarget::hidden());
        bar.set_style(style(template).with_key("eta", eta_once_moving));
        bar.inc(2);
        bar.finish();
    }
}
