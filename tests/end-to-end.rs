// Copyright (C) 2026 Daniel Mueller <deso@posteo.net>
// SPDX-License-Identifier: GPL-3.0-or-later

//! End-to-end tests for ttyif.

use std::fs::File;
use std::fs::read;
use std::io::Read as _;
use std::os::fd::AsRawFd as _;
use std::process::Command;
use std::process::ExitStatus;
use std::process::Stdio;

use libc::winsize;

use tempfile::NamedTempFile;

use ttyif::pty::open_pty;
use ttyif::pty::set_raw;

/// The binary under test.
const BIN: &str = env!("CARGO_BIN_EXE_ttyif");


/// Run `ttyif` with its standard output attached to a pseudo-terminal
/// and return everything the master side yielded along with the exit
/// status.
fn on_pty(args: &[&str], rows: u16, cols: u16) -> (Vec<u8>, ExitStatus) {
  let (master, slave) = open_pty().unwrap();

  let size = winsize {
    ws_row: rows,
    ws_col: cols,
    ws_xpixel: 0,
    ws_ypixel: 0,
  };
  // SAFETY: `size` is readable memory of the expected type and the
  //         descriptor is valid for the duration of the call.
  let rc = unsafe { libc::ioctl(slave.as_raw_fd(), libc::TIOCSWINSZ, &size) };
  assert_eq!(rc, 0);

  let () = set_raw(&slave).unwrap();

  // NB: Handing the slave to the child is what eventually lets the
  //     master see end-of-file; we keep no reference of our own.
  let mut child = Command::new(BIN)
    .args(args)
    .stdin(Stdio::null())
    .stderr(Stdio::null())
    .stdout(Stdio::from(slave))
    .spawn()
    .unwrap();

  let mut master = File::from(master);
  let mut out = Vec::new();
  let mut buf = [0_u8; 1024];
  loop {
    match master.read(&mut buf) {
      Ok(0) => break,
      Ok(n) => out.extend_from_slice(buf.get(..n).unwrap()),
      // Reading the master fails with `EIO` once the slave is gone.
      Err(error) if error.raw_os_error() == Some(libc::EIO) => break,
      Err(error) => panic!("failed to read from master side: {error}"),
    }
  }

  let status = child.wait().unwrap();
  (out, status)
}


/// Test that a command run by `ttyif` on a terminal sees its standard
/// output as a terminal.
#[test]
fn child_sees_terminal_when_output_is_terminal() {
  let (out, status) = on_pty(&["sh", "-c", "test -t 1 && echo terminal"], 24, 80);
  assert!(status.success());
  assert_eq!(out, b"terminal\n");
}

/// Make sure that escape sequences produced by the child reach us
/// unmodified.
#[test]
fn escape_sequences_are_relayed_verbatim() {
  let (out, status) = on_pty(&["sh", "-c", "printf '\\033[31mred\\n'"], 24, 80);
  assert!(status.success());
  assert_eq!(out, b"\x1b[31mred\n");
}

/// Verify that the terminal's window size is carried over to the
/// child's pseudo-terminal.
#[test]
fn window_size_is_forwarded_to_child() {
  let (out, status) = on_pty(&["sh", "-c", "stty size <&1"], 42, 133);
  assert!(status.success());
  assert_eq!(out, b"42 133\n");
}

/// Ensure that the exit status of the child is propagated.
#[test]
fn exit_status_is_propagated() {
  let (_out, status) = on_pty(&["sh", "-c", "exit 3"], 24, 80);
  assert_eq!(status.code(), Some(3));
}

/// Verify that a child killed by a signal is reported like shells do.
#[test]
fn signal_exit_code_is_shell_style() {
  let (_out, status) = on_pty(&["sh", "-c", "kill -TERM $$"], 24, 80);
  assert_eq!(status.code(), Some(143));
}

/// Ensure that a command run behind a pipe does not see a terminal and
/// that no terminal-specific bytes are introduced.
#[test]
fn child_sees_no_terminal_when_output_is_pipe() {
  let output = Command::new(BIN)
    .args(["sh", "-c", "test ! -t 1 && printf plain"])
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .spawn()
    .unwrap()
    .wait_with_output()
    .unwrap();

  assert!(output.status.success());
  assert_eq!(output.stdout, b"plain");
}

/// Check that output redirected to a file stays free of any
/// terminal-specific bytes.
#[test]
fn file_output_is_unmodified() {
  let file = NamedTempFile::new().unwrap();
  let path = file.path().to_owned();

  let status = Command::new(BIN)
    .args(["sh", "-c", "printf 'plain text'; test ! -t 1"])
    .stdin(Stdio::null())
    .stderr(Stdio::null())
    .stdout(Stdio::from(file.as_file().try_clone().unwrap()))
    .status()
    .unwrap();

  assert!(status.success());
  assert_eq!(read(&path).unwrap(), b"plain text");
}

/// Verify that a failing command propagates through the exec path.
#[test]
fn exit_status_propagates_through_exec() {
  let status = Command::new(BIN)
    .args(["sh", "-c", "exit 5"])
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .status()
    .unwrap();
  assert_eq!(status.code(), Some(5));
}

/// Ensure that an unknown command fails.
#[test]
fn unknown_command_fails() {
  let status = Command::new(BIN)
    .args(["ttyif-does-not-exist-4711"])
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .status()
    .unwrap();
  assert!(!status.success());
}

/// Test that running without a command fails.
#[test]
fn missing_command_fails() {
  let status = Command::new(BIN)
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .status()
    .unwrap();
  assert!(!status.success());
}
