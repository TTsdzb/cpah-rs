use std::collections::HashSet;
use std::fs::File;
use std::os::fd::{BorrowedFd, OwnedFd};
use std::os::unix::fs::FileExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, RwLock, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use ashpd::desktop::PersistMode;
use ashpd::desktop::screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType};
use evdev::uinput::VirtualDevice;
use evdev::{
    AbsInfo, AbsoluteAxisCode, AttributeSet, EventSummary, EventType, InputEvent, KeyCode,
    UinputAbsSetup,
};
use image::RgbImage;
use pipewire as pw;
use pipewire::properties::properties;
use pipewire::spa;
use pipewire::spa::buffer::{ChunkFlags, DataType};
use pipewire::spa::param::ParamType;
use pipewire::spa::param::format::{FormatProperties, MediaSubtype, MediaType};
use pipewire::spa::param::format_utils::parse_format;
use pipewire::spa::param::video::{VideoFormat, VideoInfoRaw};
use pipewire::spa::pod::Pod;
use pipewire::spa::pod::serialize::PodSerializer;
use pipewire::spa::utils::{Direction, Fraction, Rectangle, SpaTypes};

use super::{HotkeyAction, ParsedHotkey};
use crate::config::Config;
use crate::error::CpahError;

const VIRTUAL_KEYBOARD_NAME: &str = "cpah-rs-virtual-keyboard";
const VIRTUAL_POINTER_NAME: &str = "cpah-rs-virtual-pointer";
const CAPTURE_FRAME_TIMEOUT: Duration = Duration::from_secs(3);
const VIRTUAL_DEVICE_SETTLE_DELAY: Duration = Duration::from_millis(150);
const HOTKEY_POLL_INTERVAL: Duration = Duration::from_millis(10);
const SAFE_EDGE_ABS_X: i32 = 64224;
const SAFE_EDGE_ABS_Y: i32 = 63569;

// ---------------------------------------------------------------------------
// ScreenCast Portal + PipeWire Capture
// ---------------------------------------------------------------------------

struct FrameSlot {
    seq: u64,
    frame: Option<RgbImage>,
    disconnected: bool,
    error: Option<String>,
}

struct WaylandCaptureSession {
    shared: Arc<(Mutex<FrameSlot>, Condvar)>,
    pw_quit: pw::channel::Sender<()>,
    pw_join: Option<JoinHandle<()>>,
    portal_close_tx: Option<tokio::sync::oneshot::Sender<()>>,
    portal_join: Option<JoinHandle<()>>,
    pending_restore_token: Option<String>,
}

static CAPTURE_SESSION: OnceLock<Mutex<Option<WaylandCaptureSession>>> = OnceLock::new();

fn capture_session_lock() -> &'static Mutex<Option<WaylandCaptureSession>> {
    CAPTURE_SESSION.get_or_init(|| Mutex::new(None))
}

impl WaylandCaptureSession {
    fn connect(config: &Config) -> Result<Self, CpahError> {
        let restore_token_input = config
            .screencast_restore_token
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        let (portal_tx, portal_rx) =
            mpsc::channel::<Result<(u32, OwnedFd, Option<String>), CpahError>>();
        let (close_tx, close_rx) = tokio::sync::oneshot::channel::<()>();

        let portal_join = thread::Builder::new()
            .name("cpah-portal-screencast".to_string())
            .spawn(move || {
                let rt = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(err) => {
                        let _ = portal_tx.send(Err(CpahError::CaptureFailed(format!(
                            "Failed to create Tokio runtime for ScreenCast portal: {err}"
                        ))));
                        return;
                    }
                };

                rt.block_on(async move {
                    let setup = open_portal_session(restore_token_input.as_deref()).await;
                    match setup {
                        Ok((session, node_id, fd, new_token)) => {
                            if portal_tx.send(Ok((node_id, fd, new_token))).is_err() {
                                let _ = session.close().await;
                                return;
                            }
                            let _ = close_rx.await;
                            let _ = session.close().await;
                        }
                        Err(err) => {
                            let _ = portal_tx.send(Err(err));
                        }
                    }
                });
            })
            .map_err(|err| {
                CpahError::CaptureFailed(format!("Failed to spawn portal session thread: {err}"))
            })?;

        let (node_id, fd, new_restore_token) = match portal_rx.recv() {
            Ok(Ok(res)) => res,
            Ok(Err(err)) => {
                let _ = portal_join.join();
                return Err(err);
            }
            Err(_) => {
                let _ = portal_join.join();
                return Err(CpahError::CaptureFailed(
                    "ScreenCast portal session thread terminated unexpectedly".to_string(),
                ));
            }
        };

        let pending_restore_token = match new_restore_token {
            Some(tok) if config.screencast_restore_token.as_deref() != Some(tok.as_str()) => {
                Some(tok)
            }
            _ => None,
        };

        let shared = Arc::new((
            Mutex::new(FrameSlot {
                seq: 0,
                frame: None,
                disconnected: false,
                error: None,
            }),
            Condvar::new(),
        ));

        let (pw_quit_tx, pw_quit_rx) = pw::channel::channel();
        let (pw_init_tx, pw_init_rx) = mpsc::channel::<Result<(), CpahError>>();
        let shared_pw = Arc::clone(&shared);

        let pw_join = thread::Builder::new()
            .name("cpah-pipewire-capture".to_string())
            .spawn(move || {
                if let Err(err) =
                    run_pipewire_loop(node_id, fd, pw_quit_rx, pw_init_tx.clone(), &shared_pw)
                {
                    mark_stream_disconnected(&shared_pw, Some(err.to_string()));
                    let _ = pw_init_tx.send(Err(err));
                } else {
                    mark_stream_disconnected(&shared_pw, None);
                }
            })
            .map_err(|err| {
                CpahError::CaptureFailed(format!("Failed to spawn PipeWire capture thread: {err}"))
            })?;

