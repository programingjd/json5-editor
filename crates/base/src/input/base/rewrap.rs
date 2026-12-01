//! Cancellable, cooperative layout updates for large inputs.
use super::kind::InputModeKind;
use super::state::InputBaseState;
use super::{BufferPoint, DisplayPoint, WrappingIndent};
use gpui::{AppContext as _, Context, Pixels, Window, point, px};
use std::time::Duration;

#[wasm_bindgen::prelude::wasm_bindgen(inline_js = r#"
let layoutChannel;
const layoutContinuations = [];
export function yieldForLayout() {
    if (!layoutChannel) {
        layoutChannel = new MessageChannel();
        layoutChannel.port1.onmessage = () => layoutContinuations.shift()?.();
    }
    return new Promise(resolve => {
        layoutContinuations.push(resolve);
        layoutChannel.port2.postMessage(null);
    });
}
"#)]
extern "C" {
    #[wasm_bindgen::prelude::wasm_bindgen(js_name = yieldForLayout)]
    fn yield_for_layout() -> js_sys::Promise;
}

enum RewrapScrollAnchor {
    Buffer(BufferPoint),
    SpacerAbove { line: usize, dist: usize },
    SpacerBelow { line: usize, offset: usize },
}

pub(super) async fn yield_layout() {
    // A browser task lets input and painting run between layout batches.
    let _ = wasm_bindgen_futures::JsFuture::from(yield_for_layout()).await;
}

impl<M: InputModeKind> InputBaseState<M> {
    /// Whether a newer wrapping layout is being prepared asynchronously.
    pub fn is_rewrapping(&self) -> bool {
        self.pending_rewrap.is_some()
    }

