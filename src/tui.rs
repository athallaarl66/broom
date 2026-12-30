use super::{ITEMS, Row, Status, WARNING, clean_item, scan};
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
        self.selected.clone_from(&self.available);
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

fn size_label(bytes: u64) -> String {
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

fn render(
    rows: &[Row],
    selection: &Selection,
    cursor: usize,
    notice: &str,
    dimensions: (usize, usize),
) -> String {
    let (width, height) = dimensions;
    let roomy = height >= ITEMS.len() + 15;
    let name_width = (width - 37).min(24);
    let os = if cfg!(windows) { "Windows" } else { "Linux" };
    let mut screen = format!("  \x1b[1;36mBROOM\x1b[0m   Cache {os}   /   Offline\n");
    if roomy {
        screen.push('\n');
    }
    let _ = writeln!(
        screen,
        "        {:<name_width$} {:>11}   Status",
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
            Status::Ready => "Siap",
            Status::Empty => "Kosong",
            Status::Missing => "Tidak ada",
            Status::Busy => "Dipakai",
            Status::Unknown => "Cek gagal",
            Status::Unreadable(_) => "Terblokir",
        };
        if index == cursor {
            screen.push_str("\x1b[7m");
        }
        let _ = writeln!(
            screen,
            "  {focus} {mark} {:<name_width$} {size:>11}   {status:<11}\x1b[0m",
            item.label
        );
    }
    if roomy {
        screen.push('\n');
    }
    let _ = writeln!(
        screen,
        "  \x1b[1m{} dipilih\x1b[0m   Perkiraan: {}",
        selection.indices().len(),
        size_label(selected_total(rows, selection))
    );
    if roomy {
        screen.push('\n');
    }
    let detail = rows[cursor].detail(&ITEMS[cursor]);
    let _ = writeln!(screen, "  {}", clipped(&detail, width - 3));
    let prefix = if cfg!(windows) {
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
        screen.push('\n');
    }
    screen.push_str("  \x1b[1mAtas/Bawah\x1b[0m pindah  \x1b[1mSpasi\x1b[0m pilih  \x1b[1mEnter tinjau\x1b[0m\n");
    screen.push_str("  \x1b[1mA\x1b[0m semua siap  \x1b[1mN\x1b[0m kosongkan  \x1b[1mR\x1b[0m pindai  \x1b[1mQ\x1b[0m keluar");
    screen
}

fn draw(screen: &str) -> io::Result<()> {
    let mut out = io::stdout().lock();
    write!(out, "\x1b[H\x1b[2J{screen}")?;
    out.flush()
}

fn review(rows: &[Row], selection: &Selection, answer: &str) -> String {
    let selected = selection.indices();
    let mut screen = String::from("  \x1b[1mTinjau penghapusan\x1b[0m\n\n");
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
    let _ = write!(
        screen,
        "\n  Ketik yes lalu Enter. Esc untuk batal.\n  > {answer}"
    );
    screen
}

fn confirm(console: &Console, rows: &[Row], selection: &Selection) -> io::Result<bool> {
    let mut answer = String::new();
    loop {
        let (width, height) = console.dimensions()?;
        if width < 48 || height < ITEMS.len() + 10 {
            return Ok(false);
        }
        draw(&review(rows, selection, &answer))?;
        let input = key()?;
        if console.dimensions()? != (width, height) {
            return Ok(false);
        }
        match input {
            13 => return Ok(answer == "yes"),
            8 => {
                answer.pop();
            }
            32..=126 if answer.len() < 16 => answer.push(input as u8 as char),
            _ => return Ok(false),
        }
    }
}

fn cleanup(home: &Path, rows: &[Row], selected: &[usize], width: usize) -> io::Result<bool> {
    let mut results = String::from("  \x1b[1mHasil pembersihan\x1b[0m\n\n");
    for &i in selected {
        let item = &ITEMS[i];
        draw(&format!("{results}  Memeriksa {}...", item.label))?;
        let message = match clean_item(home, item, &rows[i]) {
            Ok(bytes) => format!("{} dihapus", size_label(bytes)),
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

pub(super) fn menu(home: &Path) -> io::Result<()> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(io::Error::other(
            "menu requires an interactive terminal; use broom scan",
        ));
    }
    let console = Console::open()?;
    draw("  Memindai cache lokal...")?;
    let mut rows = scan(home);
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
        if dimensions.0 < 48 || dimensions.1 < ITEMS.len() + 10 {
            draw(&format!(
                "  Perbesar terminal ke 48x{}.\n  Enter ulang   Q keluar",
                ITEMS.len() + 10
            ))?;
            if matches!(key()?, 113 | 81 | 27) {
                break;
            }
            continue;
        }
        draw(&render(&rows, &selection, cursor, notice, dimensions))?;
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
        let screen = render(&rows, &selection, 0, "", (80, 24));
        assert!(screen.contains("[x]"));
        assert!(screen.contains("Chrome"));
        assert!(screen.contains("1.0 KB"));
        #[cfg(windows)]
        assert!(screen.contains("Chrome\\User Data"));
        #[cfg(target_os = "linux")]
        assert!(screen.contains("Cache Linux") && screen.contains("~/.cache/google-chrome/"));
        assert!(screen.contains("permanen"));
        assert!(screen.contains("Enter tinjau"));
        assert!(screen.lines().count() <= 23);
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
        let menu = render(&rows, &selection, 0, "", (48, min_height));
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
                let visible = line
                    .replace("\x1b[0m", "")
                    .replace("\x1b[7m", "")
                    .replace("\x1b[1;36m", "")
                    .replace("\x1b[1m", "");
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
            let screen = render(&rows, &selection, cursor, "", (48, ITEMS.len() + 10));
            for line in screen.lines() {
                let visible = line
                    .replace("\x1b[0m", "")
                    .replace("\x1b[7m", "")
                    .replace("\x1b[1;36m", "")
                    .replace("\x1b[1m", "");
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