        match pw_init_rx.recv() {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                let _ = close_tx.send(());
                let _ = pw_join.join();
                let _ = portal_join.join();
                return Err(err);
            }
            Err(_) => {
                let _ = close_tx.send(());
                let _ = pw_join.join();
                let _ = portal_join.join();
                return Err(CpahError::CaptureFailed(
                    "PipeWire capture thread terminated during initialization".to_string(),
                ));
            }
        }

        Ok(Self {
            shared,
            pw_quit: pw_quit_tx,
            pw_join: Some(pw_join),
            portal_close_tx: Some(close_tx),
            portal_join: Some(portal_join),
            pending_restore_token,
        })
    }

    fn is_disconnected(&self) -> bool {
        let slot = self.shared.0.lock().unwrap_or_else(|e| e.into_inner());
        slot.disconnected
    }

    fn wait_for_frame(&self, fresh_session: bool) -> Result<RgbImage, CpahError> {
        let (lock, cvar) = &*self.shared;
        let mut slot = lock.lock().unwrap_or_else(|e| e.into_inner());

        if slot.disconnected {
            return Err(CpahError::CaptureFailed(
                slot.error
                    .clone()
                    .unwrap_or_else(|| "ScreenCast stream disconnected".to_string()),
            ));
        }

        let start_seq = slot.seq;
        let deadline = Instant::now() + CAPTURE_FRAME_TIMEOUT;

        loop {
            let ready = if fresh_session {
                slot.frame.is_some()
            } else {
                slot.seq > start_seq
            };
            if ready {
                return Ok(slot
                    .frame
                    .clone()
                    .expect("frame must be Some when ready is true"));
            }

            if slot.disconnected {
                return Err(CpahError::CaptureFailed(
                    slot.error
                        .clone()
                        .unwrap_or_else(|| "ScreenCast stream disconnected".to_string()),
                ));
            }

            let now = Instant::now();
            if now >= deadline {
                if !fresh_session && let Some(existing) = slot.frame.clone() {
                    return Ok(existing);
                }
                return Err(CpahError::CaptureFailed(
                    "Timed out waiting for PipeWire screen capture frame".to_string(),
                ));
            }

            let (next_guard, wait_res) = cvar
                .wait_timeout(slot, deadline - now)
                .unwrap_or_else(|e| e.into_inner());
            slot = next_guard;
            if wait_res.timed_out() {
                if slot.disconnected {
                    return Err(CpahError::CaptureFailed(
                        slot.error
                            .clone()
                            .unwrap_or_else(|| "ScreenCast stream disconnected".to_string()),
                    ));
                }
                if fresh_session {
                    if let Some(img) = slot.frame.clone() {
                        return Ok(img);
                    }
                } else if let Some(img) = slot.frame.clone() {
                    return Ok(img);
                }
                return Err(CpahError::CaptureFailed(
                    "Timed out waiting for PipeWire screen capture frame".to_string(),
                ));
            }
        }
    }

    fn shutdown(&mut self) {
        let _ = self.pw_quit.send(());
        if let Some(handle) = self.pw_join.take() {
            let _ = handle.join();
        }
        if let Some(tx) = self.portal_close_tx.take() {
            let _ = tx.send(());
        }
        if let Some(handle) = self.portal_join.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for WaylandCaptureSession {
    fn drop(&mut self) {
        self.shutdown();
    }
}

async fn open_portal_session(
    restore_token: Option<&str>,
) -> Result<
    (
        ashpd::desktop::Session<Screencast>,
        u32,
        OwnedFd,
        Option<String>,
    ),
    CpahError,
> {
    let proxy = Screencast::new().await.map_err(|err| {
        CpahError::CaptureFailed(format!("Failed to connect to ScreenCast portal: {err}"))
    })?;
    let session = proxy
        .create_session(Default::default())
        .await
        .map_err(|err| {
            CpahError::CaptureFailed(format!("Failed to create ScreenCast session: {err}"))
        })?;

    let mut options = SelectSourcesOptions::default()
        .set_sources(SourceType::MONITOR | SourceType::WINDOW)
        .set_cursor_mode(CursorMode::HIDDEN)
        .set_persist_mode(PersistMode::ExplicitlyRevoked);
    if let Some(tok) = restore_token {
        options = options.set_restore_token(Some(tok));
    }

    if let Err(err) = proxy.select_sources(&session, options).await {
        let _ = session.close().await;
        return Err(CpahError::CaptureFailed(format!(
            "Failed to select ScreenCast sources: {err}"
        )));
    }

    let request = match proxy.start(&session, None, Default::default()).await {
        Ok(req) => req,
        Err(err) => {
            let _ = session.close().await;
            return Err(CpahError::CaptureFailed(format!(
                "Failed to start ScreenCast session: {err}"
            )));
        }
    };
    let response = match request.response() {
        Ok(resp) => resp,
        Err(err) => {
            let _ = session.close().await;
            return Err(CpahError::CaptureFailed(format!(
                "ScreenCast selection cancelled or failed: {err}"
            )));
        }
    };

    let new_token = response.restore_token().map(str::to_owned);
    let Some(stream) = response.streams().first() else {
        let _ = session.close().await;
        return Err(CpahError::CaptureFailed(
            "ScreenCast portal returned no video streams".to_string(),
        ));
    };
    let node_id = stream.pipe_wire_node_id();

    let fd = match proxy
        .open_pipe_wire_remote(&session, Default::default())
        .await
    {
        Ok(fd) => fd,
        Err(err) => {
            let _ = session.close().await;
            return Err(CpahError::CaptureFailed(format!(
                "Failed to open PipeWire remote fd: {err}"
            )));
        }
    };

    Ok((session, node_id, fd, new_token))
}

fn mark_stream_disconnected(shared: &Arc<(Mutex<FrameSlot>, Condvar)>, err: Option<String>) {
    let (lock, cvar) = &**shared;
    let mut slot = lock.lock().unwrap_or_else(|e| e.into_inner());
    slot.disconnected = true;
    if let Some(msg) = err
        && slot.error.is_none()
    {
        slot.error = Some(msg);
    }
    cvar.notify_all();
}

struct PipeWireStreamUserData {
    format: VideoInfoRaw,
    has_format: bool,
}

fn run_pipewire_loop(
    node_id: u32,
    fd: OwnedFd,
    quit_rx: pw::channel::Receiver<()>,
    init_tx: mpsc::Sender<Result<(), CpahError>>,
    shared: &Arc<(Mutex<FrameSlot>, Condvar)>,
) -> Result<(), CpahError> {
    pw::init();

    let mainloop = pw::main_loop::MainLoopRc::new(None).map_err(|err| {
        CpahError::CaptureFailed(format!("Failed to create PipeWire MainLoop: {err}"))
    })?;
    let ml_quit_weak = mainloop.downgrade();
    let _quit_attached = quit_rx.attach(mainloop.loop_(), move |_| {
        if let Some(ml) = ml_quit_weak.upgrade() {
            ml.quit();
        }
    });

    let context = pw::context::ContextBox::new(mainloop.loop_(), None).map_err(|err| {
        CpahError::CaptureFailed(format!("Failed to create PipeWire Context: {err}"))
    })?;
    let core = context
        .connect_fd(fd, None)
        .map_err(|err| CpahError::CaptureFailed(format!("Failed to connect PipeWire fd: {err}")))?;

    let stream = pw::stream::StreamBox::new(
        &core,
        "cpah-rs-capture",
        properties! {
            *pw::keys::MEDIA_TYPE => "Video",
            *pw::keys::MEDIA_CATEGORY => "Capture",
            *pw::keys::MEDIA_ROLE => "Screen",
        },
    )
    .map_err(|err| CpahError::CaptureFailed(format!("Failed to create PipeWire stream: {err}")))?;

    let shared_state = Arc::clone(shared);
    let shared_process = Arc::clone(shared);
    let ml_state_weak = mainloop.downgrade();

    let listener = stream
        .add_local_listener_with_user_data(PipeWireStreamUserData {
            format: VideoInfoRaw::new(),
            has_format: false,
        })
        .state_changed(move |_, _, old, new| match new {
            pw::stream::StreamState::Error(ref msg) => {
                log::error!("PipeWire capture stream error (from {old:?}): {msg}");
                mark_stream_disconnected(&shared_state, Some(format!("PipeWire error: {msg}")));
                if let Some(ml) = ml_state_weak.upgrade() {
                    ml.quit();
                }
            }
            pw::stream::StreamState::Unconnected
                if !matches!(old, pw::stream::StreamState::Unconnected) =>
            {
                log::warn!("PipeWire capture stream became unconnected (from {old:?})");
                mark_stream_disconnected(
                    &shared_state,
                    Some("PipeWire stream disconnected".to_string()),
                );
                if let Some(ml) = ml_state_weak.upgrade() {
                    ml.quit();
                }
            }
            _ => {
                log::debug!("PipeWire stream state: {old:?} -> {new:?}");
            }
        })
        .param_changed(|_, user_data, id, param| {
            let Some(param) = param else {
                return;
            };
            if id != ParamType::Format.as_raw() {
                return;
            }
            let Ok((media_type, media_subtype)) = parse_format(param) else {
                return;
            };
            if media_type != MediaType::Video || media_subtype != MediaSubtype::Raw {
                return;
            }
            let mut parsed = VideoInfoRaw::new();
            if parsed.parse(param).is_ok() {
                log::debug!(
                    "PipeWire negotiated video format: {:?} {}x{}",
                    parsed.format(),
                    parsed.size().width,
                    parsed.size().height
                );
                user_data.format = parsed;
                user_data.has_format = true;
            }
        })
        .process(move |stream, user_data| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            if !user_data.has_format {
                return;
            }

            let width = user_data.format.size().width;
            let height = user_data.format.size().height;
            let video_format = user_data.format.format();
            if width == 0 || height == 0 {
                return;
            }

            let datas = buffer.datas_mut();
            let Some(data) = datas.first_mut() else {
                return;
            };

            let chunk = data.chunk();
            if chunk.flags().contains(ChunkFlags::CORRUPTED) || chunk.size() == 0 {
                return;
            }
            let offset = chunk.offset() as usize;
            let chunk_size = chunk.size() as usize;
            let chunk_stride = chunk.stride();
            let data_type = data.type_();
            let raw_fd = data.fd();

            let img = if let Some(slice) = data.data() {
                let end = offset.saturating_add(chunk_size).min(slice.len());
                if offset >= end {
                    return;
                }
                convert_frame_to_rgb(
                    video_format,
                    width,
                    height,
                    chunk_stride,
                    &slice[offset..end],
                )
            } else if data_type == DataType::MemFd && raw_fd >= 0 {
                // Fallback for MemFd buffers if PipeWire did not populate CPU mapping.
                let borrowed = unsafe { BorrowedFd::borrow_raw(raw_fd) };
                let Ok(cloned) = borrowed.try_clone_to_owned() else {
                    return;
                };
                let file = File::from(cloned);
                let mut raw = vec![0u8; chunk_size];
                if file.read_exact_at(&mut raw, offset as u64).is_err() {
                    return;
                }
                convert_frame_to_rgb(video_format, width, height, chunk_stride, &raw)
            } else {
                log::debug!(
                    "PipeWire buffer missing CPU data pointer (type={data_type:?}, fd={raw_fd})"
                );
                None
            };

            if let Some(rgb_image) = img {
                let (lock, cvar) = &*shared_process;
                let mut slot = lock.lock().unwrap_or_else(|e| e.into_inner());
                slot.seq = slot.seq.wrapping_add(1);
                slot.frame = Some(rgb_image);
                cvar.notify_all();
            }
        })
        .register()
        .map_err(|err| {
            CpahError::CaptureFailed(format!("Failed to register PipeWire listener: {err}"))
        })?;

    let format_pod_bytes = build_enum_format_pod()?;
    let pod = Pod::from_bytes(&format_pod_bytes).ok_or_else(|| {
        CpahError::CaptureFailed("Failed to construct SPA EnumFormat Pod".to_string())
    })?;
    let mut params = [pod];

    stream
        .connect(
            Direction::Input,
            Some(node_id),
            pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS,
            &mut params,
        )
        .map_err(|err| {
            CpahError::CaptureFailed(format!("Failed to connect PipeWire stream: {err}"))
        })?;

    let _ = init_tx.send(Ok(()));
    mainloop.run();

    let _ = stream.disconnect();
    drop(listener);
    drop(stream);
    drop(core);
    drop(context);
    Ok(())
}

