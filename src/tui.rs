use super::{
    Found, ITEMS, Row, Status, WARNING, clean_item, drive_summary, is_bin, list_files, needs_check,
    scan,
};
use std::fmt::Write as FmtWrite;
use std::io::{self, IsTerminal, Write};
use std::path::Path;

#[cfg(target_os = "linux")]
#[path = "linux_console.rs"]
mod terminal;
use terminal::{Console, key};

#[cfg(windows)]
mod terminal {
    use std::ffi::c_void;
    use std::io;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetStdHandle(kind: u32) -> *mut c_void;
        fn GetConsoleMode(handle: *mut c_void, mode: *mut u32) -> i32;
        fn SetConsoleMode(handle: *mut c_void, mode: u32) -> i32;
        fn GetConsoleScreenBufferInfo(handle: *mut c_void, info: *mut ScreenInfo) -> i32;
    }

    #[repr(C)]
    #[derive(Default)]
    struct ScreenInfo {
        size: [i16; 2],
        cursor: [i16; 2],
        attributes: u16,
        window: [i16; 4],
        max_window: [i16; 2],
    }

    #[link(name = "msvcrt")]
    unsafe extern "C" {
        fn _getwch() -> u16;
    }

    pub(super) struct Console {
        handle: *mut c_void,
        original_mode: u32,
    }

    impl Console {
        pub(super) fn open() -> io::Result<Self> {
            // STD_OUTPUT_HANDLE is -11 represented as an unsigned DWORD.
            let handle = unsafe { GetStdHandle((-11i32) as u32) };
            let mut mode = 0;
            if unsafe { GetConsoleMode(handle, &mut mode) } == 0
                || unsafe { SetConsoleMode(handle, mode | 0x0004) } == 0
            {
                return Err(io::Error::other(
                    "terminal does not support ANSI output; use broom scan",
                ));
            }
            Ok(Self {
                handle,
                original_mode: mode,
            })
        }

        pub(super) fn dimensions(&self) -> io::Result<(usize, usize)> {
            let mut info = ScreenInfo::default();
            if unsafe { GetConsoleScreenBufferInfo(self.handle, &mut info) } == 0 {
                return Err(io::Error::last_os_error());
            }
            let [left, top, right, bottom] = info.window;
            Ok(((right - left + 1) as usize, (bottom - top + 1) as usize))
        }
    }

    impl Drop for Console {
        fn drop(&mut self) {
            unsafe { SetConsoleMode(self.handle, self.original_mode) };
        }
    }

    pub(super) fn key() -> io::Result<u16> {
        match unsafe { _getwch() } {
            0 | 224 => Ok(0x100 | unsafe { _getwch() }),
            u16::MAX => Err(io::Error::other("Input terminal terputus")),
            code => Ok(code),
        }
    }
}

struct Selection {
    available: Vec<bool>,
    selected: Vec<bool>,
}

impl Selection {
    fn new(available: Vec<bool>) -> Self {
        let selected = vec![false; available.len()];
        Self {
            available,
            selected,
        }
    }

    fn toggle(&mut self, index: usize) {
        if self.available.get(index) == Some(&true) {
            self.selected[index] = !self.selected[index];
        }
    }

    fn select_all(&mut self) {
        for (index, selected) in self.selected.iter_mut().enumerate() {
            *selected = self.available[index] && !ITEMS.get(index).is_some_and(needs_check);
        }
    }

    fn clear(&mut self) {
        self.selected.fill(false);
    }

    fn indices(&self) -> Vec<usize> {
        self.selected
            .iter()
            .enumerate()
            .filter_map(|(index, selected)| selected.then_some(index))
            .collect()
    }
}

fn selected_total(rows: &[Row], selection: &Selection) -> u64 {
    rows.iter()
        .zip(&selection.selected)
        .filter_map(|(row, selected)| selected.then_some(row.size).flatten())
        .fold(0, u64::saturating_add)
}

pub(super) fn size_label(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = "KB";
    for next in ["MB", "GB", "TB", "PB", "EB"] {
        if value < 1024.0 {
            break;
        }
        value /= 1024.0;
        unit = next;
    }
    format!("{value:.1} {unit}")
}

