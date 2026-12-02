// Copyright (c) 2026 Mikko Tanner. All rights reserved.

/*!
The termination signals of a process: which there are ([Signal]), and
two ways to be told of one. [SignalHandler] (feature `signals`) is a
listener thread that calls back; [SignalStream] (feature `tokio`) is a
future to await or select on. A process uses one of them, not both, for
any one signal.
*/

use std::fmt;
use std::os::raw::c_int;

use libc::{SIGHUP, SIGINT, SIGQUIT, SIGTERM};

#[cfg(feature = "signals")]
mod handler;
#[cfg(feature = "tokio")]
mod stream;

#[cfg(feature = "signals")]
pub use handler::{SignalBuilder, SignalHandler};
#[cfg(feature = "tokio")]
pub use stream::{SignalStream, shutdown_signal};

/* ===== types ============================================================== */

/// A signal that asks a process to end (or, for a daemon's SIGHUP, to reload).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Signal {
    /// SIGINT: Ctrl-C on a console, `kill -INT`.
    Interrupt,
    /// SIGTERM: `kill`, systemd stopping a unit.
    Terminate,
    /// SIGHUP: the controlling terminal went away, e.g. a dropped SSH session; a unit's reload verb.
    Hangup,
    /// SIGQUIT: Ctrl-\ on a console, `kill -QUIT`; by default it dumps core.
    Quit,
}

/* ===== Signal ============================================================= */

impl Signal {
    /// All four.
    pub const ALL: [Signal; 4] = [Self::Interrupt, Self::Terminate, Self::Hangup, Self::Quit];

    /// The two every program is stopped by: Ctrl-C and a plain `kill`.
    pub const TERMINATION: [Signal; 2] = [Self::Interrupt, Self::Terminate];

    /// The raw signal number.
    pub const fn number(self) -> c_int {
        match self {
            Self::Interrupt => SIGINT,
            Self::Terminate => SIGTERM,
            Self::Hangup => SIGHUP,
            Self::Quit => SIGQUIT,
        }
    }

    pub fn from_number(n: c_int) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.number() == n)
    }

    /// The conventional name, e.g. `SIGTERM`.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Interrupt => "SIGINT",
            Self::Terminate => "SIGTERM",
            Self::Hangup => "SIGHUP",
            Self::Quit => "SIGQUIT",
        }
    }
}

impl fmt::Display for Signal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/* ===== tests ============================================================== */

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_names_round_trip() {
        for sig in Signal::ALL {
            assert_eq!(Signal::from_number(sig.number()), Some(sig));
        }
        assert_eq!(Signal::from_number(SIGTERM).map(Signal::name), Some("SIGTERM"));
        assert_eq!(Signal::Hangup.to_string(), "SIGHUP");
        assert_eq!(Signal::from_number(0), None);
    }
}