fn build_enum_format_pod() -> Result<Vec<u8>, CpahError> {
    let obj = spa::pod::object!(
        SpaTypes::ObjectParamFormat,
        ParamType::EnumFormat,
        spa::pod::property!(FormatProperties::MediaType, Id, MediaType::Video),
        spa::pod::property!(FormatProperties::MediaSubtype, Id, MediaSubtype::Raw),
        spa::pod::property!(
            FormatProperties::VideoFormat,
            Choice,
            Enum,
            Id,
            VideoFormat::BGRx,
            VideoFormat::BGRx,
            VideoFormat::BGRA,
            VideoFormat::RGBx,
            VideoFormat::RGBA,
        ),
        spa::pod::property!(
            FormatProperties::VideoSize,
            Choice,
            Range,
            Rectangle,
            Rectangle {
                width: 1920,
                height: 1080,
            },
            Rectangle {
                width: 1,
                height: 1,
            },
            Rectangle {
                width: 16384,
                height: 16384,
            }
        ),
        spa::pod::property!(
            FormatProperties::VideoFramerate,
            Choice,
            Range,
            Fraction,
            Fraction { num: 60, denom: 1 },
            Fraction { num: 0, denom: 1 },
            Fraction {
                num: 1000,
                denom: 1,
            }
        ),
    );

    let serialized = PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &spa::pod::Value::Object(obj),
    )
    .map_err(|err| {
        CpahError::CaptureFailed(format!("Failed to serialize PipeWire format pod: {err:?}"))
    })?;
    Ok(serialized.0.into_inner())
}