fn clipped(text: &str, limit: usize) -> String {
    text.chars()
        .take(limit)
        .map(|c| {
            if c.is_ascii_graphic() || c == ' ' {
                c
            } else {
                '?'
            }
        })
        .collect()
}

const CYAN: &str = "\x1b[1;36m";
const DIM: &str = "\x1b[2m";
const RESET: &str = "\x1b[0m";
const BANNER: [&str; 4] = [
    r"   ___ ___  ___  ___  __  __",
    r"  | _ ) _ \/ _ \/ _ \|  \/  |",
    r"  | _ \   / (_) | (_) | |\/| |",
    r"  |___/_|_\\___/ \___/|_|  |_|",
];

// A full-width separator line.
fn rule(width: usize) -> String {
    format!("  {DIM}{}{RESET}\n", "-".repeat(width.min(72) - 4))
}

fn render(
    rows: &[Row],
    selection: &Selection,
    cursor: usize,
    notice: &str,
    dimensions: (usize, usize),
    drives: &str,
) -> String {
    let (width, height) = dimensions;
    // Lines used without the banner and the separators.
    let base = ITEMS.len() + 9 + drives.lines().count();
    let banner = height >= base + 4;
    let roomy = height >= base + if banner { 6 } else { 3 };
    let name_width = (width - 37).min(24);
    // Wide terminals also get a bar comparing each size with the largest one.
    let bars = width >= 64;
    let largest = rows.iter().filter_map(|row| row.size).max().unwrap_or(0);
    let os = if cfg!(windows) { "Windows" } else { "Linux" };
    let rule = rule(width);
    let info = if width >= 60 {
        format!("   Cache {os} / Offline")
    } else {
        String::new()
    };
    let mut screen = if banner {
        format!(
            "{CYAN}{}{RESET}{info}\n{CYAN}{}{RESET}\n{CYAN}{}{RESET}\n{CYAN}{}{RESET}\n",
            BANNER[0], BANNER[1], BANNER[2], BANNER[3]
        )
    } else {
        format!("  {CYAN}=<<< BROOM >>>={RESET}   Cache {os} / Offline\n")
    };
    screen.push_str(drives);
    if roomy {
        screen.push_str(&rule);
    }
    let _ = writeln!(
        screen,
        "  {DIM}      {:<name_width$} {:>11}   Status{RESET}",
        "Cache", "Ukuran"
    );
    for (index, (item, row)) in ITEMS.iter().zip(rows).enumerate() {
        let focus = if index == cursor { ">" } else { " " };
        let mark = if selection.selected[index] {
            "[x]"
        } else if row.status == Status::Ready {
            "[ ]"
        } else {
            " - "
        };
        let size = row.size.map(size_label).unwrap_or_else(|| "-".into());
        let status = match row.status {
            Status::Ready if needs_check(item) => "Cek dulu",
            Status::Ready => "Siap",
            Status::Empty => "Kosong",
            Status::Missing => "Tidak ada",
            Status::Busy => "Dipakai",
            Status::Unknown => "Cek gagal",
            Status::Unreadable(_) => "Terblokir",
        };
        let color = match row.status {
            Status::Ready if needs_check(item) => "\x1b[33m",
            Status::Ready => "\x1b[32m",
            Status::Empty | Status::Missing => DIM,
            _ => "\x1b[31m",
        };
        let bar = match row.size {
            Some(size) if bars && size > 0 => {
                "#".repeat(((size as f64 / largest as f64 * 10.0).ceil() as usize).min(10))
            }
            _ => String::new(),
        };
        // The focused row is inverted as a whole, so it carries no status color.
        let (start, color, end) = if index == cursor {
            ("\x1b[7m", "", "")
        } else {
            ("", color, RESET)
        };
        let _ = writeln!(
            screen,
            "{start}  {focus} {mark} {:<name_width$} {size:>11}   {color}{status:<11}{end}{bar}{RESET}",
            item.label
        );
    }
    if roomy {
        screen.push_str(&rule);
    }
    let _ = writeln!(
        screen,
        "  \x1b[1m{} dipilih\x1b[0m   Perkiraan: {}",
        selection.indices().len(),
        size_label(selected_total(rows, selection))
    );
    let detail = rows[cursor].detail(&ITEMS[cursor]);
    let _ = writeln!(screen, "  {}", clipped(&detail, width - 3));
    let prefix = if is_bin(&ITEMS[cursor]) {
        ""
    } else if cfg!(windows) {
        "%USERPROFILE%\\"
    } else {
        "~/"
    };
    let location = format!("{prefix}{}", ITEMS[cursor].relative);
    // Catalog paths are ASCII and fit on two lines at the minimum width.
    let split = if location.len() > width - 3 {
        location[..width - 3]
            .rfind(std::path::MAIN_SEPARATOR)
            .map_or(width - 3, |i| i + 1)
    } else {
        location.len()
    };
    let (parent, rest) = location.split_at(split);
    let rest = if rest.len() > width - 3 {
        format!("...{}", &rest[rest.len() - (width - 6)..])
    } else {
        rest.to_owned()
    };
    let _ = writeln!(screen, "  {parent}\n  {rest}");
    let tip = if !notice.is_empty() {
        notice
    } else if !selection.available.contains(&true) {
        "Tidak ada cache yang siap dibersihkan."
    } else {
        WARNING
    };
    let _ = writeln!(screen, "  {}", clipped(tip, width - 3));
    if roomy {
        screen.push_str(&rule);
    }
    screen.push_str(
        "  \x1b[1mAtas/Bawah\x1b[0m pindah  \x1b[1mSpasi\x1b[0m pilih  \x1b[1mD\x1b[0m detail\n",
    );
    screen.push_str("  \x1b[1mEnter tinjau\x1b[0m  \x1b[1mA\x1b[0m aman  \x1b[1mN\x1b[0m kosong  \x1b[1mR\x1b[0m ulang  \x1b[1mQ\x1b[0m");
    screen
}

