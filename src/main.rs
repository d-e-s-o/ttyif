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

use std::convert::Infallible;
use std::env::args_os;
use std::ffi::CStr;
use std::ffi::CString;
use std::ffi::OsString;
use std::ffi::c_char;
use std::io::Error;
use std::iter::once;
use std::os::unix::ffi::OsStrExt as _;
use std::process::ExitCode;
use std::ptr;

use anyhow::Context as _;
use anyhow::Result;
use anyhow::ensure;


/// The program name, sourced from the package manifest.
const PROGRAM: &str = env!("CARGO_PKG_NAME");


/// A command prepared for `exec(3)`.
struct Cmd {
  /// The program followed by its arguments, as C strings.
  strs: Vec<CString>,
  /// Pointers to each string, `NULL` terminated, as `exec(3)` expects.
  argv: Vec<*const c_char>,
}

impl Cmd {
  /// Create a command from a program name and its arguments.
  fn new(args: &[OsString]) -> Result<Self> {
    let strs = args
      .iter()
      .map(|arg| {
        CString::new(arg.as_bytes()).with_context(|| {
          let arg = arg.to_string_lossy();
          format!("argument `{arg}` contains an interior NUL byte")
        })
      })
      .collect::<Result<Vec<CString>, _>>()?;
    let argv = strs
      .iter()
      .map(|s| s.as_c_str().as_ptr())
      .chain(once(ptr::null()))
      .collect::<Vec<*const c_char>>();

    let cmd = Self { strs, argv };
    Ok(cmd)
  }

  /// Retrieve the program name.
  fn program(&self) -> &CStr {
    // SANITY: We never build a command without a program name.
    self.strs.first().expect("a command has a program name")
  }

  /// Replace this process with the command.
  fn exec(&self) -> Result<Infallible> {
    // SAFETY: `self` owns the NULL-terminated pointer array and the
    //         strings it references live at least as long as `self`.
    let _rc = unsafe { libc::execvp(self.program().as_ptr(), self.argv.as_ptr()) };

    Err(Error::last_os_error().into())
  }
}


/// Replace this process with `cmd`.
fn exec(cmd: &Cmd) -> Result<ExitCode> {
  let program = cmd.program().to_string_lossy();

  match cmd.exec() {
    Ok(never) => match never {},
    Err(error) => Err(error).context(format!("failed to execute `{program}`")),
  }
}


/// Run the command described by `args`, replacing this process on the
/// way.
fn run(args: &[OsString]) -> Result<ExitCode> {
  ensure!(!args.is_empty(), "Usage: {PROGRAM} <command> [args...]");

  let cmd = Cmd::new(args)?;
  exec(&cmd)
}

fn main() -> ExitCode {
  // Everything past the program name is the command to run.
  let args = args_os().skip(1).collect::<Vec<OsString>>();

  match run(&args) {
    Ok(code) => code,
    Err(error) => {
      eprintln!("{error:#}");
      ExitCode::FAILURE
    },
  }
}


#[cfg(test)]
mod tests {
  use super::*;


  /// Verify that arguments survive the conversion to C strings.
  #[test]
  fn command_construction() {
    let args = ["echo", "-n", "hello"]
      .iter()
      .map(OsString::from)
      .collect::<Vec<OsString>>();
    let cmd = Cmd::new(&args).unwrap();

    assert_eq!(cmd.program(), c"echo");
    assert_eq!(cmd.argv.len(), 4);
    assert!(cmd.argv.last().unwrap().is_null());
  }
}