fn convert_frame_to_rgb(
    format: VideoFormat,
    width: u32,
    height: u32,
    stride: i32,
    src: &[u8],
) -> Option<RgbImage> {
    let w = usize::try_from(width).ok()?;
    let h = usize::try_from(height).ok()?;
    if w == 0 || h == 0 {
        return None;
    }

    let bpp: usize = match format {
        VideoFormat::BGRx
        | VideoFormat::BGRA
        | VideoFormat::RGBx
        | VideoFormat::RGBA
        | VideoFormat::xRGB
        | VideoFormat::ARGB
        | VideoFormat::xBGR
        | VideoFormat::ABGR => 4,
        VideoFormat::RGB | VideoFormat::BGR => 3,
        _ => return None,
    };

    let min_row_bytes = w.checked_mul(bpp)?;
    let row_stride = if stride > 0 {
        usize::try_from(stride).ok()?.max(min_row_bytes)
    } else {
        min_row_bytes
    };

    let required_len = (h - 1)
        .checked_mul(row_stride)?
        .checked_add(min_row_bytes)?;
    if src.len() < required_len {
        return None;
    }

    let out_len = w.checked_mul(h)?.checked_mul(3)?;
    let mut rgb = vec![0u8; out_len];

    for y in 0..h {
        let src_row = &src[y * row_stride..y * row_stride + min_row_bytes];
        let dst_row = &mut rgb[y * w * 3..(y + 1) * w * 3];

        match format {
            VideoFormat::BGRx | VideoFormat::BGRA => {
                for (px, out) in src_row
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(dst_row.as_chunks_mut::<3>().0.iter_mut())
                {
                    out[0] = px[2];
                    out[1] = px[1];
                    out[2] = px[0];
                }
            }
            VideoFormat::RGBx | VideoFormat::RGBA => {
                for (px, out) in src_row
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(dst_row.as_chunks_mut::<3>().0.iter_mut())
                {
                    out[0] = px[0];
                    out[1] = px[1];
                    out[2] = px[2];
                }
            }
            VideoFormat::xRGB | VideoFormat::ARGB => {
                for (px, out) in src_row
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(dst_row.as_chunks_mut::<3>().0.iter_mut())
                {
                    out[0] = px[1];
                    out[1] = px[2];
                    out[2] = px[3];
                }
            }
            VideoFormat::xBGR | VideoFormat::ABGR => {
                for (px, out) in src_row
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(dst_row.as_chunks_mut::<3>().0.iter_mut())
                {
                    out[0] = px[3];
                    out[1] = px[2];
                    out[2] = px[1];
                }
            }
            VideoFormat::RGB => {
                dst_row.copy_from_slice(src_row);
            }
            VideoFormat::BGR => {
                for (px, out) in src_row
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .zip(dst_row.as_chunks_mut::<3>().0.iter_mut())
                {
                    out[0] = px[2];
                    out[1] = px[1];
                    out[2] = px[0];
                }
            }
            _ => return None,
        }
    }

    RgbImage::from_raw(width, height, rgb)
}

pub fn capture_game_screenshot(config: &Config) -> Result<(RgbImage, Option<String>), CpahError> {
    let mut guard = capture_session_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    let needs_reconnect = match guard.as_ref() {
        Some(session) => session.is_disconnected(),
        None => true,
    };

    if needs_reconnect {
        if let Some(mut old) = guard.take() {
            old.shutdown();
        }
        let session = WaylandCaptureSession::connect(config)?;
        *guard = Some(session);
    }

    let session = guard.as_mut().expect("session just initialized");
    let frame_res = session.wait_for_frame(needs_reconnect);
    match frame_res {
        Ok(img) => {
            let token_update = session.pending_restore_token.take();
            Ok((img, token_update))
        }
        Err(err) => {
            if session.is_disconnected()
                && let Some(mut old) = guard.take()
            {
                old.shutdown();
            }
            Err(err)
        }
    }
}

// ---------------------------------------------------------------------------
// Key Name Mapping
// ---------------------------------------------------------------------------