// The word typed to delete. Anything marked "Cek dulu" needs the stronger one.
fn confirm_word(selection: &Selection) -> &'static str {
    if selection.indices().iter().any(|&i| needs_check(&ITEMS[i])) {
        "hapus"
    } else {
        "yes"
    }
}

fn files_screen(index: usize, found: &[Found], size: u64, dimensions: (usize, usize)) -> String {
    let (width, height) = dimensions;
    let item = &ITEMS[index];
    let mut screen = format!("  {CYAN}Detail {}{RESET}\n{}", item.label, rule(width));
    if is_bin(item) {
        let _ = writeln!(screen, "  Total: {}", size_label(size));
        screen.push_str("  Berisi file yang pernah kamu hapus.\n");
        screen.push_str("  Buka Recycle Bin di Explorer untuk cek.\n");
    } else {
        let total = found.iter().map(|f| f.size).fold(0, u64::saturating_add);
        let _ = writeln!(
            screen,
            "  {} file, {} akan dihapus. Terbesar:\n",
            found.len(),
            size_label(total)
        );
        for file in found.iter().take(height.saturating_sub(8).min(15)) {
            let line = format!(
                "{:>9} {:>4} hr  {}",
                size_label(file.size),
                file.days,
                file.name
            );
            let _ = writeln!(screen, "  {}", clipped(&line, width - 3));
        }
    }
    screen.push_str("\n  Tekan tombol apa saja untuk kembali.");
    screen
}

fn draw(screen: &str) -> io::Result<()> {
    let mut out = io::stdout().lock();
    write!(out, "\x1b[H\x1b[2J{screen}")?;
    out.flush()
}

fn review(rows: &[Row], selection: &Selection, answer: &str) -> String {
    let selected = selection.indices();
    let mut screen = format!("  {CYAN}Tinjau penghapusan{RESET}\n{}", rule(48));
    for &i in &selected {
        let _ = writeln!(
            screen,
            "  {:<18} {:>12}",
            ITEMS[i].label,
            size_label(rows[i].size.unwrap_or_default())
        );
    }
    let _ = writeln!(
        screen,
        "\n  Perkiraan: {}",
        size_label(selected_total(rows, selection))
    );
    let _ = writeln!(screen, "  {WARNING}");
    if selected.iter().any(|&i| ITEMS[i].id == "npm") {
        screen.push_str("  Instal ulang npm mungkin perlu internet.\n");
    }
    let word = confirm_word(selection);
    if word == "hapus" {
        screen.push_str("  Ada yang perlu dicek. Lihat dengan D.\n");
    }
    let _ = write!(
        screen,
        "\n  Ketik {word} lalu Enter. Esc untuk batal.\n  > {answer}"
    );
    screen
}

