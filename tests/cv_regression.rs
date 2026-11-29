use std::path::{Path, PathBuf};

use image::{Rgb, RgbImage};

use cpah_rs::config::Config;
use cpah_rs::cv::{
    match_template_ccoeff_normed, normalize_screenshot, parse_buffer_size_data,
    parse_daemons_data, parse_matrix_data, parse_panel_bounds, parse_screen_bounds,
};
use cpah_rs::error::CpahError;
use cpah_rs::models::Daemon;
use cpah_rs::templates::TemplateBank;

fn screenshots_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("CPAH_TEST_SCREENSHOTS_DIR") {
        let path = PathBuf::from(dir);
        assert!(
            path.is_dir(),
            "CPAH_TEST_SCREENSHOTS_DIR does not exist or is not a directory: {}",
            path.display()
        );
        return Some(path);
    }

    let default_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("screenshots");
    default_dir.is_dir().then_some(default_dir)
}

fn load_rgb(dir: &Path, name: &str) -> RgbImage {
    let path = dir.join(name);
    image::open(&path)
        .unwrap_or_else(|e| panic!("Failed to open {}: {e}", path.display()))
        .to_rgb8()
}

fn fill_rect_black(img: &mut RgbImage, x1: u32, y1: u32, x2: u32, y2: u32) {
    for y in y1..y2.min(img.height()) {
        for x in x1..x2.min(img.width()) {
            img.put_pixel(x, y, Rgb([0, 0, 0]));
        }
    }
}

struct ScreenshotCase {
    id: &'static str,
    file: &'static str,
    config: Config,
    expected_matrix: Option<&'static [&'static [u8]]>,
    expected_buffer: Option<usize>,
    expected_sequences: Option<&'static [&'static [u8]]>,
    expected_daemon_names: Option<&'static [&'static str]>,
    expected_err: Option<fn(&CpahError) -> bool>,
}

fn run_case(dir: &Path, case: &ScreenshotCase, bank: &mut TemplateBank) {
    bank.load_language(&case.config.detection_language)
        .unwrap_or_else(|e| panic!("[{}] load_language failed: {e}", case.id));

    let res = (|| -> Result<(), CpahError> {
        let raw = load_rgb(dir, case.file);
        let norm = normalize_screenshot(raw)?;
        let bounds = parse_screen_bounds(&case.config, &norm, bank)?;
        let matrix = parse_matrix_data(&case.config, &norm, &bounds, bank)?;
        if let Some(exp) = case.expected_matrix {
            let exp_vec: Vec<Vec<u8>> = exp.iter().map(|r| r.to_vec()).collect();
            assert_eq!(matrix, exp_vec, "[{}] matrix mismatch", case.id);
        }

        let buf = parse_buffer_size_data(&case.config, &norm, &bounds, bank)?;
        if let Some(exp_buf) = case.expected_buffer {
            assert_eq!(buf, exp_buf, "[{}] buffer mismatch", case.id);
        }

        let (seqs, _daemons, names) = parse_daemons_data(&case.config, &norm, &bounds, bank)?;
        if let Some(exp_seqs) = case.expected_sequences {
            let exp_vec: Vec<Vec<u8>> = exp_seqs.iter().map(|s| s.to_vec()).collect();
            assert_eq!(seqs, exp_vec, "[{}] sequences mismatch", case.id);
        }
        if let Some(exp_names) = case.expected_daemon_names {
            let exp_vec: Vec<String> = exp_names.iter().map(|s| (*s).to_string()).collect();
            assert_eq!(names, exp_vec, "[{}] daemon_names mismatch", case.id);
        }
        Ok(())
    })();

    match (res, case.expected_err) {
        (Ok(()), None) => {}
        (Err(e), Some(pred)) => {
            assert!(
                pred(&e),
                "[{}] unexpected error variant: {e:?}",
                case.id
            );
        }
        (Ok(()), Some(_)) => panic!("[{}] expected error, got Ok", case.id),
        (Err(e), None) => panic!("[{}] unexpected error: {e:?}", case.id),
    }
}

