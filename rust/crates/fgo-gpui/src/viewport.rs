//! Isolated zero-copy Metal `VideoViewport` child entity.
//!
//! Isolating the 60fps `CVPixelBuffer` surface into its own GPUI `Entity` ensures
//! `FrameReady` notifications only re-render this viewport rather than re-laying out
//! the entire sidebar, header, and mission cards 60 times per second.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;

#[cfg(target_os = "macos")]
use core_foundation::base::TCFType;
#[cfg(target_os = "macos")]
use core_video::pixel_buffer::CVPixelBuffer;
use fgo_device::{LOGIC_HEIGHT, LOGIC_WIDTH, ScrcpyFrameStream};
use gpui::{
    Bounds, Context, EventEmitter, FontWeight, MouseButton, MouseDownEvent, ObjectFit,
    ParentElement, Pixels, Render, Styled, Window, canvas, div, img, prelude::*, px, rgb,
};

use crate::theme::{
    ahoge_gold, bg_surface, bg_viewport, comic_shadow, ink_outline, text_primary,
};
use crate::worker::FpsMeter;

#[derive(Debug, Clone, Copy)]
pub struct ViewportTapEvent {
    pub lx: i32,
    pub ly: i32,
}

pub struct VideoViewport {
    #[cfg(target_os = "macos")]
    current_surface: Option<CVPixelBuffer>,
    last_frame_seq: u64,
    fps_meter: FpsMeter,
    status_text: String,
    tap_passthrough: bool,
    interactive_enabled: bool,
    app_icon_path: PathBuf,
    bounds_cell: Rc<Cell<Option<Bounds<Pixels>>>>,
}

impl EventEmitter<ViewportTapEvent> for VideoViewport {}

impl VideoViewport {
    pub fn new(app_icon_path: PathBuf) -> Self {
        Self {
            #[cfg(target_os = "macos")]
            current_surface: None,
            last_frame_seq: 0,
            fps_meter: FpsMeter::default(),
            status_text: "正在连接 Scrcpy 零拷贝画面...".into(),
            tap_passthrough: false,
            interactive_enabled: true,
            app_icon_path,
            bounds_cell: Rc::new(Cell::new(None)),
        }
    }

    pub fn fps(&self) -> f32 {
        self.fps_meter.fps
    }

    pub fn set_status(&mut self, status: impl Into<String>, cx: &mut Context<Self>) {
        self.status_text = status.into();
        cx.notify();
    }

    pub fn set_tap_passthrough(&mut self, enabled: bool, interactive: bool, cx: &mut Context<Self>) {
        self.tap_passthrough = enabled;
        self.interactive_enabled = interactive;
        cx.notify();
    }

    pub fn clear_surface(&mut self, cx: &mut Context<Self>) {
        #[cfg(target_os = "macos")]
        {
            self.current_surface = None;
        }
        self.last_frame_seq = 0;
        self.fps_meter.reset();
        cx.notify();
    }

    pub fn pull_from_stream(&mut self, stream: &ScrcpyFrameStream, cx: &mut Context<Self>) {
        #[cfg(target_os = "macos")]
        {
            if let Some((seq, pb)) = stream.latest_pixel_buffer() {
                if seq != self.last_frame_seq {
                    self.last_frame_seq = seq;
                    let cv_buf =
                        unsafe { CVPixelBuffer::wrap_under_create_rule(pb.retain_raw() as _) };
                    self.current_surface = Some(cv_buf);
                    self.fps_meter.tick();
                    cx.notify();
                }
            }
        }
    }

    fn handle_mouse_down(&mut self, ev: &MouseDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.tap_passthrough || !self.interactive_enabled {
            return;
        }
        let Some(bounds) = self.bounds_cell.get() else {
            return;
        };
        let bw: f32 = bounds.size.width.into();
        let bh: f32 = bounds.size.height.into();
        if bw <= 1.0 || bh <= 1.0 {
            return;
        }
        let target_aspect = 16.0_f32 / 9.0_f32;
        let box_aspect = bw / bh;
        let (cw, ch, ox, oy) = if box_aspect > target_aspect {
            let ch = bh;
            let cw = bh * target_aspect;
            (cw, ch, (bw - cw) * 0.5, 0.0)
        } else {
            let cw = bw;
            let ch = bw / target_aspect;
            (cw, ch, 0.0, (bh - ch) * 0.5)
        };
        let px_x: f32 = (ev.position.x - bounds.origin.x).into();
        let px_y: f32 = (ev.position.y - bounds.origin.y).into();
        let nx = (px_x - ox) / cw;
        let ny = (px_y - oy) / ch;
        if !(0.0..=1.0).contains(&nx) || !(0.0..=1.0).contains(&ny) {
            return;
        }
        let lx = (nx * LOGIC_WIDTH as f32).round() as i32;
        let ly = (ny * LOGIC_HEIGHT as f32).round() as i32;
        cx.emit(ViewportTapEvent { lx, ly });
    }
}

impl Render for VideoViewport {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bounds_cell = Rc::clone(&self.bounds_cell);
        let mut stage = div()
            .id("zero-copy-stage")
            .relative()
            .size_full()
            .min_h(px(360.0))
            .bg(bg_viewport())
            .border_2()
            .border_color(ink_outline())
            .rounded(px(12.0))
            .shadow(comic_shadow(3.0))
            .overflow_hidden()
            .flex()
            .items_center()
            .justify_center()
            .when(self.tap_passthrough && self.interactive_enabled, |d| {
                d.cursor_pointer()
            })
            .on_mouse_down(MouseButton::Left, cx.listener(Self::handle_mouse_down));

        #[cfg(target_os = "macos")]
        {
            if let Some(cv_buf) = &self.current_surface {
                stage = stage.child(
                    gpui::surface(cv_buf.clone())
                        .object_fit(ObjectFit::Contain)
                        .size_full(),
                );
            } else {
                stage = stage.child(self.render_idle_placeholder());
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            stage = stage.child(self.render_idle_placeholder());
        }

        // Invisible bounds tracker for accurate 16:9 tap passthrough
        stage.child(
            canvas(
                move |bounds, _window, _cx| {
                    bounds_cell.set(Some(bounds));
                },
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0(),
        )
    }
}

impl VideoViewport {
    fn render_idle_placeholder(&self) -> impl IntoElement {
        let has_icon = self.app_icon_path.is_file();
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(12.0))
            .child(
                div()
                    .w(px(84.0))
                    .h(px(84.0))
                    .rounded(px(14.0))
                    .bg(ahoge_gold())
                    .border_2()
                    .border_color(ink_outline())
                    .shadow(comic_shadow(3.0))
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(has_icon, |d| {
                        d.child(img(self.app_icon_path.clone()).size_full())
                    })
                    .when(!has_icon, |d| {
                        d.child(
                            div()
                                .text_lg()
                                .font_weight(FontWeight::EXTRA_BOLD)
                                .text_color(ink_outline())
                                .child("FGA"),
                        )
                    }),
            )
            .child(
                div()
                    .px(px(14.0))
                    .py(px(7.0))
                    .rounded(px(10.0))
                    .bg(bg_surface())
                    .border_2()
                    .border_color(ink_outline())
                    .shadow(comic_shadow(2.0))
                    .text_sm()
                    .font_weight(FontWeight::BOLD)
                    .text_color(text_primary())
                    .child("「御主，尚未连接模拟器画面！」"),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(0x9BA3B4))
                    .child(self.status_text.clone()),
            )
    }
}
