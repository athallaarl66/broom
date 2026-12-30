use super::{Item, MAX_DEPTH};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};

pub(super) const HOME: &str = "HOME";
pub(super) const ITEMS: &[Item] = &[
    Item {
        id: "chrome",
        label: "Chrome",
        relative: ".cache/google-chrome/Default/Cache/Cache_Data",
        process: "chrome",
    },
    Item {
        id: "edge",
        label: "Edge",
        relative: ".cache/microsoft-edge/Default/Cache/Cache_Data",
        process: "msedge",
    },
    Item {
        id: "npm",
        label: "npm",
        relative: ".npm/_cacache",
        process: "node",
    },
    Item {
        id: "vscode",
        label: "VS Code",
        relative: ".config/Code/Cache/Cache_Data",
        process: "code",
    },
    Item {
        id: "discord",
        label: "Discord",
        relative: ".config/discord/Cache/Cache_Data",
        process: "Discord",
    },
    Item {
        id: "go-build",
        label: "Go build",
        relative: ".cache/go-build",
        process: "go",
    },
    Item {
        id: "thumbnails",
        label: "Thumbnail",
        relative: ".cache/thumbnails",
        process: "",
    },
];

unsafe extern "C" {
    fn geteuid() -> u32;
}

pub(super) fn uid() -> u32 {
    // No arguments or caller-owned memory.
    unsafe { geteuid() }
}

pub(super) fn process_names() -> io::Result<Vec<String>> {
    let mut names = Vec::new();
    let owner = uid();
    for entry in fs::read_dir("/proc")? {
        let entry = entry?;
        if !entry
            .file_name()
            .as_encoded_bytes()
            .iter()
            .all(u8::is_ascii_digit)
        {
            continue;
        }
        match entry.metadata() {
            Ok(meta) if meta.uid() != owner => continue,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
            _ => {}
        }
        // npm can change its process title. Prefer the executable over /proc/PID/comm.
        match fs::read_link(entry.path().join("exe")) {
            Ok(exe) => {
                if let Some(name) = exe.file_name() {
                    names.push(
                        name.to_string_lossy()
                            .trim_end_matches(" (deleted)")
                            .to_owned(),
                    );
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            // Protected processes (agents, keyrings) hide `exe` but not `comm`.
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                match fs::read_to_string(entry.path().join("comm")) {
                    Ok(name) => names.push(name.trim_end().to_owned()),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                    Err(e) => return Err(e),
                }
            }
            Err(e) => return Err(e),
        }
    }
    if names.is_empty() {
        return Err(io::Error::other("Daftar proses tidak tersedia"));
    }
    Ok(names)
}

// Linux O_DIRECTORY | O_NOFOLLOW. ARM uses different flag numbers from x86.
#[cfg(any(target_arch = "arm", target_arch = "aarch64"))]
const DIR_FLAGS: i32 = 0x4000 | 0x8000;
#[cfg(any(target_arch = "x86", target_arch = "x86_64", target_arch = "riscv64"))]
const DIR_FLAGS: i32 = 0x10000 | 0x20000;

fn open_dir(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(DIR_FLAGS)
        .open(path)
}

// Resolve children relative to the pinned directory, not a replaceable ancestor.
fn fd_path(dir: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()))
}

fn mount_id(dir: &File) -> io::Result<u64> {
    fs::read_to_string(format!("/proc/self/fdinfo/{}", dir.as_raw_fd()))?
        .lines()
        .find_map(|line| line.strip_prefix("mnt_id:")?.trim().parse().ok())
        .ok_or_else(|| io::Error::other("Mount tidak diketahui"))
}

fn local_mount(id: u64) -> io::Result<bool> {
    let mounts = fs::read_to_string("/proc/self/mountinfo")?;
    let kind = mounts.lines().find_map(|line| {
        if line.split_whitespace().next()?.parse::<u64>().ok()? != id {
            return None;
        }
        line.split_once(" - ")?.1.split_whitespace().next()
    });
    Ok(matches!(
        kind,
        Some("ext2" | "ext3" | "ext4" | "btrfs" | "xfs" | "f2fs" | "zfs" | "tmpfs" | "overlay")
    ))
}