    pub(super) fn request_rewrap(
        &mut self,
        width: Option<Pixels>,
        indent: WrappingIndent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let request = (width, indent);
        if self.pending_rewrap == Some(request) {
            return;
        }
        // Compare against the installed wrapper, not LastLayout: a paint can
        // already record the requested width while the old wrapping is visible.
        let job = self.display_map.begin_rewrap(width, indent);
        if job.is_none() && self.pending_rewrap.is_none() {
            return;
        }
        self.rewrap_epoch = self.rewrap_epoch.wrapping_add(1);
        self.rewrap_task = None;
        let was_busy = self.pending_rewrap.take().is_some();
        if self.last_layout.is_none() || self.text.len() < 64 * 1024 {
            self.display_map.on_layout_changed(width, cx);
            self.display_map.set_wrapping_indent(indent, cx);
            if was_busy {
                cx.notify();
            }
            return;
        }
        let Some(job) = job else {
            if was_busy {
                cx.notify();
            }
            return;
        };
        if job.can_reuse_all_lines() {
            // The root summary proves that every existing row still fits.
            // Commit only the new width; no debounce, spinner or reflow is needed.
            self.display_map.finish_rewrap(job);
            if was_busy {
                cx.notify();
            }
            return;
        }
        self.pending_rewrap = Some(request);
        let reveal_caret = self.focus_handle.is_focused(window)
            && self.prepaint_caret_geometry.is_some_and(|geometry| {
                let caret = geometry.cursor_bounds();
                let viewport = geometry.input_bounds();
                let offset = self.scroll_handle.offset();
                let top = caret.top() + offset.y;
                let left = caret.left() + offset.x - geometry.scroll_offset().x;
                (geometry.resize_reveal_owned && geometry.scroll_offset() == offset)
                    || (top >= viewport.top()
                        && top + caret.size.height <= viewport.bottom()
                        && left >= viewport.left()
                        && left + caret.size.width <= viewport.right())
            });
        let epoch = self.rewrap_epoch;
        cx.notify();
        let executor = cx.background_executor().clone();
        let window_handle = window.window_handle();
        self.rewrap_task = Some(cx.spawn(async move |this, cx| {
            // Notifications raised during prepaint need a fresh frame after
            // that draw unwinds, so the busy state is visible without input.
            let _ = cx.update_window(window_handle, |_, window, _| window.refresh());
            // Coalesce consecutive resize events before starting a replacement layout.
            executor.timer(Duration::from_millis(50)).await;
            let mut job = None;
            let mut restarts = 0;
            loop {
                let complete = this
                    .update(cx, |state, cx| {
                        if state.rewrap_epoch != epoch {
                            return true;
                        }
                        // Text edits, font changes and inline geometry invalidate the snapshot.
                        if job
                            .as_ref()
                            .is_none_or(|job| !state.display_map.rewrap_is_current(job))
                        {
                            restarts += usize::from(job.is_some());
                            job = state.display_map.begin_rewrap(width, indent);
                        }
                        let Some(current) = job.as_mut() else {
                            state.pending_rewrap = None;
                            cx.notify();
                            return true;
                        };
                        if !current.advance(cx) {
                            return false;
                        }
                        let offset_x = state
                            .deferred_scroll_offset
                            .map(|offset| offset.x)
                            .unwrap_or_else(|| state.scroll_handle.offset().x);
                        let offset_y_f64 = state
                            .deferred_scroll_y_f64
                            .unwrap_or_else(|| state.effective_scroll_y_f64());
                        let anchor = state.last_layout.as_ref().map(|layout| {
                            let height_f64 = f64::from(f32::from(layout.line_height.max(px(1.))));
                            let top = (-offset_y_f64 / height_f64).max(0.0);
                            let row = top.floor() as usize;
                            let target = if state.display_map.is_spacer_row(row) {
                                let line = state.display_map.display_row_to_buffer_line(row);
                                match state.display_map.buffer_line_to_display_row_range(line) {
                                    Some(range) if row < range.start => {
                                        RewrapScrollAnchor::SpacerAbove {
                                            line,
                                            dist: range.start - row,
                                        }
                                    }
                                    Some(range) if row >= range.end => {
                                        RewrapScrollAnchor::SpacerBelow {
                                            line,
                                            offset: row - range.end,
                                        }
                                    }
                                    _ => RewrapScrollAnchor::Buffer(
                                        state
                                            .display_map
                                            .display_pos_to_buffer_pos(DisplayPoint::new(row, 0)),
                                    ),
                                }
                            } else {
                                RewrapScrollAnchor::Buffer(
                                    state
                                        .display_map
                                        .display_pos_to_buffer_pos(DisplayPoint::new(row, 0)),
                                )
                            };
                            (target, height_f64, top - row as f64)
                        });
                        current.report_timing(restarts);
                        let installing = web_time::Instant::now();
                        // Install the complete layout atomically. Source positions and undo stay untouched.
                        state.display_map.finish_rewrap(job.take().unwrap());
                        let mut target_y_f64 = offset_y_f64;
                        if let Some((anchor, height_f64, fraction)) = anchor {
                            let row = match anchor {
                                RewrapScrollAnchor::Buffer(pos) => {
                                    state.display_map.buffer_pos_to_display_pos(pos).row
                                }
                                RewrapScrollAnchor::SpacerAbove { line, dist } => {
                                    match state.display_map.buffer_line_to_display_row_range(line) {
                                        Some(range) => {
                                            let (above, _) =
                                                state.display_map.spacer_rows_beside(line);
                                            range.start.saturating_sub(dist.min(above))
                                        }
                                        None => state.display_map.buffer_line_to_display_row(line),
                                    }
                                }
                                RewrapScrollAnchor::SpacerBelow { line, offset } => {
                                    match state.display_map.buffer_line_to_display_row_range(line) {
                                        Some(range) => {
                                            let (_, below) =
                                                state.display_map.spacer_rows_beside(line);
                                            if below > 0 {
                                                range.end + offset.min(below - 1)
                                            } else {
                                                range.end.saturating_sub(1)
                                            }
                                        }
                                        None => state.display_map.buffer_line_to_display_row(line),
                                    }
                                }
                            };
                            target_y_f64 = -height_f64 * (row as f64 + fraction);
                            state.deferred_scroll_y_f64 = Some(target_y_f64);
                            state.deferred_scroll_offset =
                                Some(point(offset_x, px(target_y_f64 as f32)));
                        }
                        if reveal_caret && let Some(layout) = state.last_layout.as_ref() {
                            let row = state.display_map.offset_to_display_row(
                                state.cursor(),
                                state.cursor_line_end_affinity,
                            );
                            let padding = super::element::cursor_surrounding_padding(
                                state.mode.is_auto_grow(),
                                state.cursor_surrounding_lines,
                                super::element::viewport_visible_lines(
                                    state.input_bounds.size.height,
                                    layout.line_height,
                                ),
                                layout.line_height,
                            );
                            let line_height_f64 = f64::from(f32::from(layout.line_height));
                            target_y_f64 = super::element::reveal_row_f64(
                                target_y_f64,
                                line_height_f64 * row as f64,
                                line_height_f64,
                                f64::from(f32::from(state.input_bounds.size.height)),
                                f64::from(f32::from(padding)),
                            );
                            state.deferred_scroll_y_f64 = Some(target_y_f64);
                            state.deferred_scroll_offset =
                                Some(point(offset_x, px(target_y_f64 as f32)));
                        }
                        state.mode.update_auto_grow(&state.display_map);
                        tracing::info!(
                            "[JSON5 layout] install/folds: {:.1} ms",
                            installing.elapsed().as_secs_f64() * 1000.
                        );
                        state.pending_rewrap = None;
                        cx.notify();
                        true
                    })
                    .unwrap_or(true);
                if complete {
                    // Invalidate the owning window explicitly after installing
                    // the new wrap map; completion must not wait for scrolling.
                    let _ = cx.update_window(window_handle, |_, window, _| window.refresh());
                    break;
                }
                // A macrotask boundary allows painting and input between bounded wrapping batches.
                yield_layout().await;
            }
        }));
    }
}
