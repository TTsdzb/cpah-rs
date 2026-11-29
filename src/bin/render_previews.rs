use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, WindowAdapter};
use slint::{ComponentHandle, ModelRc, PhysicalSize, Rgb8Pixel, SharedPixelBuffer, SharedString, VecModel};
use std::cell::RefCell;
use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::rc::Rc;

slint::include_modules!();

const SUPPORTED_LANGUAGES: [&str; 12] = [
    "العربية",
    "Deutsch",
    "English",
    "Español",
    "Français",
    "Italiano",
    "日本語",
    "한국어",
    "Polski",
    "Português",
    "Русский",
    "简体中文",
];

const AUTOHACK_WARNING_MESSAGE: &str = "\
When running the autohack, it is important that you do not move the mouse until the autohack is finished, because that will reset the code matrix cursor position and will cause the autohack to fail!\n\n\
Also note that if Cyberpunk is running in admin mode, CPAH will also need to be running in admin mode in order for autohacking to work. If autohacking doesn't do anything, try launching CPAH in admin mode.\n\n\
This message will only be displayed once.";

struct HeadlessPlatform {
    last_window: RefCell<Option<Rc<MinimalSoftwareWindow>>>,
}

impl HeadlessPlatform {
    fn new() -> Self {
        Self {
            last_window: RefCell::new(None),
        }
    }

    fn take_last_window(&self) -> Rc<MinimalSoftwareWindow> {
        self.last_window
            .borrow_mut()
            .take()
            .expect("Expected MinimalSoftwareWindow to be created")
    }
}

thread_local! {
    static PLATFORM_REF: RefCell<Option<&'static HeadlessPlatform>> = const { RefCell::new(None) };
}

impl Platform for HeadlessPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        let win = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        *self.last_window.borrow_mut() = Some(win.clone());
        Ok(win)
    }
}

fn supported_languages_model() -> ModelRc<SharedString> {
    let items: Vec<SharedString> = SUPPORTED_LANGUAGES
        .iter()
        .map(|s| SharedString::from(*s))
        .collect();
    ModelRc::new(VecModel::from(items))
}

fn build_cells(size: usize, codes: &[&str]) -> ModelRc<MatrixCell> {
    let mut cells = Vec::with_capacity(size * size);
    for row in 0..size {
        for col in 0..size {
            cells.push(MatrixCell {
                row: row as i32,
                col: col as i32,
                code: SharedString::from(codes[row * size + col]),
            });
        }
    }
    ModelRc::new(VecModel::from(cells))
}

fn build_path(steps: &[(i32, i32)]) -> (ModelRc<PathStep>, ModelRc<PathSegment>) {
    let path_steps: Vec<PathStep> = steps
        .iter()
        .map(|&(row, col)| PathStep { row, col })
        .collect();

    let mut segments = Vec::with_capacity(steps.len().saturating_sub(1));
    for pair in steps.windows(2) {
        let (r1, c1) = pair[0];
        let (r2, c2) = pair[1];
        let dir = if c2 > c1 {
            0
        } else if c2 < c1 {
            1
        } else if r2 > r1 {
            2
        } else {
            3
        };
        segments.push(PathSegment {
            x1: c1,
            y1: r1,
            x2: c2,
            y2: r2,
            dir,
        });
    }

    (
        ModelRc::new(VecModel::from(path_steps)),
        ModelRc::new(VecModel::from(segments)),
    )
}

fn build_buffer(total_slots: usize, filled_codes: &[&str]) -> ModelRc<BufferSlot> {
    let mut slots = Vec::with_capacity(total_slots);
    for i in 0..total_slots {
        if let Some(code) = filled_codes.get(i) {
            slots.push(BufferSlot {
                code: SharedString::from(*code),
                filled: true,
            });
        } else {
            slots.push(BufferSlot {
                code: SharedString::default(),
                filled: false,
            });
        }
    }
    ModelRc::new(VecModel::from(slots))
}

