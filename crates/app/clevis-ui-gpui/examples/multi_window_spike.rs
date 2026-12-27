//! Real GPUI same-process multi-window spike (P5 / N7).
//!
//! Opens two windows at startup, dynamically opens a third window from an
//! async task, verifies all three coexist in one GPUI application, then quits.
//! Run under Xvfb with `xvfb-run -a -s "-screen 0 1600x1000x24" cargo run -p clevis-ui-gpui --example multi_window_spike`.

use gpui::prelude::*;
use gpui::{
    div, point, px, rgb, size, App, Bounds, Context, QuitMode, Render, SharedString,
    TitlebarOptions, Window, WindowBounds, WindowOptions,
};
use std::time::Duration;

struct SpikeView {
    label: SharedString,
    window_id: u64,
    background: u32,
    accent: u32,
}

impl SpikeView {
    fn new(label: &str, window_id: u64, background: u32, accent: u32) -> Self {
        Self {
            label: label.to_string().into(),
            window_id,
            background,
            accent,
        }
    }
}

impl Render for SpikeView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        println!(
            "SPIKE_RENDER label={} window_id={}",
            self.label, self.window_id
        );
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_3()
            .bg(rgb(self.background))
            .text_color(rgb(0xf4f5f7))
            .child(div().text_size(px(28.)).child(self.label.clone()))
            .child(
                div()
                    .px_3()
                    .py_1()
                    .rounded_md()
                    .bg(rgb(self.accent))
                    .text_size(px(15.))
                    .child(SharedString::from(format!("window_id={}", self.window_id))),
            )
    }
}

fn window_options(title: &str, x: f32, y: f32, width: f32) -> WindowOptions {
    let bounds = Bounds::new(point(px(x), px(y)), size(px(width), px(300.)));
    WindowOptions {
        titlebar: Some(TitlebarOptions {
            title: Some(title.to_string().into()),
            ..Default::default()
        }),
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        focus: true,
        ..Default::default()
    }
}

fn main() {
    gpui_platform::application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(|cx: &mut App| {
            cx.set_app_identity("dev.clevis.spike", "Clevis Multi-Window Spike");

            cx.open_window(
                window_options("Clevis Spike A", 24., 32., 500.),
                |window, cx| {
                    let window_id = window.window_handle().window_id().as_u64();
                    println!("SPIKE_OPEN title=Clevis Spike A window_id={window_id}");
                    cx.new(|_| SpikeView::new("Alpha window", window_id, 0x1f2a44, 0x2563eb))
                },
            )
            .detach_and_log_err(cx);

            cx.open_window(
                window_options("Clevis Spike B", 548., 32., 500.),
                |window, cx| {
                    let window_id = window.window_handle().window_id().as_u64();
                    println!("SPIKE_OPEN title=Clevis Spike B window_id={window_id}");
                    cx.new(|_| SpikeView::new("Beta window", window_id, 0x3a2430, 0xdb2777))
                },
            )
            .detach_and_log_err(cx);

            cx.spawn(async move |cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(900))
                    .await;
                let opened = cx
                    .open_window(
                        window_options("Clevis Spike C", 286., 360., 500.),
                        |window, cx| {
                            let window_id = window.window_handle().window_id().as_u64();
                            println!("SPIKE_OPEN title=Clevis Spike C window_id={window_id}");
                            cx.new(|_| {
                                SpikeView::new("Gamma window", window_id, 0x1f3a2c, 0x16a34a)
                            })
                        },
                    )
                    .await;
                match opened {
                    Ok(handle) => {
                        let windows = cx.update(|cx| cx.windows().len());
                        println!(
                            "SPIKE_THIRD window_id={} windows={}",
                            handle.window_id().as_u64(),
                            windows
                        );
                    }
                    Err(error) => {
                        println!("SPIKE_THIRD_ERROR {error}");
                    }
                }
                cx.background_executor()
                    .timer(Duration::from_millis(2600))
                    .await;
                let windows = cx.update(|cx| cx.windows().len());
                println!("SPIKE_FINAL windows={windows}");
                cx.update(|cx| cx.quit());
            })
            .detach();

            cx.activate(true);
        });
}
