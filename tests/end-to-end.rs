// Copyright (C) 2026 Daniel Mueller <deso@posteo.net>
// SPDX-License-Identifier: GPL-3.0-or-later

//! End-to-end tests for ttyif.

use std::fs::read;
use std::process::Command;
use std::process::Stdio;

use tempfile::NamedTempFile;

/// The binary under test.
const BIN: &str = env!("CARGO_BIN_EXE_ttyif");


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