fn build_sequences(items: &[(&str, &str, bool)]) -> ModelRc<SequenceItem> {
    let vec: Vec<SequenceItem> = items
        .iter()
        .enumerate()
        .map(|(idx, &(title, seq, selected))| SequenceItem {
            index: idx as i32,
            title: SharedString::from(title),
            sequence_text: SharedString::from(seq),
            selected,
        })
        .collect();
    ModelRc::new(VecModel::from(vec))
}

fn write_png(path: &Path, width: u32, height: u32, data: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let file = File::create(path)?;
    let w = BufWriter::new(file);
    let mut encoder = png::Encoder::new(w, width, height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(std::io::Error::other)?;
    writer.write_image_data(data).map_err(std::io::Error::other)?;
    Ok(())
}

fn render_window_to_pngs<C: ComponentHandle>(
    component: &C,
    adapter: &MinimalSoftwareWindow,
    width: u32,
    height: u32,
    filename: &str,
    out_dirs: &[PathBuf],
) {
    adapter.set_size(PhysicalSize::new(width, height));
    component.show().expect("show component window");
    slint::platform::update_timers_and_animations();
    adapter.window().request_redraw();

    let mut buffer = SharedPixelBuffer::<Rgb8Pixel>::new(width, height);
    let rendered = adapter.draw_if_needed(|renderer| {
        renderer.render(buffer.make_mut_slice(), width as usize);
    });
    assert!(rendered, "Expected frame to render for {filename}");

    let bytes = buffer.as_bytes();
    let mut wrote_any = false;
    for dir in out_dirs {
        let out_path = dir.join(filename);
        match write_png(&out_path, width, height, bytes) {
            Ok(()) => {
                wrote_any = true;
                println!("Rendered {width}x{height} -> {}", out_path.display());
            }
            Err(err) => {
                eprintln!("Skipping unwritable preview path {}: {err}", out_path.display());
            }
        }
    }
    assert!(wrote_any, "Expected at least one writable preview directory for {filename}");
    let _ = component.hide();
}

fn take_adapter() -> Rc<MinimalSoftwareWindow> {
    PLATFORM_REF.with(|cell| {
        cell.borrow()
            .expect("platform initialized")
            .take_last_window()
    })
}

fn main() {
    let platform: &'static HeadlessPlatform = Box::leak(Box::new(HeadlessPlatform::new()));
    PLATFORM_REF.with(|cell| {
        *cell.borrow_mut() = Some(platform);
    });
    slint::platform::set_platform(Box::new(PlatformWrapper(platform)))
        .expect("set headless platform");

    let primary_out_dir = std::env::var_os("CPAH_PREVIEW_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/previews"));
    let out_dirs = vec![primary_out_dir.clone()];

    // 1. 01_main_idle.png (800x470)
    {
        let win = MainWindow::new().unwrap();
        let adapter = take_adapter();
        win.set_app_version("development".into());
        win.set_analyze_text("ANALYZE".into());
        win.set_analyze_enabled(true);
        win.set_autohack_text("AUTOHACK".into());
        win.set_autohack_enabled(false);
        win.set_configure_enabled(true);
        render_window_to_pngs(&win, &adapter, 800, 470, "01_main_idle.png", &out_dirs);
    }

    // 2. 02_main_solved_5x5.png (800x470 — matching usage_01_solution.png)
    {
        let win = MainWindow::new().unwrap();
        let adapter = take_adapter();
        #[rustfmt::skip]
        let codes = [
            "1C", "BD", "E9", "E9", "1C",
            "BD", "1C", "E9", "1C", "BD",
            "BD", "E9", "E9", "BD", "BD",
            "BD", "55", "E9", "55", "55",
            "1C", "55", "55", "BD", "E9",
        ];
        let (steps, segs) = build_path(&[(0, 0), (2, 0), (2, 1), (0, 1)]);
        win.set_app_version("development".into());
        win.set_analyze_text("ANALYZE".into());
        win.set_autohack_enabled(true);
        win.set_matrix_size(5);
        win.set_matrix_cells(build_cells(5, &codes));
        win.set_path_steps(steps);
        win.set_path_segments(segs);
        win.set_path_valid(true);
        win.set_buffer_size(6);
        win.set_buffer_slots(build_buffer(6, &["1C", "BD", "E9", "BD"]));
        win.set_sequences(build_sequences(&[
            ("DATAMINE_V1", "E9  BD", true),
            ("DATAMINE_V2", "BD  E9", true),
            ("DATAMINE_V3", "1C  BD  E9", true),
        ]));
        render_window_to_pngs(&win, &adapter, 800, 470, "02_main_solved_5x5.png", &out_dirs);
    }

    // 3. 03_main_solved_6x6_sha.png (800x470 — matching usage_08_sequential_hotkey_actions.png)
    {
        let win = MainWindow::new().unwrap();
        let adapter = take_adapter();
        #[rustfmt::skip]
        let codes = [
            "55", "1C", "7A", "BD", "7A", "7A",
            "55", "1C", "1C", "7A", "7A", "1C",
            "55", "1C", "55", "1C", "1C", "1C",
            "BD", "55", "55", "1C", "55", "55",
            "1C", "55", "1C", "55", "BD", "7A",
            "7A", "1C", "1C", "55", "BD", "1C",
        ];
        let (steps, segs) = build_path(&[(0, 1), (3, 1), (3, 0), (1, 0), (1, 3)]);
        win.set_app_version("development".into());
        win.set_analyze_text("ANALYZE  (HOTKEY -> AUTOHACK)".into());
        win.set_autohack_enabled(true);
        win.set_matrix_size(6);
        win.set_matrix_cells(build_cells(6, &codes));
        win.set_path_steps(steps);
        win.set_path_segments(segs);
        win.set_path_valid(true);
        win.set_buffer_size(6);
        win.set_buffer_slots(build_buffer(6, &["1C", "55", "BD", "55", "7A"]));
        win.set_sequences(build_sequences(&[
            ("DATAMINE_V1", "1C  55", true),
            ("DATAMINE_V2", "55  1C  1C", false),
            ("DATAMINE_V3", "55  BD  55  7A", true),
        ]));
        render_window_to_pngs(&win, &adapter, 800, 470, "03_main_solved_6x6_sha.png", &out_dirs);
    }

    // 4. 04_main_error_7x7_zh.png (800x470 — 7x7 scaled matrix + red "SEQUENCE TOO LONG" + numbered Chinese 2.x daemons)
    {
        let win = MainWindow::new().unwrap();
        let adapter = take_adapter();
        #[rustfmt::skip]
        let codes = [
            "55", "1C", "E9", "BD", "7A", "FF", "1C",
            "BD", "E9", "1C", "55", "FF", "7A", "BD",
            "7A", "55", "BD", "FF", "1C", "E9", "55",
            "1C", "7A", "FF", "E9", "55", "BD", "7A",
            "E9", "BD", "55", "1C", "7A", "FF", "E9",
            "FF", "1C", "7A", "BD", "E9", "55", "1C",
            "55", "FF", "E9", "7A", "BD", "1C", "FF",
        ];
        win.set_app_version("development".into());
        win.set_analyze_text("ANALYZE".into());
        win.set_autohack_enabled(false);
        win.set_matrix_size(7);
        win.set_matrix_cells(build_cells(7, &codes));
        win.set_buffer_size(6);
        win.set_buffer_error("SEQUENCE TOO LONG".into());
        win.set_sequences(build_sequences(&[
            ("1: 基础数据挖掘", "1C  55", true),
            ("2: 高级数据挖掘", "BD  E9  1C", true),
            ("3: 专家数据挖掘", "7A  FF  55  BD", true),
            ("4: 冰锥", "E9  7A  1C", true),
            ("5: 群体脆弱", "FF  BD  E9  55", true),
        ]));
        render_window_to_pngs(&win, &adapter, 800, 470, "04_main_error_7x7_zh.png", &out_dirs);
    }

    // 5. 05_main_invalid_path_red.png (800x470 — 5x5 matrix with RED #f04e46 path overlay + "SEQUENCE TOO LONG (6)")
    {
        let win = MainWindow::new().unwrap();
        let adapter = take_adapter();
        #[rustfmt::skip]
        let codes = [
            "1C", "BD", "55", "E9", "7A",
            "55", "E9", "1C", "BD", "55",
            "BD", "1C", "E9", "55", "1C",
            "E9", "55", "BD", "1C", "E9",
            "7A", "BD", "55", "E9", "BD",
        ];
        let (steps, segs) = build_path(&[(0, 0), (2, 0), (2, 2), (4, 2), (4, 4), (1, 4)]);
        win.set_app_version("development".into());
        win.set_analyze_text("ANALYZE".into());
        win.set_autohack_enabled(false);
        win.set_matrix_size(5);
        win.set_matrix_cells(build_cells(5, &codes));
        win.set_path_steps(steps);
        win.set_path_segments(segs);
        win.set_path_valid(false);
        win.set_buffer_size(4);
        win.set_buffer_error("SEQUENCE TOO LONG (6)".into());
        win.set_buffer_error_tooltip("1C  BD  E9  55  BD  55".into());
        win.set_sequences(build_sequences(&[
            ("DATAMINE_V1", "1C  BD", true),
            ("DATAMINE_V2", "E9  55  BD", true),
            ("DATAMINE_V3", "55  BD  55", true),
        ]));
        render_window_to_pngs(&win, &adapter, 800, 470, "05_main_invalid_path_red.png", &out_dirs);
    }

    // 6-9. ConfigurationWindow tabs 0..3 (520x550)
    let settings_tabs = [
        (0, "06_settings_interface.png"),
        (1, "07_settings_detection.png"),
        (2, "08_settings_autohack.png"),
        (3, "09_settings_advanced.png"),
    ];
    for (tab_idx, filename) in settings_tabs {
        let win = ConfigurationWindow::new().unwrap();
        let adapter = take_adapter();
        win.set_available_languages(supported_languages_model());
        win.set_selected_language_index(2); // "English"
        if tab_idx == 2 {
            let mut cfg = win.get_config();
            cfg.force_autohack = true;
            cfg.keep_expert_datamine = true;
            win.set_config(cfg);
        }
        win.set_active_tab(tab_idx);
        render_window_to_pngs(&win, &adapter, 520, 550, filename, &out_dirs);
    }

    // 10. 10_dialog_autohack_warning.png (420x252)
    {
        let win = MessageDialogWindow::new().unwrap();
        let adapter = take_adapter();
        win.set_dialog_title("Autohack warning".into());
        win.set_kind(MessageKind::Warning);
        win.set_message(AUTOHACK_WARNING_MESSAGE.into());
        win.set_button_text("OK".into());
        render_window_to_pngs(&win, &adapter, 420, 252, "10_dialog_autohack_warning.png", &out_dirs);
    }

    // Copy key screenshots to docs/screenshots/ for README.md
    let docs_screenshots = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("docs/screenshots");
    std::fs::create_dir_all(&docs_screenshots).expect("create docs/screenshots directory");
    std::fs::copy(
        primary_out_dir.join("02_main_solved_5x5.png"),
        docs_screenshots.join("main_solved.png"),
    )
    .expect("copy main_solved.png");
    std::fs::copy(
        primary_out_dir.join("08_settings_autohack.png"),
        docs_screenshots.join("settings_autohack.png"),
    )
    .expect("copy settings_autohack.png");
}

struct PlatformWrapper(&'static HeadlessPlatform);

impl Platform for PlatformWrapper {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        self.0.create_window_adapter()
    }
}
