"""Drive the Linux release binary through a disposable pseudo-terminal."""

import os
import pty
import select
import subprocess
import tempfile
import termios
import time
from pathlib import Path


def expect(fd, text):
    deadline = time.monotonic() + 5
    output = bytearray()
    while text not in output:
        remaining = deadline - time.monotonic()
        if remaining <= 0 or not select.select([fd], [], [], remaining)[0]:
            raise AssertionError((text, output[-1024:]))
        chunk = os.read(fd, 4096)
        if not chunk:
            raise EOFError(text)
        output.extend(chunk)
    return output


def exercise(home):
    cache = home / ".cache/go-build"
    cache.mkdir(parents=True)
    sample = cache / "sample"
    sample.write_bytes(b"abc")
    keep = home / "keep"
    keep.write_bytes(b"keep")
    master, slave = pty.openpty()
    try:
        termios.tcsetwinsize(slave, (16, 48))
        original = termios.tcgetattr(slave)
        proc = subprocess.Popen(
            ["./target/release/broom"],
            stdin=slave, stdout=slave, stderr=slave,
            env={"HOME": str(home), "TERM": "xterm"},
        )
        try:
            expect(master, b"Cache Linux")
            os.write(master, b"\x1b[A")
            expect(master, b"~/.config/discord/")
            os.write(master, b"\x1b[B \r")
            assert b"tanpa Trash" in expect(master, b"Ketik yes")
            os.write(master, b"\x1b")
            expect(master, b"Batal.")
            assert sample.read_bytes() == b"abc"
            os.write(master, b"\r")
            expect(master, b"Ketik yes")
            os.write(master, b"yes\r")
            expect(master, b"3 B dihapus")
            os.write(master, b"q")
            assert proc.wait(timeout=5) == 0
            assert not sample.exists() and cache.is_dir()
            assert keep.read_bytes() == b"keep"
            assert termios.tcgetattr(slave) == original
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait()
    finally:
        os.close(master)
        os.close(slave)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as directory:
        exercise(Path(directory))