fn confirm(console: &Console, rows: &[Row], selection: &Selection) -> io::Result<bool> {
    let mut answer = String::new();
    loop {
        let (width, height) = console.dimensions()?;
        if width < 48 || height < min_height() {
            return Ok(false);
        }
        draw(&review(rows, selection, &answer))?;
        let input = key()?;
        if console.dimensions()? != (width, height) {
            return Ok(false);
        }
        match input {
            13 => return Ok(answer == confirm_word(selection)),
            8 => {
                answer.pop();
            }
            32..=126 if answer.len() < 16 => answer.push(input as u8 as char),
            _ => return Ok(false),
        }
    }
}

fn cleanup(home: &Path, rows: &[Row], selected: &[usize], width: usize) -> io::Result<bool> {
    let mut results = format!("  {CYAN}Hasil pembersihan{RESET}\n{}", rule(48));
    for &i in selected {
        let item = &ITEMS[i];
        draw(&format!("{results}  Memeriksa {}...", item.label))?;
        let message = match clean_item(home, item, &rows[i]) {
            Ok((bytes, 0)) => format!("{} dihapus", size_label(bytes)),
            Ok((bytes, skipped)) => {
                format!("{} dihapus, {skipped} dilewati", size_label(bytes))
            }
            Err(error) => error.to_string(),
        };
        let _ = writeln!(
            results,
            "  {:<9} {}",
            item.label,
            clipped(&message, width - 13)
        );
    }
    results.push_str("\n  Enter pindai ulang   Q keluar");
    draw(&results)?;
    loop {
        match key()? {
            13 => return Ok(true),
            113 | 81 | 27 => return Ok(false),
            _ => {}
        }
    }
}

// Windows adds two lines for the C: and D: summary.
fn min_height() -> usize {
    ITEMS.len() + if cfg!(windows) { 12 } else { 10 }
}

