// Copyright (c) 2026 Mikko Tanner. All rights reserved.

/*!
The tracing subscriber of a binary: log lines on stderr (or stdout),
filtered by `RUST_LOG` with a default to fall back on, coloured only on
a terminal and without timestamps under systemd, whose journal stamps
every line itself. [Logging] is the whole of it:

```no_run
use miniappkit::logging::Logging;

Logging::new("info").init()?;
# Ok::<(), miniappkit::logging::LogError>(())
```

A program with more than one destination takes the console part as a
layer ([`Logging::layer`]) and the filter by itself ([`Logging::filter`])
and builds its own registry around them.
*/

use std::env;
use std::error::Error;
use std::fmt;
use std::fs::File;
use std::io::{self, IsTerminal};
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::fs::MetadataExt;

use tracing::Subscriber;
use tracing_subscriber::filter::ParseError;
use tracing_subscriber::fmt::MakeWriter;
#[cfg(feature = "tracing-chrono")]
use tracing_subscriber::fmt::time::{ChronoLocal, ChronoUtc};
use tracing_subscriber::fmt::writer::BoxMakeWriter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::util::{SubscriberInitExt, TryInitError};
use tracing_subscriber::{EnvFilter, Layer, registry};

/* ===== consts and statics ================================================= */

/// The variable a filter is read from unless [`Logging::env_var`] names another.
pub const FILTER_ENV: &str = "RUST_LOG";

/// Set by systemd to `device:inode` of the journal stream it connected to stdout or stderr.
static JOURNAL_STREAM_ENV: &str = "JOURNAL_STREAM";
/// Set to anything but an empty string, it asks for no colour (no-color.org).
static NO_COLOR_ENV: &str = "NO_COLOR";

/* ===== types ============================================================== */

/// The console layer of some subscriber `S`, with its filter applied.
pub type ConsoleLayer<S> = Box<dyn Layer<S> + Send + Sync>;

/// Which of the process's streams log lines go to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Output {
    /// The default: stdout stays free for what the program prints.
    #[default]
    Stderr,
    Stdout,
}

/// How a line is stamped when the stream is not the journal.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Timestamps {
    /// tracing's own: UTC, RFC 3339, microseconds.
    #[default]
    Rfc3339,
    /// None.
    Off,
    /// Local time in a chrono `strftime` format.
    #[cfg(feature = "tracing-chrono")]
    Local(String),
    /// UTC in a chrono `strftime` format.
    #[cfg(feature = "tracing-chrono")]
    Utc(String),
}

/// Why a subscriber could not be set up.
#[derive(Debug)]
pub enum LogError {
    /// Filter directives that do not parse: the program's default, or ones given with [`Logging::directives`].
    Directives { spec: String, source: ParseError },
    /// A global subscriber was already installed.
    Installed(TryInitError),
}

/**
Settings of a binary's log output; finish with [`Logging::init`], or
with [`Logging::layer`] to compose it into a registry of one's own.

The filter is, in this order: the directives given with
[`directives`](Self::directives) (a `--log` flag: wrong ones are an
error), the environment variable ([`FILTER_ENV`]; wrong ones are
ignored), the default given to [`new`](Self::new).

Colour and timestamps follow the [Output] stream: colour only when it
is a terminal and `NO_COLOR` is unset, no timestamps when it is
systemd's journal. A [`writer`](Self::writer) replaces what lines are
written through, not that judgement.
*/
#[must_use]
pub struct Logging {
    default: String,
    directives: Option<String>,
    env: Option<String>,
    output: Output,
    writer: Option<BoxMakeWriter>,
    target: bool,
    ansi: Option<bool>,
    timestamps: Timestamps,
}

/* ===== Logging ============================================================ */

impl Logging {
    /// Log lines on stderr, filtered by `RUST_LOG`, else by `default` (e.g. `"info"`).
    pub fn new(default: impl Into<String>) -> Self {
        Self {
            default: default.into(),
            directives: None,
            env: Some(FILTER_ENV.to_string()),
            output: Output::default(),
            writer: None,
            target: true,
            ansi: None,
            timestamps: Timestamps::default(),
        }
    }

    /// Filter by `spec` and nothing else: neither the environment nor the default is consulted.
    pub fn directives(mut self, spec: impl Into<String>) -> Self {
        self.directives = Some(spec.into());
        self
    }

    /// Read the filter from the variable `name` instead of [`FILTER_ENV`].
    pub fn env_var(mut self, name: impl Into<String>) -> Self {
        self.env = Some(name.into());
        self
    }

    /// Do not read a filter from the environment.
    pub fn no_env(mut self) -> Self {
        self.env = None;
        self
    }

    /// The stream to write to, and to judge colour and timestamps by.
    pub fn output(mut self, output: Output) -> Self {
        self.output = output;
        self
    }

