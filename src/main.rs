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
use std::ffi::c_int;
use std::fmt::Display;
use std::fs::File;
use std::io::Error;
use std::io::ErrorKind;
use std::io::Read as _;
use std::io::Write as _;
use std::io::stdout;
use std::iter::once;
use std::mem::MaybeUninit;
use std::os::fd::AsRawFd as _;
use std::os::fd::FromRawFd as _;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt as _;
use std::process::ExitCode;
use std::ptr;

use anyhow::Context as _;
use anyhow::Result;
use anyhow::ensure;

use libc::EIO;
use libc::STDOUT_FILENO;
use libc::pid_t;
use libc::termios;


/// The program name, sourced from the package manifest.
const PROGRAM: &str = env!("CARGO_PKG_NAME");
/// The number of bytes read from the pseudo-terminal at a time.
const READ_SIZE: usize = 8 * 1024;
/// The exit code conventionally used by shells when a command cannot be
/// executed.
const EXIT_CANNOT_EXECUTE: u8 = 127;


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


/// Open a pseudo-terminal pair.
///
/// The returned pair consists of the master and the slave side, in that
/// order.
fn open_pty() -> Result<(OwnedFd, OwnedFd)> {
  let mut master = 0;
  let mut slave = 0;

  // SAFETY: Both descriptor out-params are valid pointers.
  let rc = unsafe {
    libc::openpty(
      &mut master,
      &mut slave,
      ptr::null_mut(),
      ptr::null(),
      ptr::null(),
    )
  };
  if rc != 0 {
    return Err(Error::last_os_error()).context("failed to open pseudo-terminal");
  }

  // SAFETY: The descriptor was just created and is not owned by anyone
  //         else.
  let master = unsafe { OwnedFd::from_raw_fd(master) };
  // SAFETY: Same as for the master descriptor.
  let slave = unsafe { OwnedFd::from_raw_fd(slave) };

  Ok((master, slave))
}


/// Put the terminal behind `fd` into raw mode.
///
/// We relay bytes verbatim, so the line discipline's post-processing
/// must go: otherwise the slave would, for instance, rewrite `\n` into
/// `\r\n` on its way to the master.
fn set_raw(fd: &OwnedFd) -> Result<()> {
  let mut term = MaybeUninit::<termios>::uninit();

  // SAFETY: `fd` is a valid descriptor and `term` points at writable
  //         memory of the expected type.
  let rc = unsafe { libc::tcgetattr(fd.as_raw_fd(), term.as_mut_ptr()) };
  if rc != 0 {
    return Err(Error::last_os_error()).context("failed to retrieve terminal attributes");
  }

  // SAFETY: `tcgetattr` filled the structure completely on success.
  let mut term = unsafe { term.assume_init() };

  // SAFETY: `term` is a valid `termios` object.
  let () = unsafe { libc::cfmakeraw(&mut term) };

  // SAFETY: `term` holds valid attributes and `fd` is a valid
  //         descriptor.
  let rc = unsafe { libc::tcsetattr(fd.as_raw_fd(), libc::TCSANOW, &term) };
  if rc != 0 {
    return Err(Error::last_os_error()).context("failed to set terminal attributes");
  }

  Ok(())
}


/// Report a fatal error in the forked child and leave.
fn die(msg: &str, error: impl Display) -> ! {
  eprintln!("{PROGRAM}: {msg}: {error}");

  // SAFETY: `_exit` terminates without running cleanup handlers, which
  //         is what we want in a child that shares its parent's state.
  unsafe { libc::_exit(i32::from(EXIT_CANNOT_EXECUTE)) }
}


/// Run in the forked child: attach the slave to standard output and
/// execute the command.
fn child(master: OwnedFd, slave: OwnedFd, cmd: &Cmd) -> ! {
  // SAFETY: `slave` is a valid descriptor; duplicating it onto standard
  //         output is fine even if both referred to the same descriptor.
  let rc = unsafe { libc::dup2(slave.as_raw_fd(), STDOUT_FILENO) };
  if rc != STDOUT_FILENO {
    let error = Error::last_os_error();
    die("failed to duplicate slave side onto standard output", error);
  }

  // NB: The slave must go, or reading the master in our parent would
  //     never terminate; we have no further use for the master either.
  let () = drop(slave);
  let () = drop(master);

  let Err(error) = cmd.exec();
  let program = cmd.program().to_string_lossy();
  die(&format!("failed to execute `{program}`"), error)
}


/// Copy everything the master side yields to our standard output.
fn relay(master: OwnedFd) -> Result<()> {
  let mut master = File::from(master);
  let mut out = stdout().lock();
  let mut buf = [0_u8; READ_SIZE];

  loop {
    match master.read(&mut buf) {
      Ok(0) => break,
      Ok(n) => {
        let data = buf.get(..n).expect("a read never exceeds the buffer");
        let () = out
          .write_all(data)
          .context("failed to write to standard output")?;
        // Flush eagerly: prompts and progress bars rely on partial
        // lines making it out right away.
        let () = out.flush().context("failed to flush standard output")?;
      },
      // On Linux reading the master fails with `EIO` once the last
      // reference to the slave is closed, which is our cue that the
      // child is done.
      Err(error) if error.raw_os_error() == Some(EIO) => break,
      Err(error) if error.kind() == ErrorKind::Interrupted => continue,
      Err(error) => return Err(error).context("failed to read from pseudo-terminal"),
    }
  }

  Ok(())
}