fn key_name_to_evdev(name: &str) -> Option<KeyCode> {
    if name == " " {
        return Some(KeyCode::KEY_SPACE);
    }
    let normalized = name.trim().to_ascii_lowercase();
    if normalized.is_empty() {
        return None;
    }

    let stripped = if let Some(rest) = normalized.strip_prefix("key") {
        if rest.len() == 1 && rest.as_bytes()[0].is_ascii_lowercase() {
            rest
        } else {
            normalized.as_str()
        }
    } else if let Some(rest) = normalized.strip_prefix("digit") {
        if rest.len() == 1 && rest.as_bytes()[0].is_ascii_digit() {
            rest
        } else {
            normalized.as_str()
        }
    } else {
        normalized.as_str()
    };

    let code = match stripped {
        "a" => KeyCode::KEY_A,
        "b" => KeyCode::KEY_B,
        "c" => KeyCode::KEY_C,
        "d" => KeyCode::KEY_D,
        "e" => KeyCode::KEY_E,
        "f" => KeyCode::KEY_F,
        "g" => KeyCode::KEY_G,
        "h" => KeyCode::KEY_H,
        "i" => KeyCode::KEY_I,
        "j" => KeyCode::KEY_J,
        "k" => KeyCode::KEY_K,
        "l" => KeyCode::KEY_L,
        "m" => KeyCode::KEY_M,
        "n" => KeyCode::KEY_N,
        "o" => KeyCode::KEY_O,
        "p" => KeyCode::KEY_P,
        "q" => KeyCode::KEY_Q,
        "r" => KeyCode::KEY_R,
        "s" => KeyCode::KEY_S,
        "t" => KeyCode::KEY_T,
        "u" => KeyCode::KEY_U,
        "v" => KeyCode::KEY_V,
        "w" => KeyCode::KEY_W,
        "x" => KeyCode::KEY_X,
        "y" => KeyCode::KEY_Y,
        "z" => KeyCode::KEY_Z,
        "0" => KeyCode::KEY_0,
        "1" => KeyCode::KEY_1,
        "2" => KeyCode::KEY_2,
        "3" => KeyCode::KEY_3,
        "4" => KeyCode::KEY_4,
        "5" => KeyCode::KEY_5,
        "6" => KeyCode::KEY_6,
        "7" => KeyCode::KEY_7,
        "8" => KeyCode::KEY_8,
        "9" => KeyCode::KEY_9,
        "f1" => KeyCode::KEY_F1,
        "f2" => KeyCode::KEY_F2,
        "f3" => KeyCode::KEY_F3,
        "f4" => KeyCode::KEY_F4,
        "f5" => KeyCode::KEY_F5,
        "f6" => KeyCode::KEY_F6,
        "f7" => KeyCode::KEY_F7,
        "f8" => KeyCode::KEY_F8,
        "f9" => KeyCode::KEY_F9,
        "f10" => KeyCode::KEY_F10,
        "f11" => KeyCode::KEY_F11,
        "f12" => KeyCode::KEY_F12,
        "f13" => KeyCode::KEY_F13,
        "f14" => KeyCode::KEY_F14,
        "f15" => KeyCode::KEY_F15,
        "f16" => KeyCode::KEY_F16,
        "f17" => KeyCode::KEY_F17,
        "f18" => KeyCode::KEY_F18,
        "f19" => KeyCode::KEY_F19,
        "f20" => KeyCode::KEY_F20,
        "up" | "uparrow" | "arrowup" => KeyCode::KEY_UP,
        "down" | "downarrow" | "arrowdown" => KeyCode::KEY_DOWN,
        "left" | "leftarrow" | "arrowleft" => KeyCode::KEY_LEFT,
        "right" | "rightarrow" | "arrowright" => KeyCode::KEY_RIGHT,
        "space" => KeyCode::KEY_SPACE,
        "enter" | "return" => KeyCode::KEY_ENTER,
        "tab" => KeyCode::KEY_TAB,
        "escape" | "esc" => KeyCode::KEY_ESC,
        "backspace" => KeyCode::KEY_BACKSPACE,
        "delete" => KeyCode::KEY_DELETE,
        "home" => KeyCode::KEY_HOME,
        "end" => KeyCode::KEY_END,
        "pageup" => KeyCode::KEY_PAGEUP,
        "pagedown" => KeyCode::KEY_PAGEDOWN,
        "-" => KeyCode::KEY_MINUS,
        "=" => KeyCode::KEY_EQUAL,
        "[" => KeyCode::KEY_LEFTBRACE,
        "]" => KeyCode::KEY_RIGHTBRACE,
        ";" => KeyCode::KEY_SEMICOLON,
        "'" => KeyCode::KEY_APOSTROPHE,
        "`" => KeyCode::KEY_GRAVE,
        "\\" => KeyCode::KEY_BACKSLASH,
        "," => KeyCode::KEY_COMMA,
        "." => KeyCode::KEY_DOT,
        "/" => KeyCode::KEY_SLASH,
        _ => return None,
    };

    Some(code)
}

// ---------------------------------------------------------------------------
// evdev Global Hotkey Listener
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Eq, PartialEq)]
struct EvdevHotkey {
    ctrl: bool,
    shift: bool,
    alt: bool,
    meta: bool,
    key: KeyCode,
}

impl EvdevHotkey {
    fn from_parsed(parsed: &ParsedHotkey) -> Result<Self, CpahError> {
        let key = key_name_to_evdev(&parsed.key).ok_or_else(|| {
            CpahError::HotkeyRegistration(format!(
                "Unsupported Linux evdev hotkey key: {}",
                parsed.key
            ))
        })?;
        Ok(Self {
            ctrl: parsed.ctrl,
            shift: parsed.shift,
            alt: parsed.alt,
            meta: parsed.meta,
            key,
        })
    }

    fn matches(&self, key: KeyCode, ctrl: bool, shift: bool, alt: bool, meta: bool) -> bool {
        self.key == key
            && self.ctrl == ctrl
            && self.shift == shift
            && self.alt == alt
            && self.meta == meta
    }
}

fn is_modifier_keycode(key: KeyCode) -> bool {
    matches!(
        key,
        KeyCode::KEY_LEFTCTRL
            | KeyCode::KEY_RIGHTCTRL
            | KeyCode::KEY_LEFTSHIFT
            | KeyCode::KEY_RIGHTSHIFT
            | KeyCode::KEY_LEFTALT
            | KeyCode::KEY_RIGHTALT
            | KeyCode::KEY_LEFTMETA
            | KeyCode::KEY_RIGHTMETA
    )
}

fn modifier_flags(pressed: &HashSet<(usize, KeyCode)>) -> (bool, bool, bool, bool) {
    let mut ctrl = false;
    let mut shift = false;
    let mut alt = false;
    let mut meta = false;

    for &(_, key) in pressed {
        match key {
            KeyCode::KEY_LEFTCTRL | KeyCode::KEY_RIGHTCTRL => ctrl = true,
            KeyCode::KEY_LEFTSHIFT | KeyCode::KEY_RIGHTSHIFT => shift = true,
            KeyCode::KEY_LEFTALT | KeyCode::KEY_RIGHTALT => alt = true,
            KeyCode::KEY_LEFTMETA | KeyCode::KEY_RIGHTMETA => meta = true,
            _ => {}
        }
    }

    (ctrl, shift, alt, meta)
}

fn collect_config_hotkeys(config: &Config) -> Result<Vec<(EvdevHotkey, HotkeyAction)>, CpahError> {
    let mut result = Vec::new();

    for (tokens, action) in [
        (&config.analysis_hotkey, HotkeyAction::Analysis),
        (&config.autohack_hotkey, HotkeyAction::Autohack),
        (&config.abort_autohack_hotkey, HotkeyAction::AbortAutohack),
    ] {
        if !tokens.is_empty() {
            let parsed = super::parse_hotkey_spec(tokens)?;
            let ev_hk = EvdevHotkey::from_parsed(&parsed)?;
            result.push((ev_hk, action));
        }
    }

    if !config.daemon_toggle_hotkey.is_empty() {
        for idx in 0..8usize {
            let mut tokens = config.daemon_toggle_hotkey.clone();
            tokens.push((idx + 1).to_string());
            let parsed = super::parse_hotkey_spec(&tokens)?;
            let ev_hk = EvdevHotkey::from_parsed(&parsed)?;
            result.push((ev_hk, HotkeyAction::DaemonToggle(idx)));
        }
    }

    for i in 0..result.len() {
        for j in (i + 1)..result.len() {
            if result[i].0 == result[j].0 {
                return Err(CpahError::HotkeyRegistration(
                    "Overlapping hotkey bindings configured".to_string(),
                ));
            }
        }
    }

    Ok(result)
}

