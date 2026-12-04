// Copyright (C) 2026 Daniel Mueller <deso@posteo.net>
// SPDX-License-Identifier: GPL-3.0-or-later

//! A tool for running a command with a pseudo-terminal attached to its
//! standard output.
//!
//! Many programs adjust their output depending on whether standard
//! output is connected to a terminal: color, progress bars, and similar
//! interactive niceties only appear when `isatty(3)` reports a terminal.
//! Running such a program behind a pipe therefore strips the interactive
//! output, even when the other end of the pipe can render it (`git diff
//! | less -R`, say).
//!
//! `ttyif` fills this gap by inspecting its *own* standard output. If it
//! is a terminal, the command runs on a freshly allocated
//! pseudo-terminal and the master side is relayed to us. Otherwise the
//! command is exec'd directly, with our standard output connected
//! straight through. In other words: the command sees a terminal if and
//! only if `ttyif` does.

fn main() {}
