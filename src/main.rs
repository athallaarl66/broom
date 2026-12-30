#[cfg(not(any(windows, target_os = "linux")))]
compile_error!("Broom supports Windows and Linux");

use std::env;
use std::io::{self, IsTerminal, Write};
use std::path::Path;

#[cfg(windows)]
mod drive;
#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod platform;
mod tui;
use platform::{Cache, HOME, ITEMS, process_names};

struct Item<'a> {
    id: &'static str,
    label: &'static str,
    relative: &'static str,
    process: &'a str,
}

#[cfg(windows)]
mod platform {
    use super::Item;
    use std::fs::{self, File, OpenOptions};
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
    use std::path::{Component, Path, PathBuf, Prefix};
    use std::time::{Duration, SystemTime};

    pub(super) const HOME: &str = "USERPROFILE";

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDriveTypeW(root: *const u16) -> u32;
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> RawHandle;
        fn Process32FirstW(snapshot: RawHandle, entry: *mut ProcessEntry) -> i32;
        fn Process32NextW(snapshot: RawHandle, entry: *mut ProcessEntry) -> i32;
    }

    // PROCESSENTRY32W uses a pointer-sized heap ID on both Windows architectures.
    #[repr(C)]
    struct ProcessEntry {
        size: u32,
        usage: u32,
        pid: u32,
        heap_id: usize,
        module_id: u32,
        threads: u32,
        parent: u32,
        priority: i32,
        flags: u32,
        image: [u16; 260],
    }

    const REPARSE_POINT: u32 = 0x400;
    const BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const OPEN_REPARSE_POINT: u32 = 0x0020_0000;

    pub(super) const ITEMS: &[Item] = &[
        Item {
            id: "chrome",
            label: "Chrome",
            relative: r"AppData\Local\Google\Chrome\User Data\Default\Cache\Cache_Data",
            process: "chrome.exe",
        },
        Item {
            id: "edge",
            label: "Edge",
            relative: r"AppData\Local\Microsoft\Edge\User Data\Default\Cache\Cache_Data",
            process: "msedge.exe",
        },
        Item {
            id: "npm",
            label: "npm",
            relative: r"AppData\Local\npm-cache\_cacache",
            process: "node.exe",
        },
        Item {
            id: "vscode",
            label: "VS Code",
            relative: r"AppData\Roaming\Code\Cache\Cache_Data",
            process: "Code.exe",
        },
        Item {
            id: "discord",
            label: "Discord",
            relative: r"AppData\Roaming\discord\Cache\Cache_Data",
            process: "Discord.exe",
        },
        Item {
            id: "go-build",
            label: "Go build",
            relative: r"AppData\Local\go-build",
            process: "go.exe",
        },
        Item {
            id: "chrome-js",
            label: "Chrome JS",
            relative: r"AppData\Local\Google\Chrome\User Data\Default\Code Cache\js",
            process: "chrome.exe",
        },
        Item {
            id: "edge-js",
            label: "Edge JS",
            relative: r"AppData\Local\Microsoft\Edge\User Data\Default\Code Cache\js",
            process: "msedge.exe",
        },
        Item {
            id: "brave",
            label: "Brave",
            relative: r"AppData\Local\BraveSoftware\Brave-Browser\User Data\Default\Cache\Cache_Data",
            process: "brave.exe",
        },
        Item {
            id: "brave-js",
            label: "Brave JS",
            relative: r"AppData\Local\BraveSoftware\Brave-Browser\User Data\Default\Code Cache\js",
            process: "brave.exe",
        },
        // Temporary files: no owning process, see `lenient` and `sweep`.
        Item {
            id: "temp",
            label: "Temp",
            relative: r"AppData\Local\Temp",
            process: "",
        },
        Item {
            id: "crash-dumps",
            label: "CrashDump",
            relative: r"AppData\Local\CrashDumps",
            process: "",
        },
        Item {
            id: "thumbnails",
            label: "Thumbnail",
            relative: r"AppData\Local\Microsoft\Windows\Explorer",
            process: "",
        },
        // Recycle Bins are emptied through the Windows API, never walked.
        Item {
            id: "bin-c",
            label: "Sampah C",
            relative: r"C:\$Recycle.Bin",
            process: "",
        },
        Item {
            id: "bin-d",
            label: "Sampah D",
            relative: r"D:\$Recycle.Bin",
            process: "",
        },
    ];

    pub(super) struct Cache {
        path: PathBuf,
        _handles: Vec<File>,
    }

    impl Cache {
        pub(super) fn open(home: &Path, relative: &str) -> io::Result<Self> {
            let path = home.join(relative);
            let handles = lock_path(&path)?;
            Ok(Self {
                path,
                _handles: handles,
            })
        }

        pub(super) fn walk(&self, delete: bool) -> io::Result<u64> {
            walk(&self.path, delete, 0, &mut |_, _| {})
        }

        // Visits the files a cleanup would delete, without deleting them.
        pub(super) fn list(
            &self,
            thumbnails: Option<bool>,
            seen: &mut dyn FnMut(&Path, &fs::Metadata),
        ) -> io::Result<()> {
            match thumbnails {
                Some(thumbnails) => {
                    let cutoff = SystemTime::now() - STALE_AGE;
                    sweep(&self.path, thumbnails, cutoff, false, 0, seen)?;
                }
                None => {
                    walk(&self.path, false, 0, seen)?;
                }
            }
            Ok(())
        }

        // For folders other programs keep using: returns (bytes, skipped entries).
        pub(super) fn sweep(&self, thumbnails: bool, delete: bool) -> io::Result<(u64, u64)> {
            let cutoff = SystemTime::now() - STALE_AGE;
            sweep(&self.path, thumbnails, cutoff, delete, 0, &mut |_, _| {})
        }
    }

    // Keep each directory open without FILE_SHARE_DELETE while traversing it.
    fn lock_dir(path: &Path) -> io::Result<File> {
        let handle = OpenOptions::new()
            .read(true)
            .share_mode(0x1 | 0x2)
            .custom_flags(BACKUP_SEMANTICS | OPEN_REPARSE_POINT)
            .open(path)?;
        let metadata = handle.metadata()?;
        if !metadata.is_dir() || metadata.file_attributes() & REPARSE_POINT != 0 {
            return Err(io::Error::other(
                "directory is a reparse point or is not a directory",
            ));
        }
        Ok(handle)
    }

    pub(super) fn local_drive(path: &Path) -> bool {
        let mut components = path.components();
        let Some(Component::Prefix(prefix)) = components.next() else {
            return false;
        };
        let Prefix::Disk(letter) = prefix.kind() else {
            return false;
        };
        if components.next() != Some(Component::RootDir) {
            return false;
        }
        let root = format!("{}:\\", char::from(letter));
        let wide: Vec<u16> = std::ffi::OsStr::new(&root)
            .encode_wide()
            .chain(Some(0))
            .collect();
        // DRIVE_FIXED excludes network and removable drives.
        unsafe { GetDriveTypeW(wide.as_ptr()) == 3 }
    }

    fn lock_path(path: &Path) -> io::Result<Vec<File>> {
        if !local_drive(path) {
            return Err(io::Error::other("path is not on a fixed local drive"));
        }
        let mut current = PathBuf::new();
        let mut handles = Vec::new();
        for component in path.components() {
            match component {
                Component::Prefix(_) | Component::RootDir => current.push(component),
                Component::Normal(_) => {
                    current.push(component);
                    handles.push(lock_dir(&current)?);
                }
                _ => return Err(io::Error::other("invalid path component")),
            }
        }
        Ok(handles)
    }

    // A reparse point is never followed or removed. Errors stop the current item.
    fn walk(
        path: &Path,
        delete: bool,
        depth: usize,
        seen: &mut dyn FnMut(&Path, &fs::Metadata),
    ) -> io::Result<u64> {
        if depth > super::MAX_DEPTH {
            return Err(io::Error::other("Folder cache terlalu dalam"));
        }
        let mut size = 0u64;
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            let child = entry.path();
            let metadata = fs::symlink_metadata(&child)?;
            if metadata.file_attributes() & REPARSE_POINT != 0 {
                return Err(io::Error::other("reparse point inside cache"));
            }
            if metadata.is_dir() {
                let handle = lock_dir(&child)?;
                size = size.saturating_add(walk(&child, delete, depth + 1, seen)?);
                drop(handle);
                if delete {
                    fs::remove_dir(&child)?;
                }
            } else if metadata.is_file() {
                size = size.saturating_add(metadata.len());
                seen(&child, &metadata);
                if delete {
                    fs::remove_file(&child)?;
                }
            } else {
                return Err(io::Error::other("unsupported entry inside cache"));
            }
        }
        Ok(size)
    }

    const STALE_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);

    // Creation time counts too: extracted files keep their old modification time.
    fn is_old(metadata: &fs::Metadata, cutoff: SystemTime) -> bool {
        let before = |time: io::Result<SystemTime>| time.is_ok_and(|time| time < cutoff);
        before(metadata.modified()) && before(metadata.created())
    }

    // Links are never followed or removed. A failing entry is counted and skipped.
    fn sweep(
        path: &Path,
        thumbnails: bool,
        cutoff: SystemTime,
        delete: bool,
        depth: usize,
        seen: &mut dyn FnMut(&Path, &fs::Metadata),
    ) -> io::Result<(u64, u64)> {
        let (mut bytes, mut skipped) = (0u64, 0u64);
        for entry in fs::read_dir(path)? {
            let Ok(entry) = entry else {
                skipped += 1;
                continue;
            };
            let child = entry.path();
            let Ok(metadata) = fs::symlink_metadata(&child) else {
                skipped += 1;
                continue;
            };
            if metadata.file_attributes() & REPARSE_POINT != 0 {
                skipped += 1;
            } else if metadata.is_dir() {
                if thumbnails {
                    continue;
                }
                if depth >= super::MAX_DEPTH {
                    skipped += 1;
                    continue;
                }
                let was_old = is_old(&metadata, cutoff);
                let inner = lock_dir(&child)
                    .and_then(|_handle| sweep(&child, thumbnails, cutoff, delete, depth + 1, seen));
                match inner {
                    Ok((inner_bytes, inner_skipped)) => {
                        bytes = bytes.saturating_add(inner_bytes);
                        skipped += inner_skipped;
                        // Fails harmlessly while the directory still has files.
                        if delete && was_old {
                            let _ = fs::remove_dir(&child);
                        }
                    }
                    Err(_) => skipped += 1,
                }
            } else {
                let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                let wanted = if thumbnails {
                    name.starts_with("thumbcache_") && name.ends_with(".db")
                } else {
                    is_old(&metadata, cutoff)
                };
                if !wanted {
                    continue;
                }
                if delete && fs::remove_file(&child).is_err() {
                    skipped += 1;
                    continue;
                }
                seen(&child, &metadata);
                bytes = bytes.saturating_add(metadata.len());
            }
        }
        Ok((bytes, skipped))
    }

    pub(super) fn process_names() -> io::Result<Vec<String>> {
        const TH32CS_SNAPPROCESS: u32 = 2;
        const ERROR_NO_MORE_FILES: i32 = 18;
        // Use a local Unicode snapshot, independent of tasklist and the console code page.
        let raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if raw as isize == -1 {
            return Err(io::Error::last_os_error());
        }
        // The snapshot has one owner. The entry contains only integers and a UTF-16 buffer.
        let snapshot = unsafe { OwnedHandle::from_raw_handle(raw) };
        let mut entry: ProcessEntry = unsafe { std::mem::zeroed() };
        entry.size = size_of::<ProcessEntry>() as u32;
        if unsafe { Process32FirstW(snapshot.as_raw_handle(), &mut entry) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut names = Vec::new();
        loop {
            let end = entry
                .image
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.image.len());
            names.push(String::from_utf16_lossy(&entry.image[..end]));
            if unsafe { Process32NextW(snapshot.as_raw_handle(), &mut entry) } == 0 {
                let error = io::Error::last_os_error();
                return if error.raw_os_error() == Some(ERROR_NO_MORE_FILES) {
                    Ok(names)
                } else {
                    Err(error)
                };
            }
        }
    }
}

