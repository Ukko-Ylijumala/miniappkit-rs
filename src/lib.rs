// Copyright (c) 2026 Mikko Tanner. All rights reserved.

/*!
miniappkit: what every binary does around its real work, written once.
Each piece is a feature, and none is on by default.

- `signals` (features `signals`, `tokio`): the termination signals of a
  process. `signals::SignalHandler` is a listener thread for a
  program without an async runtime; `signals::SignalStream` is the
  same signals as a future inside a tokio runtime. Both speak in
  `signals::Signal`.
- `logging` (features `tracing`, `tracing-chrono`): the tracing
  subscriber of a binary. `logging::Logging` writes to stderr,
  filters by `RUST_LOG` with a default to fall back on, colours only a
  terminal and leaves the timestamps to systemd's journal.
- `progress` (feature `progress`): what an indicatif display needs
  around its bars. `progress::Show` is the `--progress` switch with a
  plain heartbeat off a terminal, `progress::Ticker` the thread that
  refreshes live numbers, `progress::SuspendWriter` the way log lines
  get past the bars.
- `config` (features `config`, `config-toml`, `config-yaml`): finding
  and reading a configuration file. A missing file may mean the
  defaults, where nobody named it; a file that is there and does not
  parse never does. `config::Format` carries the rule for any format,
  `config::Toml` and `config::Yaml` are two.

A daemon, a command-line tool and a full-screen program share these, so
they agree on what a `kill`, a `systemctl stop` and a dropped SSH
session do to them.
*/

#[cfg(feature = "config")]
pub mod config;
#[cfg(feature = "tracing")]
pub mod logging;
#[cfg(feature = "progress")]
pub mod progress;
#[cfg(any(feature = "signals", feature = "tokio"))]
pub mod signals;