pub(super) struct Cache {
    dir: File,
    mount: u64,
    owner: u32,
}

impl Cache {
    pub(super) fn open(home: &Path, relative: &str) -> io::Result<Self> {
        if !home.is_absolute() || home.parent().is_none() {
            return Err(io::Error::other("HOME tidak valid"));
        }
        let mut dir = open_dir(Path::new("/"))?;
        for part in home.components().skip(1) {
            let Component::Normal(name) = part else {
                return Err(io::Error::other("HOME tidak valid"));
            };
            dir = open_dir(&fd_path(&dir).join(name))?;
        }
        let owner = uid();
        let mount = mount_id(&dir)?;
        if dir.metadata()?.uid() != owner || !local_mount(mount)? {
            return Err(io::Error::other("HOME bukan folder lokal milik pengguna"));
        }
        let mut cache = Self { dir, mount, owner };
        for part in Path::new(relative).components() {
            let Component::Normal(name) = part else {
                return Err(io::Error::other("Lokasi cache tidak valid"));
            };
            cache.dir = cache.child(&fd_path(&cache.dir).join(name))?;
        }
        Ok(cache)
    }

    fn child(&self, path: &Path) -> io::Result<File> {
        let dir = open_dir(path)?;
        if mount_id(&dir)? != self.mount || dir.metadata()?.uid() != self.owner {
            return Err(io::Error::other("Mount atau pemilik berbeda"));
        }
        Ok(dir)
    }

    pub(super) fn walk(&self, delete: bool) -> io::Result<u64> {
        self.visit(&self.dir, delete, 0, &mut |_, _| {})
    }

    // Visits the files a cleanup would delete, without deleting them.
    pub(super) fn list(&self, seen: &mut dyn FnMut(&Path, &fs::Metadata)) -> io::Result<()> {
        self.visit(&self.dir, false, 0, seen).map(|_| ())
    }

    fn visit(
        &self,
        dir: &File,
        delete: bool,
        depth: usize,
        seen: &mut dyn FnMut(&Path, &fs::Metadata),
    ) -> io::Result<u64> {
        if depth > MAX_DEPTH {
            return Err(io::Error::other("Folder cache terlalu dalam"));
        }
        let mut size = 0u64;
        for entry in fs::read_dir(fd_path(dir))? {
            let entry = entry?;
            let meta = entry.metadata()?;
            let path = entry.path();
            if meta.uid() != self.owner {
                return Err(io::Error::other("Pemilik berbeda"));
            }
            if meta.is_dir() {
                let child = self.child(&path)?;
                size = size.saturating_add(self.visit(&child, delete, depth + 1, seen)?);
                if delete {
                    fs::remove_dir(path)?;
                }
            } else if meta.is_file() && meta.nlink() == 1 {
                size = size.saturating_add(meta.len());
                seen(&path, &meta);
                if delete {
                    fs::remove_file(path)?;
                }
            } else {
                return Err(io::Error::other("Tautan atau file khusus di dalam cache"));
            }
        }
        Ok(size)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_inside_cache_block_cleanup_without_touching_the_target() {
        let home = std::env::temp_dir().join(format!("sapu-linux-{}", std::process::id()));
        fs::create_dir(&home).unwrap();
        let cache = home.join("cache");
        fs::create_dir(&cache).unwrap();
        let keep = home.join("keep");
        fs::write(&keep, b"keep").unwrap();
        let link = cache.join("link");
        std::os::unix::fs::symlink(&keep, &link).unwrap();
        let dir = Cache::open(&home, "cache").unwrap();
        assert!(dir.walk(false).is_err());
        assert!(dir.walk(true).is_err());
        assert!(link.is_symlink());
        fs::remove_file(&link).unwrap();
        fs::hard_link(&keep, &link).unwrap();
        assert!(dir.walk(false).is_err());
        assert_eq!(fs::read(&keep).unwrap(), b"keep");
        fs::remove_dir_all(home).unwrap();
    }
}