    /**
    Write lines through `writer` instead of straight to the [Output]
    stream: a progress display's writer, which takes its bars down
    around a line. Colour and timestamps are still judged by the
    [Output] stream, which is where such a writer ends up.
    */
    pub fn writer<W>(mut self, writer: W) -> Self
    where
        W: for<'w> MakeWriter<'w> + Send + Sync + 'static,
    {
        self.writer = Some(BoxMakeWriter::new(writer));
        self
    }

    /// Whether a line names the module it came from. On by default.
    pub fn target(mut self, target: bool) -> Self {
        self.target = target;
        self
    }

    /// Colour or no colour, whatever the stream is.
    pub fn ansi(mut self, ansi: bool) -> Self {
        self.ansi = Some(ansi);
        self
    }

    /// How lines are stamped when the stream is not the journal.
    pub fn timestamps(mut self, timestamps: Timestamps) -> Self {
        self.timestamps = timestamps;
        self
    }

    /// The filter these settings come to; one per layer, as a filter is not shared.
    pub fn filter(&self) -> Result<EnvFilter, LogError> {
        let from_env: Option<String> = self.env.as_deref().and_then(|name| env::var(name).ok());
        resolve(self.directives.as_deref(), from_env.as_deref(), &self.default)
    }

    /// The console layer, filter applied, for a registry that has other layers too.
    pub fn layer<S>(self) -> Result<ConsoleLayer<S>, LogError>
    where
        S: Subscriber + for<'a> LookupSpan<'a>,
    {
        let filter: EnvFilter = self.filter()?;
        let ansi: bool = self.ansi.unwrap_or_else(|| self.output.wants_colour());
        let writer: BoxMakeWriter = self.writer.unwrap_or_else(|| match self.output {
            Output::Stderr => BoxMakeWriter::new(io::stderr),
            Output::Stdout => BoxMakeWriter::new(io::stdout),
        });
        let layer = tracing_subscriber::fmt::layer()
            .with_writer(writer)
            .with_ansi(ansi)
            .with_target(self.target);
        let timestamps = if self.output.is_journal() { Timestamps::Off } else { self.timestamps };
        Ok(match timestamps {
            Timestamps::Rfc3339 => layer.with_filter(filter).boxed(),
            Timestamps::Off => layer.without_time().with_filter(filter).boxed(),
            #[cfg(feature = "tracing-chrono")]
            Timestamps::Local(format) => layer.with_timer(ChronoLocal::new(format)).with_filter(filter).boxed(),
            #[cfg(feature = "tracing-chrono")]
            Timestamps::Utc(format) => layer.with_timer(ChronoUtc::new(format)).with_filter(filter).boxed(),
        })
    }

    /**
    Install the process-wide subscriber. With tracing-subscriber's
    default features this also takes in what dependencies log through
    the `log` crate.
    */
    pub fn init(self) -> Result<(), LogError> {
        registry().with(self.layer()?).try_init().map_err(LogError::Installed)
    }
}

/// The filter: `explicit` alone if given; else `from_env` if it parses; else `default`.
fn resolve(explicit: Option<&str>, from_env: Option<&str>, default: &str) -> Result<EnvFilter, LogError> {
    let parse = |spec: &str| {
        EnvFilter::try_new(spec).map_err(|source| LogError::Directives { spec: spec.to_string(), source })
    };
    match (explicit, from_env) {
        (Some(spec), _) => parse(spec),
        (None, Some(spec)) => parse(spec).or_else(|_| parse(default)),
        (None, None) => parse(default),
    }
}

/* ===== Output ============================================================= */

impl Output {
    /// The stream is a terminal, and `NO_COLOR` does not forbid colour.
    pub fn wants_colour(self) -> bool {
        let terminal: bool = match self {
            Self::Stderr => io::stderr().is_terminal(),
            Self::Stdout => io::stdout().is_terminal(),
        };
        terminal && env::var_os(NO_COLOR_ENV).is_none_or(|v| v.is_empty())
    }

    /**
    The stream is the journal stream systemd made for this unit: the
    device and inode in `JOURNAL_STREAM` are the stream's own. The
    variable alone is not enough, as it is inherited by whatever the
    unit starts, with its output redirected or not.
    */
    pub fn is_journal(self) -> bool {
        let Ok(named) = env::var(JOURNAL_STREAM_ENV) else {
            return false;
        };
        let identity: Option<(u64, u64)> = match self {
            Self::Stderr => stream_identity(io::stderr().as_fd()),
            Self::Stdout => stream_identity(io::stdout().as_fd()),
        };
        identity.is_some_and(|id| parse_journal_stream(&named) == Some(id))
    }
}

/// Device and inode of an open stream.
fn stream_identity(fd: BorrowedFd<'_>) -> Option<(u64, u64)> {
    let meta = File::from(fd.try_clone_to_owned().ok()?).metadata().ok()?;
    Some((meta.dev(), meta.ino()))
}

/// `JOURNAL_STREAM`'s `device:inode`, both decimal.
fn parse_journal_stream(value: &str) -> Option<(u64, u64)> {
    let (dev, ino) = value.split_once(':')?;
    Some((dev.parse().ok()?, ino.parse().ok()?))
}