// Bound recursion and the number of open directory handles on small machines.
const MAX_DEPTH: usize = 64;
const WARNING: &str = if cfg!(windows) {
    "Hapus permanen, tanpa Recycle Bin."
} else {
    "Hapus permanen, tanpa Trash."
};

#[derive(Debug, PartialEq)]
enum Action {
    Menu,
    Scan,
    Clean { dry_run: bool },
}

fn parse_args(args: &[String]) -> Result<Action, &'static str> {
    match args {
        [] => Ok(Action::Menu),
        [command] if command == "scan" => Ok(Action::Scan),
        [command] if command == "clean" => Ok(Action::Clean { dry_run: false }),
        [command, flag] if command == "clean" && flag == "--dry-run" => {
            Ok(Action::Clean { dry_run: true })
        }
        _ => Err("Usage: broom [scan | clean [--dry-run]]"),
    }
}

fn running(processes: &[String], name: &str) -> bool {
    processes
        .iter()
        .any(|image| image.eq_ignore_ascii_case(name))
}

#[derive(PartialEq)]
enum Status {
    Ready,
    Empty,
    Missing,
    Busy,
    Unknown,
    Unreadable(String),
}

// Temporary folders change constantly and hold locked files, so they are swept.
fn lenient(item: &Item) -> bool {
    cfg!(windows) && matches!(item.id, "temp" | "crash-dumps" | "thumbnails")
}

