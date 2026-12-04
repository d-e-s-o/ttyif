// Copyright (C) 2026 Daniel Mueller <deso@posteo.net>
// SPDX-License-Identifier: GPL-3.0-or-later

//! Pseudo-terminal helpers.

use std::io::Error;
use std::io::stdout;
use std::mem::MaybeUninit;
use std::os::fd::AsFd;
use std::os::fd::AsRawFd as _;
use std::os::fd::FromRawFd as _;
use std::os::fd::OwnedFd;
use std::ptr;

use anyhow::Context as _;
use anyhow::Result;

use libc::termios;
use libc::winsize;


/// Retrieve the window size of the terminal behind `fd`.
fn window_size(fd: impl AsFd) -> Option<winsize> {
  let mut size = winsize::default();

  // SAFETY: `size` is backed by writable memory of the expected type
  //         and `fd` is not closed for the duration of the call.
  let rc = unsafe { libc::ioctl(fd.as_fd().as_raw_fd(), libc::TIOCGWINSZ, &mut size) };
  if rc != 0 {
    return None;
  }

  Some(size)
}


/// Open a pseudo-terminal pair.
///
/// The returned pair consists of the master and the slave side, in that
/// order.
pub fn open_pty() -> Result<(OwnedFd, OwnedFd)> {
  let size = window_size(stdout());
  let mut master = 0;
  let mut slave = 0;

  // SAFETY: Both descriptor out-params are valid pointers, and the
  //         window size pointer is either NULL or points at a valid
  //         `winsize`.
  let rc = unsafe {
    libc::openpty(
      &mut master,
      &mut slave,
      ptr::null_mut(),
      ptr::null(),
      size
        .as_ref()
        .map_or(ptr::null(), |size| size as *const winsize),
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
pub fn set_raw(fd: &OwnedFd) -> Result<()> {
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


#[cfg(test)]
mod tests {
  use super::*;

  use libc::OPOST;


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
