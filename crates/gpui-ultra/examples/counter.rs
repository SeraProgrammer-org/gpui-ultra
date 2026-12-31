//! Companion-crate version of a signal-driven GPUI view.
//!
//! Copy this into a GPUI app with `gpui_platform` as a dependency. To get
//! the fine-grained element updates (no `Render::render` rebuild at all),
//! see `docs/MIGRATION.md` for the fork-level changes.

use gpui::{App, Context, Render, SharedString, Window, WindowOptions, div, prelude::*};
use gpui_platform::application;
use gpui_signal::{create_root, computed, signal};
use gpui_ultra::{EntitySignalExt, install};

struct SignalCounter {
    count: gpui_signal::Signal<i32>,
    doubled: gpui_signal::Memo<i32>,
}

impl SignalCounter {
    fn new(cx: &mut Context<Self>) -> Self {
        let _entered = gpui_ultra::enter(cx);
        let (owner, (count, doubled)) = create_root(|| {
            let count = signal(0i32);
            let doubled = computed(move || count.get() * 2);
            (count, doubled)
        });

        // Only notifies the view when `doubled` actually changes, not on
        // every `count` write that leaves `doubled` equal.
        let entity = cx.entity();
        let binding = entity.bind_signals(&mut *cx, move || {
            let _ = doubled.get();
        });

        cx.on_release(move |_, _| {
            binding.dispose();
            owner.dispose();
        })
        .detach();

        Self { count, doubled }
    }
}

impl Render for SignalCounter {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _entered = gpui_ultra::enter(cx);
        // `render` is not a reactive computation: read without subscribing.
        let count = self.count.get_untracked();
        let doubled = self.doubled.get_untracked();

        div()
            .flex()
            .flex_col()
            .items_center()
            .gap_3()
            .p_8()
            .child(SharedString::from(format!("count = {count}, doubled = {doubled}")))
            .child(
                div()
                    .px_4()
                    .py_2()
                    .rounded_md()
                    .bg(gpui::blue())
                    .text_color(gpui::white())
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _event, _window, cx| {
                        let _entered = gpui_ultra::enter(cx);
                        this.count.update(|n| *n += 1);
                        gpui_ultra::flush(&mut *cx);
                    }))
                    .child("Increment"),
            )
    }
}

fn main() {
    application().run(|cx: &mut App| {
        install(cx);
        cx.open_window(WindowOptions::default(), |_, cx| cx.new(SignalCounter::new))
            .detach_and_log_err(cx);
    });
}
