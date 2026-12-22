//! Repairs the console after gamescope, should it have crashed.

use std::os::fd::AsRawFd;

const KDSETMODE: libc::Ioctl = 0x4B3A;
const KDGETMODE: libc::Ioctl = 0x4B3B;
const KD_TEXT: libc::c_int = 0;
const KDGKBMODE: libc::Ioctl = 0x4B44;
const KDSKBMODE: libc::Ioctl = 0x4B45;
const K_UNICODE: libc::c_int = 3;
const K_OFF: libc::c_int = 4;

/// Return the console to text mode and drop keys typed in the meantime.
pub fn restore() {
    let Ok(tty) = std::fs::File::options().read(true).write(true).open("/dev/tty") else {
        return;
    };
    let fd = tty.as_raw_fd();
    let mut mode: libc::c_int = 0;
    // SAFETY: plain ioctls on an open descriptor. They fail harmlessly on
    // anything that is not a virtual console.
    unsafe {
        if libc::ioctl(fd, KDGETMODE, &mut mode) == 0 && mode != KD_TEXT {
            libc::ioctl(fd, KDSETMODE, KD_TEXT);
        }
        if libc::ioctl(fd, KDGKBMODE, &mut mode) == 0 && mode == K_OFF {
            libc::ioctl(fd, KDSKBMODE, K_UNICODE);
        }
        libc::tcflush(fd, libc::TCIFLUSH);
    }
}

/// Name of the console that is currently visible.
pub fn active() -> Option<String> {
    std::fs::read_to_string("/sys/class/tty/tty0/active").ok().map(|s| s.trim().to_owned())
}
