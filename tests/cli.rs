use std::fs;
use std::process::{Command, Stdio};

#[cfg(windows)]
const HOME: &str = "USERPROFILE";
#[cfg(target_os = "linux")]
const HOME: &str = "HOME";

#[test]
fn offline_preview_and_piped_clean_leave_the_fixture_untouched() {
    let home = std::env::temp_dir().join(format!("sapu-cli-{}", std::process::id()));
    fs::create_dir(&home).unwrap();
    #[cfg(windows)]
    let cache = home.join(r"AppData\Local\go-build");
    #[cfg(target_os = "linux")]
    let cache = home.join(".cache/go-build");
    fs::create_dir_all(&cache).unwrap();
    let file = cache.join("sample");
    fs::write(&file, b"abc").unwrap();
    let mut broom = Command::new(env!("CARGO_BIN_EXE_broom"));
    broom.env(HOME, &home).stdin(Stdio::null());
    let preview = broom.args(["clean", "--dry-run"]).output().unwrap();
    let clean = Command::new(env!("CARGO_BIN_EXE_broom"))
        .env(HOME, &home)
        .arg("clean")
        .output()
        .unwrap();
    assert_eq!(fs::read(file).unwrap(), b"abc");
    fs::remove_dir_all(home).unwrap();
    assert!(preview.status.success());
    let text = String::from_utf8(preview.stdout).unwrap();
    assert!(text.contains("go-build: 3 bytes"));
    assert!(text.contains("Simulasi"));
    assert!(text.contains("Siap") || text.contains("Tutup go"));
    assert!(!clean.status.success());
    assert!(String::from_utf8_lossy(&clean.stderr).contains("terminal"));
}

#[cfg(target_os = "linux")]
#[test]
fn linux_scan_refuses_linked_cache_and_ignores_unlisted_data() {
    let home = std::env::temp_dir().join(format!("sapu-link-{}", std::process::id()));
    fs::create_dir(&home).unwrap();
    let outside = home.join("documents");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("keep"), b"private").unwrap();
    std::os::unix::fs::symlink(&outside, home.join(".cache")).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_broom"))
        .env(HOME, &home)
        .arg("scan")
        .output()
        .unwrap();
    assert_eq!(fs::read(outside.join("keep")).unwrap(), b"private");
    fs::remove_dir_all(home).unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("Dilewati"));
}
