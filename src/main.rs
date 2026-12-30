#[cfg(not(any(windows, target_os = "linux")))]
compile_error!("Broom supports Windows and Linux");

use std::env;
use std::io::{self, IsTerminal, Write};
use std::path::Path;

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
            walk(&self.path, delete, 0)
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
    fn walk(path: &Path, delete: bool, depth: usize) -> io::Result<u64> {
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
                size = size.saturating_add(walk(&child, delete, depth + 1)?);
                drop(handle);
                if delete {
                    fs::remove_dir(&child)?;
                }
            } else if metadata.is_file() {
                size = size.saturating_add(metadata.len());
                if delete {
                    fs::remove_file(&child)?;
                }
            } else {
                return Err(io::Error::other("unsupported entry inside cache"));
            }
        }
        Ok(size)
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
            Status::Ready => "Siap dibersihkan".into(),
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
            let size = match Cache::open(home, item.relative) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    return Row {
                        size: None,
                        status: Status::Missing,
                    };
                }
                Err(error) => Err(error),
                Ok(cache) => cache.walk(false),
            };
            match size {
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

fn scan(home: &Path) -> Vec<Row> {
    scan_with_processes(home, &process_names())
}

fn clean_item(home: &Path, item: &Item, row: &Row) -> io::Result<u64> {
    if row.status != Status::Ready {
        return Err(io::Error::other("Cache tidak siap"));
    }
    let cache = Cache::open(home, item.relative)?;
    let bytes = cache.walk(false)?;
    if bytes == 0 || Some(bytes) != row.size {
        return Err(io::Error::other("Ukuran berubah. Pindai ulang."));
    }
    // Check after the potentially long preflight, immediately before deleting.
    let names = process_names().map_err(|_| io::Error::other("Gagal memeriksa proses"))?;
    if running(&names, item.process) {
        return Err(io::Error::other(format!("{} masih berjalan", item.process)));
    }
    cache
        .walk(true)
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
        if row.status == Status::Ready {
            ready.push((item, row));
            println!("{}: {size} | Siap", item.id);
        } else {
            errors |= matches!(row.status, Status::Unreadable(_) | Status::Unknown);
            println!("{}: {size} | Dilewati: {}", item.id, row.detail(item));
        }
    }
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
                Ok(bytes) => println!("{}: {bytes} bytes dihapus", item.id),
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
        assert_eq!(clean_item(&root, &item, &row).unwrap(), 3);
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
            assert_eq!(clean_item(&home, &fixture, &ready[index]).unwrap(), 5);
            assert_eq!(fs::read(&keep).unwrap(), b"keep");
            assert!(!cache.join("compiled").exists());
        }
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
