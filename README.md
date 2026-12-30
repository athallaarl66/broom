# Broom

[![CI](https://github.com/athallaarl66/broom/actions/workflows/ci.yml/badge.svg)](https://github.com/athallaarl66/broom/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/athallaarl66/broom?include_prereleases)](https://github.com/athallaarl66/broom/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)

Free up disk space from your terminal. Broom is a portable cleaner for caches
and temporary files on Windows and Linux.

**[Download for Windows or Linux](https://github.com/athallaarl66/broom/releases)**

```text
   ___ ___  ___  ___  __  __   Cache Windows / Offline
  | _ ) _ \/ _ \/ _ \|  \/  |
  | _ \   / (_) | (_) | |\/| |
  |___/_|_\\___/ \___/|_|  |_|
  C [#######-] 21.1 GB sisa, sampah 5.6 GB
  D [######--] 58.6 GB sisa, sampah 6.3 MB
        Cache                         Ukuran   Status
  > [x] Go build                      4.1 GB   Siap       ##########
    [x] Edge JS                     178.3 MB   Siap       #
     -  npm                           1.0 GB   Dipakai    ###
    [ ] Temp                         22.1 MB   Cek dulu   #
```

*Example screen. The menu is in Indonesian.*

- See how much each cache takes before deleting anything
- Press D to list the largest files in a row
- Risky rows are never selected in bulk and need a stronger confirmation
- One small binary, no installer, no third-party crates, no network requests

Broom is the Windows and Linux version of [Sapu](https://github.com/wafieabiyya/sapu).
Wafie Abiyya created Sapu for macOS; Athalla Arli created Broom for Windows and Linux.
Sapu's original copyright notice and MIT license are preserved in [LICENSE](LICENSE).

Broom scans 15 locations on Windows and seven on Linux: app and developer
caches, temporary files, crash dumps, thumbnails and, on Windows, the Recycle
Bin on C: and D:. It asks before deleting anything. It uses the Rust standard
library and native OS APIs. The original Go version of Sapu runs on macOS and
has a different feature set.

## Portable installation

Broom is portable. Open this repository's
[Releases](https://github.com/athallaarl66/broom/releases) page and download the
archive for your computer. Extract the entire archive, including `LICENSE`. You
do not need Rust to run a prebuilt binary.

On Windows x64:

1. Download `broom-windows-x64.zip` from Releases.
2. Right-click the file and choose **Extract All**.
3. Open the extracted folder and double-click `broom.exe`.
4. Close the applications you want to clean, then select their caches.

The pre-release executable is not code-signed; Windows may show a security
warning. To keep the results visible after the program exits, open PowerShell
in the extracted folder and run:

```powershell
.\broom.exe
```

On Linux x64, download `broom-linux-x64.tar.gz` from Releases. Extract it, open
a terminal in the extracted folder, and run:

```sh
chmod +x ./broom
./broom
```

The Linux archive is built for x64; it will not run on ARM64. Linux operation
has not yet been tested on a Linux machine. The executable
does not add itself to `PATH` or require administrator access. To remove Broom,
delete its extracted folder. Review a scan before cleaning: deletion is
permanent and does not go to the Recycle Bin or Trash.

## Build and run locally

Use a Rust toolchain with Cargo and edition 2024 support. From the repository
root, build for the machine you're using:

```sh
cargo build --release --locked --offline
```

Run the native binary from the same folder:

| Platform | Open the menu | Scan without deleting |
| --- | --- | --- |
| Windows 10/11 (PowerShell) | `.\target\release\broom.exe` | `.\target\release\broom.exe scan` |
| Linux | `./target/release/broom` | `./target/release/broom scan` |

On Linux, run Broom as your regular user with your usual `$HOME` and a readable
`/proc`. Broom refuses to open the menu or run `clean` as root, including through
`sudo`. This restriction does not apply to `scan` or `clean --dry-run`.

### Local build targets

These paths start at the repository root. The Linux musl binaries are separate
cross-builds. Neither has been tested on Linux.

| Target | Local binary |
| --- | --- |
| Windows x64 | `target/release/broom.exe` |
| Linux x64 (musl) | `target/x86_64-unknown-linux-musl/release/broom` |
| Linux ARM64 (musl) | `target/aarch64-unknown-linux-musl/release/broom` |

If you copy a binary to Linux, choose the matching CPU architecture. In the
destination folder, run `chmod +x ./broom` if needed, then `./broom scan`.

## Interactive menu

Run without arguments in an interactive ANSI terminal at least 48 columns wide.
The minimum height is 27 rows on Windows and 17 on Linux. Nothing starts
selected. Only `Siap` rows are selectable.

| Status | Meaning |
| --- | --- |
| `Siap` | Ready for cleanup |
| `Kosong` | Zero bytes |
| `Tidak ada` | Folder not found |
| `Dipakai` | Associated process running |
| `Cek gagal` | Process check failed |
| `Terblokir` | Broom could not read or validate the path or its contents |

1. Use Up/Down to inspect each path. Space toggles a row, A selects all ready
   rows, and N clears the selection.
2. Press Enter to review the selected caches and estimated sizes. Press Esc
   or submit anything other than `yes` to cancel and keep your choices.
3. Type `yes` and press Enter to permanently delete the selected contents.
   Broom bypasses the Windows Recycle Bin and Linux Trash.

Press R in the menu or Enter on the results screen to rescan. Each rescan
clears the selection. Press Q on either screen to quit.

## Command line

Append `scan` or `clean --dry-run` to the binary path to see sizes and status
without deleting files. Both commands omit missing folders.

`clean` requires interactive input and output. Typing `yes` confirms permanent
deletion for **all ready caches**. It leaves out Temp, crash dumps and the Recycle Bins,
which you can only clean from the menu.

On Windows the menu shows free space and reclaimable size for C: and D:. Press D
to list the largest files that would be deleted from the highlighted row. Rows
marked `Cek dulu` may hold something you still need: A does not select them, and
deleting them requires typing `hapus` instead of `yes`.

## What Broom checks

Broom uses fixed paths under `%USERPROFILE%` on Windows and `$HOME` on Linux.
It ignores other browser profiles and custom cache locations, including XDG
overrides. Keep the npm cache if you need offline installs.

| Cache | Windows path | Linux path | Process (Windows / Linux) |
| --- | --- | --- | --- |
| Chrome | `AppData\Local\Google\Chrome\User Data\Default\Cache\Cache_Data` | `.cache/google-chrome/Default/Cache/Cache_Data` | `chrome.exe` / `chrome` |
| Edge | `AppData\Local\Microsoft\Edge\User Data\Default\Cache\Cache_Data` | `.cache/microsoft-edge/Default/Cache/Cache_Data` | `msedge.exe` / `msedge` |
| npm | `AppData\Local\npm-cache\_cacache` | `.npm/_cacache` | `node.exe` / `node` |
| VS Code | `AppData\Roaming\Code\Cache\Cache_Data` | `.config/Code/Cache/Cache_Data` | `Code.exe` / `code` |
| Discord | `AppData\Roaming\discord\Cache\Cache_Data` | `.config/discord/Cache/Cache_Data` | `Discord.exe` / `Discord` |
| Go build | `AppData\Local\go-build` | `.cache/go-build` | `go.exe` / `go` |
| Chrome JS code cache | `AppData\Local\Google\Chrome\User Data\Default\Code Cache\js` | Not supported | `chrome.exe` |
| Edge JS code cache | `AppData\Local\Microsoft\Edge\User Data\Default\Code Cache\js` | Not supported | `msedge.exe` |
| Brave | `AppData\Local\BraveSoftware\Brave-Browser\User Data\Default\Cache\Cache_Data` | Not supported | `brave.exe` |
| Brave JS code cache | `AppData\Local\BraveSoftware\Brave-Browser\User Data\Default\Code Cache\js` | Not supported | `brave.exe` |
| Temp | `AppData\Local\Temp` | Not supported | None |
| Crash dumps | `AppData\Local\CrashDumps` | Not supported | None |
| Thumbnails | `AppData\Local\Microsoft\Windows\Explorer` | `.cache/thumbnails` | None |
| Recycle Bin C: | `C:\$Recycle.Bin` | Not supported | None |
| Recycle Bin D: | `D:\$Recycle.Bin` | Not supported | None |

On Windows, Temp, crash dumps and thumbnails follow different rules because
other programs keep using those folders:

- Temp and crash dumps: only files created and modified more than 7 days ago.
- Thumbnails: only `thumbcache_*.db` files, at any age.
- Files in use and links are left in place and counted as skipped.
- The size is not rechecked before deletion.

The JS code caches contain compiled scripts. Sites may load more slowly while
the browser rebuilds them. Broom does not target browser profile data such as
bookmarks, cookies or saved passwords. Close the browser before cleaning.

Close the apps before scanning. On Windows, Broom checks a system-wide process
snapshot. On Linux, it reads `/proc/<pid>/exe` for the current user. Broom
matches the full executable name without regard to ASCII case. It does not
check open files. An unrelated Node process can block npm cleanup, and a
renamed executable can go undetected.

Before clearing each cache, Broom rechecks its total size and the process list.
It skips the cache if the size changed, the app is running or the process check
fails. These checks miss changes that preserve the total size and cannot prevent
changes after the last check.

## Filesystem and resource limits

- On Windows, Broom accepts only fixed local drives. It rejects network and removable
  drives and stops at reparse points, including junctions and symbolic links.
- On Linux, Broom requires an absolute, user-owned `$HOME` other than `/` on `ext2`,
  `ext3`, `ext4`, `btrfs`, `xfs`, `f2fs`, `zfs`, `tmpfs` or `overlay`.
  Broom uses `/proc/self/fd`, `/proc/self/fdinfo` and `/proc/self/mountinfo`
  to check directories. Cache directories must stay on the same mount as
  `$HOME`. Broom rejects symbolic links along the path or inside a cache,
  entries owned by another user, hard-linked files and special files.

Except for the three Windows locations above, Broom stops processing a cache on an access error or beyond
64 directory levels below the cache root. It cannot restore files already
deleted. On low-end machines, scans can take longer when caches contain many
files. No minimum RAM requirement has been established.

This version has no JSON output, additional caches, Docker or project commands,
cleanup history, or release installer.

Run the tests with temporary fixtures as a regular user:

```powershell
cargo test --locked --offline
```
