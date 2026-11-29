// Prevent console window in addition to Slint window in Windows release builds when, e.g., starting the app via file manager. Ignored on other platforms.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::cell::RefCell;
use std::error::Error;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use cpah_rs::config::{self, Config};
use cpah_rs::cv;
use cpah_rs::error::CpahError;
use cpah_rs::logger;
use cpah_rs::models::{self, AnalysisData, BreachProtocolData, Daemon, SequencePathData};
use cpah_rs::platform::{self, HotkeyAction, HotkeyService};
use cpah_rs::solver;
use cpah_rs::templates::TemplateBank;
use slint::{ComponentHandle, Model, ModelRc, SharedString, Timer, TimerMode, VecModel, Weak};

slint::include_modules!();

const AUTOHACK_WARNING_MESSAGE: &str = "\
When running the autohack, it is important that you do not move the mouse until the autohack is finished, because that will reset the code matrix cursor position and will cause the autohack to fail!\n\n\
Also note that if Cyberpunk is running in admin mode, CPAH will also need to be running in admin mode in order for autohacking to work. If autohacking doesn't do anything, try launching CPAH in admin mode.\n\n\
This message will only be displayed once.";

struct AppState {
    config: Config,
    supported_languages: Vec<String>,
    hotkey_service: Option<HotkeyService>,
    abort_flag: Arc<AtomicBool>,
    analyzing: bool,
    autohacking: bool,
    config_open: bool,
    analysis_data: Option<AnalysisData>,
    sequence_path_data: Option<SequencePathData>,
    selected_sequences: Vec<bool>,
    seq_model: Option<Rc<VecModel<SequenceItem>>>,
    solve_generation: u64,
    sha_deadline: Option<Instant>,
    sha_timer: Option<Timer>,
    pending_autohack_after_warning: bool,
    pending_critical_exit: bool,
}

#[derive(Clone)]
struct AppContext {
    main_win: Weak<MainWindow>,
    config_win: Weak<ConfigurationWindow>,
    dialog_win: Weak<MessageDialogWindow>,
    templates: Arc<RwLock<TemplateBank>>,
    state: Rc<RefCell<AppState>>,
}

thread_local! {
    static APP_CTX: RefCell<Option<AppContext>> = const { RefCell::new(None) };
}

fn with_app_ctx(f: impl FnOnce(&AppContext)) {
    APP_CTX.with(|slot| {
        if let Some(ctx) = slot.borrow().as_ref() {
            f(ctx);
        }
    });
}

fn error_title() -> String {
    format!("Error (CPAH {})", models::APP_VERSION)
}

fn supported_languages_model(langs: &[String]) -> ModelRc<SharedString> {
    let items: Vec<SharedString> = langs.iter().map(|s| SharedString::from(s.as_str())).collect();
    ModelRc::new(VecModel::from(items))
}

fn code_to_str(code: u8) -> &'static str {
    models::CODE_NAMES
        .get(usize::from(code))
        .copied()
        .unwrap_or("??")
}

fn format_sequence_text(seq: &[u8]) -> String {
    seq.iter()
        .map(|&c| code_to_str(c))
        .collect::<Vec<_>>()
        .join("  ")
}

fn build_matrix_cells(data: &[Vec<u8>]) -> ModelRc<MatrixCell> {
    let size = data.len();
    let mut cells = Vec::with_capacity(size * size);
    for (row, row_data) in data.iter().enumerate() {
        for (col, &code) in row_data.iter().enumerate() {
            cells.push(MatrixCell {
                row: row as i32,
                col: col as i32,
                code: SharedString::from(code_to_str(code)),
            });
        }
    }
    ModelRc::new(VecModel::from(cells))
}

fn build_path_overlay(path: &[(usize, usize)]) -> (ModelRc<PathStep>, ModelRc<PathSegment>) {
    let steps: Vec<PathStep> = path
        .iter()
        .map(|&(x, y)| PathStep {
            row: y as i32,
            col: x as i32,
        })
        .collect();

    let mut segments = Vec::with_capacity(path.len().saturating_sub(1));
    for pair in path.windows(2) {
        let (x1, y1) = pair[0];
        let (x2, y2) = pair[1];
        let dir = if x2 > x1 {
            0
        } else if x2 < x1 {
            1
        } else if y2 > y1 {
            2
        } else {
            3
        };
        segments.push(PathSegment {
            x1: x1 as i32,
            y1: y1 as i32,
            x2: x2 as i32,
            y2: y2 as i32,
            dir,
        });
    }

    (
        ModelRc::new(VecModel::from(steps)),
        ModelRc::new(VecModel::from(segments)),
    )
}