pub struct HotkeyService {
    bindings: Arc<RwLock<Vec<(EvdevHotkey, HotkeyAction)>>>,
    stop: Arc<AtomicBool>,
    join_handle: Option<JoinHandle<()>>,
}

impl HotkeyService {
    pub fn new(on_event: Arc<dyn Fn(HotkeyAction) + Send + Sync>) -> Result<Self, CpahError> {
        let mut keyboards = Vec::new();

        for (path, device) in evdev::enumerate() {
            if let Some(name) = device.name()
                && (name == VIRTUAL_KEYBOARD_NAME || name == VIRTUAL_POINTER_NAME)
            {
                continue;
            }

            let is_keyboard = device.supported_keys().is_some_and(|keys| {
                keys.contains(KeyCode::KEY_A) || keys.contains(KeyCode::KEY_F11)
            });
            if !is_keyboard {
                continue;
            }

            if let Err(err) = device.set_nonblocking(true) {
                log::debug!(
                    "Failed to set non-blocking mode on input device {}: {err}",
                    path.display()
                );
                continue;
            }

            keyboards.push((path, device));
        }

        if keyboards.is_empty() {
            return Err(CpahError::HotkeyRegistration(
                "No readable keyboard devices found under /dev/input/event*. \
                 Global hotkeys require read access to /dev/input/event* (add your user to the `input` group)."
                    .to_string(),
            ));
        }

        let bindings = Arc::new(RwLock::new(Vec::new()));
        let bindings_bg = Arc::clone(&bindings);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);

        let join_handle = thread::Builder::new()
            .name("cpah-evdev-hotkeys".to_string())
            .spawn(move || {
                run_hotkey_loop(keyboards, bindings_bg, stop_bg, on_event);
            })
            .map_err(|err| {
                CpahError::HotkeyRegistration(format!(
                    "Failed to spawn evdev hotkey listener thread: {err}"
                ))
            })?;

        Ok(Self {
            bindings,
            stop,
            join_handle: Some(join_handle),
        })
    }

    pub fn reload_from_config(&mut self, config: &Config) -> Result<(), CpahError> {
        let next = collect_config_hotkeys(config)?;
        let mut guard = self.bindings.write().unwrap_or_else(|e| e.into_inner());
        *guard = next;
        Ok(())
    }
}

impl Drop for HotkeyService {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.join_handle.take() {
            let _ = handle.join();
        }
    }
}

fn run_hotkey_loop(
    mut keyboards: Vec<(std::path::PathBuf, evdev::Device)>,
    bindings: Arc<RwLock<Vec<(EvdevHotkey, HotkeyAction)>>>,
    stop: Arc<AtomicBool>,
    on_event: Arc<dyn Fn(HotkeyAction) + Send + Sync>,
) {
    let mut pressed_mods: HashSet<(usize, KeyCode)> = HashSet::new();

    for (dev_idx, (_, dev)) in keyboards.iter().enumerate() {
        if let Ok(state) = dev.get_key_state() {
            for key in [
                KeyCode::KEY_LEFTCTRL,
                KeyCode::KEY_RIGHTCTRL,
                KeyCode::KEY_LEFTSHIFT,
                KeyCode::KEY_RIGHTSHIFT,
                KeyCode::KEY_LEFTALT,
                KeyCode::KEY_RIGHTALT,
                KeyCode::KEY_LEFTMETA,
                KeyCode::KEY_RIGHTMETA,
            ] {
                if state.contains(key) {
                    pressed_mods.insert((dev_idx, key));
                }
            }
        }
    }

    while !stop.load(Ordering::Acquire) {
        let mut dead_indices = Vec::new();

        for (dev_idx, (path, dev)) in keyboards.iter_mut().enumerate() {
            match dev.fetch_events() {
                Ok(events) => {
                    for event in events {
                        if let EventSummary::Key(_, key, value) = event.destructure() {
                            if is_modifier_keycode(key) {
                                match value {
                                    1 => {
                                        pressed_mods.insert((dev_idx, key));
                                    }
                                    0 => {
                                        pressed_mods.remove(&(dev_idx, key));
                                    }
                                    _ => {}
                                }
                            } else if value == 1 {
                                let (ctrl, shift, alt, meta) = modifier_flags(&pressed_mods);
                                let matched_actions: Vec<HotkeyAction> = {
                                    let guard = bindings.read().unwrap_or_else(|e| e.into_inner());
                                    guard
                                        .iter()
                                        .filter(|(hk, _)| hk.matches(key, ctrl, shift, alt, meta))
                                        .map(|(_, action)| *action)
                                        .collect()
                                };
                                for action in matched_actions {
                                    (on_event)(action);
                                }
                            }
                        }
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(err) => {
                    log::debug!(
                        "Stopping reads on disconnected/errored input device {}: {err}",
                        path.display()
                    );
                    dead_indices.push(dev_idx);
                }
            }
        }

        if !dead_indices.is_empty() {
            for idx in dead_indices.into_iter().rev() {
                pressed_mods.retain(|&(dev_idx, _)| dev_idx != idx);
                keyboards.swap_remove(idx);
            }
        }

        thread::sleep(HOTKEY_POLL_INTERVAL);
    }
}

// ---------------------------------------------------------------------------
// uinput Virtual Keyboard + Safe-Edge Pointer Click
// ---------------------------------------------------------------------------

struct UinputDevices {
    keyboard: VirtualDevice,
    pointer: VirtualDevice,
}

static UINPUT_DEVICES: OnceLock<Mutex<Option<UinputDevices>>> = OnceLock::new();

fn uinput_lock() -> &'static Mutex<Option<UinputDevices>> {
    UINPUT_DEVICES.get_or_init(|| Mutex::new(None))
}

impl UinputDevices {
    fn create() -> Result<Self, CpahError> {
        let mut keyboard_keys = AttributeSet::<KeyCode>::new();
        for code in KeyCode::KEY_ESC.code()..=KeyCode::KEY_MICMUTE.code() {
            keyboard_keys.insert(KeyCode::new(code));
        }

        let keyboard = VirtualDevice::builder()
            .and_then(|b| b.name(VIRTUAL_KEYBOARD_NAME).with_keys(&keyboard_keys))
            .and_then(|b| b.build())
            .map_err(|err| {
                CpahError::InputFailed(format!(
                    "Failed to create uinput virtual keyboard (ensure /dev/uinput is writable): {err}"
                ))
            })?;

        let mut pointer_keys = AttributeSet::<KeyCode>::new();
        pointer_keys.insert(KeyCode::BTN_LEFT);

        let abs_x =
            UinputAbsSetup::new(AbsoluteAxisCode::ABS_X, AbsInfo::new(0, 0, 65535, 0, 0, 1));
        let abs_y =
            UinputAbsSetup::new(AbsoluteAxisCode::ABS_Y, AbsInfo::new(0, 0, 65535, 0, 0, 1));

        let pointer = VirtualDevice::builder()
            .and_then(|b| b.name(VIRTUAL_POINTER_NAME).with_keys(&pointer_keys))
            .and_then(|b| b.with_absolute_axis(&abs_x))
            .and_then(|b| b.with_absolute_axis(&abs_y))
            .and_then(|b| b.build())
            .map_err(|err| {
                CpahError::InputFailed(format!(
                    "Failed to create uinput virtual pointer (ensure /dev/uinput is writable): {err}"
                ))
            })?;

        // Give KWin / libinput a moment to register the newly created virtual devices.
        thread::sleep(VIRTUAL_DEVICE_SETTLE_DELAY);

        Ok(Self { keyboard, pointer })
    }
}

fn ensure_uinput_devices(
    guard: &mut Option<UinputDevices>,
) -> Result<&mut UinputDevices, CpahError> {
    if guard.is_none() {
        *guard = Some(UinputDevices::create()?);
    }
    Ok(guard.as_mut().expect("uinput devices initialized"))
}

struct LinuxKeyGuard<'a> {
    keyboard: &'a mut VirtualDevice,
    keycode: KeyCode,
    released: bool,
}

