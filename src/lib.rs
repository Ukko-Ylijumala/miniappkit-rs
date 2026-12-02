// Copyright (c) 2026 Mikko Tanner. All rights reserved.

/*!
miniappkit: what every binary does around its real work, written once.
Each piece is a feature, and none is on by default.

- [signals] (features `signals`, `tokio`): the termination signals of a
  process. [`signals::SignalHandler`] is a listener thread for a
  program without an async runtime; [`signals::SignalStream`] is the
  same signals as a future inside a tokio runtime. Both speak in
  [`signals::Signal`].

A daemon, a command-line tool and a full-screen program share these, so
they agree on what a `kill`, a `systemctl stop` and a dropped SSH
session do to them.
*/

#[cfg(any(feature = "signals", feature = "tokio"))]
pub mod signals;