fn is_bin(item: &Item) -> bool {
    cfg!(windows) && item.id.starts_with("bin-")
}

// These may hold something the user still wants, so they are never selected in bulk.
fn needs_check(item: &Item) -> bool {
    is_bin(item) || matches!(item.id, "temp" | "crash-dumps")
}

struct Found {
    name: String,
    size: u64,
    days: u64,
}

// The files a cleanup would delete, largest first. Recycle Bins are not listed.
fn list_files(home: &Path, item: &Item) -> io::Result<Vec<Found>> {
    let cache = Cache::open(home, item.relative)?;
    let folder = home.join(item.relative);
    let mut found = Vec::new();
    let mut seen = |path: &Path, metadata: &std::fs::Metadata| {
        let age = metadata.modified().ok().and_then(|t| t.elapsed().ok());
        let name = path
            .strip_prefix(&folder)
            .ok()
            .or_else(|| path.file_name().map(Path::new))
            .unwrap_or(path);
        found.push(Found {
            name: name.to_string_lossy().into_owned(),
            size: metadata.len(),
            days: age.map_or(0, |age| age.as_secs() / 86400),
        });
    };
    #[cfg(windows)]
    cache.list(lenient(item).then(|| item.id == "thumbnails"), &mut seen)?;
    #[cfg(not(windows))]
    cache.list(&mut seen)?;
    found.sort_by_key(|file| std::cmp::Reverse(file.size));
    Ok(found)
}