impl<'a> LinuxKeyGuard<'a> {
    fn new(keyboard: &'a mut VirtualDevice, keycode: KeyCode) -> Result<Self, CpahError> {
        keyboard
            .emit(&[InputEvent::new(EventType::KEY.0, keycode.code(), 1)])
            .map_err(|err| {
                CpahError::InputFailed(format!("Failed to emit key press ({keycode:?}): {err}"))
            })?;
        Ok(Self {
            keyboard,
            keycode,
            released: false,
        })
    }

    fn release(&mut self) -> Result<(), CpahError> {
        if !self.released {
            self.released = true;
            self.keyboard
                .emit(&[InputEvent::new(EventType::KEY.0, self.keycode.code(), 0)])
                .map_err(|err| {
                    CpahError::InputFailed(format!(
                        "Failed to emit key release ({:?}): {err}",
                        self.keycode
                    ))
                })?;
        }
        Ok(())
    }
}

impl Drop for LinuxKeyGuard<'_> {
    fn drop(&mut self) {
        if !self.released {
            self.released = true;
            let _ =
                self.keyboard
                    .emit(&[InputEvent::new(EventType::KEY.0, self.keycode.code(), 0)]);
        }
    }
}

fn click_safe_edge(pointer: &mut VirtualDevice, post_delay_ms: u32) -> Result<(), CpahError> {
    pointer
        .emit(&[
            InputEvent::new(
                EventType::ABSOLUTE.0,
                AbsoluteAxisCode::ABS_X.0,
                SAFE_EDGE_ABS_X,
            ),
            InputEvent::new(
                EventType::ABSOLUTE.0,
                AbsoluteAxisCode::ABS_Y.0,
                SAFE_EDGE_ABS_Y,
            ),
        ])
        .map_err(|err| CpahError::InputFailed(format!("Failed to move virtual pointer: {err}")))?;

    pointer
        .emit(&[InputEvent::new(
            EventType::KEY.0,
            KeyCode::BTN_LEFT.code(),
            1,
        )])
        .map_err(|err| {
            CpahError::InputFailed(format!("Failed to press left mouse button: {err}"))
        })?;

    thread::sleep(Duration::from_millis(20));

    pointer
        .emit(&[InputEvent::new(
            EventType::KEY.0,
            KeyCode::BTN_LEFT.code(),
            0,
        )])
        .map_err(|err| {
            CpahError::InputFailed(format!("Failed to release left mouse button: {err}"))
        })?;

    thread::sleep(Duration::from_millis(u64::from(post_delay_ms)));
    Ok(())
}

pub fn focus_game_window(config: &Config) -> Result<(), CpahError> {
    let mut guard = uinput_lock().lock().unwrap_or_else(|e| e.into_inner());
    let devices = ensure_uinput_devices(&mut guard)?;
    click_safe_edge(&mut devices.pointer, config.game_focus_delay)
}

fn press_key_with_abort(
    keyboard: &mut VirtualDevice,
    keycode: KeyCode,
    delay: Duration,
    abort_flag: &AtomicBool,
) -> Result<(), CpahError> {
    if abort_flag.load(Ordering::Acquire) {
        return Err(CpahError::AutohackAborted);
    }

    let mut key_guard = LinuxKeyGuard::new(keyboard, keycode)?;
    super::sleep_interruptible(delay, abort_flag)?;
    key_guard.release()?;

    if abort_flag.load(Ordering::Acquire) {
        return Err(CpahError::AutohackAborted);
    }
    super::sleep_interruptible(delay, abort_flag)?;
    Ok(())
}