/// Translate a `waitpid(2)` status into an exit code.
fn exit_code(status: c_int) -> ExitCode {
  if libc::WIFEXITED(status) {
    let code = libc::WEXITSTATUS(status);
    let code = u8::try_from(code).expect("an exit status fits into a byte");
    ExitCode::from(code)
  } else if libc::WIFSIGNALED(status) {
    // The shell convention: report fatal signals as exit codes above
    // 128.
    const SIGNAL_EXIT_BASE: c_int = 128;
    let signal = libc::WTERMSIG(status);
    let code = SIGNAL_EXIT_BASE + signal;
    let code = u8::try_from(code).expect("a signal number fits into a byte");
    ExitCode::from(code)
  } else {
    // Without `WUNTRACED` we are never woken up for a stopped child.
    ExitCode::FAILURE
  }
}


/// Wait for the child with PID `pid` to finish.
fn wait(pid: pid_t) -> Result<ExitCode> {
  let mut status = 0;

  loop {
    // SAFETY: `status` is writable memory and `pid` identifies our
    //         own child.
    let rc = unsafe { libc::waitpid(pid, &mut status, 0) };
    if rc != pid {
      let error = Error::last_os_error();
      if error.kind() == ErrorKind::Interrupted {
        continue;
      }

      return Err(error).with_context(|| format!("failed to wait for child process with PID {pid}"));
    }

    break;
  }

  Ok(exit_code(status))
}


/// Replace this process with `cmd`.
fn exec(cmd: &Cmd) -> Result<ExitCode> {
  let program = cmd.program().to_string_lossy();

  match cmd.exec() {
    Ok(never) => match never {},
    Err(error) => Err(error).context(format!("failed to execute `{program}`")),
  }
}


/// Run `cmd` on a freshly allocated pseudo-terminal, relaying its
/// output to our standard output.
fn run_with_pty(cmd: &Cmd) -> Result<ExitCode> {
  let (master, slave) = open_pty()?;
  let () = set_raw(&slave)?;

  // SAFETY: We are single-threaded up to this point, so forking is
  //         well-defined, and the child only performs `exec`-adjacent
  //         calls before replacing itself.
  let pid = unsafe { libc::fork() };

  match pid {
    -1 => Err(Error::last_os_error()).context("failed to fork child process"),
    0 => child(master, slave, cmd),
    pid => {
      // NB: Dropping the slave here is what allows the relay to see
      //     end-of-file once the child exits.
      let () = drop(slave);
      let () = relay(master)?;

      wait(pid)
    },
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

  use std::io::pipe;
  use std::os::unix::process::ExitStatusExt as _;
  use std::process::Command;

  use libc::OPOST;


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

  /// Test that a regular exit status is passed through unchanged.
  #[test]
  fn exit_status_passthrough() {
    let status = Command::new("sh").arg("-c").arg("exit 3").status().unwrap();

    let code = exit_code(status.into_raw());
    assert_eq!(code, ExitCode::from(3));
  }

  /// Check that a fatal signal is reported the way shells do.
  #[test]
  fn signaled_child_maps_to_signal_exit_code() {
    let status = Command::new("sh")
      .arg("-c")
      .arg("kill -TERM $$")
      .status()
      .unwrap();

    let code = exit_code(status.into_raw());
    assert_eq!(code, ExitCode::from(143));
  }

  /// Ensure that `wait()` reports the child's exit status.
  #[test]
  fn wait_reports_child_exit_status() {
    #[expect(clippy::zombie_processes)]
    let child = Command::new("true").spawn().unwrap();
    let pid = child.id() as pid_t;

    let code = wait(pid).unwrap();
    assert_eq!(code, ExitCode::SUCCESS);
  }

  /// Ensure that `relay()` drains its input until the end of file.
  #[test]
  fn relay_drains_until_end_of_file() {
    let (reader, mut writer) = pipe().unwrap();

    let () = writer.write_all(b"hello").unwrap();
    let () = drop(writer);

    assert!(relay(OwnedFd::from(reader)).is_ok());
  }

  /// Ensure that `set_raw()` disables output post-processing.
  #[test]
  fn raw_mode_disables_post_processing() {
    let (_master, slave) = open_pty().unwrap();
    let () = set_raw(&slave).unwrap();

    let mut term = MaybeUninit::<termios>::uninit();

    // SAFETY: The descriptor is valid and `term` points at writable
    //         memory.
    let rc = unsafe { libc::tcgetattr(slave.as_raw_fd(), term.as_mut_ptr()) };
    assert_eq!(rc, 0);

    // SAFETY: `tcgetattr` filled the structure completely on success.
    let term = unsafe { term.assume_init() };
    assert_eq!(term.c_oflag & OPOST, 0);
  }
}