// Free space and reclaimable bytes for C: and D:.
fn drive_summary(home: &Path, rows: &[Row]) -> String {
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut text = String::new();
    #[cfg(windows)]
    for letter in ['C', 'D'] {
        let root = format!("{letter}:\\");
        let Some((free, total)) = drive::space(&root) else {
            continue;
        };
        let junk = ITEMS
            .iter()
            .zip(rows)
            .filter(|(item, row)| {
                let path = if is_bin(item) {
                    Path::new(item.relative)
                } else {
                    home
                };
                path.to_string_lossy().starts_with(letter)
                    && matches!(row.status, Status::Ready | Status::Busy)
            })
            .filter_map(|(_, row)| row.size)
            .fold(0, u64::saturating_add);
        // The bar shows how full the drive is.
        let used = ((total - free) as f64 / total.max(1) as f64 * 8.0).round() as usize;
        text.push_str(&format!(
            "  {letter} [{:-<8}] {} sisa, sampah {}\n",
            "#".repeat(used.min(8)),
            tui::size_label(free),
            tui::size_label(junk)
        ));
    }
    #[cfg(not(windows))]
    let _ = (home, rows);
    text
}

// Returns (bytes, skipped entries).
fn measure(cache: &Cache, item: &Item, delete: bool) -> io::Result<(u64, u64)> {
    #[cfg(windows)]
    if lenient(item) {
        return cache.sweep(item.id == "thumbnails", delete);
    }
    #[cfg(not(windows))]
    let _ = item;
    Ok((cache.walk(delete)?, 0))
}

struct Row {
    size: Option<u64>,
    status: Status,
}

impl Row {
    fn detail(&self, item: &Item) -> String {
        match &self.status {
            Status::Ready if item.id == "npm" => {
                "npm mungkin perlu internet saat instal ulang.".into()
            }
            Status::Ready if lenient(item) && item.id != "thumbnails" => {
                "Hanya file >7 hari; yang dipakai dilewati.".into()
            }
            Status::Ready => "Siap dibersihkan".into(),
            Status::Empty if lenient(item) && item.id != "thumbnails" => {
                "Tidak ada file berumur >7 hari.".into()
            }
            Status::Empty => "Kosong".into(),
            Status::Missing => "Folder tidak ditemukan".into(),
            Status::Busy => format!("Tutup {} lalu pindai ulang.", item.process),
            Status::Unknown => "Gagal memeriksa proses. Coba lagi.".into(),
            Status::Unreadable(reason) => format!("Tidak dapat dibaca: {reason}"),
        }
    }
}

fn scan_with_processes(home: &Path, processes: &io::Result<Vec<String>>) -> Vec<Row> {
    ITEMS
        .iter()
        .map(|item| {
            let size = current_size(home, item);
            match size {
                Err(error) if error.kind() == io::ErrorKind::NotFound => Row {
                    size: None,
                    status: Status::Missing,
                },
                Err(error) => Row {
                    size: None,
                    status: Status::Unreadable(error.to_string()),
                },
                Ok(size) => Row {
                    size: Some(size),
                    status: match processes {
                        _ if size == 0 => Status::Empty,
                        Err(_) => Status::Unknown,
                        Ok(list) if running(list, item.process) => Status::Busy,
                        Ok(_) => Status::Ready,
                    },
                },
            }
        })
        .collect()
}

fn current_size(home: &Path, item: &Item) -> io::Result<u64> {
    #[cfg(windows)]
    if is_bin(item) {
        return drive::bin_size(&item.relative[..3]);
    }
    let cache = Cache::open(home, item.relative)?;
    measure(&cache, item, false).map(|(bytes, _)| bytes)
}

fn scan(home: &Path) -> Vec<Row> {
    scan_with_processes(home, &process_names())
}