pub(super) fn menu(home: &Path) -> io::Result<()> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(io::Error::other(
            "menu requires an interactive terminal; use broom scan",
        ));
    }
    let console = Console::open()?;
    draw("  Memindai cache lokal...")?;
    let mut rows = scan(home);
    let mut drives = drive_summary(home, &rows);
    let mut selection =
        Selection::new(rows.iter().map(|row| row.status == Status::Ready).collect());
    let mut cursor = selection
        .available
        .iter()
        .position(|&ready| ready)
        .unwrap_or(0);
    let mut notice = "";
    loop {
        let dimensions = console.dimensions()?;
        if dimensions.0 < 48 || dimensions.1 < min_height() {
            draw(&format!(
                "  Perbesar terminal ke 48x{}.\n  Enter ulang   Q keluar",
                min_height()
            ))?;
            if matches!(key()?, 113 | 81 | 27) {
                break;
            }
            continue;
        }
        draw(&render(
            &rows, &selection, cursor, notice, dimensions, &drives,
        ))?;
        notice = "";
        match key()? {
            0x148 => cursor = cursor.saturating_sub(1),
            0x150 => cursor = (cursor + 1).min(rows.len() - 1),
            32 if !selection.available[cursor] => {
                notice = "Tidak bisa dipilih. Lihat status di atas."
            }
            32 => selection.toggle(cursor),
            97 | 65 => selection.select_all(),
            110 | 78 => selection.clear(),
            100 | 68 => {
                let found = if is_bin(&ITEMS[cursor]) {
                    Ok(Vec::new())
                } else {
                    draw("  Membaca daftar file...")?;
                    list_files(home, &ITEMS[cursor])
                };
                match found {
                    Ok(found) => {
                        let size = rows[cursor].size.unwrap_or_default();
                        draw(&files_screen(cursor, &found, size, dimensions))?;
                        key()?;
                    }
                    Err(_) => notice = "Detail tidak bisa dibaca.",
                }
            }
            113 | 81 | 27 => break,
            input @ (114 | 82 | 13) => {
                if input == 13 {
                    let selected = selection.indices();
                    if selected.is_empty() {
                        notice = "Pilih cache berstatus Siap dengan Spasi.";
                        continue;
                    }
                    if !confirm(&console, &rows, &selection)? {
                        notice = "Batal. Pilihan tetap tersimpan.";
                        continue;
                    }
                    if !cleanup(home, &rows, &selected, dimensions.0)? {
                        break;
                    }
                }
                draw("  Memindai cache lokal...")?;
                rows = scan(home);
                drives = drive_summary(home, &rows);
                selection =
                    Selection::new(rows.iter().map(|row| row.status == Status::Ready).collect());
                notice = "Pemindaian selesai. Pilihan dikosongkan.";
            }
            _ => {}
        }
    }
    draw("  Broom ditutup.\n")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan_with_processes;

    // Drops ANSI color sequences.
    fn plain(line: &str) -> String {
        let mut parts = line.split('\x1b');
        let mut text = parts.next().unwrap_or_default().to_owned();
        for part in parts {
            text.push_str(part.split_once('m').map_or("", |(_, rest)| rest));
        }
        text
    }

    #[test]
    fn menu_never_scrolls_at_any_supported_height() {
        let rows: Vec<Row> = ITEMS
            .iter()
            .map(|_| Row {
                size: Some(u64::MAX),
                status: Status::Ready,
            })
            .collect();
        let selection = Selection::new(vec![true; ITEMS.len()]);
        let drives = "  C [########] 1 B sisa\n  D [--------] 1 B sisa\n";
        for height in ITEMS.len() + 12..60 {
            for width in [48, 80, 200] {
                let screen = render(&rows, &selection, 0, "", (width, height), drives);
                assert!(screen.lines().count() <= height, "{width}x{height}");
                for line in screen.lines() {
                    assert!(plain(line).len() < width, "{width}: {line}");
                }
            }
        }
    }

    #[test]
    fn selection_starts_empty_and_toggles_only_available_items() {
        let mut selection = Selection::new(vec![true, false]);
        assert!(selection.indices().is_empty());
        selection.toggle(1);
        assert!(selection.indices().is_empty());
        selection.toggle(0);
        assert_eq!(selection.indices(), vec![0]);
        selection.toggle(0);
        assert!(selection.indices().is_empty());
    }

    #[test]
    fn select_all_skips_unavailable_and_clear_removes_every_selection() {
        let mut selection = Selection::new(vec![true, false, true]);
        selection.select_all();
        assert_eq!(selection.indices(), vec![0, 2]);
        selection.clear();
        assert!(selection.indices().is_empty());
    }

    #[test]
    fn selected_total_ignores_unselected_and_unknown_sizes() {
        let mut selection = Selection::new(vec![true, true, false]);
        selection.select_all();
        let rows = vec![
            Row {
                size: Some(42),
                status: Status::Ready,
            },
            Row {
                size: Some(8),
                status: Status::Ready,
            },
            Row {
                size: None,
                status: Status::Missing,
            },
        ];
        assert_eq!(selected_total(&rows, &selection), 50);
    }

    #[test]
    fn dashboard_shows_focus_selection_and_safety_details() {
        let rows: Vec<Row> = ITEMS
            .iter()
            .map(|_| Row {
                size: Some(1024),
                status: Status::Ready,
            })
            .collect();
        let mut selection = Selection::new(vec![true; ITEMS.len()]);
        selection.toggle(0);
        let screen = render(&rows, &selection, 0, "", (80, ITEMS.len() + 10), "");
        assert!(screen.contains("[x]"));
        assert!(screen.contains("Chrome"));
        assert!(screen.contains("1.0 KB"));
        #[cfg(windows)]
        assert!(screen.contains("Chrome\\User Data"));
        #[cfg(target_os = "linux")]
        assert!(screen.contains("Cache Linux") && screen.contains("~/.cache/google-chrome/"));
        assert!(screen.contains("permanen"));
        assert!(screen.contains("Enter tinjau"));
        assert!(screen.lines().count() < ITEMS.len() + 10);
    }

    #[test]
    fn compact_menu_and_full_review_fit_without_scrolling() {
        let rows: Vec<Row> = ITEMS
            .iter()
            .map(|_| Row {
                size: Some(u64::MAX),
                status: Status::Ready,
            })
            .collect();
        let mut selection = Selection::new(vec![true; ITEMS.len()]);
        selection.select_all();
        let min_height = ITEMS.len() + 10;
        let menu = render(&rows, &selection, 0, "", (48, min_height), "");
        let review = review(&rows, &selection, "yes");
        #[cfg(windows)]
        assert!(menu.contains(r"User Data\Default\Cache\Cache_Data"));
        #[cfg(target_os = "linux")]
        assert!(menu.contains("~/.cache/google-chrome/Default/"));
        assert!(review.contains("internet"));
        assert!(review.contains("Esc"));
        assert!(menu.contains("VS Code"));
        for frame in [menu, review] {
            assert!(frame.lines().count() < min_height);
            for line in frame.lines() {
                let visible = plain(line);
                assert!(visible.len() < 48, "{visible}");
            }
        }
    }

    #[test]
    fn every_cache_path_fits_the_smallest_supported_terminal() {
        let rows: Vec<Row> = ITEMS
            .iter()
            .map(|_| Row {
                size: Some(1),
                status: Status::Ready,
            })
            .collect();
        let selection = Selection::new(vec![true; ITEMS.len()]);
        for (cursor, item) in ITEMS.iter().enumerate() {
            let screen = render(&rows, &selection, cursor, "", (48, ITEMS.len() + 10), "");
            for line in screen.lines() {
                let visible = plain(line);
                assert!(visible.len() < 48, "cache {}: {visible}", item.id);
            }
        }
    }

    #[test]
    fn zero_byte_cache_is_not_a_cleanup_target() {
        let home = std::env::temp_dir().join(format!("sapu-empty-{}", std::process::id()));
        let cache = home.join(ITEMS[0].relative);
        std::fs::create_dir(&home).unwrap();
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(cache.join("keep"), b"").unwrap();
        let rows = scan_with_processes(&home, &Ok(vec![]));
        std::fs::remove_dir_all(home).unwrap();
        assert_eq!(rows[0].size, Some(0));
        assert!(rows[0].status == Status::Empty);
    }

    #[test]
    fn small_sizes_are_not_rounded_to_zero() {
        assert_eq!(size_label(3), "3 B");
        assert_eq!(size_label(0), "0 B");
    }

    #[test]
    fn scan_marks_new_cache_busy_when_its_application_is_running() {
        let home = std::env::temp_dir().join(format!("sapu-tui-test-{}", std::process::id()));
        let cache = home.join(
            ITEMS
                .iter()
                .find(|item| item.id == "vscode")
                .unwrap()
                .relative,
        );
        std::fs::create_dir(&home).unwrap();
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(cache.join("data"), b"123").unwrap();
        let index = ITEMS.iter().position(|item| item.id == "vscode").unwrap();
        let process = ITEMS[index].process;
        let rows = scan_with_processes(&home, &Ok(vec![process.into()]));
        let unknown = scan_with_processes(&home, &Err(io::Error::other("unavailable")));
        assert!(unknown[index].status == Status::Unknown);
        assert!(clean_item(&home, &ITEMS[index], &unknown[index]).is_err());
        assert_eq!(std::fs::read(cache.join("data")).unwrap(), b"123");
        assert_eq!(rows[index].size, Some(3));
        assert!(rows[index].status == Status::Busy);
        assert!(rows[index].detail(&ITEMS[index]).contains(process));
        std::fs::remove_file(cache.join("data")).unwrap();
        for ancestor in cache
            .ancestors()
            .take_while(|path| *path != home.parent().unwrap())
        {
            std::fs::remove_dir(ancestor).unwrap();
        }
    }
}
