//! One-shot output screenshot via wlr-screencopy.

use smithay_client_toolkit::{dispatch2::Dispatch2, shm::slot::Buffer};
use wayland_client::{Connection, Proxy, QueueHandle, WEnum, protocol::wl_shm};
use wayland_protocols_wlr::screencopy::v1::client::zwlr_screencopy_frame_v1::{
    self, ZwlrScreencopyFrameV1,
};

use crate::App;

/// A captured frame, converted to grayscale, top row first.
pub struct Shot {
    pub w: usize,
    pub h: usize,
    pub gray: Vec<u8>,
    /// RGB copy, only kept for `--dump`.
    pub rgb: Option<Vec<u8>>,
}

#[derive(Default)]
pub struct CaptureState {
    format: Option<(wl_shm::Format, u32, u32, u32)>,
    buffer: Option<Buffer>,
    y_invert: bool,
    pub keep_rgb: bool,
    pub done: bool,
    pub failed: bool,
    pub shot: Option<Shot>,
}

impl CaptureState {
    pub fn new(keep_rgb: bool) -> Self {
        CaptureState { keep_rgb, ..Default::default() }
    }
}

pub struct FrameData;

impl Dispatch2<ZwlrScreencopyFrameV1, App> for FrameData {
    fn event(
        &self,
        app: &mut App,
        frame: &ZwlrScreencopyFrameV1,
        event: zwlr_screencopy_frame_v1::Event,
        _: &Connection,
        _: &QueueHandle<App>,
    ) {
        use zwlr_screencopy_frame_v1::Event;
        match event {
            Event::Buffer { format: WEnum::Value(f), width, height, stride } => {
                if matches!(f, wl_shm::Format::Xrgb8888 | wl_shm::Format::Argb8888)
                    && app.cap.format.is_none()
                {
                    app.cap.format = Some((f, width, height, stride));
                }
                if frame.version() < 3 {
                    start_copy(app, frame);
                }
            }
            Event::BufferDone => start_copy(app, frame),
            Event::Flags { flags: WEnum::Value(f) } => {
                app.cap.y_invert = f.contains(zwlr_screencopy_frame_v1::Flags::YInvert);
            }
            Event::Ready { .. } => {
                finish(app);
                frame.destroy();
            }
            Event::Failed => {
                app.cap.failed = true;
                app.cap.done = true;
                frame.destroy();
            }
            _ => {}
        }
    }
}

fn start_copy(app: &mut App, frame: &ZwlrScreencopyFrameV1) {
    if app.cap.buffer.is_some() {
        return;
    }
    let Some((format, w, h, stride)) = app.cap.format else {
        app.cap.failed = true;
        app.cap.done = true;
        return;
    };
    match app.pool.create_buffer(w as i32, h as i32, stride as i32, format) {
        Ok((buffer, _)) => {
            frame.copy(buffer.wl_buffer());
            app.cap.buffer = Some(buffer);
        }
        Err(_) => {
            app.cap.failed = true;
            app.cap.done = true;
        }
    }
}

fn finish(app: &mut App) {
    app.cap.done = true;
    let (Some((_, w, h, stride)), Some(buffer)) = (app.cap.format, app.cap.buffer.take()) else {
        app.cap.failed = true;
        return;
    };
    let Some(data) = buffer.canvas(&mut app.pool) else {
        app.cap.failed = true;
        return;
    };
    let (w, h, stride) = (w as usize, h as usize, stride as usize);
    let mut gray = vec![0u8; w * h];
    let mut rgb = app.cap.keep_rgb.then(|| vec![0u8; w * h * 3]);
    for y in 0..h {
        let src_y = if app.cap.y_invert { h - 1 - y } else { y };
        let row = &data[src_y * stride..src_y * stride + w * 4];
        for x in 0..w {
            // Little-endian XRGB8888: bytes are B, G, R, X.
            let (b, g, r) = (row[x * 4] as u32, row[x * 4 + 1] as u32, row[x * 4 + 2] as u32);
            gray[y * w + x] = ((r * 77 + g * 150 + b * 29) >> 8) as u8;
            if let Some(rgb) = rgb.as_mut() {
                let i = (y * w + x) * 3;
                rgb[i..i + 3].copy_from_slice(&[r as u8, g as u8, b as u8]);
            }
        }
    }
    app.cap.shot = Some(Shot { w, h, gray, rgb });
}