#[test]
fn test_logic_screenshot_cases_0_through_10() {
    let Some(dir) = screenshots_dir() else {
        eprintln!(
            "Skipping CV regression test: set CPAH_TEST_SCREENSHOTS_DIR or place fixtures in tests/screenshots"
        );
        return;
    };
    let mut bank = TemplateBank::new().expect("TemplateBank::new");

    let cases = vec![
        ScreenshotCase {
            id: "0: Standard size, basic",
            file: "0.png",
            config: Config::default(),
            expected_matrix: Some(&[
                &[3, 2, 1, 1, 1, 1],
                &[3, 4, 0, 2, 4, 1],
                &[0, 1, 1, 4, 2, 1],
                &[4, 2, 1, 2, 1, 2],
                &[1, 1, 2, 2, 2, 4],
                &[0, 4, 1, 3, 1, 0],
            ]),
            expected_buffer: Some(6),
            expected_sequences: Some(&[&[1, 1, 1], &[4, 0, 1], &[2, 3, 4, 1]]),
            expected_daemon_names: Some(&["DATAMINE_V1", "DATAMINE_V2", "DATAMINE_V3"]),
            expected_err: None,
        },
        ScreenshotCase {
            id: "1: Standard size, prehacked",
            file: "1.png",
            config: Config::default(),
            expected_matrix: Some(&[
                &[4, 5, 0, 5, 1, 1, 0],
                &[0, 0, 0, 0, 4, 0, 1],
                &[0, 0, 0, 4, 3, 3, 1],
                &[3, 5, 3, 3, 0, 0, 1],
                &[2, 4, 0, 3, 4, 1, 0],
                &[3, 5, 0, 2, 0, 1, 2],
                &[1, 0, 0, 0, 0, 2, 0],
            ]),
            expected_buffer: Some(9),
            expected_sequences: Some(&[&[1, 0, 0, 1], &[0, 0, 0]]),
            expected_daemon_names: Some(&["MASS VULNERABILITY", "CAMERA SHUTDOWN"]),
            expected_err: None,
        },
        ScreenshotCase {
            id: "2: Standard size, invalid cursor position",
            file: "2.png",
            config: Config::default(),
            expected_matrix: None,
            expected_buffer: None,
            expected_sequences: None,
            expected_daemon_names: None,
            expected_err: Some(|e| matches!(e, CpahError::MatrixParseFailed(_))),
        },
        ScreenshotCase {
            id: "3a: Small size, invalid thresholds",
            file: "3.png",
            config: Config::default(),
            expected_matrix: None,
            expected_buffer: None,
            expected_sequences: None,
            expected_daemon_names: None,
            expected_err: Some(|e| matches!(e, CpahError::BufferParseFailed(_))),
        },
        ScreenshotCase {
            id: "3b: Small size, default thresholds, buffer size override",
            file: "3.png",
            config: Config {
                buffer_size_override: 6,
                ..Config::default()
            },
            expected_matrix: Some(&[
                &[0, 1, 2, 2, 0, 3],
                &[3, 3, 1, 0, 0, 1],
                &[2, 3, 2, 3, 2, 4],
                &[0, 1, 4, 1, 4, 1],
                &[1, 0, 2, 1, 2, 3],
                &[0, 2, 0, 3, 1, 3],
            ]),
            expected_buffer: Some(6),
            expected_sequences: Some(&[&[0, 2, 1], &[1, 0, 3], &[3, 3, 2, 2]]),
            expected_daemon_names: Some(&["DATAMINE_V1", "DATAMINE_V2", "DATAMINE_V3"]),
            expected_err: None,
        },
        ScreenshotCase {
            id: "3c: Small size, invalid matrix threshold",
            file: "3.png",
            config: Config {
                matrix_code_detection_threshold: 0.1,
                ..Config::default()
            },
            expected_matrix: None,
            expected_buffer: None,
            expected_sequences: None,
            expected_daemon_names: None,
            expected_err: Some(|e| matches!(e, CpahError::MatrixParseFailed(_))),
        },
        ScreenshotCase {
            id: "3d: Small size, invalid sequence threshold, buffer override",
            file: "3.png",
            config: Config {
                buffer_size_override: 6,
                sequence_code_detection_threshold: 0.1,
                ..Config::default()
            },
            expected_matrix: None,
            expected_buffer: None,
            expected_sequences: None,
            expected_daemon_names: None,
            expected_err: Some(|e| matches!(e, CpahError::SequenceParseFailed(_))),
        },
        ScreenshotCase {
            id: "4a: Medium size, invalid buffer threshold",
            file: "4.png",
            config: Config::default(),
            expected_matrix: None,
            expected_buffer: None,
            expected_sequences: None,
            expected_daemon_names: None,
            expected_err: Some(|e| matches!(e, CpahError::BufferParseFailed(_))),
        },
        ScreenshotCase {
            id: "4b: Medium size, valid buffer threshold",
            file: "4.png",
            config: Config {
                buffer_box_detection_threshold: 0.5,
                ..Config::default()
            },
            expected_matrix: Some(&[
                &[3, 0, 0, 1, 0, 0],
                &[1, 2, 4, 1, 0, 1],
                &[0, 2, 2, 2, 2, 0],
                &[2, 1, 4, 0, 0, 2],
                &[4, 3, 0, 1, 3, 0],
                &[0, 1, 2, 0, 3, 1],
            ]),
            expected_buffer: Some(6),
            expected_sequences: Some(&[&[0, 1, 0], &[0, 0, 2]]),
            expected_daemon_names: Some(&["ICEPICK", "MASS VULNERABILITY"]),
            expected_err: None,
        },
        ScreenshotCase {
            id: "5: Standard size, several daemons",
            file: "5.png",
            config: Config::default(),
            expected_matrix: Some(&[
                &[4, 0, 4, 3, 0, 4],
                &[0, 2, 0, 1, 3, 1],
                &[2, 0, 0, 1, 1, 0],
                &[0, 3, 0, 1, 1, 0],
                &[0, 1, 2, 1, 0, 0],
                &[3, 3, 0, 0, 1, 2],
            ]),
            expected_buffer: Some(6),
            expected_sequences: Some(&[
                &[0, 4, 2],
                &[3, 0, 1],
                &[1, 0, 0],
                &[0, 0, 3, 0],
                &[2, 1, 3],
            ]),
            expected_daemon_names: Some(&[
                "ICEPICK",
                "MASS VULNERABILITY",
                "TURRET SHUTDOWN",
                "FRIENDLY TURRETS",
                "CAMERA SHUTDOWN",
            ]),
            expected_err: None,
        },
        ScreenshotCase {
            id: "6: Invalid screenshot",
            file: "6.png",
            config: Config::default(),
            expected_matrix: None,
            expected_buffer: None,
            expected_sequences: None,
            expected_daemon_names: None,
            expected_err: Some(|e| matches!(e, CpahError::ScreenshotParseFailed(_))),
        },
        ScreenshotCase {
            id: "7: Ultrawide size",
            file: "7.png",
            config: Config::default(),
            expected_matrix: Some(&[
                &[0, 3, 4, 1, 5, 4, 4],
                &[3, 1, 3, 3, 1, 3, 2],
                &[1, 1, 3, 3, 5, 0, 3],
                &[0, 5, 0, 1, 0, 1, 0],
                &[4, 2, 0, 4, 5, 0, 0],
                &[2, 1, 1, 3, 5, 2, 0],
                &[2, 3, 0, 2, 3, 5, 5],
            ]),
            expected_buffer: Some(8),
            expected_sequences: Some(&[&[1, 0, 2], &[3, 3, 1], &[1, 3, 0, 0]]),
            expected_daemon_names: Some(&["DATAMINE_V1", "DATAMINE_V2", "DATAMINE_V3"]),
            expected_err: None,
        },
        ScreenshotCase {
            id: "8: Standard size, Simplified Chinese",
            file: "8.png",
            config: Config {
                detection_language: "简体中文".to_string(),
                ..Config::default()
            },
            expected_matrix: Some(&[
                &[0, 5, 4, 2, 0, 2, 5],
                &[4, 0, 5, 3, 0, 4, 3],
                &[2, 2, 4, 5, 4, 4, 1],
                &[5, 1, 4, 1, 5, 4, 1],
                &[0, 0, 3, 3, 1, 1, 0],
                &[3, 5, 5, 4, 4, 0, 0],
                &[0, 1, 0, 2, 4, 2, 1],
            ]),
            expected_buffer: Some(8),
            expected_sequences: Some(&[
                &[2, 2, 2],
                &[5, 1, 1],
                &[0, 1, 1, 0],
                &[4, 0, 2, 4],
                &[4, 4, 0],
                &[0, 1, 4],
                &[1, 5, 2, 5],
            ]),
            expected_daemon_names: Some(&[
                "冰锥",
                "集体薄弱",
                "炮塔关闭",
                "友方炮塔",
                "摄像头关闭",
                "武器妨害",
                "义眼妨碍",
            ]),
            expected_err: None,
        },
        ScreenshotCase {
            id: "9: Standard size, 9 buffer size, prehacked",
            file: "9.png",
            config: Config::default(),
            expected_matrix: Some(&[
                &[1, 2, 0, 3, 0, 0, 0],
                &[4, 4, 1, 3, 1, 1, 5],
                &[0, 1, 1, 0, 1, 0, 2],
                &[1, 1, 1, 0, 2, 0, 0],
                &[5, 1, 0, 5, 1, 0, 5],
                &[2, 2, 2, 1, 1, 1, 1],
                &[4, 1, 1, 2, 2, 5, 1],
            ]),
            expected_buffer: Some(9),
            expected_sequences: Some(&[&[1, 5, 2, 2]]),
            expected_daemon_names: Some(&["MASS VULNERABILITY"]),
            expected_err: None,
        },
        ScreenshotCase {
            id: "10: Small size, stretched aspect ratio",
            file: "10.png",
            config: Config {
                buffer_box_detection_threshold: 0.5,
                ..Config::default()
            },
            expected_matrix: Some(&[
                &[1, 1, 3, 0, 3, 1],
                &[3, 2, 2, 4, 0, 2],
                &[1, 3, 0, 2, 3, 3],
                &[3, 0, 1, 4, 2, 4],
                &[0, 2, 3, 2, 0, 2],
                &[3, 3, 2, 0, 1, 0],
            ]),
            expected_buffer: Some(6),
            expected_sequences: Some(&[
                &[2, 3, 2, 1],
                &[3, 0, 3],
                &[0, 2, 4],
                &[0, 1, 2, 0],
                &[4, 2],
            ]),
            expected_daemon_names: Some(&[
                "ICEPICK",
                "MASS VULNERABILITY",
                "TURRET SHUTDOWN",
                "FRIENDLY TURRETS",
                "CAMERA SHUTDOWN",
            ]),
            expected_err: None,
        },
    ];

    for case in &cases {
        let t0 = std::time::Instant::now();
        run_case(&dir, case, &mut bank);
        eprintln!("[{:.3}s] {}", t0.elapsed().as_secs_f64(), case.id);
    }
}