pub fn run_autohack_keys(
    config: &Config,
    key_sequence: &[String],
    from_hotkey: bool,
    abort_flag: Arc<AtomicBool>,
) -> Result<(), CpahError> {
    if abort_flag.load(Ordering::Acquire) {
        return Err(CpahError::AutohackAborted);
    }

    let mut mapped_keys = Vec::with_capacity(key_sequence.len());
    for key_name in key_sequence {
        let code = key_name_to_evdev(key_name).ok_or_else(|| {
            CpahError::InputFailed(format!("Unsupported autohack key name: {key_name}"))
        })?;
        mapped_keys.push(code);
    }

    let right_key =
        key_name_to_evdev(&config.autohack_key_bindings.right).unwrap_or(KeyCode::KEY_RIGHT);
    let left_key =
        key_name_to_evdev(&config.autohack_key_bindings.left).unwrap_or(KeyCode::KEY_LEFT);

    let key_delay = Duration::from_millis(u64::from(config.autohack_keypress_delay.max(40)));
    let settle_delay = Duration::from_millis(50);

    let mut guard = uinput_lock().lock().unwrap_or_else(|e| e.into_inner());
    let devices = ensure_uinput_devices(&mut guard)?;

    if !from_hotkey {
        click_safe_edge(&mut devices.pointer, config.game_focus_delay)?;
        if abort_flag.load(Ordering::Acquire) {
            return Err(CpahError::AutohackAborted);
        }
    }

    // Move cursor right then left to ensure the game's matrix cursor is latched before playback.
    press_key_with_abort(&mut devices.keyboard, right_key, key_delay, &abort_flag)?;
    super::sleep_interruptible(settle_delay, &abort_flag)?;
    press_key_with_abort(&mut devices.keyboard, left_key, key_delay, &abort_flag)?;
    super::sleep_interruptible(settle_delay, &abort_flag)?;

    for keycode in mapped_keys {
        press_key_with_abort(&mut devices.keyboard, keycode, key_delay, &abort_flag)?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_name_to_evdev_maps_expected_keys() {
        assert_eq!(key_name_to_evdev("a"), Some(KeyCode::KEY_A));
        assert_eq!(key_name_to_evdev("Z"), Some(KeyCode::KEY_Z));
        assert_eq!(key_name_to_evdev("keyH"), Some(KeyCode::KEY_H));
        assert_eq!(key_name_to_evdev("0"), Some(KeyCode::KEY_0));
        assert_eq!(key_name_to_evdev("digit5"), Some(KeyCode::KEY_5));
        assert_eq!(key_name_to_evdev("f1"), Some(KeyCode::KEY_F1));
        assert_eq!(key_name_to_evdev("F11"), Some(KeyCode::KEY_F11));
        assert_eq!(key_name_to_evdev("f20"), Some(KeyCode::KEY_F20));
        assert_eq!(key_name_to_evdev("UpArrow"), Some(KeyCode::KEY_UP));
        assert_eq!(key_name_to_evdev("down"), Some(KeyCode::KEY_DOWN));
        assert_eq!(key_name_to_evdev("left"), Some(KeyCode::KEY_LEFT));
        assert_eq!(key_name_to_evdev("right"), Some(KeyCode::KEY_RIGHT));
        assert_eq!(key_name_to_evdev(" "), Some(KeyCode::KEY_SPACE));
        assert_eq!(key_name_to_evdev("space"), Some(KeyCode::KEY_SPACE));
        assert_eq!(key_name_to_evdev("Return"), Some(KeyCode::KEY_ENTER));
        assert_eq!(key_name_to_evdev("tab"), Some(KeyCode::KEY_TAB));
        assert_eq!(key_name_to_evdev("esc"), Some(KeyCode::KEY_ESC));
        assert_eq!(key_name_to_evdev("backspace"), Some(KeyCode::KEY_BACKSPACE));
        assert_eq!(key_name_to_evdev("delete"), Some(KeyCode::KEY_DELETE));
        assert_eq!(key_name_to_evdev("home"), Some(KeyCode::KEY_HOME));
        assert_eq!(key_name_to_evdev("end"), Some(KeyCode::KEY_END));
        assert_eq!(key_name_to_evdev("pageup"), Some(KeyCode::KEY_PAGEUP));
        assert_eq!(key_name_to_evdev("pagedown"), Some(KeyCode::KEY_PAGEDOWN));
        assert_eq!(key_name_to_evdev("-"), Some(KeyCode::KEY_MINUS));
        assert_eq!(key_name_to_evdev("="), Some(KeyCode::KEY_EQUAL));
        assert_eq!(key_name_to_evdev("f21"), None);
        assert_eq!(key_name_to_evdev(""), None);
        assert_eq!(key_name_to_evdev("unknown"), None);
    }

    #[test]
    fn evdev_hotkey_matches_modifiers_and_standalone_keys() {
        let parsed_f11 = crate::platform::parse_hotkey_spec(&["f11".into()]).unwrap();
        let hk_f11 = EvdevHotkey::from_parsed(&parsed_f11).unwrap();
        assert!(hk_f11.matches(KeyCode::KEY_F11, false, false, false, false));
        assert!(!hk_f11.matches(KeyCode::KEY_F11, true, false, false, false));

        let parsed_combo =
            crate::platform::parse_hotkey_spec(&["control".into(), "shift".into(), "h".into()])
                .unwrap();
        let hk_combo = EvdevHotkey::from_parsed(&parsed_combo).unwrap();
        assert!(hk_combo.matches(KeyCode::KEY_H, true, true, false, false));
        assert!(!hk_combo.matches(KeyCode::KEY_H, true, false, false, false));
        assert!(!hk_combo.matches(KeyCode::KEY_H, true, true, true, false));
    }

    #[test]
    fn collect_config_hotkeys_parses_defaults_and_rejects_overlaps() {
        let cfg = Config::default();
        let bindings = collect_config_hotkeys(&cfg).unwrap();
        assert_eq!(bindings.len(), 11);
        assert!(bindings.iter().any(|(hk, act)| {
            *act == HotkeyAction::AbortAutohack
                && hk.key == KeyCode::KEY_F11
                && !hk.ctrl
                && !hk.shift
                && !hk.alt
                && !hk.meta
        }));

        let mut overlapping = Config::default();
        overlapping.autohack_hotkey = overlapping.analysis_hotkey.clone();
        assert!(matches!(
            collect_config_hotkeys(&overlapping),
            Err(CpahError::HotkeyRegistration(_))
        ));
    }

    #[test]
    fn convert_frame_to_rgb_handles_formats_and_stride() {
        // 2x2 BGRx with stride=12 (4 bytes padding per row)
        let bgrx = [
            10, 20, 30, 255, 40, 50, 60, 255, 0, 0, 0, 0, // row 0
            70, 80, 90, 255, 100, 110, 120, 255, 0, 0, 0, 0, // row 1
        ];
        let img = convert_frame_to_rgb(VideoFormat::BGRx, 2, 2, 12, &bgrx).unwrap();
        assert_eq!(
            img.as_raw(),
            &[30, 20, 10, 60, 50, 40, 90, 80, 70, 120, 110, 100]
        );

        let bgra = [1, 2, 3, 255, 4, 5, 6, 128];
        let img_bgra = convert_frame_to_rgb(VideoFormat::BGRA, 2, 1, 8, &bgra).unwrap();
        assert_eq!(img_bgra.as_raw(), &[3, 2, 1, 6, 5, 4]);

        let rgba = [1, 2, 3, 255, 4, 5, 6, 128];
        let img_rgba = convert_frame_to_rgb(VideoFormat::RGBA, 2, 1, 8, &rgba).unwrap();
        assert_eq!(img_rgba.as_raw(), &[1, 2, 3, 4, 5, 6]);

        let rgbx = [9, 8, 7, 0];
        let img_rgbx = convert_frame_to_rgb(VideoFormat::RGBx, 1, 1, 4, &rgbx).unwrap();
        assert_eq!(img_rgbx.as_raw(), &[9, 8, 7]);

        // Truncated buffer should return None rather than panic.
        assert!(convert_frame_to_rgb(VideoFormat::BGRx, 2, 2, 8, &bgrx[..8]).is_none());
    }
}
