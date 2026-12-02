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
- **Log output** (feature `tracing`): `Logging` installs the tracing
  subscriber of a binary. Lines go to stderr (or stdout); the filter is
  a `--log` flag's directives if given, else `RUST_LOG`, else the
  program's default; colour only on a terminal and never with
  `NO_COLOR`; no timestamps when the stream is systemd's journal, which
  stamps lines itself. `Logging::layer` hands the same thing over as a
  layer, for a program that also logs to a file. With the feature
  `tracing-chrono`, timestamps in a local or UTC `strftime` format.
- **Progress** (feature `progress`): what an indicatif display needs
  around its bars, which stay the program's own. `Show` is the
  `--progress` / `--no-progress` switch: bars on a terminal, and for an
  explicit `--progress` anywhere else a plain heartbeat line every 30
  seconds, so a run under systemd can be watched in its log. `Ticker`
  is the thread that refreshes live counters and prints that
  heartbeat. `average_rate`, `remaining` and `clock` are the rate and
  ETA numbers, silent for the first second. `SuspendWriter` gets log
  lines past a `MultiProgress` without shredding it, and is a tracing
  `MakeWriter` when the feature `tracing` is on too.
- **Configuration files** (feature `config`): how one is found and
  read, whatever is in it. A missing file may mean the defaults, but
  only where nobody named it; a file that is there and cannot be read
  or parsed is always an error, so a typo never passes for a
  configuration. `Format` carries that for any format: `read`,
  `read_optional`, `read_or_default`, and `load` with an `Origin`.
  `locate` picks the file named or the first of the usual places.
  `Toml` (feature `config-toml`) also merges layered files; `Yaml`
  (feature `config-yaml`) is the other format built in.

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

```rust
use miniappkit::logging::Logging;

Logging::new("info").target(false).init()?;
```

```rust
use miniappkit::config::{Format, Toml};

let settings: Settings = Toml::read_or_default(&path)?;
```

## Installation

```toml
[dependencies.miniappkit]
git = "https://github.com/Ukko-Ylijumala/miniappkit-rs"
version = "0.1.4"
features = ["signals", "tracing"]
```

| Feature | Gives | Depends on |
|---|---|---|
| `signals` | `signals::SignalHandler`, `SignalBuilder` | signal-hook, libc |
| `tokio` | `signals::SignalStream`, `shutdown_signal` | tokio (`signal`), libc |
| `tracing` | `logging::Logging`, `Output`, `Timestamps` | tracing, tracing-subscriber |
| `tracing-chrono` | `Timestamps::Local`, `Timestamps::Utc` | chrono, through tracing-subscriber |
| `progress` | `progress::Show`, `Ticker`, `SuspendWriter`, the rate and ETA functions | indicatif |
| `config` | `config::Format`, `locate`, `read_layers`, `ConfigError` | serde |
| `config-toml` | `config::Toml`, `Toml::merged` | toml |
| `config-yaml` | `config::Yaml` | serde_yaml |

`signals::Signal` comes with either of the first two.

## Version History

- 0.1.4: `ConfigError` and `LogError` say their cause once: in the
  message, not also as `source()`, which an error chain printed twice
- 0.1.3: `config`: the missing-or-broken rule that squawk, wiremeup,
  knownfiles, btc-markets and zoner-malware-scan each wrote, for any
  format, with TOML (and its layered merge) and YAML built in
- 0.1.2: `progress`: the switch, ticker and heartbeat that wp-scanner
  and zoner-malware-scan share, their rate and ETA numbers, and
  btc-markets' log writer that suspends the bars
- 0.1.1: `logging`: the tracing subscriber that squawk, wp-scanner and
  btc-markets each set up by hand
- 0.1.0: `signals`: the listener thread out of minitui, with the
  terminal restore turned into a `before_exit` hook, and a tokio
  `SignalStream`
