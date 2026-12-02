// Copyright (c) 2026 Mikko Tanner. All rights reserved.

//! Termination signals as a future, inside a tokio runtime; see [`SignalStream`].

use std::future::poll_fn;
use std::io::{Error, ErrorKind, Result};
use std::task::Poll;

use tokio::signal::unix::{Signal as Listener, SignalKind, signal};

use super::Signal;

static ERR_NO_SIGNALS: &str = "no signals to listen for";

/**
Listeners for a set of signals, awaited as one. Make it inside a tokio
runtime, once and early, and keep it for as long as the signals matter:

- from the first listener on, a signal's default action is replaced for
  the rest of the process (tokio never gives it back);
- a listener sees only what is delivered after it was made. Code that
  makes a new one for each phase of its start-up loses a SIGTERM that
  arrives between two of them, with the default action already gone,
  and a `systemctl stop` then runs into SIGKILL.

```no_run
use miniappkit::signals::{Signal, SignalStream};

# async fn serve() -> std::io::Result<()> {
let mut signals = SignalStream::listen(Signal::ALL)?;
loop {
    match signals.recv().await {
        Signal::Hangup => { /* reload */ }
        _ => break,
    }
}
# Ok(())
# }
```
*/
pub struct SignalStream {
    listeners: Vec<(Signal, Listener)>,
}

impl SignalStream {
    /**
    Listen for `signals`. Fails with [`ErrorKind::InvalidInput`] for an
    empty list, and as tokio's `signal()` does: outside a runtime, or
    when a handler cannot be registered.
    */
    pub fn listen(signals: impl IntoIterator<Item = Signal>) -> Result<Self> {
        let mut listeners: Vec<(Signal, Listener)> = Vec::new();
        for sig in signals {
            if listeners.iter().all(|(have, _)| *have != sig) {
                listeners.push((sig, signal(SignalKind::from_raw(sig.number()))?));
            }
        }
        if listeners.is_empty() {
            return Err(Error::new(ErrorKind::InvalidInput, ERR_NO_SIGNALS));
        }
        Ok(Self { listeners })
    }

    /// Listen for SIGINT and SIGTERM ([`Signal::TERMINATION`]).
    pub fn termination() -> Result<Self> {
        Self::listen(Signal::TERMINATION)
    }

    /**
    The next signal delivered. Cancel safe: a signal that arrives while
    nobody is waiting is kept for the next call. Several deliveries of
    one signal between two calls count as one.
    */
    pub async fn recv(&mut self) -> Signal {
        poll_fn(|cx| {
            for (sig, listener) in &mut self.listeners {
                if let Poll::Ready(Some(())) = listener.poll_recv(cx) {
                    return Poll::Ready(*sig);
                }
            }
            Poll::Pending
        })
        .await
    }

    /**
    The first signal delivered, as an owned future: what a server's
    graceful-shutdown hook takes.
    */
    pub async fn first(mut self) -> Signal {
        self.recv().await
    }
}

/**
Wait for SIGINT or SIGTERM. The listeners are made when the future is
first polled, so a signal that arrives before then still has its
default action; where that gap matters, make a [`SignalStream`] early
and pass its [`first`](SignalStream::first) instead.
*/
pub async fn shutdown_signal() -> Result<Signal> {
    Ok(SignalStream::termination()?.first().await)
}

/* ===== tests ============================================================== */

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::runtime::{Builder, Runtime};
    use tokio::time::timeout;

    use super::*;

    const LIMIT: Duration = Duration::from_secs(10);

    fn runtime() -> Runtime {
        Builder::new_current_thread().enable_all().build().unwrap()
    }

    fn raise(sig: Signal) {
        // SAFETY: raising a signal this process has a tokio handler for.
        assert_eq!(unsafe { libc::raise(sig.number()) }, 0);
    }

    /*
    The signals are raised in this process, which is safe once tokio has
    its handler in: it stays for the rest of the process. SIGHUP and
    SIGQUIT only, the two a test runner is least likely to be sent.
    */
    #[test]
    fn each_signal_is_told_apart_and_one_before_the_wait_is_kept() {
        runtime().block_on(async {
            let mut signals = SignalStream::listen([Signal::Hangup, Signal::Quit, Signal::Hangup]).unwrap();
            assert_eq!(signals.listeners.len(), 2, "a signal named twice is listened for once");
            raise(Signal::Quit);
            assert_eq!(timeout(LIMIT, signals.recv()).await, Ok(Signal::Quit));
            raise(Signal::Hangup);
            raise(Signal::Hangup);
            assert_eq!(timeout(LIMIT, signals.recv()).await, Ok(Signal::Hangup));
            let quiet = timeout(Duration::from_millis(50), signals.recv()).await;
            assert!(quiet.is_err(), "two deliveries of one signal are one: {quiet:?}");
            raise(Signal::Quit);
            assert_eq!(timeout(LIMIT, signals.first()).await, Ok(Signal::Quit));
        });
    }

    #[test]
    fn an_empty_list_is_refused() {
        let err = runtime().block_on(async { SignalStream::listen([]).err().unwrap() });
        assert_eq!(err.kind(), ErrorKind::InvalidInput);
    }
}