fn build_buffer_slots(total_slots: usize, filled_codes: &[u8]) -> ModelRc<BufferSlot> {
    let mut slots = Vec::with_capacity(total_slots);
    for i in 0..total_slots {
        if let Some(&code) = filled_codes.get(i) {
            slots.push(BufferSlot {
                code: SharedString::from(code_to_str(code)),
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

fn build_sequences_model(
    breach: &BreachProtocolData,
    selected: &[bool],
    has_toggle_hotkey: bool,
) -> Rc<VecModel<SequenceItem>> {
    let items: Vec<SequenceItem> = breach
        .sequences
        .iter()
        .enumerate()
        .map(|(idx, seq)| {
            let base_name = breach
                .daemon_names
                .get(idx)
                .map(String::as_str)
                .unwrap_or("UNKNOWN");
            let title = if has_toggle_hotkey {
                format!("{}: {}", idx + 1, base_name)
            } else {
                base_name.to_string()
            };
            SequenceItem {
                index: idx as i32,
                title: SharedString::from(title),
                sequence_text: SharedString::from(format_sequence_text(seq)),
                selected: selected.get(idx).copied().unwrap_or(false),
            }
        })
        .collect();
    Rc::new(VecModel::from(items))
}

fn update_analyze_button_text(state: &AppState, main_win: &MainWindow) {
    if state.analyzing {
        return;
    }
    let text = if state.config.auto_autohack {
        "ANALYZE + AUTOHACK"
    } else if state.config.sequential_hotkey_actions
        && state
            .sha_deadline
            .is_some_and(|deadline| Instant::now() < deadline)
    {
        "ANALYZE  (HOTKEY -> AUTOHACK)"
    } else {
        "ANALYZE"
    };
    main_win.set_analyze_text(text.into());
}

fn cancel_sha_timer_locked(state: &mut AppState, main_win_weak: &Weak<MainWindow>) {
    state.sha_deadline = None;
    state.sha_timer = None;
    if let Some(main_win) = main_win_weak.upgrade() {
        update_analyze_button_text(state, &main_win);
    }
}

fn is_in_hotkey_sequence(state: &AppState) -> bool {
    state.config.sequential_hotkey_actions
        && !state.config.auto_autohack
        && state.sequence_path_data.is_some()
        && state
            .sha_deadline
            .is_some_and(|deadline| Instant::now() < deadline)
}

fn refresh_sha_timer(ctx: &AppContext) {
    let timeout_ms = {
        let state = ctx.state.borrow();
        if state.config.auto_autohack || !state.config.sequential_hotkey_actions {
            return;
        }
        state.config.sequential_hotkey_actions_timeout
    };

    let duration = Duration::from_millis(u64::from(timeout_ms));
    let deadline = Instant::now() + duration;
    let timer = Timer::default();
    timer.start(TimerMode::SingleShot, duration, || {
        with_app_ctx(|ctx| {
            let enable_beeps = {
                let mut state = ctx.state.borrow_mut();
                state.sha_deadline = None;
                state.sha_timer = None;
                if let Some(main_win) = ctx.main_win.upgrade() {
                    update_analyze_button_text(&state, &main_win);
                }
                state.config.enable_beeps
            };
            platform::play_beeps(enable_beeps, vec![models::BEEP_FAIL, models::BEEP_FAIL]);
        });
    });

    {
        let mut state = ctx.state.borrow_mut();
        state.sha_deadline = Some(deadline);
        state.sha_timer = Some(timer);
        if let Some(main_win) = ctx.main_win.upgrade() {
            update_analyze_button_text(&state, &main_win);
        }
    }
}

fn reset_displays(ctx: &AppContext) {
    let mut state = ctx.state.borrow_mut();
    state.solve_generation = state.solve_generation.wrapping_add(1);
    state.sha_deadline = None;
    state.sha_timer = None;
    state.analysis_data = None;
    state.sequence_path_data = None;
    state.selected_sequences.clear();

    let empty_seqs = Rc::new(VecModel::default());
    state.seq_model = Some(empty_seqs.clone());

    if let Some(main_win) = ctx.main_win.upgrade() {
        update_analyze_button_text(&state, &main_win);
        main_win.set_analyze_enabled(true);
        main_win.set_autohack_enabled(false);
        main_win.set_autohack_text("AUTOHACK".into());
        main_win.set_matrix_size(0);
        main_win.set_matrix_cells(ModelRc::default());
        main_win.set_path_steps(ModelRc::default());
        main_win.set_path_segments(ModelRc::default());
        main_win.set_path_valid(true);
        main_win.set_buffer_size(0);
        main_win.set_buffer_slots(ModelRc::default());
        main_win.set_buffer_error(SharedString::default());
        main_win.set_buffer_error_tooltip(SharedString::default());
        main_win.set_sequences(ModelRc::from(empty_seqs));
    }
}

fn show_error_dialog(ctx: &AppContext, err: &CpahError) {
    log::error!("Displaying error message: {err}");
    let critical = err.is_critical();
    {
        let mut state = ctx.state.borrow_mut();
        state.pending_critical_exit = critical;
        if critical {
            state.pending_autohack_after_warning = false;
        }
    }
    if let Some(dw) = ctx.dialog_win.upgrade() {
        dw.set_dialog_title(error_title().into());
        dw.set_kind(if critical {
            MessageKind::Critical
        } else {
            MessageKind::Warning
        });
        dw.set_message(err.user_message().into());
        dw.set_button_text(if critical { "Close" } else { "OK" }.into());
        let _ = dw.show();
    }
}

fn apply_selection_indices(state: &mut AppState, selected_indices: &[usize]) {
    for selected in &mut state.selected_sequences {
        *selected = false;
    }
    for &idx in selected_indices {
        if let Some(slot) = state.selected_sequences.get_mut(idx) {
            *slot = true;
        }
    }
    if let Some(model) = state.seq_model.as_ref() {
        for idx in 0..model.row_count() {
            if let Some(mut item) = model.row_data(idx) {
                item.selected = state.selected_sequences.get(idx).copied().unwrap_or(false);
                model.set_row_data(idx, item);
            }
        }
    }
}

fn apply_solution_to_ui(
    main_win: &MainWindow,
    buffer_size: usize,
    seq_path_data: &SequencePathData,
    any_selected: bool,
) {
    if seq_path_data.solution_valid {
        let filled = seq_path_data.shortest_solution.as_deref().unwrap_or(&[]);
        if let Some(ref path) = seq_path_data.shortest_solution_path {
            let (steps, segs) = build_path_overlay(path);
            main_win.set_path_steps(steps);
            main_win.set_path_segments(segs);
        } else {
            main_win.set_path_steps(ModelRc::default());
            main_win.set_path_segments(ModelRc::default());
        }
        main_win.set_path_valid(true);
        main_win.set_buffer_error(SharedString::default());
        main_win.set_buffer_error_tooltip(SharedString::default());
        main_win.set_buffer_size(buffer_size as i32);
        main_win.set_buffer_slots(build_buffer_slots(buffer_size, filled));
        main_win.set_autohack_enabled(any_selected);
    } else {
        main_win.set_autohack_enabled(false);
        main_win.set_buffer_size(buffer_size as i32);
        main_win.set_buffer_slots(ModelRc::default());

        if let Some(ref solution) = seq_path_data.shortest_solution {
            if let Some(ref path) = seq_path_data.shortest_solution_path {
                let (steps, segs) = build_path_overlay(path);
                main_win.set_path_steps(steps);
                main_win.set_path_segments(segs);
            } else {
                main_win.set_path_steps(ModelRc::default());
                main_win.set_path_segments(ModelRc::default());
            }
            main_win.set_path_valid(false);
            main_win.set_buffer_error(format!("SEQUENCE TOO LONG ({})", solution.len()).into());
            main_win.set_buffer_error_tooltip(format_sequence_text(solution).into());
        } else {
            main_win.set_path_steps(ModelRc::default());
            main_win.set_path_segments(ModelRc::default());
            main_win.set_path_valid(true);
            main_win.set_buffer_error_tooltip(SharedString::default());
            if seq_path_data.computationally_complex {
                main_win.set_buffer_error("SEQUENCE TOO LONG".into());
            } else {
                main_win.set_buffer_error("NO VALID PATH FOUND".into());
            }
        }
    }
}

fn compute_result_beeps(
    force_solve: bool,
    daemon_count: usize,
    selected_indices: &[usize],
    solution_valid: bool,
) -> Vec<f32> {
    let mut tones = vec![models::BEEP_START];
    if force_solve {
        let mut base = vec![models::BEEP_FAIL; daemon_count];
        for &idx in selected_indices {
            if idx < base.len() {
                base[idx] = models::BEEP_SUCCESS;
            }
        }
        tones.extend(base);
    } else {
        tones.push(if solution_valid {
            models::BEEP_SUCCESS
        } else {
            models::BEEP_FAIL
        });
    }
    tones
}

fn set_analyzing_stage(stage: &'static str) {
    let _ = slint::invoke_from_event_loop(move || {
        with_app_ctx(|ctx| {
            if ctx.state.borrow().analyzing {
                if let Some(main_win) = ctx.main_win.upgrade() {
                    main_win.set_analyze_text(format!("ANALYZING... [{stage}]").into());
                }
            }
        });
    });
}

fn start_analysis(ctx: &AppContext, from_file: Option<PathBuf>, hotkey: bool) {
    {
        let state = ctx.state.borrow();
        if state.config_open {
            log::debug!("Ignoring analysis start because the config screen is open.");
            return;
        }
        if state.autohacking {
            log::debug!("Ignoring analysis start because autohacking is in progress.");
            return;
        }
        if state.analyzing {
            log::debug!("Ignoring analysis start because analysis is still running.");
            return;
        }
    }

    reset_displays(ctx);

    let config = {
        let mut state = ctx.state.borrow_mut();
        state.analyzing = true;
        state.config.clone()
    };

    if let Some(main_win) = ctx.main_win.upgrade() {
        main_win.set_analyze_enabled(false);
    }

    platform::play_beeps(config.enable_beeps, vec![models::BEEP_START]);

    let templates = ctx.templates.clone();
    std::thread::spawn(move || {
        let result = run_analysis_pipeline(&config, &templates, from_file.as_deref());
        match result {
            Ok((analysis_data, seq_path_data, selected_indices)) => {
                if config.enable_beeps {
                    let tones = compute_result_beeps(
                        config.force_autohack,
                        analysis_data.breach_protocol_data.daemons.len(),
                        &selected_indices,
                        seq_path_data.solution_valid,
                    );
                    platform::play_beeps(true, tones);
                }

                let from_file_present = from_file.is_some();
                let _ = slint::invoke_from_event_loop(move || {
                    with_app_ctx(|ctx| {
                        let buffer_size = analysis_data.breach_protocol_data.buffer_size;
                        let should_auto_autohack = {
                            let mut state = ctx.state.borrow_mut();
                            apply_selection_indices(&mut state, &selected_indices);
                            let any_selected = state.selected_sequences.iter().any(|&s| s);
                            if let Some(main_win) = ctx.main_win.upgrade() {
                                apply_solution_to_ui(
                                    &main_win,
                                    buffer_size,
                                    &seq_path_data,
                                    any_selected,
                                );
                            }
                            let valid = seq_path_data.solution_valid && any_selected;
                            state.sequence_path_data = Some(seq_path_data);
                            state.analyzing = false;

                            valid && state.config.auto_autohack && !from_file_present
                        };

                        if hotkey {
                            refresh_sha_timer(ctx);
                        }

                        if let Some(main_win) = ctx.main_win.upgrade() {
                            main_win.set_analyze_enabled(!should_auto_autohack);
                            update_analyze_button_text(&ctx.state.borrow(), &main_win);
                        }

                        if should_auto_autohack {
                            start_autohack(ctx, hotkey);
                        }
                    });
                });
            }
            Err(err) => {
                log::error!("Analysis worker error: {err}");
                let _ = slint::invoke_from_event_loop(move || {
                    with_app_ctx(|ctx| {
                        reset_displays(ctx);
                        ctx.state.borrow_mut().analyzing = false;
                        show_error_dialog(ctx, &err);
                    });
                });
            }
        }
    });
}

fn run_analysis_pipeline(
    config: &Config,
    templates: &Arc<RwLock<TemplateBank>>,
    from_file: Option<&std::path::Path>,
) -> Result<(AnalysisData, SequencePathData, Vec<usize>), CpahError> {
    set_analyzing_stage("SCREEN");
    let (raw_img, new_restore_token) = match from_file {
        Some(path) => (platform::load_screenshot_file(path)?, None),
        None => platform::capture_game_screenshot(config)?,
    };
    if let Some(token) = new_restore_token
        && config.screencast_restore_token.as_deref() != Some(token.as_str())
    {
        let _ = slint::invoke_from_event_loop(move || {
            with_app_ctx(|ctx| {
                let mut state = ctx.state.borrow_mut();
                if state.config.screencast_restore_token.as_deref() != Some(token.as_str()) {
                    state.config.screencast_restore_token = Some(token);
                    if let Err(err) = config::save_config(&state.config) {
                        log::warn!("Failed to save screencast restore token: {err}");
                    }
                }
            });
        });
    }
    let screenshot = cv::normalize_screenshot(raw_img)?;

    let bank = templates
        .read()
        .map_err(|_| CpahError::ScreenshotParseFailed("Template bank lock poisoned".to_string()))?;

    set_analyzing_stage("DATA POSITIONS");
    let screen_bounds = cv::parse_screen_bounds(config, &screenshot, &bank)?;

    set_analyzing_stage("CODE MATRIX");
    let data = cv::parse_matrix_data(config, &screenshot, &screen_bounds, &bank)?;
    let matrix_size = data.len();
    let data_for_ui = data.clone();
    let _ = slint::invoke_from_event_loop(move || {
        with_app_ctx(|ctx| {
            if let Some(main_win) = ctx.main_win.upgrade() {
                main_win.set_matrix_size(matrix_size as i32);
                main_win.set_matrix_cells(build_matrix_cells(&data_for_ui));
            }
        });
    });

    set_analyzing_stage("BUFFER SIZE");
    let buffer_size = cv::parse_buffer_size_data(config, &screenshot, &screen_bounds, &bank)?;
    let _ = slint::invoke_from_event_loop(move || {
        with_app_ctx(|ctx| {
            if let Some(main_win) = ctx.main_win.upgrade() {
                main_win.set_buffer_size(buffer_size as i32);
                main_win.set_buffer_slots(build_buffer_slots(buffer_size, &[]));
            }
        });
    });

    set_analyzing_stage("DAEMONS");
    let (sequences, daemons, daemon_names) =
        cv::parse_daemons_data(config, &screenshot, &screen_bounds, &bank)?;
    drop(bank);

    let breach = BreachProtocolData {
        data,
        matrix_size,
        buffer_size,
        sequences,
        daemons,
        daemon_names,
    };
    let analysis_data = AnalysisData {
        breach_protocol_data: breach.clone(),
        screen_bounds,
        screenshot,
    };

    let analysis_for_ui = analysis_data.clone();
    let _ = slint::invoke_from_event_loop(move || {
        with_app_ctx(|ctx| {
            let mut state = ctx.state.borrow_mut();
            let count = analysis_for_ui.breach_protocol_data.sequences.len();
            state.selected_sequences = vec![false; count];
            let has_toggle = !state.config.daemon_toggle_hotkey.is_empty();
            let model = build_sequences_model(
                &analysis_for_ui.breach_protocol_data,
                &state.selected_sequences,
                has_toggle,
            );
            state.seq_model = Some(model.clone());
            state.analysis_data = Some(analysis_for_ui);
            if let Some(main_win) = ctx.main_win.upgrade() {
                main_win.set_sequences(ModelRc::from(model));
            }
        });
    });

    set_analyzing_stage("SOLUTIONS");
    let (seq_path_data, selected_indices) = if config.force_autohack {
        solver::force_calculate_sequence_path_data(config, &breach)
    } else {
        let all: Vec<usize> = (0..breach.sequences.len()).collect();
        let spd = solver::calculate_sequence_path_data(&breach, &all);
        (spd, all)
    };

    Ok((analysis_data, seq_path_data, selected_indices))
}

fn toggle_sequence_at(ctx: &AppContext, idx: usize, refresh_sha: bool) {
    {
        let mut state = ctx.state.borrow_mut();
        if state.analyzing || state.autohacking || state.config_open {
            return;
        }
        let Some(slot) = state.selected_sequences.get_mut(idx) else {
            return;
        };
        *slot = !*slot;
        let new_val = *slot;
        if let Some(model) = state.seq_model.as_ref() {
            if let Some(mut item) = model.row_data(idx) {
                item.selected = new_val;
                model.set_row_data(idx, item);
            }
        }
    }
    if refresh_sha {
        refresh_sha_timer(ctx);
    }
    recalculate_solution(ctx, false, false);
}

fn recalculate_solution(ctx: &AppContext, force_solve: bool, hotkey: bool) {
    let (breach, enabled_indices, config, solve_gen) = {
        let mut state = ctx.state.borrow_mut();
        if state.analyzing || state.autohacking || state.config_open {
            return;
        }
        let Some(breach) = state
            .analysis_data
            .as_ref()
            .map(|a| a.breach_protocol_data.clone())
        else {
            return;
        };
        let enabled: Vec<usize> = state
            .selected_sequences
            .iter()
            .enumerate()
            .filter_map(|(i, &sel)| sel.then_some(i))
            .collect();

        if !force_solve && enabled.is_empty() {
            state.solve_generation = state.solve_generation.wrapping_add(1);
            state.sequence_path_data = None;
            let buffer_size = breach.buffer_size;
            if let Some(main_win) = ctx.main_win.upgrade() {
                main_win.set_path_steps(ModelRc::default());
                main_win.set_path_segments(ModelRc::default());
                main_win.set_path_valid(true);
                main_win.set_buffer_error(SharedString::default());
                main_win.set_buffer_error_tooltip(SharedString::default());
                main_win.set_buffer_size(buffer_size as i32);
                main_win.set_buffer_slots(build_buffer_slots(buffer_size, &[]));
                main_win.set_autohack_enabled(false);
            }
            drop(state);
            if hotkey {
                refresh_sha_timer(ctx);
            }
            return;
        }

        state.solve_generation = state.solve_generation.wrapping_add(1);
        (
            breach,
            enabled,
            state.config.clone(),
            state.solve_generation,
        )
    };

    std::thread::spawn(move || {
        let (seq_path_data, selected_indices) = if force_solve {
            solver::force_calculate_sequence_path_data(&config, &breach)
        } else {
            let spd = solver::calculate_sequence_path_data(&breach, &enabled_indices);
            (spd, enabled_indices)
        };

        if force_solve && config.enable_beeps {
            let tones = compute_result_beeps(
                true,
                breach.daemons.len(),
                &selected_indices,
                seq_path_data.solution_valid,
            );
            platform::play_beeps(true, tones);
        }

        let _ = slint::invoke_from_event_loop(move || {
            with_app_ctx(|ctx| {
                {
                    let mut state = ctx.state.borrow_mut();
                    if state.solve_generation != solve_gen || state.analyzing || state.autohacking {
                        return;
                    }
                    apply_selection_indices(&mut state, &selected_indices);
                    let any_selected = state.selected_sequences.iter().any(|&s| s);
                    if let Some(main_win) = ctx.main_win.upgrade() {
                        apply_solution_to_ui(
                            &main_win,
                            breach.buffer_size,
                            &seq_path_data,
                            any_selected,
                        );
                    }
                    state.sequence_path_data = Some(seq_path_data);
                }
                if hotkey {
                    refresh_sha_timer(ctx);
                }
            });
        });
    });
}

fn start_autohack(ctx: &AppContext, from_hotkey: bool) {
    let (config, key_sequence, abort_flag) = {
        let mut state = ctx.state.borrow_mut();
        if state.autohacking || state.pending_autohack_after_warning {
            log::debug!("Ignoring autohack start: already running or awaiting confirmation.");
            return;
        }
        let Some(ref spd) = state.sequence_path_data else {
            log::debug!("Ignoring autohack start: no sequence path data cached.");
            return;
        };
        if !spd.solution_valid {
            log::debug!("Ignoring autohack start: solution is not valid.");
            return;
        }
        if !state.selected_sequences.iter().any(|&s| s) {
            log::debug!("Ignoring autohack start: no selected daemons.");
            return;
        }
        let Some(path) = spd.shortest_solution_path.clone() else {
            log::debug!("Ignoring autohack start: missing shortest_solution_path.");
            return;
        };

        cancel_sha_timer_locked(&mut state, &ctx.main_win);

        if state.config.show_autohack_warning_message {
            log::debug!("Showing first-time autohack warning");
            state.pending_autohack_after_warning = true;
            drop(state);
            if let Some(dw) = ctx.dialog_win.upgrade() {
                dw.set_dialog_title("Autohack warning".into());
                dw.set_kind(MessageKind::Warning);
                dw.set_message(AUTOHACK_WARNING_MESSAGE.into());
                dw.set_button_text("OK".into());
                let _ = dw.show();
            }
            return;
        }

        let keys = solver::build_autohack_key_sequence(&path, &state.config.autohack_key_bindings);
        state.abort_flag.store(false, Ordering::SeqCst);
        state.autohacking = true;
        (state.config.clone(), keys, Arc::clone(&state.abort_flag))
    };

    if let Some(main_win) = ctx.main_win.upgrade() {
        main_win.set_analyze_enabled(false);
        main_win.set_autohack_enabled(false);
        main_win.set_autohack_text("AUTOHACKING...".into());
    }

    std::thread::spawn(move || {
        platform::play_beeps(config.enable_beeps, vec![models::BEEP_START]);
        let res = platform::run_autohack_keys(&config, &key_sequence, from_hotkey, abort_flag);
        if res.is_ok() {
            platform::play_beeps(config.enable_beeps, vec![models::BEEP_SUCCESS]);
        }

        let _ = slint::invoke_from_event_loop(move || {
            with_app_ctx(|ctx| match res {
                Ok(()) => {
                    let mut state = ctx.state.borrow_mut();
                    state.autohacking = false;
                    if let Some(main_win) = ctx.main_win.upgrade() {
                        main_win.set_analyze_enabled(true);
                        main_win.set_autohack_enabled(true);
                        main_win.set_autohack_text("AUTOHACK".into());
                        update_analyze_button_text(&state, &main_win);
                    }
                }
                Err(err) => {
                    log::error!("Autohack failed: {err}");
                    reset_displays(ctx);
                    ctx.state.borrow_mut().autohacking = false;
                    show_error_dialog(ctx, &err);
                }
            });
        });
    });
}

fn handle_hotkey_action(ctx: &AppContext, action: HotkeyAction) {
    match action {
        HotkeyAction::Analysis => {
            log::debug!("analysis_hotkey_pressed");
            let sha_solution_valid = {
                let state = ctx.state.borrow();
                if is_in_hotkey_sequence(&state) {
                    state
                        .sequence_path_data
                        .as_ref()
                        .map(|spd| spd.solution_valid)
                } else {
                    None
                }
            };
            match sha_solution_valid {
                Some(true) => {
                    log::debug!("Sequential hotkey action: autohack");
                    start_autohack(ctx, true);
                }
                Some(false) => {
                    log::debug!("Sequential hotkey action: deselect daemons");
                    recalculate_solution(ctx, true, true);
                }
                None => start_analysis(ctx, None, true),
            }
        }
        HotkeyAction::Autohack => {
            log::debug!("autohack_hotkey_pressed");
            start_autohack(ctx, true);
        }
        HotkeyAction::AbortAutohack => {
            log::debug!("abort_autohack_hotkey_pressed (handled on listener thread)");
        }
        HotkeyAction::DaemonToggle(idx) => {
            log::debug!("daemon_toggle_hotkey_pressed (daemon_index={idx})");
            let refresh_sha = {
                let state = ctx.state.borrow();
                is_in_hotkey_sequence(&state)
            };
            toggle_sequence_at(ctx, idx, refresh_sha);
        }
    }
}

fn config_to_ui(cfg: &Config) -> ConfigData {
    let has = |d: Daemon| cfg.daemon_priorities.contains(&d);
    ConfigData {
        auto_autohack: cfg.auto_autohack,
        enable_beeps: cfg.enable_beeps,
        analysis_hotkey: cfg.analysis_hotkey.join(" + ").into(),
        autohack_hotkey: cfg.autohack_hotkey.join(" + ").into(),
        abort_autohack_hotkey: cfg.abort_autohack_hotkey.join(" + ").into(),
        daemon_toggle_hotkey: cfg.daemon_toggle_hotkey.join(" + ").into(),
        buffer_size_override: cfg.buffer_size_override as i32,
        core_detection_threshold: (cfg.core_detection_threshold * 100.0).round() as i32,
        matrix_code_detection_threshold: (cfg.matrix_code_detection_threshold * 100.0).round()
            as i32,
        sequence_code_detection_threshold: (cfg.sequence_code_detection_threshold * 100.0).round()
            as i32,
        buffer_box_detection_threshold: (cfg.buffer_box_detection_threshold * 100.0).round() as i32,
        daemon_detection_threshold: (cfg.daemon_detection_threshold * 100.0).round() as i32,
        force_autohack: cfg.force_autohack,
        keep_datamine_v1: has(Daemon::DatamineV1),
        keep_datamine_v2: has(Daemon::DatamineV2),
        keep_datamine_v3: has(Daemon::DatamineV3),
        keep_icepick: has(Daemon::Icepick),
        keep_mass_vulnerability: has(Daemon::MassVulnerability),
        keep_camera_shutdown: has(Daemon::CameraShutdown),
        keep_turret_shutdown: has(Daemon::TurretShutdown),
        keep_friendly_turrets: has(Daemon::FriendlyTurrets),
        keep_optics_jammer: has(Daemon::OpticsJammer),
        keep_weapons_jammer: has(Daemon::WeaponsJammer),
        keep_basic_datamine: has(Daemon::BasicDatamine),
        keep_advanced_datamine: has(Daemon::AdvancedDatamine),
        keep_expert_datamine: has(Daemon::ExpertDatamine),
        autohack_key_activation: cfg.autohack_key_bindings.activation.clone().into(),
        autohack_key_up: cfg.autohack_key_bindings.up.clone().into(),
        autohack_key_down: cfg.autohack_key_bindings.down.clone().into(),
        autohack_key_left: cfg.autohack_key_bindings.left.clone().into(),
        autohack_key_right: cfg.autohack_key_bindings.right.clone().into(),
        autohack_keypress_delay: cfg.autohack_keypress_delay as i32,
        window_title: cfg.window_title.clone().into(),
        sequential_hotkey_actions: cfg.sequential_hotkey_actions,
        sequential_hotkey_actions_timeout: cfg.sequential_hotkey_actions_timeout as i32,
        game_focus_delay: cfg.game_focus_delay as i32,
    }
}

fn parse_hotkey_input(raw: &str) -> Vec<String> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        Vec::new()
    } else {
        trimmed
            .split('+')
            .map(|part| part.trim().to_string())
            .collect()
    }
}

fn ui_to_config(
    base: &Config,
    data: &ConfigData,
    lang_idx: i32,
    supported_languages: &[String],
) -> Config {
    let mut next = base.clone();

    next.auto_autohack = data.auto_autohack;
    next.enable_beeps = data.enable_beeps;
    next.analysis_hotkey = parse_hotkey_input(data.analysis_hotkey.as_str());
    next.autohack_hotkey = parse_hotkey_input(data.autohack_hotkey.as_str());
    next.abort_autohack_hotkey = parse_hotkey_input(data.abort_autohack_hotkey.as_str());
    next.daemon_toggle_hotkey = parse_hotkey_input(data.daemon_toggle_hotkey.as_str());

    next.buffer_size_override = usize::try_from(data.buffer_size_override).unwrap_or(0);
    next.core_detection_threshold = f64::from(data.core_detection_threshold) / 100.0;
    next.matrix_code_detection_threshold = f64::from(data.matrix_code_detection_threshold) / 100.0;
    next.sequence_code_detection_threshold =
        f64::from(data.sequence_code_detection_threshold) / 100.0;
    next.buffer_box_detection_threshold = f64::from(data.buffer_box_detection_threshold) / 100.0;
    next.daemon_detection_threshold = f64::from(data.daemon_detection_threshold) / 100.0;

    if let Ok(idx) = usize::try_from(lang_idx) {
        if let Some(lang) = supported_languages.get(idx) {
            next.detection_language = lang.clone();
        }
    }

    next.force_autohack = data.force_autohack;
    let priority_flags = [
        (Daemon::DatamineV1, data.keep_datamine_v1),
        (Daemon::DatamineV2, data.keep_datamine_v2),
        (Daemon::DatamineV3, data.keep_datamine_v3),
        (Daemon::Icepick, data.keep_icepick),
        (Daemon::MassVulnerability, data.keep_mass_vulnerability),
        (Daemon::CameraShutdown, data.keep_camera_shutdown),
        (Daemon::TurretShutdown, data.keep_turret_shutdown),
        (Daemon::FriendlyTurrets, data.keep_friendly_turrets),
        (Daemon::OpticsJammer, data.keep_optics_jammer),
        (Daemon::WeaponsJammer, data.keep_weapons_jammer),
        (Daemon::BasicDatamine, data.keep_basic_datamine),
        (Daemon::AdvancedDatamine, data.keep_advanced_datamine),
        (Daemon::ExpertDatamine, data.keep_expert_datamine),
    ];
    next.daemon_priorities = priority_flags
        .into_iter()
        .filter_map(|(daemon, checked)| checked.then_some(daemon))
        .collect();

    next.autohack_key_bindings.activation = data
        .autohack_key_activation
        .as_str()
        .trim()
        .to_ascii_lowercase();
    next.autohack_key_bindings.up = data.autohack_key_up.as_str().trim().to_ascii_lowercase();
    next.autohack_key_bindings.down = data.autohack_key_down.as_str().trim().to_ascii_lowercase();
    next.autohack_key_bindings.left = data.autohack_key_left.as_str().trim().to_ascii_lowercase();
    next.autohack_key_bindings.right = data.autohack_key_right.as_str().trim().to_ascii_lowercase();
    next.autohack_keypress_delay = u32::try_from(data.autohack_keypress_delay).unwrap_or(17);

    next.window_title = data.window_title.as_str().trim().to_string();
    next.sequential_hotkey_actions = data.sequential_hotkey_actions;
    next.sequential_hotkey_actions_timeout =
        u32::try_from(data.sequential_hotkey_actions_timeout).unwrap_or(5000);
    next.game_focus_delay = u32::try_from(data.game_focus_delay).unwrap_or(400);

    next
}

fn validate_candidate_config(
    candidate: &Config,
    supported_languages: &[String],
) -> Result<(), CpahError> {
    candidate.validate(supported_languages)?;

    for (field_name, tokens) in [
        ("analysis_hotkey", &candidate.analysis_hotkey),
        ("autohack_hotkey", &candidate.autohack_hotkey),
        ("abort_autohack_hotkey", &candidate.abort_autohack_hotkey),
    ] {
        if !tokens.is_empty() {
            platform::validate_hotkey_tokens(tokens).map_err(|err| {
                CpahError::InvalidNewConfig(format!("{field_name} is invalid: {err}"))
            })?;
        }
    }
    if !candidate.daemon_toggle_hotkey.is_empty() {
        let mut tokens = candidate.daemon_toggle_hotkey.clone();
        tokens.push("1".to_string());
        platform::validate_hotkey_tokens(&tokens).map_err(|err| {
            CpahError::InvalidNewConfig(format!("daemon_toggle_hotkey is invalid: {err}"))
        })?;
    }

    Ok(())
}

fn make_hotkey_callback(abort_flag: Arc<AtomicBool>) -> Arc<dyn Fn(HotkeyAction) + Send + Sync> {
    Arc::new(move |action| {
        if action == HotkeyAction::AbortAutohack {
            abort_flag.store(true, Ordering::SeqCst);
            log::info!("Abort autohack hotkey pressed; abort flag set");
            return;
        }
        let _ = slint::invoke_from_event_loop(move || {
            with_app_ctx(|ctx| {
                handle_hotkey_action(ctx, action);
            });
        });
    })
}

fn any_hotkey_configured(config: &Config) -> bool {
    !config.analysis_hotkey.is_empty()
        || !config.autohack_hotkey.is_empty()
        || !config.abort_autohack_hotkey.is_empty()
        || !config.daemon_toggle_hotkey.is_empty()
}

fn handle_dialog_closed(ctx: &AppContext) {
    if let Some(dw) = ctx.dialog_win.upgrade() {
        let _ = dw.hide();
    }

    let (critical_exit, autohack_after_warning) = {
        let mut state = ctx.state.borrow_mut();
        let critical = state.pending_critical_exit;
        let autohack = state.pending_autohack_after_warning;
        state.pending_critical_exit = false;
        state.pending_autohack_after_warning = false;

        if autohack && !critical {
            state.config.show_autohack_warning_message = false;
            if let Err(err) = config::save_config(&state.config) {
                log::error!("Failed to save config after autohack warning: {err}");
            }
        }
        (critical, autohack)
    };

    if critical_exit {
        log::info!("Closing application due to critical error");
        let _ = slint::quit_event_loop();
        return;
    }

    if autohack_after_warning {
        start_autohack(ctx, false);
    }
}

fn show_critical_startup_error(err: &CpahError) -> ! {
    log::error!("Application startup critical error: {err}");
    if let Ok(dialog) = MessageDialogWindow::new() {
        dialog.set_dialog_title(error_title().into());
        dialog.set_kind(MessageKind::Critical);
        dialog.set_message(err.user_message().into());
        dialog.set_button_text("Close".into());
        dialog.on_accepted(|| {
            let _ = slint::quit_event_loop();
        });
        dialog.window().on_close_requested(|| {
            let _ = slint::quit_event_loop();
            slint::CloseRequestResponse::HideWindow
        });
        if dialog.show().is_ok() {
            let _ = slint::run_event_loop();
        }
    }
    std::process::exit(1);
}

fn main() -> Result<(), Box<dyn Error>> {
    logger::init_logger();
    log::info!(
        "Starting {} {}",
        models::APPLICATION_NAME,
        models::APP_VERSION
    );

    let mut templates = match TemplateBank::new() {
        Ok(bank) => bank,
        Err(err) => show_critical_startup_error(&err),
    };
    let supported_languages = TemplateBank::supported_languages();

    let config = match config::load_config(&supported_languages) {
        Ok(cfg) => cfg,
        Err(err) => show_critical_startup_error(&err),
    };

    if let Err(err) = templates.load_language(&config.detection_language) {
        show_critical_startup_error(&err);
    }

    let main_win = MainWindow::new()?;
    let config_win = ConfigurationWindow::new()?;
    let dialog_win = MessageDialogWindow::new()?;

    main_win.set_app_version(models::APP_VERSION.into());
    config_win.set_available_languages(supported_languages_model(&supported_languages));

    let abort_flag = Arc::new(AtomicBool::new(false));
    let any_hotkeys = any_hotkey_configured(&config);
    let hotkey_callback = make_hotkey_callback(Arc::clone(&abort_flag));
    let (hotkey_service, startup_hotkey_warning) = match HotkeyService::new(hotkey_callback) {
        Ok(mut svc) => match svc.reload_from_config(&config) {
            Ok(()) => (Some(svc), None),
            Err(err) => {
                log::warn!("Hotkey registration failed on startup: {err}");
                (Some(svc), Some(err))
            }
        },
        Err(err) => {
            log::warn!("Hotkey service initialization failed on startup: {err}");
            (None, any_hotkeys.then_some(err))
        }
    };

    let state = Rc::new(RefCell::new(AppState {
        config,
        supported_languages,
        hotkey_service,
        abort_flag,
        analyzing: false,
        autohacking: false,
        config_open: false,
        analysis_data: None,
        sequence_path_data: None,
        selected_sequences: Vec::new(),
        seq_model: None,
        solve_generation: 0,
        sha_deadline: None,
        sha_timer: None,
        pending_autohack_after_warning: false,
        pending_critical_exit: false,
    }));

    let ctx = AppContext {
        main_win: main_win.as_weak(),
        config_win: config_win.as_weak(),
        dialog_win: dialog_win.as_weak(),
        templates: Arc::new(RwLock::new(templates)),
        state,
    };

    APP_CTX.with(|slot| {
        *slot.borrow_mut() = Some(ctx.clone());
    });

    reset_displays(&ctx);

    // MainWindow callbacks
    main_win.on_analyze_clicked(|| {
        with_app_ctx(|ctx| start_analysis(ctx, None, false));
    });

    main_win.on_analyze_from_file_clicked(|| {
        with_app_ctx(|ctx| {
            {
                let state = ctx.state.borrow();
                if state.config_open || state.analyzing || state.autohacking {
                    return;
                }
            }
            if let Some(path) = rfd::FileDialog::new()
                .add_filter("Images", &["png", "jpg", "jpeg"])
                .pick_file()
            {
                log::debug!("User selected screenshot: {}", path.display());
                start_analysis(ctx, Some(path), false);
            }
        });
    });

    main_win.on_autohack_clicked(|| {
        with_app_ctx(|ctx| start_autohack(ctx, false));
    });

    main_win.on_sequence_toggled(|idx| {
        if idx >= 0 {
            with_app_ctx(|ctx| toggle_sequence_at(ctx, idx as usize, false));
        }
    });

    main_win.on_configure_clicked(|| {
        with_app_ctx(|ctx| {
            let (ui_cfg, langs, lang_idx) = {
                let mut state = ctx.state.borrow_mut();
                state.config_open = true;
                let lang_idx = state
                    .supported_languages
                    .iter()
                    .position(|lang| lang == &state.config.detection_language)
                    .unwrap_or(0) as i32;
                (
                    config_to_ui(&state.config),
                    supported_languages_model(&state.supported_languages),
                    lang_idx,
                )
            };
            if let Some(cw) = ctx.config_win.upgrade() {
                cw.set_config(ui_cfg);
                cw.set_available_languages(langs);
                cw.set_selected_language_index(lang_idx);
                let _ = cw.show();
            }
        });
    });

    main_win.window().on_close_requested(|| {
        let _ = slint::quit_event_loop();
        slint::CloseRequestResponse::HideWindow
    });

    // ConfigurationWindow callbacks
    config_win.on_documentation_clicked(|| {
        let _ = open::that(models::DOCUMENTATION_LINK);
    });

    config_win.on_open_logs_clicked(|| {
        let _ = open::that(config::app_data_dir());
    });

    config_win.on_ok_clicked(|data, lang_idx| {
        with_app_ctx(|ctx| {
            let candidate = {
                let state = ctx.state.borrow();
                let candidate =
                    ui_to_config(&state.config, &data, lang_idx, &state.supported_languages);
                if let Err(err) = validate_candidate_config(&candidate, &state.supported_languages)
                {
                    drop(state);
                    show_error_dialog(ctx, &err);
                    return;
                }
                candidate
            };

            if let Err(err) = config::save_config(&candidate) {
                show_error_dialog(ctx, &err);
                return;
            }

            {
                let mut bank = match ctx.templates.write() {
                    Ok(guard) => guard,
                    Err(_) => {
                        show_error_dialog(
                            ctx,
                            &CpahError::InvalidNewConfig("Template bank lock poisoned".to_string()),
                        );
                        return;
                    }
                };
                if let Err(err) = bank.load_language(&candidate.detection_language) {
                    drop(bank);
                    show_error_dialog(ctx, &err);
                    return;
                }
            }

            let any_hotkeys = any_hotkey_configured(&candidate);
            let hotkey_err = {
                let mut state = ctx.state.borrow_mut();
                state.config = candidate.clone();
                if state.hotkey_service.is_none() {
                    let cb = make_hotkey_callback(Arc::clone(&state.abort_flag));
                    match HotkeyService::new(cb) {
                        Ok(svc) => state.hotkey_service = Some(svc),
                        Err(err) => {
                            log::warn!("Hotkey service unavailable: {err}");
                        }
                    }
                }
                match state.hotkey_service.as_mut() {
                    Some(svc) => svc.reload_from_config(&candidate).err(),
                    None if any_hotkeys => Some(CpahError::HotkeyRegistration(
                        "Global hotkey manager is unavailable in this environment".to_string(),
                    )),
                    None => None,
                }
            };

            reset_displays(ctx);
            ctx.state.borrow_mut().config_open = false;
            if let Some(cw) = ctx.config_win.upgrade() {
                let _ = cw.hide();
            }

            if let Some(err) = hotkey_err {
                show_error_dialog(ctx, &err);
            }
        });
    });

    config_win.on_cancel_clicked(|| {
        with_app_ctx(|ctx| {
            ctx.state.borrow_mut().config_open = false;
            if let Some(cw) = ctx.config_win.upgrade() {
                let _ = cw.hide();
            }
        });
    });

    config_win.window().on_close_requested(|| {
        with_app_ctx(|ctx| {
            ctx.state.borrow_mut().config_open = false;
        });
        slint::CloseRequestResponse::HideWindow
    });

    // MessageDialogWindow callbacks
    dialog_win.on_accepted(|| {
        with_app_ctx(handle_dialog_closed);
    });

    dialog_win.window().on_close_requested(|| {
        with_app_ctx(handle_dialog_closed);
        slint::CloseRequestResponse::HideWindow
    });

    main_win.show()?;
    if let Some(err) = startup_hotkey_warning {
        show_error_dialog(&ctx, &err);
    }

    slint::run_event_loop()?;

    APP_CTX.with(|slot| {
        *slot.borrow_mut() = None;
    });

    Ok(())
}