fn clean_item(home: &Path, item: &Item, row: &Row) -> io::Result<(u64, u64)> {
    if row.status != Status::Ready {
        return Err(io::Error::other("Cache tidak siap"));
    }
    #[cfg(windows)]
    if is_bin(item) {
        let root = &item.relative[..3];
        let bytes = drive::bin_size(root)?;
        if Some(bytes) != row.size {
            return Err(io::Error::other("Ukuran berubah. Pindai ulang."));
        }
        drive::empty_bin(root)?;
        return Ok((bytes, 0));
    }
    let cache = Cache::open(home, item.relative)?;
    let (bytes, _) = measure(&cache, item, false)?;
    if bytes == 0 || (!lenient(item) && Some(bytes) != row.size) {
        return Err(io::Error::other("Ukuran berubah. Pindai ulang."));
    }
    // Check after the potentially long preflight, immediately before deleting.
    let names = process_names().map_err(|_| io::Error::other("Gagal memeriksa proses"))?;
    if running(&names, item.process) {
        return Err(io::Error::other(format!("{} masih berjalan", item.process)));
    }
    measure(&cache, item, true)
        .map_err(|e| io::Error::other(format!("Mungkin terhapus sebagian: {e}")))
}

fn run(action: Action, home: &Path) -> io::Result<()> {
    let delete = action == (Action::Clean { dry_run: false });
    if delete && (!io::stdin().is_terminal() || !io::stdout().is_terminal()) {
        return Err(io::Error::other("clean requires an interactive terminal"));
    }
    if action == (Action::Clean { dry_run: true }) {
        println!("Simulasi: tidak ada file yang dihapus.");
    }
    let rows = scan(home);
    let mut errors = false;
    let mut ready = Vec::new();
    for (item, row) in ITEMS.iter().zip(&rows) {
        if row.status == Status::Missing {
            continue;
        }
        let size = row
            .size
            .map_or_else(|| "-".into(), |n| format!("{n} bytes"));
        if row.status == Status::Ready && needs_check(item) {
            println!("{}: {size} | Cek dulu (pilih lewat menu)", item.id);
        } else if row.status == Status::Ready {
            ready.push((item, row));
            println!("{}: {size} | Siap", item.id);
        } else {
            errors |= matches!(row.status, Status::Unreadable(_) | Status::Unknown);
            println!("{}: {size} | Dilewati: {}", item.id, row.detail(item));
        }
    }
    print!("{}", drive_summary(home, &rows));
    if ready.is_empty() {
        println!("Tidak ada cache yang siap dibersihkan.");
    } else if delete {
        if ready.iter().any(|(item, _)| item.id == "npm") {
            println!("npm mungkin perlu internet saat instal ulang.");
        }
        println!("{WARNING}");
        print!("Hapus {} cache berstatus Siap? Ketik yes: ", ready.len());
        io::stdout().flush()?;
        let mut answer = String::new();
        io::stdin().read_line(&mut answer)?;
        if answer.trim() != "yes" {
            println!("Batal.");
            return Ok(());
        }
        for (item, row) in ready {
            match clean_item(home, item, row) {
                Ok((bytes, 0)) => println!("{}: {bytes} bytes dihapus", item.id),
                Ok((bytes, skipped)) => {
                    println!("{}: {bytes} bytes dihapus, {skipped} dilewati", item.id)
                }
                Err(error) => {
                    eprintln!("{}: {error}", item.id);
                    errors = true;
                }
            }
        }
    }
    if errors {
        return Err(io::Error::other("one or more items could not be processed"));
    }
    Ok(())
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let result = parse_args(&args)
        .map_err(io::Error::other)
        .and_then(|action| {
            #[cfg(target_os = "linux")]
            if platform::uid() == 0
                && matches!(action, Action::Menu | Action::Clean { dry_run: false })
            {
                return Err(io::Error::other(
                    "Jalankan di terminal pengguna biasa, tanpa sudo",
                ));
            }
            let home = env::var_os(HOME)
                .filter(|path| !path.is_empty())
                .ok_or_else(|| io::Error::other(format!("{HOME} is missing")))?;
            let home = Path::new(&home);
            if !home.is_absolute() || home.parent().is_none() {
                return Err(io::Error::other("Folder pengguna tidak valid"));
            }
            if action == Action::Menu {
                tui::menu(home)
            } else {
                run(action, home)
            }
        });
    if let Err(error) = result {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[cfg(windows)]
    use std::process::Command;

    #[test]
    fn unknown_command_is_rejected() {
        assert!(parse_args(&["erase".into()]).is_err());
    }

    #[test]
    fn no_arguments_opens_the_interactive_menu() {
        assert_eq!(parse_args(&[]), Ok(Action::Menu));
    }

    #[cfg(windows)]
    #[test]
    fn network_paths_are_rejected() {
        assert!(!platform::local_drive(Path::new(r"\\server\share\cache")));
    }

    #[test]
    fn scan_and_clean_operate_on_fixture_contents() {
        let root = env::temp_dir().join(format!("sapu-test-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join("nested")).unwrap();
        fs::write(root.join("nested").join("cache"), b"test").unwrap();
        let handles = Cache::open(&root, "").unwrap();
        assert_eq!(handles.walk(false).unwrap(), 4);
        assert!(root.join("nested").join("cache").exists());
        assert_eq!(handles.walk(true).unwrap(), 4);
        assert!(!root.join("nested").exists());
        drop(handles);
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn overly_deep_cache_is_skipped_before_cleanup() {
        let home = env::temp_dir().join(format!("sapu-deep-{}", std::process::id()));
        fs::create_dir(&home).unwrap();
        let mut nested = home.join(ITEMS[0].relative);
        for _ in 0..=MAX_DEPTH {
            nested.push("d");
        }
        fs::create_dir_all(&nested).unwrap();
        let data = nested.join("keep");
        fs::write(&data, b"keep").unwrap();
        let rows = scan_with_processes(&home, &Ok(vec![]));
        assert!(
            matches!(&rows[0].status, Status::Unreadable(reason) if reason.contains("terlalu dalam"))
        );
        assert!(clean_item(&home, &ITEMS[0], &rows[0]).is_err());
        assert_eq!(fs::read(data).unwrap(), b"keep");
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn cleanup_rechecks_size_and_process_before_touching_files() {
        let root = env::temp_dir().join(format!("sapu-review-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let cache = root.join("cache");
        fs::create_dir(&cache).unwrap();
        let file = cache.join("file");
        fs::write(&file, b"new").unwrap();
        let exe = env::current_exe().unwrap();
        let name = exe.file_name().unwrap().to_str().unwrap();
        assert!(running(&process_names().unwrap(), name));
        let item = Item {
            id: "fixture",
            label: "Fixture",
            relative: "cache",
            process: "sapu-no-such-app.exe",
        };
        let mut row = Row {
            size: Some(1),
            status: Status::Ready,
        };
        let err = clean_item(&root, &item, &row).unwrap_err();
        assert!(err.to_string().contains("berubah"));
        row.size = Some(3);
        let active = Item {
            process: name,
            ..item
        };
        let err = clean_item(&root, &active, &row).unwrap_err();
        assert!(err.to_string().contains("berjalan"));
        assert_eq!(fs::read(&file).unwrap(), b"new");
        assert_eq!(clean_item(&root, &item, &row).unwrap(), (3, 0));
        assert!(!file.exists());
        fs::remove_dir(cache).unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn running_process_matching_is_exact() {
        let output = &["CHROME.exe".into(), "node.exe".into()];
        assert!(running(output, "chrome.exe"));
        assert!(!running(output, "edge.exe"));
        assert!(!running(output, "ode.exe"));
    }

    #[cfg(windows)]
    #[test]
    fn browser_code_caches_only_remove_their_own_fixture_contents() {
        let home = env::temp_dir().join(format!("broom-code-cache-{}", std::process::id()));
        fs::create_dir(&home).unwrap();
        let outside = home.join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("keep"), b"outside").unwrap();
        for id in ["chrome-js", "edge-js", "brave", "brave-js"] {
            let item = ITEMS
                .iter()
                .find(|item| item.id == id)
                .expect("cache is in catalog");
            let cache = home.join(item.relative);
            fs::create_dir_all(&cache).unwrap();
            fs::write(cache.join("compiled"), b"cache").unwrap();
            let profile = cache.parent().unwrap().parent().unwrap();
            let keep = profile.join("Bookmarks");
            fs::write(&keep, b"keep").unwrap();
            let rows = scan_with_processes(&home, &Ok(vec![item.process.to_owned()]));
            let index = ITEMS.iter().position(|entry| entry.id == id).unwrap();
            assert!(rows[index].status == Status::Busy);
            assert!(clean_item(&home, item, &rows[index]).is_err());
            assert_eq!(fs::read(cache.join("compiled")).unwrap(), b"cache");
            let unknown = scan_with_processes(&home, &Err(io::Error::other("unavailable")));
            assert!(unknown[index].status == Status::Unknown);
            assert!(clean_item(&home, item, &unknown[index]).is_err());
            let junction = cache.join("link");
            let output = Command::new("cmd.exe")
                .args(["/C", "mklink", "/J"])
                .arg(&junction)
                .arg(&outside)
                .output()
                .unwrap();
            assert!(output.status.success());
            let blocked = scan_with_processes(&home, &Ok(vec![]));
            assert!(matches!(blocked[index].status, Status::Unreadable(_)));
            assert!(clean_item(&home, item, &blocked[index]).is_err());
            assert_eq!(fs::read(outside.join("keep")).unwrap(), b"outside");
            fs::remove_dir(junction).unwrap();
            let ready = scan_with_processes(&home, &Ok(vec![]));
            let fixture = Item {
                id: item.id,
                label: item.label,
                relative: item.relative,
                process: "broom-test-no-such-process.exe",
            };
            assert_eq!(clean_item(&home, &fixture, &ready[index]).unwrap(), (5, 0));
            assert_eq!(fs::read(&keep).unwrap(), b"keep");
            assert!(!cache.join("compiled").exists());
        }
        fs::remove_dir_all(home).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn temp_sweep_keeps_recent_locked_and_linked_files() {
        use std::os::windows::fs::{FileTimesExt, OpenOptionsExt};
        let root = env::temp_dir().join(format!("broom-sweep-{}", std::process::id()));
        let cache = root.join("cache");
        let outside = root.join("outside");
        fs::create_dir_all(cache.join("nested")).unwrap();
        fs::create_dir(&outside).unwrap();
        let past = std::time::SystemTime::now() - std::time::Duration::from_secs(30 * 86400);
        let times = fs::FileTimes::new().set_modified(past).set_created(past);
        let aged = |path: &Path| {
            fs::write(path, b"old").unwrap();
            let file = fs::OpenOptions::new().write(true).open(path).unwrap();
            file.set_times(times).unwrap();
        };
        let old = cache.join("nested").join("old");
        let locked = cache.join("locked");
        let kept = outside.join("keep");
        aged(&old);
        aged(&locked);
        aged(&kept);
        let recent = cache.join("recent");
        fs::write(&recent, b"new").unwrap();
        let junction = cache.join("link");
        let output = Command::new("cmd.exe")
            .args(["/C", "mklink", "/J"])
            .arg(&junction)
            .arg(&outside)
            .output()
            .unwrap();
        assert!(output.status.success());
        let holder = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&locked)
            .unwrap();
        let handles = Cache::open(&root, "cache").unwrap();
        assert_eq!(handles.sweep(false, false).unwrap(), (6, 1));
        assert!(old.exists());
        assert_eq!(handles.sweep(false, true).unwrap(), (3, 2));
        assert!(!old.exists());
        assert!(locked.exists() && recent.exists() && kept.exists());
        drop(holder);
        drop(handles);
        fs::remove_dir(junction).unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn thumbnail_sweep_removes_only_thumbnail_databases() {
        let root = env::temp_dir().join(format!("broom-thumbs-{}", std::process::id()));
        let cache = root.join("cache");
        fs::create_dir_all(cache.join("sub")).unwrap();
        let thumbs = cache.join("thumbcache_96.db");
        let icons = cache.join("iconcache_96.db");
        let nested = cache.join("sub").join("thumbcache_1.db");
        for file in [&thumbs, &icons, &nested] {
            fs::write(file, b"db").unwrap();
        }
        let handles = Cache::open(&root, "cache").unwrap();
        assert_eq!(handles.sweep(true, true).unwrap(), (2, 0));
        assert!(!thumbs.exists() && icons.exists() && nested.exists());
        drop(handles);
        fs::remove_dir_all(root).unwrap();
    }

    // Backdates a file or directory.
    #[cfg(windows)]
    fn set_age(path: &Path, created_days: u64, modified_days: u64) {
        use std::os::windows::fs::{FileTimesExt, OpenOptionsExt};
        let ago =
            |days| std::time::SystemTime::now() - std::time::Duration::from_secs(days * 86400);
        let times = fs::FileTimes::new()
            .set_created(ago(created_days))
            .set_modified(ago(modified_days));
        // FILE_FLAG_BACKUP_SEMANTICS is required to open a directory.
        let handle = fs::OpenOptions::new()
            .write(true)
            .custom_flags(0x0200_0000)
            .open(path)
            .unwrap();
        handle.set_times(times).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn temporary_locations_apply_their_own_rule_from_scan_to_cleanup() {
        let home = env::temp_dir().join(format!("broom-rules-{}", std::process::id()));
        fs::create_dir(&home).unwrap();
        for id in ["temp", "crash-dumps", "thumbnails"] {
            let index = ITEMS.iter().position(|item| item.id == id).unwrap();
            let item = &ITEMS[index];
            let folder = home.join(item.relative);
            fs::create_dir_all(&folder).unwrap();
            let old = folder.join("old.bin");
            let new = folder.join("new.bin");
            let thumbs = folder.join("thumbcache_32.db");
            fs::write(&old, b"old").unwrap();
            set_age(&old, 30, 30);
            fs::write(&new, b"new!").unwrap();
            fs::write(&thumbs, b"thumb").unwrap();
            let rows = scan_with_processes(&home, &Ok(vec![]));
            let expected = if id == "thumbnails" { 5 } else { 3 };
            assert_eq!(rows[index].size, Some(expected), "{id}");
            // A new file appearing after the scan must not block the cleanup.
            fs::write(folder.join("late"), b"late").unwrap();
            assert_eq!(
                clean_item(&home, item, &rows[index]).unwrap(),
                (expected, 0),
                "{id}"
            );
            assert_eq!(old.exists(), id == "thumbnails", "{id}");
            assert_eq!(thumbs.exists(), id != "thumbnails", "{id}");
            assert!(new.exists() && folder.join("late").exists(), "{id}");
            fs::remove_dir_all(folder).unwrap();
        }
        fs::remove_dir_all(home).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn temp_sweep_needs_both_dates_old_and_prunes_only_old_empty_directories() {
        let root = env::temp_dir().join(format!("broom-age-{}", std::process::id()));
        let cache = root.join("cache");
        let old_dir = cache.join("old-dir");
        let new_dir = cache.join("new-dir");
        fs::create_dir_all(&old_dir).unwrap();
        fs::create_dir(&new_dir).unwrap();
        // Extracted files: old modification time, recent creation time.
        let extracted = cache.join("extracted");
        fs::write(&extracted, b"keep").unwrap();
        set_age(&extracted, 1, 400);
        let edited = cache.join("edited");
        fs::write(&edited, b"keep").unwrap();
        set_age(&edited, 400, 1);
        let borderline = cache.join("six-days");
        fs::write(&borderline, b"keep").unwrap();
        set_age(&borderline, 6, 6);
        let stale = old_dir.join("stale");
        fs::write(&stale, b"old").unwrap();
        set_age(&stale, 8, 8);
        set_age(&old_dir, 30, 30);
        let handles = Cache::open(&root, "cache").unwrap();
        assert_eq!(handles.sweep(false, true).unwrap(), (3, 0));
        assert!(extracted.exists() && edited.exists() && borderline.exists());
        assert!(!old_dir.exists() && new_dir.exists());
        drop(handles);
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn temp_sweep_leaves_files_beyond_the_depth_limit() {
        let root = env::temp_dir().join(format!("broom-sweep-deep-{}", std::process::id()));
        let cache = root.join("cache");
        let mut nested = cache.clone();
        for _ in 0..=MAX_DEPTH {
            nested.push("d");
        }
        fs::create_dir_all(&nested).unwrap();
        let file = nested.join("keep");
        fs::write(&file, b"keep").unwrap();
        set_age(&file, 30, 30);
        let handles = Cache::open(&root, "cache").unwrap();
        assert_eq!(handles.sweep(false, true).unwrap(), (0, 1));
        assert!(file.exists());
        drop(handles);
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn detail_lists_old_files_largest_first_without_deleting() {
        let home = env::temp_dir().join(format!("broom-list-{}", std::process::id()));
        let item = ITEMS.iter().find(|item| item.id == "temp").unwrap();
        let folder = home.join(item.relative);
        fs::create_dir_all(folder.join("sub")).unwrap();
        for (name, data) in [("small", "1"), (r"sub\big", "12345")] {
            fs::write(folder.join(name), data).unwrap();
            set_age(&folder.join(name), 30, 30);
        }
        fs::write(folder.join("recent"), b"recent").unwrap();
        let found = list_files(&home, item).unwrap();
        let names: Vec<_> = found.iter().map(|file| file.name.as_str()).collect();
        assert_eq!(names, [r"sub\big", "small"]);
        assert_eq!((found[0].size, found[0].days), (5, 30));
        assert!(folder.join("small").exists());
        fs::remove_dir_all(home).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn junction_is_not_followed_or_deleted() {
        let root = env::temp_dir().join(format!("sapu-junction-test-{}", std::process::id()));
        let outside = root.join("outside");
        let cache = root.join("cache");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::create_dir(&cache).unwrap();
        fs::write(outside.join("keep"), b"keep").unwrap();
        let junction = cache.join("link");
        let output = Command::new("cmd.exe")
            .args(["/C", "mklink", "/J"])
            .arg(&junction)
            .arg(&outside)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let handles = Cache::open(&root, "cache").unwrap();
        assert!(handles.walk(true).is_err());
        assert_eq!(fs::read(outside.join("keep")).unwrap(), b"keep");
        drop(handles);
        fs::remove_dir(&junction).unwrap();
        fs::remove_dir(&cache).unwrap();
        fs::remove_file(outside.join("keep")).unwrap();
        fs::remove_dir(&outside).unwrap();
        fs::remove_dir(root).unwrap();
    }
}
