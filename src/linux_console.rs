use std::io;

// Linux kernel termios (TCGETS/TCSETS), not libc's expanded struct termios.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Mode {
    input: u32,
    output: u32,
    control: u32,
    local: u32,
    line: u8,
    chars: [u8; 19],
}

#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

#[cfg(target_env = "musl")]
type Request = i32;
#[cfg(not(target_env = "musl"))]
type Request = std::ffi::c_ulong;

unsafe extern "C" {
    fn ioctl(fd: i32, request: Request, ...) -> i32;
    fn poll(fds: *mut PollFd, count: usize, timeout: i32) -> i32;
    fn read(fd: i32, buf: *mut std::ffi::c_void, count: usize) -> isize;
}

const TCGETS: Request = 0x5401;
const TCSETS: Request = 0x5402;
const TIOCGWINSZ: Request = 0x5413;

pub(super) struct Console(Mode);

impl Console {
    pub(super) fn open() -> io::Result<Self> {
        let mut saved = Mode::default();
        // The kernel copies a complete Mode into this writable buffer.
        if unsafe { ioctl(0, TCGETS, &mut saved) } < 0 {
            return Err(io::Error::last_os_error());
        }
        let mut mode = saved;
        mode.local &= !(0x01 | 0x02 | 0x08 | 0x8000); // ISIG, ICANON, ECHO, IEXTEN
        mode.input &= !0x400; // IXON
        mode.chars[5] = 0; // VTIME
        mode.chars[6] = 1; // VMIN
        if unsafe { ioctl(0, TCSETS, &mode) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(saved))
    }

    pub(super) fn dimensions(&self) -> io::Result<(usize, usize)> {
        let mut size = [0u16; 4]; // rows, columns, x pixels, y pixels
        if unsafe { ioctl(1, TIOCGWINSZ, size.as_mut_ptr()) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok((size[1] as usize, size[0] as usize))
    }
}

impl Drop for Console {
    fn drop(&mut self) {
        // Restore canonical input and echo even when drawing or reading failed.
        unsafe { ioctl(0, TCSETS, &self.0) };
    }
}

fn byte() -> io::Result<u8> {
    let mut value = 0u8;
    // Read one byte without buffering subsequent bytes away from poll().
    match unsafe { read(0, (&mut value as *mut u8).cast(), 1) } {
        1 => Ok(value),
        0 => Err(io::Error::other("Input terminal terputus")),
        _ => Err(io::Error::last_os_error()),
    }
}

fn continuation() -> io::Result<Option<u8>> {
    let mut stdin = PollFd {
        fd: 0,
        events: 1,
        revents: 0,
    };
    // A standalone Escape key must not block waiting for an arrow sequence.
    match unsafe { poll(&mut stdin, 1, 80) } {
        0 => Ok(None),
        -1 => Err(io::Error::last_os_error()),
        _ => byte().map(Some),
    }
}

pub(super) fn key() -> io::Result<u16> {
    match byte()? {
        3 | 4 => Err(io::Error::new(io::ErrorKind::Interrupted, "Dibatalkan")),
        10 | 13 => Ok(13),
        127 => Ok(8),
        27 => match continuation()? {
            Some(b'[' | b'O') => loop {
                match continuation()? {
                    Some(b'A') => break Ok(0x148),
                    Some(b'B') => break Ok(0x150),
                    Some(0x20..=0x3f) => continue,
                    _ => break Ok(0),
                }
            },
            _ => Ok(27),
        },
        code => Ok(code.into()),
    }
}
