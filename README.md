# miniappkit

What every binary does around its real work, written once. Each piece
is a feature and none is on by default, so a daemon, a command-line
tool and a full-screen program each build only what they use.

- **Signals on a thread** (feature `signals`): `SignalHandler` is a
  listener thread for SIGINT, SIGTERM, SIGHUP and SIGQUIT, for programs
  without an async runtime. The first signal calls the app's callback
  (ordinary code, not a signal handler); a second one while the
  shutdown is still under way ends the process through the signal's
  default action, so a hung exit never needs `kill -9`. A `before_exit`
  hook runs whenever the listener itself ends the process: the place to
  give a terminal back in a usable state.
- **Signals in tokio** (feature `tokio`): `SignalStream` is the same
  signals as one future, told apart by `Signal`. It is made once and
  kept, because a listener sees only what arrives after it was made.
  `shutdown_signal()` is the short form for SIGINT or SIGTERM.

```rust
use std::sync::atomic::{AtomicBool, Ordering};
use miniappkit::signals::SignalHandler;

static QUIT: AtomicBool = AtomicBool::new(false);

SignalHandler::builder()
    .on_signal(|_| QUIT.store(true, Ordering::Release))
    .install()?;
```

```rust
use miniappkit::signals::{Signal, SignalStream};

let mut signals = SignalStream::listen(Signal::ALL)?;
loop {
    match signals.recv().await {
        Signal::Hangup => reload(),
        _ => break,
    }
}
```

## Installation

```toml
[dependencies.miniappkit]
git = "https://github.com/Ukko-Ylijumala/miniappkit-rs"
version = "0.1.0"
features = ["signals"]
```

| Feature | Gives | Depends on |
|---|---|---|
| `signals` | `signals::SignalHandler`, `SignalBuilder` | signal-hook, libc |
| `tokio` | `signals::SignalStream`, `shutdown_signal` | tokio (`signal`), libc |

`signals::Signal` comes with either.

## Version History

- 0.1.0: `signals`: the listener thread out of minitui, with the
  terminal restore turned into a `before_exit` hook, and a tokio
  `SignalStream`

## License

MIT OR Apache-2.0