#[test]
fn test_current_ui_11_thresholds_and_edge_cases() {
    let Some(dir) = screenshots_dir() else {
        eprintln!(
            "Skipping CV regression test: set CPAH_TEST_SCREENSHOTS_DIR or place fixtures in tests/screenshots"
        );
        return;
    };
    let mut bank = TemplateBank::new().expect("TemplateBank::new");
    bank.load_language("简体中文").expect("load zh-cn");

    let expected_matrix = vec![
        vec![3, 4, 1, 0, 1],
        vec![0, 1, 1, 3, 1],
        vec![1, 3, 1, 0, 0],
        vec![1, 3, 0, 3, 1],
        vec![1, 1, 3, 0, 3],
    ];

    let norm_11 = normalize_screenshot(load_rgb(&dir, "11.png")).expect("normalize 11.png");

    // 1. 11.png at core_detection_threshold 0.6, 0.7, 0.95
    for thresh in [0.6, 0.7, 0.95] {
        let cfg = Config {
            detection_language: "简体中文".to_string(),
            core_detection_threshold: thresh,
            ..Config::default()
        };
        let bounds = parse_screen_bounds(&cfg, &norm_11, &bank).expect("bounds");
        let matrix = parse_matrix_data(&cfg, &norm_11, &bounds, &bank).expect("matrix");
        let buf = parse_buffer_size_data(&cfg, &norm_11, &bounds, &bank).expect("buffer");
        let (seqs, daemons, names) =
            parse_daemons_data(&cfg, &norm_11, &bounds, &bank).expect("daemons");
        assert_eq!(matrix, expected_matrix);
        assert_eq!(buf, 4);
        assert_eq!(seqs, vec![vec![1, 3], vec![1, 3]]);
        assert_eq!(
            daemons,
            vec![Some(Daemon::BasicDatamine), Some(Daemon::AdvancedDatamine)]
        );
        assert_eq!(names, vec!["基础数据挖掘", "高级数据挖掘"]);
    }

    // 2. Masked localized headings do not move data bounds
    {
        let cfg = Config {
            detection_language: "简体中文".to_string(),
            ..Config::default()
        };
        let mut masked = norm_11.clone();
        fill_rect_black(&mut masked, 171, 188, 355, 220);
        fill_rect_black(&mut masked, 950, 122, 1015, 160);
        fill_rect_black(&mut masked, 953, 295, 1162, 328);
        let bounds = parse_screen_bounds(&cfg, &masked, &bank).expect("bounds with masked headings");
        assert_eq!(
            parse_matrix_data(&cfg, &masked, &bounds, &bank).unwrap(),
            expected_matrix
        );
        assert_eq!(
            parse_buffer_size_data(&cfg, &masked, &bounds, &bank).unwrap(),
            4
        );
        assert_eq!(
            parse_daemons_data(&cfg, &masked, &bounds, &bank).unwrap().0,
            vec![vec![1, 3], vec![1, 3]]
        );
    }

    // 3. Missing sequences are rejected
    {
        let cfg = Config {
            detection_language: "简体中文".to_string(),
            ..Config::default()
        };
        let bounds = parse_screen_bounds(&cfg, &norm_11, &bank).unwrap();
        let mut masked = norm_11.clone();
        fill_rect_black(&mut masked, 900, 334, 1227, 484);
        let err = parse_daemons_data(&cfg, &masked, &bounds, &bank).unwrap_err();
        assert!(matches!(err, CpahError::SequenceParseFailed(_)));
    }

    // 4. Shared datamine suffix without prefix -> None / UNKNOWN
    {
        let cfg = Config {
            detection_language: "简体中文".to_string(),
            ..Config::default()
        };
        let bounds = parse_screen_bounds(&cfg, &norm_11, &bank).unwrap();
        let mut masked = norm_11.clone();
        fill_rect_black(&mut masked, 1373, 346, 1416, 368);
        fill_rect_black(&mut masked, 1373, 406, 1416, 428);
        let (_seqs, daemons, names) =
            parse_daemons_data(&cfg, &masked, &bounds, &bank).unwrap();
        assert_eq!(daemons, vec![None, None]);
        assert_eq!(names, vec!["UNKNOWN", "UNKNOWN"]);
    }

    // 5. Completely black image rejected
    {
        let black = RgbImage::new(1920, 1080);
        let err = normalize_screenshot(black).unwrap_err();
        assert!(matches!(err, CpahError::ScreenshotParseFailed(ref m) if m.contains("black")));
    }

    // 6. Dark center line does not run past image / panic
    {
        let mut mostly_black = RgbImage::new(1920, 1080);
        mostly_black.put_pixel(100, 100, Rgb([200, 200, 200]));
        let norm = normalize_screenshot(mostly_black).expect("mostly black normalizes");
        assert_eq!((norm.width(), norm.height()), (1920, 1080));
    }

    // 7. Unrelated yellow rectangle is not a breach panel
    {
        let mut rect_img = RgbImage::new(1920, 1080);
        for y in 300..700 {
            for x in 170..745 {
                // BGR (0, 255, 255) == RGB (255, 255, 0)
                rect_img.put_pixel(x, y, Rgb([255, 255, 0]));
            }
        }
        assert!(parse_panel_bounds(&rect_img).is_none());
    }

    // Keep match_template_ccoeff_normed explicitly referenced and verified
    let (val, _) = match_template_ccoeff_normed(&norm_11, bank.buffer_box()).max_loc();
    assert!(val > 0.7);
}