/* ===== LogError =========================================================== */

impl fmt::Display for LogError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Directives { spec, source } => write!(f, "log filter {spec:?}: {source}"),
            Self::Installed(e) => write!(f, "installing the log subscriber: {e}"),
        }
    }
}

impl Error for LogError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Directives { source, .. } => Some(source),
            Self::Installed(e) => Some(e),
        }
    }
}

/* ===== tests ============================================================== */

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::sync::{Arc, Mutex};

    use tracing::subscriber::with_default;
    use tracing::{debug, info, warn};
    use tracing_subscriber::Registry;

    use super::*;

    /// Where a test's lines end up.
    #[derive(Clone, Default)]
    struct Lines(Arc<Mutex<Vec<u8>>>);

    impl Write for Lines {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// What `settings` writes for one line of each of three levels.
    fn written(settings: Logging) -> String {
        let lines = Lines::default();
        let sink = lines.clone();
        let layer: ConsoleLayer<Registry> = settings.no_env().writer(move || sink.clone()).layer().unwrap();
        with_default(registry().with(layer), || {
            debug!("a debug line");
            info!("an info line");
            warn!("a warning");
        });
        String::from_utf8(lines.0.lock().unwrap().clone()).unwrap()
    }

    #[test]
    fn the_default_filters_and_given_directives_replace_it() {
        let plain = |default: &str| Logging::new(default).ansi(false).timestamps(Timestamps::Off);
        let out: String = written(plain("info"));
        assert!(!out.contains("a debug line"), "{out}");
        assert!(out.contains("an info line") && out.contains("a warning"), "{out}");

        let out: String = written(plain("info").directives("warn"));
        assert!(!out.contains("an info line") && out.contains("a warning"), "{out}");
        let out: String = written(plain("info").directives("debug"));
        assert!(out.contains("a debug line"), "{out}");
    }

    #[test]
    fn a_line_is_as_plain_as_asked() {
        let out: String = written(Logging::new("info").ansi(false).timestamps(Timestamps::Off).target(false));
        assert_eq!(out, " INFO an info line\n WARN a warning\n");
        let out: String = written(Logging::new("warn").ansi(false).timestamps(Timestamps::Off));
        assert_eq!(out, format!(" WARN {}: a warning\n", module_path!()));
        let out: String = written(Logging::new("warn").ansi(true).timestamps(Timestamps::Off));
        assert!(out.contains('\x1b'), "{out:?}");
        // RFC 3339, UTC: 2026-12-02T10:00:00.000000Z
        let out: String = written(Logging::new("warn").ansi(false).target(false));
        let stamp: &str = out.split(' ').next().unwrap();
        assert!(stamp.len() == 27 && stamp.ends_with('Z') && stamp.as_bytes()[10] == b'T', "{out:?}");
    }

    #[cfg(feature = "tracing-chrono")]
    #[test]
    fn chrono_formats_stamp_a_line() {
        for timestamps in [Timestamps::Utc("%Y at %H".into()), Timestamps::Local("%Y at %H".into())] {
            let out: String = written(Logging::new("warn").ansi(false).target(false).timestamps(timestamps));
            let (stamp, rest) = out.split_at(10);
            assert!(stamp.starts_with("20") && &stamp[4..8] == " at ", "{out:?}");
            assert_eq!(rest, "  WARN a warning\n");
        }
    }

    #[test]
    fn the_filter_is_the_flag_then_the_environment_then_the_default() {
        let filter = |explicit, from_env, default| resolve(explicit, from_env, default).map(|f| f.to_string());
        assert_eq!(filter(None, None, "info").unwrap(), "info");
        assert_eq!(filter(None, Some("debug"), "info").unwrap(), "debug");
        assert_eq!(filter(Some("warn"), Some("debug"), "info").unwrap(), "warn");
        assert_eq!(filter(None, Some("my_crate=trace,warn"), "info").unwrap(), "my_crate=trace,warn");
        // what the environment gets wrong is ignored, a flag or a default is not
        assert_eq!(filter(None, Some("a=b=c"), "info").unwrap(), "info");
        let wrong = filter(Some("a=b=c"), None, "info").unwrap_err();
        assert!(matches!(&wrong, LogError::Directives { spec, .. } if spec == "a=b=c"), "{wrong}");
        assert!(wrong.to_string().starts_with("log filter \"a=b=c\": "), "{wrong}");
        assert!(filter(None, None, "a=b=c").is_err());
    }

    #[test]
    fn the_journal_stream_is_a_device_and_an_inode() {
        assert_eq!(parse_journal_stream("9:42179"), Some((9, 42179)));
        for wrong in ["", "9", "9:", ":4", "a:b", "9:4:1"] {
            assert_eq!(parse_journal_stream(wrong), None, "{wrong:?}");
        }
        let stderr = stream_identity(io::stderr().as_fd()).unwrap();
        assert_eq!(stream_identity(io::stderr().as_fd()), Some(stderr), "stable for one stream");
    }
}
