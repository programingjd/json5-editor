use crate::input::{
    DiagnosticColors, DiagnosticEntry, DiagnosticSeverity, DiagnosticTag, DisplayMap,
    EditorLineNumberRenderer, FoldRange, InputExtras as _, InputModeKind, OverviewRulerLane,
};
use gpui::Corners;
use gpui::Half;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AvailableSpace, Bounds, ContentMask, Edges, Element, ElementId,
    ElementInputHandler, Entity, GlobalElementId,
};
use gpui::{
    HighlightStyle, Hitbox, HitboxBehavior, Hsla, InteractiveElement, IntoElement, LayoutId,
    LongPressEvent, MouseButton, MouseMoveEvent, MouseUpEvent, PaintQuad, ParentElement as _, Path,
    Pixels, Point, Position, ShapedLine, SharedString, Size, StrikethroughStyle, Style,
    Styled as _, TextAlign, TextRun, TextStyle, TouchDragEvent, TouchPhase, UnderlineStyle, Window,
    fill, point, px, relative, size,
};
use ropey::Rope;
use smallvec::SmallVec;
use std::{collections::BTreeSet, ops::Range, rc::Rc};
use web_time::{Duration, Instant};

use crate::{
    Scrollbar, ScrollbarPlacement, Side, UnfocusedCursorExt as _,
    input::{
        RopeExt as _,
        blink_cursor::CURSOR_WIDTH,
        display_map::{FontSpan, LineLayout, WINDOWED_LINE_MIN_BYTES},
        long_lines::window_columns,
    },
};

use super::{
    GutterColumn, InputBaseState, PrepaintCaretGeometry, RangeDecorationStyle, TextDecoration,
    layout::{LastLayout, WhitespaceIndicators},
    mode::LayoutMode,
    tab_stops::{expand_tabs, expanded_width, tab_stop_width},
};

const UNNECESSARY_DIAGNOSTIC_FADE_OUT: f32 = 0.5;

fn diagnostic_highlight_style(
    severity: DiagnosticSeverity,
    tags: &[DiagnosticTag],
    colors: DiagnosticColors,
) -> HighlightStyle {
    let unnecessary = tags.contains(&DiagnosticTag::UNNECESSARY);
    let deprecated = tags.contains(&DiagnosticTag::DEPRECATED);
    let tagged_hint = severity == DiagnosticSeverity::Hint && (unnecessary || deprecated);
    let color = match severity {
        DiagnosticSeverity::Error => colors.error,
        DiagnosticSeverity::Warning => colors.warning,
        DiagnosticSeverity::Info => colors.info,
        DiagnosticSeverity::Hint => colors.hint,
    };
    HighlightStyle {
        underline: (!tagged_hint).then_some(UnderlineStyle {
            color: Some(color),
            thickness: px(1.),
            wavy: true,
        }),
        strikethrough: deprecated.then_some(StrikethroughStyle {
            thickness: px(1.),
            color: None,
        }),
        fade_out: unnecessary.then_some(UNNECESSARY_DIAGNOSTIC_FADE_OUT),
        ..Default::default()
    }
}

fn diagnostic_highlights<'a>(
    diagnostics: impl Iterator<Item = &'a DiagnosticEntry>,
    colors: DiagnosticColors,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let mut faded_count = 0;
    let mut styles = diagnostics
        .map(|entry| {
            let style = diagnostic_highlight_style(
                entry.severity,
                entry.tags.as_deref().unwrap_or_default(),
                colors,
            );
            faded_count += usize::from(style.fade_out.is_some());
            (entry.range.clone(), style)
        })
        .collect::<Vec<_>>();

    if faded_count > 1 {
        // GPUI combines fade factors cumulatively. Merge diagnostic ranges first
        // so overlapping Unnecessary tags fade each byte only once.
        styles = combine_highlights([], styles);
        for (_, style) in &mut styles {
            if style.fade_out.is_some() {
                style.fade_out = Some(UNNECESSARY_DIAGNOSTIC_FADE_OUT);
            }
        }
    }

    styles
}

const BOTTOM_MARGIN_ROWS: usize = 3;
pub(super) const RIGHT_MARGIN: Pixels = px(10.);
pub(super) const LINE_NUMBER_RIGHT_MARGIN: Pixels = px(6.);
const FOLD_ICON_WIDTH: Pixels = px(14.);
const FOLD_ICON_HITBOX_WIDTH: Pixels = px(18.);
const CODE_LEFT_PADDING: Pixels = px(2.);
/// The side of a line decoration's gutter icon, as a fraction of the line height.
const GUTTER_ICON_SIZE: f32 = 0.6;
/// Space between a gutter icon and the line numbers, as a fraction of the line height.
const GUTTER_ICON_GAP: f32 = 0.2;
/// Space between the gutter decoration strip and the line numbers.
const GUTTER_DECORATION_GAP: Pixels = px(4.);
/// Height of the pill an empty gutter decoration paints on a line boundary.
const GUTTER_BOUNDARY_MARK_HEIGHT: Pixels = px(8.);
const MIN_OVERVIEW_RULER_MARK_HEIGHT: Pixels = px(6.);
const MAX_HIGHLIGHT_LINE_LENGTH: usize = 10_000;
const MIN_LINE_NUMBER_DIGITS: usize = 6;
pub(super) const MAX_LINE_NUMBER_DIGITS: usize = 7;
const MAX_DISPLAYED_LINE_NUMBER: usize = 99_999_999;

pub(super) fn line_number_len(total_lines: usize) -> usize {
    (total_lines.max(1).ilog10() as usize + 1).clamp(MIN_LINE_NUMBER_DIGITS, MAX_LINE_NUMBER_DIGITS)
}

/// Width of `digits` line-number digits, the part of the gutter that follows the line count.
pub(super) fn line_number_digits_width(
    digits: usize,
    font: gpui::Font,
    font_size: Pixels,
    window: &mut Window,
) -> Pixels {
    window
        .text_system()
        .shape_line(
            "+".repeat(digits).into(),
            font_size,
            &[TextRun {
                len: digits,
                font,
                color: gpui::black(),
                background_color: None,
                underline: None,
                strikethrough: None,
            }],
            None,
        )
        .width
}

fn displayed_line_number(number: usize) -> usize {
    number.min(MAX_DISPLAYED_LINE_NUMBER)
}

fn paint_line_number(
    line: &ShapedLine,
    origin: Point<Pixels>,
    column_width: Pixels,
    align_right: bool,
    line_height: Pixels,
    window: &mut Window,
    cx: &mut App,
) {
    if line.text.len() <= MAX_LINE_NUMBER_DIGITS || line.width() <= column_width {
        _ = line.paint(origin, line_height, TextAlign::Left, None, window, cx);
        return;
    }
    let tracking = (line.width() - column_width) / (line.text.len() - 1) as f32;
    let mut cursor = line.cursor();
    let shifted_x = if align_right {
        origin.x + line.width() - column_width
    } else {
        origin.x
    };
    for index in 0..line.text.len() {
        let x = cursor.x_offset() - tracking * index as f32;
        let digit = cursor.take_until(index + 1);
        _ = digit.paint(
            point(shifted_x + x, origin.y),
            line_height,
            TextAlign::Left,
            None,
            window,
            cx,
        );
    }
}

const FOLD_CHEVRON_RIGHT_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m9 18 6-6-6-6"/></svg>"#;
const FOLD_CHEVRON_DOWN_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m6 9 6 6 6-6"/></svg>"#;

/// Combine highlight lists into ordered, non-overlapping runs.
///
/// This is the same endpoint sweep as [`gpui::combine_highlights`], but it
/// applies the active styles in input order. GPUI folds the active highlight
/// ids from a `HashSet`, so when two styles set the same property the winner
/// depends on hash iteration order: it changes with the ids of the styles in
/// the visible range and can even differ between identical compositions. Here
/// a later style always wins, which is the order the editor's decoration
/// layers document.
fn combine_highlights(
    base: impl IntoIterator<Item = (Range<usize>, HighlightStyle)>,
    overrides: impl IntoIterator<Item = (Range<usize>, HighlightStyle)>,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let highlights: Vec<(Range<usize>, HighlightStyle)> = base
        .into_iter()
        .chain(overrides)
        .filter(|(range, _)| !range.is_empty())
        .collect::<Vec<_>>();

    let mut endpoints = Vec::with_capacity(highlights.len() * 2);
    for (ix, (range, _)) in highlights.iter().enumerate() {
        endpoints.push((range.start, ix, true));
        endpoints.push((range.end, ix, false));
    }
    endpoints.sort_unstable_by_key(|(position, _, _)| *position);

    let mut combined = Vec::with_capacity(highlights.len());
    let mut active: BTreeSet<usize> = BTreeSet::new();
    let mut position = 0;
    for (endpoint, id, is_start) in endpoints {
        if endpoint > position && !active.is_empty() {
            let style = active.iter().fold(HighlightStyle::default(), |style, id| {
                style.highlight(highlights[*id].1)
            });
            combined.push((position..endpoint, style));
        }
        position = endpoint;
        if is_start {
            active.insert(id);
        } else {
            active.remove(&id);
        }
    }
    combined
}

fn compose_decorations(
    mut styles: Vec<(Range<usize>, HighlightStyle)>,
    decorations: impl IntoIterator<Item = (Range<usize>, HighlightStyle)>,
    visible_byte_range: Range<usize>,
) -> Option<Vec<(Range<usize>, HighlightStyle)>> {
    let mut visible_decorations = decorations
        .into_iter()
        .filter_map(|(range, style)| {
            let range =
                range.start.max(visible_byte_range.start)..range.end.min(visible_byte_range.end);
            (!range.is_empty()).then_some((range, style))
        })
        .peekable();

    if visible_decorations.peek().is_none() {
        return (!styles.is_empty()).then_some(styles);
    }
    if styles.is_empty() {
        styles.push((visible_byte_range.clone(), HighlightStyle::default()));
    }

    // Decorations are application-authored overrides and must win over syntax
    // and semantic highlighting when both set the same style property.
    Some(combine_highlights(styles, visible_decorations))
}

fn compose_decoration_collections<'a>(
    mut styles: Vec<(Range<usize>, HighlightStyle)>,
    collections: impl IntoIterator<Item = &'a [TextDecoration]>,
    visible_byte_range: Range<usize>,
) -> Option<Vec<(Range<usize>, HighlightStyle)>> {
    // Apply collections in reverse creation order so the first collection is
    // composed last and retains its documented precedence.
    let collections = collections.into_iter().collect::<Vec<_>>();
    for decorations in collections.into_iter().rev() {
        styles = compose_decorations(
            styles,
            decorations
                .iter()
                .map(|decoration| (decoration.range.clone(), decoration.style)),
            visible_byte_range.clone(),
        )
        .unwrap_or_default();
    }

    (!styles.is_empty()).then_some(styles)
}

/// How long a frame may spend wrapping off-screen lines after a wrap width change.
const WRAP_BUDGET: Duration = Duration::from_millis(8);

/// The text at the top of the viewport, to keep it there while rows change.
#[derive(Clone, Copy, Debug)]
struct ScrollAnchor {
    /// Byte offset where the first visible row starts.
    offset: usize,
    /// How far the viewport is scrolled past the top of that row.
    past_row_top: f64,
    /// The offset that has to stay in the viewport: the one an explicit scroll reveals, or else
    /// the caret, if its row is shown.
    revealed: Option<usize>,
}

impl<M: InputModeKind> InputBaseState<M> {
    /// The vertical scroll an explicit scroll waits to apply, or the current one.
    fn pending_scroll_y_f64(&self) -> f64 {
        self.deferred_scroll_y_f64
            .unwrap_or_else(|| self.effective_scroll_y_f64())
    }

    /// The text at the top of the viewport when scrolled to `scroll_y`.
    fn scroll_anchor(
        &self,
        scroll_y: f64,
        line_height: Pixels,
        viewport_height: Pixels,
    ) -> Option<ScrollAnchor> {
        let row_count = self.display_map.display_row_count();
        if row_count == 0 {
            return None;
        }
        let line_height = f64::from(f32::from(line_height));
        let scroll_top = (-scroll_y).max(0.);
        let revealed = self.deferred_reveal.or_else(|| {
            let caret = self.cursor();
            let top = self.revealed_row(caret) as f64 * line_height - scroll_top;
            let is_shown =
                top >= 0. && top + line_height <= f64::from(f32::from(viewport_height));
            is_shown.then_some(caret)
        });
        let row = ((scroll_top / line_height).floor() as usize).min(row_count - 1);
        let point = self
            .display_map
            .display_pos_to_buffer_pos(crate::input::DisplayPoint::new(row, 0));
        Some(ScrollAnchor {
            offset: self.text.line_start_offset(point.line) + point.col,
            past_row_top: scroll_top - row as f64 * line_height,
            revealed,
        })
    }

    fn revealed_row(&self, offset: usize) -> usize {
        self.display_map
            .offset_to_display_row(offset, self.line_end_affinity_at(offset))
    }

    /// The scroll that puts `anchor`'s text at the top of the viewport again.
    fn anchored_scroll_y(
        &self,
        anchor: ScrollAnchor,
        line_height: Pixels,
        viewport_height: Pixels,
    ) -> f64 {
        let line_height = f64::from(f32::from(line_height));
        let row = self.display_map.offset_to_display_row(anchor.offset, false);
        let y = -(row as f64 * line_height + anchor.past_row_top);
        anchor.revealed.map_or(y, |offset| {
            reveal_row_f64(
                y,
                self.revealed_row(offset) as f64 * line_height,
                line_height,
                f64::from(f32::from(viewport_height)),
                0.,
            )
        })
    }

    /// `y` within what the rows laid out so far allow.
    fn clamp_scroll_y(
        &self,
        y: f64,
        line_height: Pixels,
        viewport_height: Pixels,
        scale_factor: f32,
    ) -> f64 {
        let empty_bottom = empty_bottom_height(
            self.is_code_editor(),
            self.scroll_beyond_last_line,
            viewport_height,
            line_height,
        );
        let rows_height =
            self.display_map.display_row_count() as f64 * f64::from(f32::from(line_height));
        let viewport_height = f64::from(f32::from(viewport_height));
        let scroll_height = fit_content_height_f64(
            rows_height + f64::from(f32::from(empty_bottom)),
            viewport_height,
            scale_factor,
        );
        clamp_vertical_scroll_offset_f64(y, scroll_height, viewport_height)
    }

    /// Scroll to `y`, where the same text now is.
    fn follow_moved_rows(&mut self, y: f64) {
        if self.deferred_scroll_y_f64.is_some() {
            self.deferred_scroll_y_f64 = Some(y);
            if let Some(offset) = self.deferred_scroll_offset.as_mut() {
                offset.y = px(y as f32);
            }
            return;
        }
        let delta = y - self.effective_scroll_y_f64();
        if delta.abs() <= f64::EPSILON {
            return;
        }
        let handle_y = px(y as f32);
        self.scroll_y_f64 = y;
        self.last_synced_handle_y.set(handle_y);
        let x = self.scroll_handle.offset().x;
        self.scroll_handle.set_offset(point(x, handle_y));
        // The text didn't move, so a resize that owned the scroll still owns it.
        if let Some(geometry) = self.prepaint_caret_geometry.as_mut() {
            geometry.scroll_y_f64 += delta;
        }
    }

    /// Forward decorated ranges that change font weight or style to the wrapper under the same
    /// font, so that a bold run wraps where it is drawn instead of running past the edge.
    /// Worked out again only when the text or the decorations changed.
    pub(super) fn sync_font_spans(&mut self, cx: &mut gpui::Context<Self>) {
        let key = (
            self.document_revision,
            self.extras.decorations_revision(),
            self.masked,
        );
        if self.font_spans_key == Some(key) {
            return;
        }
        self.font_spans_key = Some(key);
        let changes_font =
            |d: &&TextDecoration| d.style.font_weight.is_some() || d.style.font_style.is_some();
        // A masked input draws no decorations.
        let layers: Vec<Vec<TextDecoration>> = if self.masked {
            Vec::new()
        } else {
            self.extras
                .decoration_layers()
                .into_iter()
                .map(|layer| layer.iter().filter(changes_font).cloned().collect())
                .collect()
        };
        let mut spans: Vec<FontSpan> = Vec::new();
        if layers.iter().any(|layer| !layer.is_empty()) {
            let styles = compose_decoration_collections(
                Vec::new(),
                layers.iter().map(Vec::as_slice),
                0..self.text.len(),
            );
            for (range, style) in styles.unwrap_or_default() {
                let (weight, font_style) = (style.font_weight, style.font_style);
                if weight.is_none() && font_style.is_none() {
                    continue;
                }
                match spans.last_mut() {
                    Some(last)
                        if last.range.end == range.start
                            && last.weight == weight
                            && last.style == font_style =>
                    {
                        last.range.end = range.end;
                    }
                    _ => spans.push(FontSpan {
                        range,
                        weight,
                        style: font_style,
                    }),
                }
            }
        }
        let rows = self.display_map.wrap_row_count();
        self.display_map.set_font_spans(spans.into(), cx);
        // This frame's height was set from the rows before; an auto-growing field takes the
        // new count on the next.
        if self.mode.is_auto_grow() && self.display_map.wrap_row_count() != rows {
            self.mode.update_auto_grow(&self.display_map);
            cx.notify();
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct EditorScrollbarLayout {
    bounds: Bounds<Pixels>,
    scroll_size: Size<Pixels>,
    // Excludes editor padding from scroll range while the track still includes it.
    scroll_viewport_size: Size<Pixels>,
    gutter_gap: Pixels,
}

/// What the unwrapped width of the longest line depends on. While it holds,
/// prepaint reuses the stored width instead of copying the line and asking
/// the text system for it again on every frame.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct LongestLineKey {
    document_revision: u64,
    row: usize,
    len: usize,
    font: gpui::Font,
    text_size: Pixels,
    wrap_width: Option<Pixels>,
    tab_size: usize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct EditorScrollbarSnapshot {
    layout: EditorScrollbarLayout,
    cursor_scroll_offset: Point<Pixels>,
    scroll_height_f64: f64,
    scroll_y_f64: f64,
    soft_wrap: bool,
    line_height: Pixels,
    padding_top: Pixels,
    wrap_width: Option<Pixels>,
    placement: ScrollbarPlacement,
    horizontal_bounds: Option<Bounds<Pixels>>,
}

impl EditorScrollbarSnapshot {
    fn new<M: InputModeKind>(
        input_bounds: Bounds<Pixels>,
        last_layout: &LastLayout,
        scroll_size: Size<Pixels>,
        scroll_height_f64: f64,
        cursor_scroll_offset: Point<Pixels>,
        scroll_y_f64: f64,
        state: &InputBaseState<M>,
    ) -> Self {
        let mut layout = EditorScrollbarLayout::new(
            input_bounds,
            last_layout.text_origin_x,
            scroll_size,
            state.editor_paddings,
            state.scrollbar_placement,
        );
        if state.gutter_side.is_left()
            && !state.scrollbar_placement.is_left()
            && last_layout.line_number_width > px(0.)
        {
            layout.set_gutter_gap(last_layout.gutter_gap);
        }
        let horizontal_bounds = (state.gutter_side.is_right()
            && state.scrollbar_placement.is_left()
            && last_layout.line_number_width > px(0.))
        .then(|| {
            let inset = (state.editor_paddings.right * 2. + last_layout.line_number_width
                - last_layout.gutter_gap)
                .max(px(0.));
            Bounds::new(
                layout.bounds.origin,
                size(
                    (layout.bounds.size.width - inset).max(px(0.)),
                    layout.bounds.size.height,
                ),
            )
        });
        Self {
            layout,
            horizontal_bounds,
            cursor_scroll_offset,
            scroll_height_f64,
            scroll_y_f64,
            soft_wrap: state.soft_wrap,
            line_height: last_layout.line_height,
            padding_top: state.editor_paddings.top,
            wrap_width: last_layout.wrap_width,
            placement: state.scrollbar_placement,
        }
    }
}

impl EditorScrollbarLayout {
    fn set_gutter_gap(&mut self, gap: Pixels) {
        // The track includes the gap but must exclude the number/folding lane.
        // Move its origin and both width measures together to keep scroll
        // limits consistent when an application changes that gap.
        let offset = self.gutter_gap - gap;
        self.bounds.origin.x += offset;
        self.bounds.size.width -= offset;
        self.scroll_size.width -= offset;
        self.scroll_viewport_size.width -= offset;
        self.gutter_gap = gap;
    }

    fn new(
        input_bounds: Bounds<Pixels>,
        text_origin_x: Pixels,
        scroll_size: Size<Pixels>,
        paddings: Edges<Pixels>,
        placement: ScrollbarPlacement,
    ) -> Self {
        let left = if placement.is_left() {
            -paddings.left
        } else if text_origin_x == px(0.) {
            px(0.)
        } else {
            paddings.left + text_origin_x - LINE_NUMBER_RIGHT_MARGIN
        };

        let bounds = Bounds::new(
            point(
                input_bounds.origin.x + left,
                input_bounds.origin.y - paddings.top,
            ),
            size(
                input_bounds.size.width - left + paddings.right,
                input_bounds.size.height + paddings.top + paddings.bottom,
            ),
        );

        Self {
            bounds,
            scroll_size: size(
                scroll_size.width - left + paddings.right + RIGHT_MARGIN,
                scroll_size.height,
            ),
            scroll_viewport_size: size(bounds.size.width, input_bounds.size.height),
            gutter_gap: LINE_NUMBER_RIGHT_MARGIN,
        }
    }
}

pub(super) struct EditorScrollbar<M: InputModeKind> {
    state: Entity<InputBaseState<M>>,
}

impl<M: InputModeKind> EditorScrollbar<M> {
    pub(super) fn new(state: Entity<InputBaseState<M>>) -> Self {
        Self { state }
    }
}

impl<M: InputModeKind> Element for EditorScrollbar<M> {
    type RequestLayoutState = ();
    type PrepaintState = (Vec<PaintQuad>, Option<AnyElement>);

    fn id(&self) -> Option<ElementId> {
        Some("editor-scrollbar".into())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.position = Position::Absolute;
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();

        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let state = self.state.read(cx);
        let Some(snapshot) = state.editor_scrollbar_snapshot.get() else {
            return (Vec::new(), None);
        };
        // Marks follow the track the theme gives the scrollbar.
        let ruler = layout_overview_ruler(state, &snapshot, Scrollbar::themed_track_width(cx));
        let scroll_handle = state.scroll_handle.clone();

        if scroll_handle.offset() != snapshot.cursor_scroll_offset {
            scroll_handle.set_offset(snapshot.cursor_scroll_offset);
        }

        let renderer = state.scrollbar_renderer.clone();
        let mut scrollbar = if let Some(renderer) = renderer {
            let padding_y_f64 = f64::from(f32::from(
                snapshot.layout.bounds.size.height - snapshot.layout.scroll_viewport_size.height,
            ));
            let content_height_f64 = snapshot.scroll_height_f64.max(1.0);
            let line_height_f64 = f64::from(f32::from(snapshot.line_height));
            let diagnostics = state
                .mode
                .diagnostics()
                .into_iter()
                .flat_map(|set| set.iter())
                .map(|entry| {
                    let position = state
                        .text
                        .offset_to_point(entry.range.start.min(state.text.len()));
                    let display = state.display_map.buffer_pos_to_display_pos(
                        crate::input::BufferPoint::new(position.row, position.column),
                    );
                    let fraction = ((line_height_f64 * display.row as f64) / content_height_f64)
                        .clamp(0.0, 1.0) as f32;
                    (fraction, entry.severity)
                })
                .collect();
            let presentation = super::EditorScrollbarContext {
                handle: scroll_handle,
                viewport: snapshot.layout.bounds,
                scroll_viewport: snapshot.layout.scroll_viewport_size,
                content: snapshot.layout.scroll_size,
                content_height_f64: snapshot.scroll_height_f64 + padding_y_f64,
                scroll_y_f64: snapshot.scroll_y_f64,
                axis: if snapshot.soft_wrap {
                    crate::ScrollbarAxis::Vertical
                } else {
                    crate::ScrollbarAxis::Both
                },
                placement: snapshot.placement,
                diagnostics,
            };
            renderer(presentation, window, cx)
        } else {
            if !snapshot.soft_wrap {
                Scrollbar::new(&scroll_handle)
            } else {
                Scrollbar::vertical(&scroll_handle)
            }
            .placement(snapshot.placement)
            .viewport_bounds(snapshot.layout.bounds)
            .when_some(snapshot.horizontal_bounds, |this, bounds| {
                this.horizontal_viewport_bounds(bounds)
            })
            .scroll_viewport_size(snapshot.layout.scroll_viewport_size)
            .scroll_size(snapshot.layout.scroll_size)
            .into_any_element()
        };

        scrollbar.prepaint_as_root(
            snapshot.layout.bounds.origin,
            snapshot.layout.bounds.size.into(),
            window,
            cx,
        );
        (ruler, Some(scrollbar))
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        // Beneath the scrollbar, so its thumb passes over the marks and fades
        // without taking them along.
        for mark in std::mem::take(&mut prepaint.0) {
            window.paint_quad(mark);
        }
        if let Some(scrollbar) = prepaint.1.as_mut() {
            scrollbar.paint(window, cx);
        }
    }
}

// Prepaint and retained state must use the same range, including after content shrinks.
pub(super) fn clamp_horizontal_scroll_offset(
    offset: Pixels,
    scroll_width: Pixels,
    input_width: Pixels,
    text_align: TextAlign,
) -> Pixels {
    let caret_clearance = if text_align == TextAlign::Left {
        px(0.)
    } else {
        -CURSOR_WIDTH
    };
    let min_offset = (input_width - scroll_width + caret_clearance).min(caret_clearance);
    offset.clamp(min_offset, px(0.))
}

pub(super) fn clamp_vertical_scroll_offset_f64(
    scroll_top: f64,
    scroll_height: f64,
    input_height: f64,
) -> f64 {
    scroll_top.clamp((input_height - scroll_height).min(0.0), 0.0)
}

/// Where the spacer rows that have a background are painted: their top
/// relative to the content origin, their height and their color. Rows from
/// `ghost_end` on are below the ghost lines and move down by their height.
fn place_spacer_backgrounds(
    layout: &LastLayout,
    rows: Vec<(Range<usize>, Hsla)>,
    ghost_end: Option<usize>,
) -> Vec<(Pixels, Pixels, Hsla)> {
    let ghost_height = layout.ghost_lines.map_or(px(0.), |(_, height)| height);
    rows.into_iter()
        .map(|(rows, color)| {
            let mut top = layout.display_row_y(rows.start);
            if ghost_end.is_some_and(|end| rows.start >= end) {
                top += ghost_height;
            }
            (top, layout.line_height * rows.len(), color)
        })
        .collect()
}

fn editor_gutter_bounds(
    input_bounds: Bounds<Pixels>,
    line_number_width: Pixels,
    ghost_lines_height: Pixels,
    paddings: Edges<Pixels>,
    side: Side,
) -> Bounds<Pixels> {
    let (x, outer_padding) = if side.is_left() {
        (input_bounds.origin.x - paddings.left, paddings.left)
    } else {
        (input_bounds.right() - line_number_width, paddings.right)
    };
    Bounds {
        origin: point(x, input_bounds.origin.y - paddings.top),
        size: size(
            line_number_width + outer_padding,
            input_bounds.size.height + ghost_lines_height + paddings.top + paddings.bottom,
        ),
    }
}

/// Return the part of `bounds` on the text's side of the gutter.
fn editor_text_bounds(
    bounds: Bounds<Pixels>,
    gutter_bounds: Bounds<Pixels>,
    side: Side,
) -> Bounds<Pixels> {
    let (left, right) = if side.is_left() {
        (gutter_bounds.right().max(bounds.left()), bounds.right())
    } else {
        (bounds.left(), gutter_bounds.left().min(bounds.right()))
    };
    Bounds::from_corners(
        point(left.min(right), bounds.top()),
        point(right, bounds.bottom()),
    )
}

/// Where a gutter or overview ruler decoration sits, in display rows.
#[derive(Clone, Debug, PartialEq)]
enum DecorationRows {
    /// The rows of every line the range touches. A range that starts inside a fold
    /// begins on the fold's row, which `folded_start` flags.
    Lines {
        rows: Range<usize>,
        folded_start: bool,
    },
    /// The boundary at the top of this row, for an empty range.
    Boundary(usize),
}

fn decoration_rows(text: &Rope, display_map: &DisplayMap, range: &Range<usize>) -> DecorationRows {
    let start_line = text.offset_to_point(range.start).row;
    let folded_start = display_map.is_buffer_line_hidden(start_line);
    let start = display_map.buffer_line_to_display_row(start_line);
    if range.is_empty() && !folded_start {
        let rows = display_map
            .buffer_line_to_display_row_range(start_line)
            .unwrap_or_default();
        // At a line's start the boundary is above it; anywhere else, such as the
        // end of a document without a final newline, below it.
        return DecorationRows::Boundary(if text.line_start_offset(start_line) == range.start {
            rows.start
        } else {
            rows.end
        });
    }
    let mut end_line = text.offset_to_point(range.end).row;
    // A half-open range ending at a line's start does not touch that line.
    if end_line > start_line && text.line_start_offset(end_line) == range.end {
        end_line -= 1;
    }
    let end = match display_map.buffer_line_to_display_row_range(end_line) {
        Some(rows) => rows.end,
        None => display_map.buffer_line_to_display_row(end_line) + 1,
    };
    DecorationRows::Lines {
        rows: start..end.max(start + 1),
        folded_start,
    }
}

/// The buffer bytes behind the visible rows, folded text included, so a query
/// finds every decoration that can paint in them. The end is the start of the
/// first line below the viewport, so it also takes a fold whose row is the last
/// one shown.
fn visible_buffer_span(
    text: &Rope,
    display_map: &DisplayMap,
    visible_range: &Range<usize>,
) -> Range<usize> {
    if visible_range.is_empty() {
        return 0..0;
    }
    let end = match display_map.next_visible_buffer_line(visible_range.end - 1) {
        Some(next_line) => text.line_start_offset(next_line),
        None => text.len(),
    };
    text.line_start_offset(visible_range.start)..end
}

/// Overview ruler marks in display rows, sorted by lane and row. Painting keeps
/// them while the decorations, the text, the folds and the wrapping stay the same,
/// and only maps them onto the track each frame.
#[derive(Default)]
pub(super) struct OverviewRulerRows {
    key: Option<OverviewRulerKey>,
    rows: Vec<(OverviewRulerLane, Option<Hsla>, Range<usize>)>,
}

#[derive(PartialEq)]
struct OverviewRulerKey {
    decorations: u64,
    document: u64,
    /// The display map's rows version: rows move in place while a wrap width change is
    /// wrapped over frames, with the totals and the width unchanged.
    rows_version: usize,
    wrap_rows: usize,
    display_rows: usize,
    wrap_width: Option<Pixels>,
    folds: Vec<FoldRange>,
}

impl OverviewRulerKey {
    fn matches<M: InputModeKind>(
        &self,
        state: &InputBaseState<M>,
        snapshot: &EditorScrollbarSnapshot,
    ) -> bool {
        self.decorations == state.extras.overview_ruler_revision()
            && self.document == state.document_revision
            && self.rows_version == state.display_map.rows_version()
            && self.wrap_rows == state.display_map.wrap_row_count()
            && self.display_rows == state.display_map.display_row_count()
            && self.wrap_width == snapshot.wrap_width
            && self.folds.as_slice() == state.display_map.folded_ranges()
    }
}

fn lane_index(lane: OverviewRulerLane) -> u8 {
    match lane {
        OverviewRulerLane::Left => 0,
        OverviewRulerLane::Center => 1,
        OverviewRulerLane::Right => 2,
        OverviewRulerLane::Full => 3,
    }
}

/// Overview ruler marks on the vertical track, `track_width` wide, at the right of
/// the scrollbar's bounds.
fn layout_overview_ruler<M: InputModeKind>(
    state: &InputBaseState<M>,
    snapshot: &EditorScrollbarSnapshot,
    track_width: Pixels,
) -> Vec<PaintQuad> {
    let layout = &snapshot.layout;
    // The content height the thumb maps onto the track, padding included.
    let content_height_f64 = snapshot.scroll_height_f64
        + f64::from(f32::from(
            layout.bounds.size.height - layout.scroll_viewport_size.height,
        ));
    if content_height_f64 <= 0.0 {
        return Vec::new();
    }
    let mut cache = state.overview_ruler_rows.borrow_mut();
    if !cache
        .key
        .as_ref()
        .is_some_and(|key| key.matches(state, snapshot))
    {
        let mut rows: Vec<_> = state
            .extras
            .overview_ruler_decorations()
            .into_iter()
            .map(|decoration| {
                let rows =
                    match decoration_rows(&state.text, &state.display_map, decoration.range()) {
                        DecorationRows::Lines { rows, .. } => rows,
                        DecorationRows::Boundary(row) => row..row,
                    };
                (decoration.lane(), decoration.color(), rows)
            })
            .collect();
        rows.sort_by_key(|(lane, _, rows)| (lane_index(*lane), rows.start));
        *cache = OverviewRulerRows {
            key: Some(OverviewRulerKey {
                decorations: state.extras.overview_ruler_revision(),
                document: state.document_revision,
                rows_version: state.display_map.rows_version(),
                wrap_rows: state.display_map.wrap_row_count(),
                display_rows: state.display_map.display_row_count(),
                wrap_width: snapshot.wrap_width,
                folds: state.display_map.folded_ranges().to_vec(),
            }),
            rows,
        };
    }
    if cache.rows.is_empty() {
        return Vec::new();
    }

    let track_left = if snapshot.placement.is_left() {
        layout.bounds.left()
    } else {
        layout.bounds.right() - track_width
    };
    let track = Bounds::new(
        point(track_left, layout.bounds.top()),
        size(track_width, layout.bounds.size.height),
    );
    let track_height_f64 = f64::from(f32::from(track.size.height));
    let padding_top_f64 = f64::from(f32::from(snapshot.padding_top));
    let line_height_f64 = f64::from(f32::from(snapshot.line_height));
    let y = |row: usize| {
        let frac = ((padding_top_f64 + line_height_f64 * (row as f64)) / content_height_f64)
            .clamp(0.0, 1.0);
        track.top() + px((track_height_f64 * frac) as f32)
    };
    let foreground = state.editor_style.foreground;
    let mut merged: Vec<(OverviewRulerLane, Hsla, Pixels, Pixels)> = Vec::new();
    for (lane, color, rows) in &cache.rows {
        let (top, bottom) = (y(rows.start), y(rows.end));
        // A short mark grows around its centre and stays inside the track.
        let height = (bottom - top).max(MIN_OVERVIEW_RULER_MARK_HEIGHT);
        let top = (top + (bottom - top - height).half())
            .clamp(track.top(), (track.bottom() - height).max(track.top()));
        let color = color.unwrap_or(foreground);
        match merged.last_mut() {
            Some(last) if last.0 == *lane && last.1 == color && top <= last.3 + px(1.) => {
                last.3 = last.3.max(top + height);
            }
            _ => merged.push((*lane, color, top, top + height)),
        }
    }

    let third = track.size.width / 3.;
    merged
        .into_iter()
        .map(|(lane, color, top, bottom)| {
            let (left, width) = match lane {
                OverviewRulerLane::Left => (px(0.), third),
                OverviewRulerLane::Center => (third, third),
                OverviewRulerLane::Right => (third * 2., third),
                OverviewRulerLane::Full => (px(0.), track.size.width),
            };
            fill(
                Bounds::new(point(track.left() + left, top), size(width, bottom - top)),
                color,
            )
        })
        .collect()
}

/// Return the x and the width of a gutter column, relative to the input bounds.
///
/// From the text outward, a gutter holds a margin, then its columns in the
/// order of `gutter_order`. A gutter on the right is the mirror of one on the
/// left.
pub(super) fn gutter_column(
    last_layout: &LastLayout,
    folding: bool,
    column: GutterColumn,
) -> (Pixels, Pixels) {
    let width = |column| match column {
        GutterColumn::FoldIcons => fold_column_width(folding),
        GutterColumn::LineNumbers => line_number_column_width(last_layout, folding),
        GutterColumn::Icons => last_layout.gutter_icon_width,
        GutterColumn::Decorations => last_layout.gutter_decorations_width,
    };
    let inset = last_layout
        .gutter_order
        .iter()
        .take_while(|&&other| other != column)
        .fold(last_layout.gutter_gap, |inset, &other| inset + width(other));
    (
        gutter_column_x(last_layout, inset, width(column)),
        width(column),
    )
}

fn fold_column_width(folding: bool) -> Pixels {
    if folding {
        FOLD_ICON_HITBOX_WIDTH
    } else {
        px(0.)
    }
}

fn line_number_column_width(last_layout: &LastLayout, folding: bool) -> Pixels {
    last_layout.line_number_width
        - last_layout.gutter_icon_width
        - last_layout.gutter_decorations_width
        - last_layout.gutter_gap
        - fold_column_width(folding)
}

/// Return the x of a gutter column `inset` from the text, relative to the input bounds.
fn gutter_column_x(last_layout: &LastLayout, inset: Pixels, width: Pixels) -> Pixels {
    if last_layout.gutter_side.is_left() {
        last_layout.gutter_origin_x + last_layout.line_number_width - inset - width
    } else {
        last_layout.gutter_origin_x + inset
    }
}

/// Return the x of a line number `width` wide, aligned toward the text,
/// relative to the input bounds.
fn line_number_x(last_layout: &LastLayout, folding: bool, width: Pixels) -> Pixels {
    let (numbers_x, numbers_width) = gutter_column(last_layout, folding, GutterColumn::LineNumbers);
    if last_layout.gutter_side.is_left() {
        numbers_x + numbers_width - width
    } else {
        numbers_x
    }
}

/// Return the x of a gutter icon `size` wide, relative to the input bounds.
///
/// The rest of the icons' column is the gap toward the line numbers.
fn gutter_icon_x(last_layout: &LastLayout, folding: bool, size: Pixels) -> Pixels {
    let (column_x, column_width) = gutter_column(last_layout, folding, GutterColumn::Icons);
    let position = |column| {
        last_layout
            .gutter_order
            .iter()
            .position(|&other| other == column)
    };
    let inset = if position(GutterColumn::LineNumbers) < position(GutterColumn::Icons) {
        column_width - size
    } else {
        px(0.)
    };
    if last_layout.gutter_side.is_left() {
        column_x + column_width - inset - size
    } else {
        column_x + inset
    }
}

/// Return the x of the gutter decoration strip, `width` wide, relative to the
/// input bounds.
///
/// The rest of its column is the gap toward the line numbers.
fn gutter_decorations_x(last_layout: &LastLayout, folding: bool, width: Pixels) -> Pixels {
    let (column_x, column_width) = gutter_column(last_layout, folding, GutterColumn::Decorations);
    let position = |column| {
        last_layout
            .gutter_order
            .iter()
            .position(|&other| other == column)
    };
    let inset = if position(GutterColumn::LineNumbers) < position(GutterColumn::Decorations) {
        column_width - width
    } else {
        px(0.)
    };
    if last_layout.gutter_side.is_left() {
        column_x + column_width - inset - width
    } else {
        column_x + inset
    }
}

use super::MASK_CHAR;

/// Convert a byte offset in the original text to a byte offset in the masked display string.
///
/// The masked string consists of `MASK_CHAR` repeated once per character in the original text.
/// Since `MASK_CHAR` may be multi-byte in UTF-8, the byte offset in the masked string is
/// `char_index * MASK_CHAR.len_utf8()`.
fn masked_display_offset(text: &Rope, original_offset: usize) -> usize {
    text.offset_to_char_index(original_offset) * MASK_CHAR.len_utf8()
}

/// Move the IME marked range (tracked against the original text) into the display text
/// coordinate space, so that a run boundary can't land inside a multi-byte `MASK_CHAR`
/// and panic text shaping on a non-char-boundary slice.
fn ime_marked_display_range(
    text: &Rope,
    marked_range: Option<Range<usize>>,
    masked: bool,
) -> Option<Range<usize>> {
    let marked = marked_range?;
    if masked {
        Some(masked_display_offset(text, marked.start)..masked_display_offset(text, marked.end))
    } else {
        Some(marked)
    }
}

/// Viewport capacity in display rows, independent of logical buffer lines.
///
/// Shared by both scroll-into-view paths (`layout_cursors` and
/// `scroll_to_with_padding`) so they agree on the visible-line count even
/// when soft-wrapped lines make logical and display rows diverge.
pub(super) fn viewport_visible_lines(viewport_height: Pixels, line_height: Pixels) -> usize {
    (viewport_height / line_height) as usize
}

/// Minimum pixel padding the cursor is kept clear of the viewport's
/// top/bottom edges before auto-scroll engages. Backs
/// [`InputBaseState::cursor_surrounding_lines`].
///
/// Auto-grow uses one line. Otherwise `None` falls back to the historical
/// heuristic ([`BOTTOM_MARGIN_ROWS`] lines, or one line on small
/// viewports); `Some(n)` uses `n` lines. The result is saturated against
/// half the viewport so an oversized override can't invert the
/// top/bottom thresholds into a scroll feedback loop. `visible_lines` is the
/// viewport capacity in display rows, independent of logical buffer lines.
pub(super) fn cursor_surrounding_padding(
    is_auto_grow: bool,
    override_lines: Option<usize>,
    visible_lines: usize,
    line_height: Pixels,
) -> Pixels {
    if is_auto_grow {
        return line_height;
    }
    let raw = match override_lines {
        Some(lines) => lines as f32 * line_height,
        None => {
            if visible_lines < BOTTOM_MARGIN_ROWS * 8 {
                line_height
            } else {
                BOTTOM_MARGIN_ROWS * line_height
            }
        }
    };
    // Saturate against half the viewport so top + bottom margins can coexist.
    let viewport_half = (visible_lines as f32 * line_height).half();
    raw.min(viewport_half)
}

/// Reveal the whole visual row without changing the usual edge clearance.
/// Reserve the row's height below its insertion position before allocating
/// top padding. A viewport shorter than a row can only align its start.
pub(super) fn reveal_row_f64(
    offset: f64,
    row_top: f64,
    line_height: f64,
    viewport_height: f64,
    edge_padding: f64,
) -> f64 {
    let row_height = line_height.min(viewport_height);
    let bottom = edge_padding.max(row_height).min(viewport_height);
    let top = edge_padding.min(viewport_height - bottom);
    offset
        .clamp(top - row_top, viewport_height - bottom - row_top)
        .min(0.0)
}

/// `height` rounded up to a whole device pixel.
fn ceil_to_device_pixel(height: Pixels, scale_factor: f32) -> Pixels {
    px((f32::from(height) * scale_factor).ceil() / scale_factor)
}

/// Scrollable height for content of `content_height` in a viewport of
/// `viewport_height`. Content that occupies no more device pixels than the
/// viewport fits: layout snaps bounds to device pixels (and its f32 math can
/// land a few ulps short), so a sub-device-pixel excess is not scrollable.
fn fit_content_height_f64(content_height: f64, viewport_height: f64, scale_factor: f32) -> f64 {
    let scale = f64::from(scale_factor);
    if (content_height * scale).round() <= (viewport_height * scale).round() {
        viewport_height
    } else {
        content_height
    }
}

/// Pixel height of the empty area below the last line in the editor's
/// scrollable region. Backs [`InputBaseState::scroll_beyond_last_line`].
///
/// `0` outside code-editor mode. Inside it, `None` is half the viewport
/// (floored at [`BOTTOM_MARGIN_ROWS`] line-heights); `Some(n)` is exactly
/// `n` line-heights.
fn empty_bottom_height(
    is_code_editor: bool,
    override_rows: Option<usize>,
    viewport_height: Pixels,
    line_height: Pixels,
) -> Pixels {
    if !is_code_editor {
        return px(0.);
    }
    match override_rows {
        Some(rows) => rows as f32 * line_height,
        None => viewport_height.half().max(BOTTOM_MARGIN_ROWS * line_height),
    }
}

/// What folded lines draw: a background across the editor, under the text,
/// and a placeholder after the text.
#[derive(Default)]
struct FoldedLines {
    backgrounds: Vec<PaintQuad>,
    placeholders: Vec<AnyElement>,
}

/// Layout information for fold icons.
struct FoldIconLayout {
    line_number_hitbox: Hitbox,
    icons: Vec<(usize, bool, gpui::AnyElement)>,
    inline_masks: Vec<(usize, Bounds<Pixels>, Hsla)>,
    placeholders: Vec<gpui::AnyElement>,
}

/// Layout information for line decorations.
#[derive(Default)]
struct LineDecorationLayout {
    /// List of (top, height, color) background bands, top relative to the content origin
    backgrounds: Vec<(Pixels, Pixels, Hsla)>,
    /// List of (bounds, SVG asset path, color) gutter icons
    icons: Vec<(Bounds<Pixels>, SharedString, Hsla)>,
}

const FOLD_COUNT_SCAN_LIMIT: usize = 64 * 1024;

fn folded_scope_summary(text: &Rope, start_line: usize, end_line: usize) -> Option<SharedString> {
    if end_line <= start_line {
        return None;
    }

    let start = text.line_start_offset(start_line);
    let end = text.line_end_offset(end_line);
    let mut chars = text.slice(start..end).chars().peekable();
    let mut scanned_bytes = 0;
    let mut closers = Vec::new();
    let mut is_object = false;
    let mut quote = None;
    let mut escaped = false;
    let mut line_comment = false;
    let mut block_comment = false;
    let mut separators = 0;
    let mut has_item = false;
    let mut last_significant_was_comma = false;

    while let Some(ch) = chars.next() {
        scanned_bytes += ch.len_utf8();
        if scanned_bytes > FOLD_COUNT_SCAN_LIMIT {
            return Some(if is_object {
                "many keys".into()
            } else {
                "many items".into()
            });
        }

        if let Some(delimiter) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == delimiter {
                quote = None;
            }
            continue;
        }
        if line_comment {
            line_comment = ch != '\n';
            continue;
        }
        if block_comment {
            if ch == '*' && chars.peek() == Some(&'/') {
                let _ = chars.next();
                scanned_bytes += 1;
                block_comment = false;
            }
            continue;
        }
        if ch == '/' {
            match chars.peek() {
                Some('/') => {
                    let _ = chars.next();
                    scanned_bytes += 1;
                    line_comment = true;
                    continue;
                }
                Some('*') => {
                    let _ = chars.next();
                    scanned_bytes += 1;
                    block_comment = true;
                    continue;
                }
                _ => {}
            }
        }
        if ch == '\'' || ch == '"' {
            if !closers.is_empty() && closers.len() == 1 {
                has_item = true;
                last_significant_was_comma = false;
            }
            quote = Some(ch);
            continue;
        }

        if closers.is_empty() {
            match ch {
                '{' => {
                    is_object = true;
                    closers.push('}');
                }
                '[' => {
                    is_object = false;
                    closers.push(']');
                }
                _ => {}
            }
            continue;
        }

        match ch {
            '{' => {
                if closers.len() == 1 {
                    has_item = true;
                    last_significant_was_comma = false;
                }
                closers.push('}');
            }
            '[' => {
                if closers.len() == 1 {
                    has_item = true;
                    last_significant_was_comma = false;
                }
                closers.push(']');
            }
            '}' | ']' if closers.last() == Some(&ch) => {
                closers.pop();
                if closers.is_empty() {
                    break;
                }
            }
            ',' if closers.len() == 1 => {
                separators += 1;
                last_significant_was_comma = true;
            }
            ch if closers.len() == 1 && !ch.is_whitespace() => {
                has_item = true;
                last_significant_was_comma = false;
            }
            _ => {}
        }
    }

    if !closers.is_empty() {
        return Some(if is_object {
            "many keys".into()
        } else {
            "many items".into()
        });
    }

    let count = if has_item {
        separators + 1 - usize::from(last_significant_was_comma)
    } else {
        0
    };
    let noun = match (is_object, count == 1) {
        (true, true) => "key",
        (true, false) => "keys",
        (false, true) => "item",
        (false, false) => "items",
    };
    Some(format!("{count} {noun}").into())
}

pub(super) struct TextElement<M: InputModeKind, R = ()> {
    pub(crate) state: Entity<InputBaseState<M>>,
    placeholder: SharedString,
    line_number_renderer: R,
}

impl<M: InputModeKind> TextElement<M> {
    pub(super) fn new(state: Entity<InputBaseState<M>>) -> Self {
        Self {
            state,
            placeholder: SharedString::default(),
            line_number_renderer: (),
        }
    }
}

impl<M: InputModeKind, R: EditorLineNumberRenderer> TextElement<M, R> {
    pub(super) fn with_line_number_renderer<T: EditorLineNumberRenderer>(
        self,
        renderer: T,
    ) -> TextElement<M, T> {
        TextElement {
            state: self.state,
            placeholder: self.placeholder,
            line_number_renderer: renderer,
        }
    }

    /// Set the placeholder text of the input field.
    pub(super) fn placeholder(mut self, placeholder: impl Into<SharedString>) -> Self {
        self.placeholder = placeholder.into();
        self
    }

    fn paint_mouse_listeners(&mut self, hitbox: &Hitbox, window: &mut Window, _: &mut App) {
        // Every touch is offered as a drag first; that is how a tap's mouse
        // events are later told apart from a mouse's.
        window.on_mouse_event(move |event: &TouchDragEvent, phase, _, cx| {
            if phase.capture() && event.phase == TouchPhase::Started {
                crate::GlobalState::note_touch(cx);
            }
        });

        // A long press is touch's way to select: the word under the finger,
        // then whatever the finger sweeps over. Claiming it keeps the moves
        // out of the pan recognizer, so the input does not scroll instead.
        window.on_mouse_event({
            let state = self.state.clone();
            let hitbox = hitbox.clone();
            move |event: &LongPressEvent, phase, window, cx| {
                if !phase.bubble() {
                    return;
                }
                if event.phase == TouchPhase::Started {
                    if window.default_prevented() || !hitbox.is_hovered(window) {
                        return;
                    }
                    if !state.update(cx, |state, cx| state.on_long_press(event, window, cx)) {
                        return;
                    }
                    window.capture_long_press(&state);
                } else if !window.has_long_press_capture(&state) {
                    return;
                } else {
                    state.update(cx, |state, cx| {
                        state.on_long_press(event, window, cx);
                    });
                }
                window.prevent_default();
                cx.stop_propagation();
            }
        });

        window.on_mouse_event({
            let state = self.state.clone();

            move |event: &MouseMoveEvent, phase, window, cx| {
                if event.pressed_button == Some(MouseButton::Left) {
                    state.update(cx, |state, cx| {
                        state.on_drag_move(event, window, cx);
                    });
                } else if phase.capture() {
                    state.update(cx, |state, cx| state.cancel_mouse_gesture(cx));
                }
            }
        });
        window.on_mouse_event({
            let state = self.state.clone();
            move |_: &gpui::MouseExitEvent, phase, _, cx| {
                if phase.capture() {
                    state.update(cx, |state, cx| state.cancel_mouse_gesture(cx));
                }
            }
        });

        window.on_mouse_event({
            let state = self.state.clone();
            move |_: &MouseUpEvent, phase, _, cx| {
                if !phase.bubble() {
                    return;
                }

                // Stop auto-scroll when mouse up, and also stop selecting.
                state.update(cx, |state, _| {
                    state.auto_scroll.stop();
                    state.selecting = false;
                    state.column_select_start = None;
                });
            }
        });
    }

    /// Lays out the carets and updates the scroll position for the active one.
    fn resolve_vertical_scroll_f64(
        &self,
        bounds_size: Size<Pixels>,
        line_height: Pixels,
        window: &Window,
        cx: &App,
    ) -> (f64, bool, bool) {
        let state = self.state.read(cx);
        let initial_x = state.scroll_handle.offset().x;
        let initial_y_f64 = state.effective_scroll_y_f64();

        let resized = state.last_bounds.is_some_and(|old| old.size != bounds_size)
            || state
                .last_layout
                .as_ref()
                .is_some_and(|old| old.line_height != line_height);
        let reveal_on_resize = resized
            && state.deferred_scroll_offset.is_none()
            && state.deferred_scroll_y_f64.is_none()
            && state.focus_handle.is_focused(window)
            && state.prepaint_caret_geometry.is_some_and(|old| {
                if old.resize_reveal_owned {
                    return (old.scroll_y_f64 - initial_y_f64).abs() <= f64::EPSILON
                        && old.scroll_offset().x == initial_x;
                }
                let caret = old.cursor_bounds();
                let viewport = old.input_bounds();
                let top = caret.top();
                let left = caret.left() + initial_x - old.scroll_offset().x;
                top >= viewport.top()
                    && top + caret.size.height <= viewport.bottom()
                    && left >= viewport.left()
                    && left + caret.size.width <= viewport.right()
            });

        if state.is_single_line() {
            return (0.0, reveal_on_resize, false);
        }

        let line_height_f64 = f64::from(f32::from(line_height));
        let input_height_f64 = f64::from(f32::from(bounds_size.height));
        let clamp_scroll = |y| {
            state.clamp_scroll_y(y, line_height, bounds_size.height, window.scale_factor())
        };

        if let Some(deferred_y) = state.deferred_scroll_y_f64 {
            return (clamp_scroll(deferred_y), reveal_on_resize, false);
        }
        if let Some(deferred) = state.deferred_scroll_offset {
            return (
                clamp_scroll(f64::from(f32::from(deferred.y))),
                reveal_on_resize,
                false,
            );
        }

        let mut scroll_y = initial_y_f64;
        let mut resize_reveal_owned = false;

        let selection = *state.active_selection();
        let mut selected_range = selection;
        let mut cursor = selection.cursor_offset();
        if let Some(ime_marked_range) = &state.ime_marked_range {
            selected_range = (ime_marked_range.end..ime_marked_range.end).into();
            cursor = ime_marked_range.end;
        }
        let is_selected_all = selected_range.len() == state.text.len();
        let selection_changed = state.last_selected_range != Some(selected_range);
        let auto_scrolling = state.auto_scroll.is_active();
        if (selection_changed || reveal_on_resize) && !is_selected_all && !auto_scrolling {
            let display_row_for = |offset: usize| -> usize {
                if state.masked {
                    let row = state.text.offset_to_point(offset).row;
                    state.display_map.buffer_line_to_display_row(row)
                } else {
                    state
                        .display_map
                        .offset_to_display_row(offset, state.cursor_line_end_affinity)
                }
            };
            let top_bottom_margin = cursor_surrounding_padding(
                state.mode.is_auto_grow(),
                state.cursor_surrounding_lines,
                viewport_visible_lines(bounds_size.height, line_height),
                line_height,
            );
            let cursor_y_f64 = line_height_f64 * (display_row_for(cursor) as f64);
            scroll_y = reveal_row_f64(
                scroll_y,
                cursor_y_f64,
                line_height_f64,
                input_height_f64,
                f64::from(f32::from(top_bottom_margin)),
            );
            resize_reveal_owned = reveal_on_resize;

            if selection.reversed {
                let start_y_f64 = line_height_f64 * (display_row_for(selected_range.start) as f64);
                if scroll_y + start_y_f64 < 0.0 {
                    scroll_y = -start_y_f64;
                }
            } else {
                let end_y_f64 = line_height_f64 * (display_row_for(selected_range.end) as f64);
                if scroll_y + end_y_f64 <= 0.0 {
                    scroll_y = -end_y_f64;
                }
            }
        }

        (
            clamp_scroll(scroll_y),
            reveal_on_resize,
            resize_reveal_owned,
        )
    }

    fn layout_cursors(
        &self,
        last_layout: &LastLayout,
        bounds: &mut Bounds<Pixels>,
        scroll_size: Size<Pixels>,
        reveal_on_resize: bool,
        mut resize_reveal_owned: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> (Vec<CursorRenderInfo>, Point<Pixels>, Option<usize>, bool) {
        let state = self.state.read(cx);

        let line_height = last_layout.line_height;
        let visible_range = &last_layout.visible_range;
        let lines = &last_layout.lines;

        let active_id = state.active_selection().id;
        let mut scroll_offset = state.scroll_handle.offset();
        let mut current_row = None;
        let mut cursor_infos: Vec<CursorRenderInfo> = Vec::with_capacity(state.selections.len());

        // Resolve a cursor or selection endpoint to viewport-local coordinates (`bounds.origin.y`
        // stays unscrolled, so `y` is relative to the top of `bounds`).
        let visible_buffer_lines = &last_layout.visible_buffer_lines;
        let caret_for = |row: usize, offset: usize, affinity: bool| -> Point<Pixels> {
            if !state.masked && state.fold_placeholder_renderer.is_none() {
                for fold in visible_buffer_lines
                    .iter()
                    .filter_map(|&line| state.display_map.folded_range_at(line))
                {
                    let boundaries = state.fold_source_boundaries(fold);
                    let inline_fold_body = row == fold.start_line
                        && offset >= boundaries.after_open
                        && offset <= state.text.line_end_offset(fold.start_line);
                    if (row > fold.start_line && row <= fold.end_line) || inline_fold_body {
                        let Some(header_index) = visible_buffer_lines
                            .iter()
                            .position(|&buffer_line| buffer_line == fold.start_line)
                        else {
                            continue;
                        };
                        let header = &lines[header_index];
                        let header_offset = last_layout.visible_line_byte_offsets[header_index];
                        let opening_end = boundaries.after_open;
                        let opening_pos = header
                            .position_after(
                                opening_end.saturating_sub(header_offset),
                                last_layout,
                                false,
                            )
                            .unwrap_or_default();

                        let closing_line = state.text.slice_line(fold.end_line).to_string();
                        let closing_content = closing_line.trim_end_matches(['\r', '\n']);
                        let close_column =
                            boundaries.after_close - state.text.line_start_offset(fold.end_line);
                        let (before_suffix, suffix) = closing_content
                            .split_at_checked(close_column)
                            .unwrap_or((closing_content, ""));
                        let closing_char = before_suffix
                            .chars()
                            .next_back()
                            .filter(|ch| matches!(ch, '}' | ']'));
                        let summary =
                            folded_scope_summary(&state.text, fold.start_line, fold.end_line)
                                .unwrap_or_else(|| "...".into());
                        let closing = closing_char.map(|ch| ch.to_string()).unwrap_or_default();
                        let text_style = window.text_style();
                        let font_size = text_style.font_size.to_pixels(window.rem_size());
                        let measure = |value: SharedString| {
                            if value.is_empty() {
                                px(0.)
                            } else {
                                let run = TextRun {
                                    len: value.len(),
                                    font: text_style.font(),
                                    color: text_style.color,
                                    background_color: None,
                                    underline: None,
                                    strikethrough: None,
                                };
                                window
                                    .text_system()
                                    .shape_line(value, font_size, &[run], None)
                                    .width
                            }
                        };
                        let summary_padding = measure("0".into());
                        let summary_end_x = opening_pos.x
                            + summary_padding
                            + measure(summary.clone())
                            + summary_padding;
                        let close_end_x = summary_end_x + measure(closing.into());
                        let x = if offset <= opening_end {
                            opening_pos.x
                        } else if offset <= boundaries.before_close {
                            summary_end_x
                        } else if offset <= boundaries.after_close {
                            close_end_x
                        } else {
                            let prefix = suffix
                                .get(..offset - boundaries.after_close)
                                .unwrap_or(suffix);
                            close_end_x + measure(prefix.to_owned().into())
                        };
                        let display_row = state
                            .display_map
                            .buffer_line_to_display_row(fold.start_line);
                        let sub_row = if f32::from(line_height) > 0.0 {
                            (f32::from(opening_pos.y) / f32::from(line_height)).round() as usize
                        } else {
                            0
                        };
                        return point(x, last_layout.display_row_y(display_row + sub_row));
                    }
                }
            }
            let line_first_display_row = state.display_map.buffer_line_to_display_row(row);
            if let Some(vi) = visible_buffer_lines.iter().position(|&bl| bl == row) {
                let line = &lines[vi];
                let line_start = last_layout.visible_line_byte_offsets[vi];
                let local = offset.saturating_sub(line_start);
                if let Some(pos) = line.position_for_index(local, last_layout, affinity) {
                    let sub_row = if f32::from(line_height) > 0.0 {
                        (f32::from(pos.y) / f32::from(line_height)).round() as usize
                    } else {
                        0
                    };
                    return point(
                        pos.x,
                        last_layout.display_row_y(line_first_display_row + sub_row),
                    );
                }
            }
            if state.masked {
                return point(px(0.), last_layout.display_row_y(line_first_display_row));
            }
            point(
                px(0.),
                last_layout
                    .display_row_y(state.display_map.offset_to_display_row(offset, affinity)),
            )
        };

        let cursor_height = 0.85 * line_height;

        for selection in state.selections.iter() {
            let is_active = selection.id == active_id;

            let mut selected_range = *selection;
            let mut cursor = selection.cursor_offset();
            if is_active {
                if let Some(ime_marked_range) = &state.ime_marked_range {
                    selected_range = (ime_marked_range.end..ime_marked_range.end).into();
                    cursor = ime_marked_range.end;
                }
            }
            let is_selected_all = selected_range.len() == state.text.len();

            // Buffer rows from the raw (pre-mask) offsets, used to locate the cursor line.
            let cursor_row = state.text.offset_to_point(cursor).row;

            // Skip inactive cursors that are far outside the visible range. The
            // active cursor is always processed so scroll tracking keeps working.
            if !is_active
                && (cursor_row + 2 < visible_range.start || cursor_row > visible_range.end + 2)
            {
                continue;
            }

            if state.masked {
                selected_range.start = masked_display_offset(&state.text, selected_range.start);
                selected_range.end = masked_display_offset(&state.text, selected_range.end);
                cursor = masked_display_offset(&state.text, cursor);
            }

            let affinity = is_active && state.cursor_line_end_affinity;
            let cursor_pos = caret_for(cursor_row, cursor, affinity);

            if is_active {
                current_row = Some(cursor_row);

                let selection_changed = state.last_selected_range != Some(*selection);
                let auto_scrolling = state.auto_scroll.is_active();
                if (selection_changed || reveal_on_resize) && !is_selected_all {
                    if selection_changed {
                        let safety_margin = match last_layout.text_align {
                            TextAlign::Left => RIGHT_MARGIN,
                            TextAlign::Right => px(0.),
                            TextAlign::Center => CURSOR_WIDTH,
                        };
                        scroll_offset.x = if scroll_offset.x + cursor_pos.x
                            > (last_layout.text_width - safety_margin)
                        {
                            last_layout.text_width - safety_margin - cursor_pos.x
                        } else if scroll_offset.x + cursor_pos.x < px(0.) {
                            -cursor_pos.x
                        } else {
                            scroll_offset.x
                        };
                    }

                    if !auto_scrolling {
                        resize_reveal_owned = reveal_on_resize;
                    }
                    let sel_start_row = state.text.offset_to_point(selection.start).row;
                    let sel_end_row = state.text.offset_to_point(selection.end).row;
                    let cursor_start = caret_for(sel_start_row, selected_range.start, false);
                    let cursor_end = caret_for(sel_end_row, selected_range.end, false);
                    if selection.reversed {
                        if selection_changed && scroll_offset.x + cursor_start.x < px(0.) {
                            scroll_offset.x = -cursor_start.x;
                        }
                    } else if selection_changed && scroll_offset.x + cursor_end.x <= px(0.) {
                        scroll_offset.x = -cursor_end.x;
                    }
                }
            }

            // Apply the final horizontal offset to every caret after cursor-follow and
            // deferred scrolling have been resolved, regardless of selection order.
            let cursor_x = bounds.left() + cursor_pos.x + last_layout.text_origin_x;
            cursor_infos.push(CursorRenderInfo {
                bounds: Bounds::new(
                    point(
                        cursor_x,
                        bounds.top() + cursor_pos.y + ((line_height - cursor_height) / 2.),
                    ),
                    size(CURSOR_WIDTH, cursor_height),
                ),
                is_active,
            });
        }

        if let Some(deferred_scroll_offset) = state.deferred_scroll_offset {
            scroll_offset.x = deferred_scroll_offset.x;
        }
        scroll_offset.x = clamp_horizontal_scroll_offset(
            scroll_offset.x,
            scroll_size.width,
            bounds.size.width,
            last_layout.text_align,
        );
        for info in &mut cursor_infos {
            info.bounds.origin.x += scroll_offset.x;
            if last_layout.text_align == TextAlign::Right {
                info.bounds.origin.x = info.bounds.origin.x.min(bounds.right() - CURSOR_WIDTH);
            }
        }

        bounds.origin.x += scroll_offset.x;

        (
            cursor_infos,
            scroll_offset,
            current_row,
            resize_reveal_owned,
        )
    }

    /// Layout the match range to a Path.
    pub(crate) fn layout_match_range(
        range: Range<usize>,
        last_layout: &LastLayout,
        bounds: &Bounds<Pixels>,
    ) -> Option<Path> {
        let corners = Self::layout_range_corners(&range, last_layout)?;
        let points = frame_outline_points(&corners);
        let origin = bounds.origin + point(last_layout.text_origin_x, px(0.));
        let mut builder = gpui::PathBuilder::fill();
        builder.move_to(origin + *points.first()?);
        for point in points.iter().skip(1) {
            builder.line_to(origin + *point);
        }
        builder.close();
        builder.build().ok()
    }

    /// Project a buffer range through the visible (non-folded) shaped lines.
    /// Half-open intersections give soft-wrap ends their trailing affinity and
    /// prevent ranges on later lines from painting an earlier line's first glyph.
    fn layout_selection_range(
        range: Range<usize>,
        last_layout: &LastLayout,
        bounds: &Bounds<Pixels>,
        viewport: &Range<Pixels>,
    ) -> Option<Path> {
        let origin = bounds.origin + point(last_layout.text_origin_x, px(0.));
        let extents = (viewport.start - origin.x)..(viewport.end - origin.x);
        let corners =
            Self::layout_range_corners_with_selection_extents(&range, last_layout, Some(extents))?;
        let mut builder = gpui::PathBuilder::fill();
        for corners in corners {
            builder.move_to(origin + corners.top_left);
            builder.line_to(origin + corners.top_right);
            builder.line_to(origin + corners.bottom_right);
            builder.line_to(origin + corners.bottom_left);
            builder.close();
        }
        builder.build().ok()
    }

    fn layout_range_corners(
        range: &Range<usize>,
        last_layout: &LastLayout,
    ) -> Option<Vec<Corners<Point<Pixels>>>> {
        Self::layout_range_corners_with_selection_extents(range, last_layout, None)
    }

    fn layout_range_corners_with_selection_extents(
        range: &Range<usize>,
        last_layout: &LastLayout,
        selection_extents: Option<Range<Pixels>>,
    ) -> Option<Vec<Corners<Point<Pixels>>>> {
        let range = range.start.max(last_layout.visible_range_offset.start)
            ..range.end.min(last_layout.visible_range_offset.end);
        if range.is_empty() {
            return None;
        }

        let mut y = last_layout.visible_top;
        let mut corners = Vec::new();
        for (line_ix, (&line_offset, line)) in last_layout
            .visible_line_byte_offsets
            .iter()
            .zip(last_layout.lines.iter())
            .enumerate()
        {
            let (spacer_above, spacer_below) = last_layout.spacers(line_ix);
            y += spacer_above;
            let mut offset = line_offset;
            let logical_line_end = line_offset + line.len();
            let next_line_start = last_layout
                .visible_line_byte_offsets
                .get(line_ix + 1)
                .copied()
                .unwrap_or(last_layout.visible_range_offset.end);
            for (row, shaped) in line.wrapped_lines.iter().enumerate() {
                let end = offset + shaped.len;
                let start_ix = range.start.max(offset);
                let end_ix = range.end.min(end);
                let is_last = row + 1 == line.wrapped_lines.len();
                let newline = is_last
                    && end == logical_line_end
                    && range.start <= logical_line_end
                    && range.end > logical_line_end
                    && next_line_start > logical_line_end;
                if start_ix < end_ix || newline {
                    let row_x = line.row_x(row, last_layout.content_width);
                    let row_end = row_x + shaped.width;
                    let from_wrap = row > 0 && range.start < offset && range.end > offset;
                    let through_wrap = !is_last && range.start < end && range.end > end;
                    // From left to right. Only a selection keeps the runs of mixed-direction
                    // text apart: an outline needs a single span per row.
                    let mut spans: Vec<Range<Pixels>> = Vec::new();
                    let mut add = |span: Range<Pixels>| match spans.last_mut() {
                        Some(last)
                            if selection_extents.is_none() || span.start <= last.end + px(0.5) =>
                        {
                            last.end = last.end.max(span.end)
                        }
                        _ => spans.push(span),
                    };
                    if let Some(extents) = selection_extents.as_ref().filter(|_| from_wrap) {
                        add(extents.start.min(row_x)..row_x);
                    }
                    if start_ix < end_ix {
                        for span in shaped.x_spans(start_ix - offset..end_ix - offset) {
                            add(row_x + span.start..row_x + span.end);
                        }
                    }
                    if let Some(extents) = &selection_extents {
                        if newline || through_wrap {
                            add(row_end..extents.end.max(row_end));
                        }
                    } else if newline {
                        add(row_end..row_end + last_layout.space_width);
                    }
                    corners.extend(spans.into_iter().map(|span| Corners {
                        top_left: point(span.start, y),
                        top_right: point(span.end, y),
                        bottom_left: point(span.start, y + last_layout.line_height),
                        bottom_right: point(span.end, y + last_layout.line_height),
                    }));
                }
                offset = end;
                y += last_layout.line_height;
            }
            y += spacer_below;
        }
        (!corners.is_empty()).then_some(corners)
    }

    fn layout_range_decorations(
        &self,
        last_layout: &LastLayout,
        bounds: &Bounds<Pixels>,
        window: &Window,
        content_mask: Bounds<Pixels>,
        cx: &App,
    ) -> (Vec<(Path, Hsla)>, Vec<(Path, Hsla)>) {
        let state = self.state.read(cx);
        let mut fills = Vec::new();
        let mut frames = Vec::new();
        // Query separate buffer spans across folds instead of scanning annotations
        // in the hidden text between the first and last visible buffer offsets.
        let mut visible_spans: Vec<Range<usize>> = Vec::new();
        for (&offset, line) in last_layout
            .visible_line_byte_offsets
            .iter()
            .zip(last_layout.lines.iter())
        {
            let end = (offset + line.len() + 1).min(last_layout.visible_range_offset.end);
            if let Some(previous) = visible_spans.last_mut().filter(|span| span.end == offset) {
                previous.end = end;
            } else if offset < end {
                visible_spans.push(offset..end);
            }
        }
        for decoration in state.extras.range_decorations(&visible_spans) {
            match decoration.style() {
                RangeDecorationStyle::Fill => {
                    let color = decoration
                        .color()
                        .unwrap_or(state.editor_style.foreground.opacity(0.12));
                    if let Some(path) =
                        Self::layout_match_range(decoration.range().clone(), last_layout, bounds)
                    {
                        fills.push((path, color));
                    }
                }
                RangeDecorationStyle::Frame => {
                    let color = decoration.color().unwrap_or(state.editor_style.foreground);
                    let Some(corners) = Self::layout_range_corners(decoration.range(), last_layout)
                    else {
                        continue;
                    };
                    let origin = bounds.origin + point(last_layout.text_origin_x, px(0.));
                    let corners = pad_frame_corners(&corners, px(1.));
                    let points = frame_outline_points(&corners)
                        .into_iter()
                        .map(|point| origin + point)
                        .collect::<Vec<_>>();
                    let (stroke_width, points) =
                        snap_frame_outline(&points, px(1.), window.scale_factor());
                    let points = clamp_frame_to_content_mask(points, stroke_width, content_mask);
                    let Some(first) = points.first().copied() else {
                        continue;
                    };
                    let mut builder = gpui::PathBuilder::stroke(stroke_width);
                    builder.move_to(first);
                    for point in points.iter().skip(1) {
                        builder.line_to(*point);
                    }
                    builder.close();
                    if let Ok(path) = builder.build() {
                        frames.push((path, color));
                    }
                }
            }
        }
        if state.fold_placeholder_renderer.is_none() {
            let folded_opening_background = state
                .editor_style
                .highlight_styles
                .style("folded.background")
                .and_then(|style| style.color)
                .unwrap_or_else(|| gpui::rgb(0x3C3F41).into());
            let origin = bounds.origin + point(last_layout.text_origin_x, px(0.));
            for fold in last_layout
                .visible_buffer_lines
                .iter()
                .filter_map(|&line| state.display_map.folded_range_at(line))
            {
                let boundaries = state.fold_source_boundaries(fold);
                let opening_start = boundaries.after_open.saturating_sub(1);
                let opening_selected = (!window.is_window_active()
                    || state.has_selection_focus(window, cx))
                    && state.selections.iter().any(|selection| {
                        let start = selection.start.min(selection.end);
                        let end = selection.start.max(selection.end);
                        start < boundaries.after_open && end > opening_start
                    });
                if opening_selected {
                    continue;
                }
                let Some(corners) =
                    Self::layout_range_corners(&(opening_start..boundaries.after_open), last_layout)
                else {
                    continue;
                };
                let mut builder = gpui::PathBuilder::fill();
                for corner in corners {
                    builder.move_to(origin + corner.top_left);
                    builder.line_to(origin + corner.top_right);
                    builder.line_to(origin + corner.bottom_right);
                    builder.line_to(origin + corner.bottom_left);
                    builder.close();
                }
                if let Ok(path) = builder.build() {
                    fills.push((path, folded_opening_background));
                }
            }
        }
        (fills, frames)
    }

    fn layout_search_matches(
        &self,
        last_layout: &LastLayout,
        bounds: &Bounds<Pixels>,
        cx: &mut App,
    ) -> Vec<(Path, bool)> {
        let state = self.state.read(cx);
        if !state.search_session.is_active() {
            return vec![];
        }
        let ranges = state.search_session.matcher.matched_ranges();
        let current_match_ix = state.search_session.matcher.current_match_index();

        // Matches are sorted and do not overlap, so only the ones that reach
        // into the visible range need a layout.
        let visible_range = &last_layout.visible_range_offset;
        let first = ranges.partition_point(|range| range.end <= visible_range.start);
        let mut paths = Vec::new();
        for (index, range) in ranges
            .iter()
            .enumerate()
            .skip(first)
            .take_while(|(_, range)| range.start < visible_range.end)
        {
            if let Some(path) = Self::layout_match_range(range.clone(), last_layout, bounds) {
                paths.push((path, current_match_ix == index));
            }
        }

        paths
    }

    fn layout_hover_highlight(
        &self,
        last_layout: &LastLayout,
        bounds: &Bounds<Pixels>,
        cx: &mut App,
    ) -> Option<Path> {
        let state = self.state.read(cx);
        let Some(symbol_range) = state.extras.hover_symbol_range() else {
            return None;
        };

        Self::layout_match_range(symbol_range, last_layout, bounds)
    }

    fn layout_document_colors(
        &self,
        document_colors: &[(Range<usize>, Hsla)],
        last_layout: &LastLayout,
        bounds: &Bounds<Pixels>,
        _cx: &mut App,
    ) -> Vec<(Path, Hsla)> {
        let mut paths = vec![];
        for (range, color) in document_colors.iter() {
            if let Some(path) = Self::layout_match_range(range.clone(), last_layout, bounds) {
                paths.push((path, *color));
            }
        }

        paths
    }

    fn layout_selections(
        &self,
        last_layout: &LastLayout,
        bounds: &mut Bounds<Pixels>,
        viewport: &Range<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<Path> {
        let state = self.state.read(cx);
        if window.is_window_active() && !state.has_selection_focus(window, cx) {
            return vec![];
        }

        let active_id = state.active_selection().id;
        let mut paths = Vec::new();

        for selection in state.selections.iter() {
            let is_active = selection.id == active_id;
            let mut selected_range = *selection;

            if is_active {
                if let Some(ime_marked_range) = &state.ime_marked_range {
                    if !ime_marked_range.is_empty() {
                        selected_range = (ime_marked_range.end..ime_marked_range.end).into();
                    }
                }
            }
            if selected_range.is_empty() {
                continue;
            }

            if state.masked {
                selected_range.start = masked_display_offset(&state.text, selected_range.start);
                selected_range.end = masked_display_offset(&state.text, selected_range.end);
            }

            let (start_ix, end_ix) = if selected_range.start < selected_range.end {
                (selected_range.start, selected_range.end)
            } else {
                (selected_range.end, selected_range.start)
            };

            let range = start_ix.max(last_layout.visible_range_offset.start)
                ..end_ix.min(last_layout.visible_range_offset.end);

            if range.is_empty() {
                continue;
            }

            let mut source_ranges = vec![range];
            if !state.masked && state.fold_placeholder_renderer.is_none() {
                for fold in last_layout
                    .visible_buffer_lines
                    .iter()
                    .filter_map(|&line| state.display_map.folded_range_at(line))
                {
                    let newline_start = state.text.line_end_offset(fold.start_line);
                    let newline_end = state.text.line_start_offset(fold.start_line + 1);
                    if newline_start >= newline_end {
                        continue;
                    }

                    let mut split_ranges = Vec::with_capacity(source_ranges.len() + 1);
                    for source_range in source_ranges {
                        if source_range.start < newline_end && source_range.end > newline_start {
                            if source_range.start < newline_start {
                                split_ranges.push(source_range.start..newline_start);
                            }
                            if source_range.end > newline_end {
                                split_ranges.push(newline_end..source_range.end);
                            }
                        } else {
                            split_ranges.push(source_range);
                        }
                    }
                    source_ranges = split_ranges;
                }
            }

            for source_range in source_ranges {
                let mut start = source_range.start;
                if state.tokens_visible() {
                    let spans = state.token_spans();
                    let first = spans.partition_point(|s| s.range().end <= source_range.start);
                    for span in spans[first..]
                        .iter()
                        .take_while(|s| s.range().start < source_range.end)
                    {
                        if start < span.range().start {
                            paths.extend(Self::layout_selection_range(
                                start..span.range().start,
                                last_layout,
                                bounds,
                                viewport,
                            ));
                        }
                        start = span.range().end.max(start);
                    }
                }
                if start < source_range.end {
                    paths.extend(Self::layout_selection_range(
                        start..source_range.end,
                        last_layout,
                        bounds,
                        viewport,
                    ));
                }
            }
        }

        paths
    }

    /// Wrap the text at `wrap_width` for this frame. The lines on screen are wrapped at once.
    /// The others follow within [`WRAP_BUDGET`] per frame once the width rests, so that a resize
    /// does not wrap them at every width it passes. Lines not wrapped yet keep their old rows,
    /// and the text at the top of the viewport stays there while rows above it change.
    ///
    /// An auto grow field wraps every line at once: its height depends on their rows.
    fn wrap_for_frame(
        &self,
        wrap_width: Option<Pixels>,
        line_height: Pixels,
        viewport_height: Pixels,
        window: &mut Window,
        cx: &mut App,
    ) {
        let state = self.state.read(cx);
        let width_changed = state.display_map.wrap_width() != wrap_width;
        if state.mode.is_auto_grow() || state.is_single_line() {
            if width_changed {
                self.state.update(cx, |state, cx| {
                    state.display_map.on_layout_changed(wrap_width, cx);
                });
            }
            return;
        }
        if !width_changed && !state.display_map.has_stale_lines() {
            return;
        }

        let anchor =
            state.scroll_anchor(state.pending_scroll_y_f64(), line_height, viewport_height);
        self.state.update(cx, |state, cx| {
            state.display_map.begin_wrap_width(wrap_width, cx);
        });
        let follow = |state: &mut InputBaseState<M>, anchor| {
            let y = state.anchored_scroll_y(anchor, line_height, viewport_height);
            state.follow_moved_rows(y);
            y
        };
        if let Some(anchor) = anchor {
            self.wrap_visible_lines(line_height, viewport_height, cx, |state| {
                follow(state, anchor)
            });
        }
        self.state.update(cx, |state, cx| {
            if !width_changed {
                let deadline = Instant::now() + WRAP_BUDGET;
                let line_count = state.display_map.buffer_line_count();
                let first = anchor.map_or(0, |anchor| state.text.offset_to_point(anchor.offset).row);
                if state.display_map.wrap_stale_lines(first..line_count, deadline, cx) == line_count
                {
                    state.display_map.wrap_stale_lines(0..first, deadline, cx);
                }
                if let Some(anchor) = anchor {
                    follow(state, anchor);
                }
            }
            if state.display_map.has_stale_lines() {
                window.request_animation_frame();
            }
        });
    }

    /// Wrap the lines on screen that still wait for it, with the viewport scrolled to
    /// `scroll_top`, asked again after rows moved. Their new rows can bring more lines into
    /// view, so this looks again a few times.
    fn wrap_visible_lines(
        &self,
        line_height: Pixels,
        viewport_height: Pixels,
        cx: &mut App,
        scroll_top: impl Fn(&mut InputBaseState<M>) -> f64,
    ) {
        for _ in 0..4 {
            if !self.state.read(cx).display_map.has_stale_lines() {
                return;
            }
            let moved = self.state.update(cx, |state, cx| {
                let top = scroll_top(state);
                let (_, lines, ..) =
                    self.calculate_visible_range(state, line_height, viewport_height, top);
                let moved = state.display_map.wrap_lines(&lines, cx);
                if moved {
                    scroll_top(state);
                }
                moved
            });
            if !moved {
                return;
            }
        }
    }

    /// Calculate the visible range of lines in the viewport.
    ///
    /// Returns
    ///
    /// - visible_range: The visible range is based on unwrapped lines (Zero based).
    /// - visible_buffer_lines: Indices of non-hidden buffer lines within the visible range.
    /// - visible_top: The top position of the first visible line in the scroll viewport.
    /// - visible_display_rows: The display rows in the viewport.
    fn calculate_visible_range(
        &self,
        state: &InputBaseState<M>,
        line_height: Pixels,
        input_height: Pixels,
        scroll_top_f64: f64,
    ) -> (Range<usize>, Vec<usize>, usize, Pixels, Range<usize>) {
        // Add extra rows to avoid showing empty space when scroll to bottom.
        let extra_rows = 1;
        if state.is_single_line() {
            return (0..1, vec![0], 0, px(0.), 0..1);
        }

        let display_count = state.display_map.display_row_count();
        let buffer_line_count = state.display_map.buffer_line_count();
        if display_count == 0 || buffer_line_count == 0 {
            return (0..0, Vec::new(), 0, px(0.), 0..0);
        }

        // Display rows are uniformly `line_height` tall, so the visible window maps
        // directly to a display-row range in `f64` without losing precision past 2^24 px.
        let viewport_top = (-scroll_top_f64).max(0.0);
        let viewport_bottom = viewport_top + f64::from(f32::from(input_height));
        let line_height_f64 = f64::from(f32::from(line_height));
        let first_display =
            ((viewport_top / line_height_f64).floor() as usize).min(display_count - 1);
        let last_display =
            ((viewport_bottom / line_height_f64).ceil() as usize).min(display_count - 1);

        let start_line = state.display_map.display_row_to_buffer_line(first_display);

        // Viewport-local y of the top of the first visible buffer line, above
        // the spacers standing above it.
        let anchor_display_row = match state
            .display_map
            .buffer_line_to_display_row_range(start_line)
        {
            Some(range) => {
                let (above, _) = state.display_map.spacer_rows_beside(start_line);
                range.start - above
            }
            None => first_display,
        };
        let visible_top =
            px(((anchor_display_row as f64) * line_height_f64 + scroll_top_f64) as f32);

        let display_end = (last_display + 1 + extra_rows).min(display_count);
        let mut visible_buffer_lines = Vec::with_capacity(display_end - first_display);
        for display_row in first_display..display_end {
            let line = state.display_map.display_row_to_buffer_line(display_row);
            if visible_buffer_lines.last() != Some(&line) {
                visible_buffer_lines.push(line);
            }
        }
        let end_line = visible_buffer_lines.last().copied().unwrap_or(start_line);
        let visible_range = start_line..end_line + 1;

        (
            visible_range,
            visible_buffer_lines,
            anchor_display_row,
            visible_top,
            first_display..last_display + 1,
        )
    }

    /// Return the complete gutter width and resolved gap for this frame.
    fn layout_line_numbers(
        &self,
        state: &InputBaseState<M>,
        text: &Rope,
        style: &TextStyle,
        window: &Window,
    ) -> (Pixels, Pixels) {
        let line_number_len = if state.mode.line_number() {
            line_number_len(text.lines_len()).max(state.gutter_reserved_digits.unwrap_or(0))
        } else {
            0
        };
        let mut number_style = style.clone();
        if let Some(font_size) = state.gutter_line_number_font_size {
            number_style.font_size = font_size.into();
        }
        let (number_width, gap) =
            self.line_number_renderer
                .measure_line_numbers(line_number_len, &number_style, window);

        let mut line_number_width = if state.mode.line_number() {
            Self::gutter_icon_width(state, window.line_height()) + number_width + gap
        } else if state.is_code_editor() {
            gap
        } else {
            px(0.)
        };

        if state.mode.is_folding() {
            line_number_width += FOLD_ICON_HITBOX_WIDTH
        }

        line_number_width += Self::gutter_decorations_width(state);

        if state.is_code_editor() {
            let font_size = style.font_size.to_pixels(window.rem_size());
            line_number_width += font_size * state.gutter_left_padding_em + CODE_LEFT_PADDING;
        }

        (line_number_width, gap)
    }

    /// Return the width reserved for the gutter icons' column: an icon and its
    /// gap, while line numbers are shown and a line decoration provider has
    /// gutter icons.
    fn gutter_icon_width(state: &InputBaseState<M>, line_height: Pixels) -> Pixels {
        if state.mode.line_number() && state.extras.has_gutter_icons() {
            line_height * (GUTTER_ICON_SIZE + GUTTER_ICON_GAP)
        } else {
            px(0.)
        }
    }

    /// Return the width reserved for the gutter decoration strip's column: the
    /// strip and its gap, while a gutter decoration collection exists.
    fn gutter_decorations_width(state: &InputBaseState<M>) -> Pixels {
        state
            .extras
            .gutter_decorations_width()
            .map_or(px(0.), |width| width + GUTTER_DECORATION_GAP)
    }

    /// Where the text and the gutter start, and the width the gutter and a
    /// left scrollbar's clearance take from a field `width` wide:
    /// `(text_origin_x, gutter_origin_x, reserved_width)`.
    fn text_columns(
        state: &InputBaseState<M>,
        line_number_width: Pixels,
        width: Pixels,
        cx: &App,
    ) -> (Pixels, Pixels, Pixels) {
        let (mut text_origin_x, gutter_origin_x) = if state.gutter_side.is_left() {
            (line_number_width, px(0.))
        } else {
            (px(0.), width - line_number_width)
        };
        let mut reserved_width = line_number_width;
        if state.scrollbar_placement.is_left() {
            let clearance = (Scrollbar::vertical(&state.scroll_handle).full_width(cx)
                - state.editor_paddings.left)
                .max(RIGHT_MARGIN);
            if text_origin_x < clearance {
                reserved_width += clearance - text_origin_x;
                text_origin_x = clearance;
            }
        }
        (text_origin_x, gutter_origin_x, reserved_width)
    }

    /// The width the text wraps at in a text column `text_width` wide; `None`
    /// when it doesn't wrap.
    fn wrap_width(state: &InputBaseState<M>, text_width: Pixels) -> Option<Pixels> {
        (state.is_multi_line() && state.soft_wrap).then(|| text_width - RIGHT_MARGIN)
    }

    /// Layout shaped lines for whitespace indicators (space and tab).
    ///
    /// Returns `WhitespaceIndicators` with shaped lines for space and tab characters.
    fn layout_whitespace_indicators(
        state: &InputBaseState<M>,
        text_size: Pixels,
        style: &TextStyle,
        window: &mut Window,
        _cx: &App,
    ) -> Option<WhitespaceIndicators> {
        if !state.show_whitespaces {
            return None;
        }

        let invisible_color = state
            .editor_style
            .editor_invisible
            .unwrap_or(state.editor_style.muted_foreground);

        let space_font_size = text_size.half();
        let tab_font_size = text_size;

        let space_text = SharedString::new_static("•");
        let space = window.text_system().shape_line(
            space_text.clone(),
            space_font_size,
            &[TextRun {
                len: space_text.len(),
                font: style.font(),
                color: invisible_color,
                background_color: None,
                underline: None,
                strikethrough: None,
            }],
            None,
        );

        let tab_text = SharedString::new_static("→");
        let tab = window.text_system().shape_line(
            tab_text.clone(),
            tab_font_size,
            &[TextRun {
                len: tab_text.len(),
                font: style.font(),
                color: invisible_color,
                background_color: None,
                underline: None,
                strikethrough: None,
            }],
            None,
        );

        Some(WhitespaceIndicators { space, tab })
    }

    /// Compute inline completion ghost lines for rendering.
    ///
    /// Returns (first_line, ghost_lines) where:
    /// - first_line: Shaped text for the first line (goes after cursor on same line)
    /// - ghost_lines: Shaped lines for subsequent lines (shift content down)
    fn layout_inline_completion(
        state: &InputBaseState<M>,
        visible_range: &Range<usize>,
        font_size: Pixels,
        window: &mut Window,
        _cx: &App,
    ) -> (Option<ShapedLine>, Vec<ShapedLine>) {
        // Must be focused to show inline completion
        if !state.focus_handle.is_focused(window) {
            return (None, vec![]);
        }

        let Some(completion_item) = state.extras.inline_completion_item() else {
            return (None, vec![]);
        };

        // Get cursor row from cursor position
        let cursor_row = state.cursor_position().line as usize;

        // Only show if cursor row is visible
        if cursor_row < visible_range.start || cursor_row >= visible_range.end {
            return (None, vec![]);
        }

        let completion_text = &completion_item.insert_text;
        let completion_color = state.editor_style.muted_foreground.opacity(0.5);

        let text_style = window.text_style();
        let font = text_style.font();

        let lines: Vec<&str> = completion_text.split('\n').collect();
        if lines.is_empty() {
            return (None, vec![]);
        }

        // Shape first line (goes after cursor)
        let first_text: SharedString = lines[0].to_string().into();
        let first_line = if !first_text.is_empty() {
            let first_run = TextRun {
                len: first_text.len(),
                font: font.clone(),
                color: completion_color,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            Some(
                window
                    .text_system()
                    .shape_line(first_text, font_size, &[first_run], None),
            )
        } else {
            None
        };

        // Shape ghost lines (lines 2+ that shift content down)
        let ghost_lines: Vec<ShapedLine> = lines[1..]
            .iter()
            .map(|line_text| {
                let text: SharedString = line_text.to_string().into();
                let len = text.len().max(1); // Ensure at least 1 for empty lines
                let run = TextRun {
                    len,
                    font: font.clone(),
                    color: completion_color,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                // Use space for empty lines so they take up height
                let shaped_text = if text.is_empty() { " ".into() } else { text };
                window
                    .text_system()
                    .shape_line(shaped_text, font_size, &[run], None)
            })
            .collect();

        (first_line, ghost_lines)
    }

    /// Return (line_number_width, line_number_len)
    /// Layout fold icon hitboxes during prepaint phase.
    ///
    /// This creates hitboxes for the fold icon area, positioned to the right of line numbers.
    /// Icons are created and prepainted here to avoid panics.
    /// Bars and boundary pills for gutter decorations, in the strip at `origin_x`
    /// before the line numbers. Rows below `ghost_rows.0` move down by the
    /// inline completion's ghost lines, `ghost_rows.1` tall, as line numbers do.
    fn layout_gutter_decorations(
        &self,
        origin_x: Pixels,
        bounds: &Bounds<Pixels>,
        viewport: &Bounds<Pixels>,
        last_layout: &LastLayout,
        ghost_rows: Option<(usize, Pixels)>,
        cx: &App,
    ) -> Vec<PaintQuad> {
        let state = self.state.read(cx);
        let Some(width) = state.extras.gutter_decorations_width() else {
            return Vec::new();
        };
        let line_height = last_layout.line_height;
        let span = visible_buffer_span(&state.text, &state.display_map, &last_layout.visible_range);
        let top = |row: usize| {
            let ghost = ghost_rows
                .filter(|(after, _)| row > *after)
                .map_or(px(0.), |(_, height)| height);
            bounds.origin.y + last_layout.display_row_y(row) + ghost
        };
        let bar = |rows: Range<usize>, color: Hsla| {
            let bottom = top(rows.end.saturating_sub(1).max(rows.start)) + line_height;
            fill(
                Bounds::from_corners(
                    point(origin_x, top(rows.start)),
                    point(origin_x + width, bottom),
                ),
                color,
            )
        };

        let foreground = state.editor_style.foreground;
        state
            .extras
            // One past the end, so a boundary below the last visible line is found.
            .gutter_decorations(span.start..span.end + 1)
            .into_iter()
            .flat_map(|decoration| {
                let color = decoration.color().unwrap_or(foreground);
                let mut marks = SmallVec::<[PaintQuad; 2]>::new();
                match decoration_rows(&state.text, &state.display_map, decoration.range()) {
                    DecorationRows::Lines {
                        rows,
                        folded_start: false,
                    } => marks.push(bar(rows, color)),
                    // The fold's row takes the folded color, the visible rest the
                    // decoration's own.
                    DecorationRows::Lines {
                        rows,
                        folded_start: true,
                    } => {
                        let folded = decoration.folded_color().unwrap_or(color);
                        marks.push(bar(rows.start..rows.start + 1, folded));
                        if rows.len() > 1 {
                            marks.push(bar(rows.start + 1..rows.end, color));
                        }
                    }
                    DecorationRows::Boundary(row) => marks.push(
                        fill(
                            Bounds::new(
                                point(origin_x, top(row) - GUTTER_BOUNDARY_MARK_HEIGHT.half()),
                                size(width, GUTTER_BOUNDARY_MARK_HEIGHT),
                            ),
                            color,
                        )
                        .corner_radii(width.half()),
                    ),
                }
                marks
            })
            .filter(|mark| {
                mark.bounds.bottom() >= viewport.top() && mark.bounds.top() <= viewport.bottom()
            })
            .collect()
    }

    fn layout_gutter_hover(
        &self,
        input_bounds: Bounds<Pixels>,
        last_layout: &LastLayout,
        ghost_lines_height: Pixels,
        window: &mut Window,
        cx: &mut App,
    ) -> (Option<AnyElement>, f32) {
        let state = self.state.read(cx);
        let Some(duration) = state
            .fold_icon_hover_fade
            .filter(|_| state.mode.is_folding())
        else {
            return (None, 1.);
        };
        let gutter_bounds = editor_gutter_bounds(
            input_bounds,
            (last_layout.line_number_width
                - if state.is_code_editor() {
                    CODE_LEFT_PADDING
                } else {
                    px(0.)
                })
            .max(px(0.)),
            ghost_lines_height,
            state.editor_paddings,
            last_layout.gutter_side,
        );
        let hovered = state.gutter_hovered;
        let opacity = crate::motion::transition(
            (
                ElementId::from(("input", self.state.entity_id())),
                "gutter-fold-icons",
            ),
            if hovered { 1.0_f32 } else { 0.0_f32 },
            crate::motion::Transition::new(duration),
            window,
            cx,
        );
        let state = self.state.clone();
        use gpui::StatefulInteractiveElement as _;
        let mut gutter = gpui::div()
            .id(("fold-gutter-hover", self.state.entity_id()))
            .w(gutter_bounds.size.width)
            .h(gutter_bounds.size.height)
            .on_hover(move |hovered, _, cx| {
                state.update(cx, |state, cx| {
                    if state.gutter_hovered != *hovered {
                        state.gutter_hovered = *hovered;
                        cx.notify();
                    }
                });
            })
            .into_any_element();
        gutter.prepaint_as_root(gutter_bounds.origin, gutter_bounds.size.into(), window, cx);
        (Some(gutter), opacity)
    }

    fn layout_fold_icons(
        &self,
        origin_x: Pixels,
        bounds: &Bounds<Pixels>,
        last_layout: &LastLayout,
        viewport_right: Pixels,
        icon_opacity: f32,
        window: &mut Window,
        cx: &mut App,
    ) -> FoldIconLayout {
        struct FoldInfo {
            buffer_line: usize,
            is_folded: bool,
            display_row: usize,
            offset_y: Pixels,
            layout_index: usize,
            closing_text: SharedString,
            opening_delimiter: Option<(usize, SharedString)>,
            trailing_text: SharedString,
            trailing_range: Option<(usize, usize)>,
            trailing_is_selected: bool,
            newline_is_selected: bool,
            summary: SharedString,
            is_selected: bool,
            closing_delimiter_start: Option<usize>,
        }

        let line_number_hitbox = window.insert_hitbox(
            Bounds::new(
                point(
                    origin_x + last_layout.gutter_origin_x,
                    bounds.origin.y + last_layout.visible_top,
                ),
                size(last_layout.line_number_width, bounds.size.height),
            ),
            HitboxBehavior::Normal,
        );

        let mut icon_layout = FoldIconLayout {
            line_number_hitbox,
            icons: vec![],
            inline_masks: vec![],
            placeholders: vec![],
        };

        if !self.state.read(cx).mode.is_folding() {
            self.state
                .update(cx, |state, _| state.fold_selection_targets.clear());
            return icon_layout;
        }

        let custom_placeholder = self
            .state
            .read(cx)
            .fold_placeholder_renderer
            .is_some();

        let fold_infos: Vec<FoldInfo> = {
            let state = self.state.read(cx);
            let mut infos = Vec::with_capacity(last_layout.visible_buffer_lines.len());
            let mut offset_y = last_layout.visible_top;

            for (layout_index, (line, &buffer_line)) in last_layout
                .lines
                .iter()
                .zip(last_layout.visible_buffer_lines.iter())
                .enumerate()
            {
                let (spacer_above, spacer_below) = last_layout.spacers(layout_index);
                offset_y += spacer_above;
                if state.display_map.is_fold_candidate(buffer_line) {
                    let is_folded = state.display_map.is_folded_at(buffer_line);
                    if custom_placeholder {
                        infos.push(FoldInfo {
                            buffer_line,
                            is_folded,
                            display_row: buffer_line,
                            offset_y,
                            layout_index,
                            closing_text: SharedString::default(),
                            opening_delimiter: None,
                            trailing_text: SharedString::default(),
                            trailing_range: None,
                            trailing_is_selected: false,
                            newline_is_selected: false,
                            summary: SharedString::default(),
                            is_selected: false,
                            closing_delimiter_start: None,
                        });
                    } else {
                        let fold = state.display_map.folded_range_at(buffer_line);
                        let opening_delimiter = if is_folded {
                            fold.and_then(|fold| state.fold_opening_delimiter(fold))
                                .map(|(offset, delimiter)| {
                                    let line_start = state.text.line_start_offset(buffer_line);
                                    (offset - line_start, delimiter.to_string().into())
                                })
                        } else {
                            None
                        };
                        let (closing_text, closing_delimiter_end, trailing_text, trailing_range) =
                            if is_folded {
                                fold.filter(|fold| fold.end_line > fold.start_line)
                                    .map(|fold| {
                                        let source_line =
                                            state.text.slice_line(fold.end_line).to_string();
                                        let line_start =
                                            state.text.line_start_offset(fold.end_line);
                                        let line_content =
                                            source_line.trim_end_matches(['\r', '\n']);
                                        let delimiter_end = fold.end_column.filter(|&column| {
                                            line_content
                                                .get(..column)
                                                .and_then(|prefix| prefix.chars().next_back())
                                                .is_some_and(|ch| matches!(ch, '}' | ']'))
                                        });
                                        let delimiter_end = delimiter_end.or_else(|| {
                                            line_content
                                                .char_indices()
                                                .rev()
                                                .find(|(_, ch)| matches!(ch, '}' | ']'))
                                                .map(|(index, ch)| index + ch.len_utf8())
                                        });
                                        match delimiter_end {
                                            Some(delimiter_end) => {
                                                let delimiter_start = delimiter_end - 1;
                                                let trailing = &line_content[delimiter_end..];
                                                let trailing_start = line_start + delimiter_end;
                                                (
                                                    line_content[delimiter_start..delimiter_end]
                                                        .to_owned()
                                                        .into(),
                                                    Some(line_start + delimiter_end),
                                                    trailing.to_owned().into(),
                                                    (!trailing.is_empty()).then_some((
                                                        trailing_start,
                                                        trailing_start + trailing.len(),
                                                    )),
                                                )
                                            }
                                            None => (
                                                SharedString::default(),
                                                None,
                                                SharedString::default(),
                                                None,
                                            ),
                                        }
                                    })
                                    .unwrap_or_default()
                            } else {
                                (
                                    SharedString::default(),
                                    None,
                                    SharedString::default(),
                                    None,
                                )
                            };
                        let summary = if is_folded {
                            fold.and_then(|fold| {
                                folded_scope_summary(&state.text, fold.start_line, fold.end_line)
                            })
                            .unwrap_or_else(|| "...".into())
                        } else {
                            SharedString::default()
                        };
                        let is_selected = if is_folded
                            && (!window.is_window_active()
                                || state.has_selection_focus(window, cx))
                        {
                            fold.is_some_and(|fold| {
                                if fold.end_line <= fold.start_line {
                                    return false;
                                }
                                let hidden_end = closing_delimiter_end
                                    .unwrap_or_else(|| state.text.line_end_offset(fold.end_line));
                                let opening_body_start =
                                    state.fold_source_boundaries(fold).after_open;
                                state.selections.iter().any(|selection| {
                                    let start = selection.start.min(selection.end);
                                    let end = selection.start.max(selection.end);
                                    start < end
                                        && start < hidden_end
                                        && end > opening_body_start
                                })
                            })
                        } else {
                            false
                        };
                        let trailing_is_selected = if is_folded
                            && !trailing_text.is_empty()
                            && (!window.is_window_active()
                                || state.has_selection_focus(window, cx))
                        {
                            trailing_range.is_some_and(|(trailing_start, trailing_end)| {
                                state.selections.iter().any(|selection| {
                                    let start = selection.start.min(selection.end);
                                    let end = selection.start.max(selection.end);
                                    start < end && start < trailing_end && end > trailing_start
                                })
                            })
                        } else {
                            false
                        };
                        let newline_is_selected = if is_folded
                            && (!window.is_window_active()
                                || state.has_selection_focus(window, cx))
                        {
                            fold.is_some_and(|fold| {
                                let newline_start = state.text.line_end_offset(fold.end_line);
                                let newline_end = state.text.line_start_offset(fold.end_line + 1);
                                newline_end > newline_start
                                    && state.selections.iter().any(|selection| {
                                        let start = selection.start.min(selection.end);
                                        let end = selection.start.max(selection.end);
                                        start < newline_end && end > newline_start
                                    })
                            })
                        } else {
                            false
                        };
                        infos.push(FoldInfo {
                            buffer_line,
                            is_folded,
                            display_row: buffer_line,
                            offset_y,
                            layout_index,
                            closing_text,
                            opening_delimiter,
                            trailing_text,
                            trailing_range,
                            trailing_is_selected,
                            newline_is_selected,
                            summary,
                            is_selected,
                            closing_delimiter_start: closing_delimiter_end.map(|end| end - 1),
                        });
                    }
                }

                offset_y += line.wrapped_lines.len() * last_layout.line_height + spacer_below;
            }

            infos
        };

        let line_height = last_layout.line_height;
        let (fold_icon_x, _) = gutter_column(last_layout, true, GutterColumn::FoldIcons);
        let icon_relative_pos = point(
            (FOLD_ICON_HITBOX_WIDTH - FOLD_ICON_WIDTH).half(),
            (line_height - FOLD_ICON_WIDTH).half(),
        );
        let mut fold_selection_targets = Vec::new();

        for (ix, info) in fold_infos.iter().enumerate() {
            let fold_icon_bounds = Bounds::new(
                point(
                    origin_x + icon_relative_pos.x + fold_icon_x,
                    bounds.origin.y + icon_relative_pos.y + info.offset_y,
                ),
                size(FOLD_ICON_HITBOX_WIDTH, line_height),
            );

            let fold_icon_color = self.state.read(cx).editor_style.muted_foreground;
            let child = self
                .state
                .read(cx)
                .editor_style
                .fold_icon_renderer
                .as_ref()
                .map(|render| render(ix, info.is_folded))
                .unwrap_or_else(|| {
                    let (path, svg) = if info.is_folded {
                        ("input-fold-chevron-right", FOLD_CHEVRON_RIGHT_SVG)
                    } else {
                        ("input-fold-chevron-down", FOLD_CHEVRON_DOWN_SVG)
                    };
                    gpui::canvas(
                        |_, _, _| {},
                        move |bounds, _, window, cx| {
                            let _ = window.paint_svg(
                                bounds,
                                path.into(),
                                Some(svg),
                                gpui::TransformationMatrix::default(),
                                fold_icon_color,
                                cx,
                            );
                        },
                    )
                    .size(FOLD_ICON_WIDTH)
                    .into_any_element()
                });
            let mut icon = gpui::div()
                .id(("fold", ix))
                .w(fold_icon_bounds.size.width)
                .h(fold_icon_bounds.size.height)
                .flex()
                .items_center()
                .justify_center()
                .opacity(icon_opacity)
                .cursor(gpui::CursorStyle::PointingHand)
                .child(child)
                .on_mouse_down(MouseButton::Left, {
                    let state = self.state.clone();
                    let buffer_line = info.buffer_line;
                    move |_, _: &mut Window, cx: &mut App| {
                        cx.stop_propagation();

                        state.update(cx, |state, cx| {
                            state.display_map.toggle_fold(buffer_line);
                            cx.notify();
                        });
                    }
                })
                .track_unfocused_cursor()
                .into_any_element();

            icon.prepaint_as_root(
                fold_icon_bounds.origin,
                fold_icon_bounds.size.into(),
                window,
                cx,
            );

            icon_layout
                .icons
                .push((info.display_row, info.is_folded, icon));

            if !custom_placeholder && info.is_folded && !info.closing_text.is_empty() {
                if let Some(line) = last_layout.lines.get(info.layout_index) {
                    if let Some(end) = line.position_after(line.len(), last_layout, true) {
                        let opening_position =
                            info.opening_delimiter
                                .as_ref()
                                .and_then(|(index, delimiter)| {
                                    line.position_after(
                                        index + delimiter.len(),
                                        last_layout,
                                        false,
                                    )
                                });
                        let placeholder_position = opening_position.unwrap_or(end);
                        let placeholder_x = bounds.origin.x
                            + last_layout.text_origin_x
                            + placeholder_position.x;
                        let placeholder_y =
                            bounds.origin.y + info.offset_y + placeholder_position.y;
                        let text_right = if last_layout.gutter_side.is_right() {
                            viewport_right
                        } else {
                            bounds.right()
                        };
                        let inline_body_width =
                            opening_position.map(|_| (text_right - placeholder_x).max(px(0.)));
                        if let Some(width) = inline_body_width.filter(|width| *width > px(0.)) {
                            let editor_background = self.state.read(cx).editor_style.background;
                            icon_layout.inline_masks.push((
                                info.buffer_line,
                                Bounds::new(
                                    point(placeholder_x, placeholder_y),
                                    size(width, line_height),
                                ),
                                editor_background,
                            ));
                        }
                        let folded_range = self
                            .state
                            .read(cx)
                            .display_map
                            .folded_range_at(info.buffer_line);
                        let fold_boundaries = folded_range
                            .map(|fold| self.state.read(cx).fold_source_boundaries(fold));
                        let fold_line_end = folded_range
                            .map(|fold| self.state.read(cx).text.line_end_offset(fold.end_line));
                        let state = self.state.clone();
                        let buffer_line = info.buffer_line;
                        let styles = &self.state.read(cx).editor_style.highlight_styles;
                        let normal_placeholder_bg = styles
                            .style("folded.background")
                            .and_then(|style| style.color)
                            .unwrap_or_else(|| gpui::rgb(0x3C3F41).into());
                        let normal_placeholder_fg = styles
                            .style("folded")
                            .and_then(|style| style.color)
                            .unwrap_or_else(|| gpui::rgb(0xA9B7C6).into());
                        let selection_bg = self.state.read(cx).editor_style.selection;
                        let selected_bg = if info.is_selected {
                            selection_bg
                        } else {
                            normal_placeholder_bg
                        };
                        let text_style = window.text_style();
                        let summary_font_size = text_style.font_size.to_pixels(window.rem_size());
                        let summary_padding_run = TextRun {
                            len: 1,
                            font: text_style.font(),
                            color: normal_placeholder_fg,
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        };
                        let summary_padding = window
                            .text_system()
                            .shape_line("0".into(), summary_font_size, &[summary_padding_run], None)
                            .width;
                        let mut summary_element = gpui::div()
                            .id(("fold-summary", buffer_line))
                            .text_color(normal_placeholder_fg)
                            .child(info.summary.clone())
                            .px(summary_padding)
                            .cursor_pointer()
                            .on_mouse_down(MouseButton::Left, {
                                let state = state.clone();
                                move |_, _: &mut Window, cx: &mut App| {
                                    cx.stop_propagation();
                                    state.update(cx, |state, cx| {
                                        state.display_map.set_folded(buffer_line, false);
                                        cx.notify();
                                    });
                                }
                            })
                            .track_unfocused_cursor()
                            .into_any_element();
                        let summary_size = summary_element.layout_as_root(
                            size(
                                gpui::AvailableSpace::MaxContent,
                                gpui::AvailableSpace::Definite(line_height),
                            ),
                            window,
                            cx,
                        );
                        summary_element.prepaint_at(
                            point(placeholder_x, placeholder_y),
                            window,
                            cx,
                        );

                        let closing_x = placeholder_x + summary_size.width;
                        let closing_decoration = info.closing_delimiter_start.and_then(|offset| {
                            let state = self.state.read(cx);
                            if state.masked {
                                return None;
                            }
                            let mut style = HighlightStyle::default();
                            let mut matched = false;
                            for layer in state.extras.decoration_layers().into_iter().rev() {
                                for decoration in layer {
                                    if decoration.range.start <= offset
                                        && offset < decoration.range.end
                                    {
                                        style = style.highlight(decoration.style);
                                        matched = true;
                                    }
                                }
                            }
                            matched.then_some(style)
                        });
                        let closing_fg = closing_decoration
                            .and_then(|style| style.color)
                            .unwrap_or(normal_placeholder_fg);
                        let closing_bg = (!info.is_selected)
                            .then(|| closing_decoration.and_then(|style| style.background_color))
                            .flatten();
                        let mut closing_element = gpui::div()
                            .id(("fold-closing-delimiter", buffer_line))
                            .h(line_height)
                            .text_color(closing_fg)
                            .when_some(closing_bg, |el, bg| el.bg(bg))
                            .child(info.closing_text.clone())
                            .on_mouse_down(MouseButton::Left, {
                                let state = state.clone();
                                let after = fold_boundaries
                                    .map(|b| b.after_close)
                                    .unwrap_or_else(|| {
                                        info.closing_delimiter_start.unwrap_or(0) + 1
                                    });
                                move |event, window, cx| {
                                    state.update(cx, |state, cx| {
                                        state.on_mouse_down_at_offset(&event, after, window, cx);
                                    });
                                    window.prevent_default();
                                    cx.stop_propagation();
                                }
                            })
                            .into_any_element();
                        let closing_size = closing_element.layout_as_root(
                            size(
                                gpui::AvailableSpace::MaxContent,
                                gpui::AvailableSpace::Definite(line_height),
                            ),
                            window,
                            cx,
                        );
                        closing_element.prepaint_at(point(closing_x, placeholder_y), window, cx);
                        let mut folded_line_end_x = closing_x + closing_size.width;

                        let preview_overlap = px(1.);
                        let preview_background_x = placeholder_x - preview_overlap;
                        let preview_background_width =
                            summary_size.width + closing_size.width + preview_overlap;
                        let mut preview_background = gpui::div()
                            .w(preview_background_width)
                            .h(line_height)
                            .bg(selected_bg)
                            .into_any_element();
                        let _ = preview_background.layout_as_root(
                            size(
                                gpui::AvailableSpace::Definite(preview_background_width),
                                gpui::AvailableSpace::Definite(line_height),
                            ),
                            window,
                            cx,
                        );
                        preview_background.prepaint_at(
                            point(preview_background_x, placeholder_y),
                            window,
                            cx,
                        );
                        icon_layout.placeholders.push(preview_background);
                        icon_layout.placeholders.push(summary_element);
                        icon_layout.placeholders.push(closing_element);

                        if let Some(boundaries) = fold_boundaries {
                            fold_selection_targets.push(super::state::FoldSelectionTarget {
                                bounds: Bounds::new(
                                    point(placeholder_x, placeholder_y),
                                    size(summary_size.width, line_height),
                                ),
                                midpoint_x: placeholder_x + summary_size.width.half(),
                                before_offset: boundaries.before_open,
                                after_offset: boundaries.after_close,
                                after_x: folded_line_end_x,
                            });
                            fold_selection_targets.push(super::state::FoldSelectionTarget {
                                bounds: Bounds::new(point(closing_x, placeholder_y), closing_size),
                                midpoint_x: closing_x,
                                before_offset: boundaries.after_close,
                                after_offset: boundaries.after_close,
                                after_x: folded_line_end_x,
                            });
                        }

                        if let Some((trailing_start, trailing_end)) = info.trailing_range {
                            let suffix_x = closing_x + closing_size.width;
                            let click_midpoint = Rc::new(std::cell::Cell::new(suffix_x));
                            let midpoint_for_mouse = click_midpoint.clone();
                            let state = self.state.clone();
                            let before_suffix = info
                                .closing_delimiter_start
                                .map(|start| start + 1)
                                .unwrap_or(trailing_start);
                            let mut suffix_text = gpui::div()
                                .bg(if info.trailing_is_selected {
                                    selection_bg
                                } else {
                                    gpui::Hsla::default()
                                })
                                .child(info.trailing_text.clone())
                                .into_any_element();
                            let suffix_text_size = suffix_text.layout_as_root(
                                size(
                                    gpui::AvailableSpace::MaxContent,
                                    gpui::AvailableSpace::Definite(line_height),
                                ),
                                window,
                                cx,
                            );
                            click_midpoint.set(suffix_x + suffix_text_size.width / 2.);
                            folded_line_end_x = suffix_x + suffix_text_size.width;
                            suffix_text.prepaint_at(point(suffix_x, placeholder_y), window, cx);
                            icon_layout.placeholders.push(suffix_text);

                            let text_right = if last_layout.gutter_side.is_right() {
                                viewport_right
                            } else {
                                bounds.right()
                            };
                            let suffix_hit_width =
                                (text_right - suffix_x).max(suffix_text_size.width);
                            let mut suffix_hitbox = gpui::div()
                                .w(suffix_hit_width)
                                .h(line_height)
                                .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                                    let offset = if event.position.x < midpoint_for_mouse.get() {
                                        before_suffix
                                    } else {
                                        trailing_end
                                    };
                                    state.update(cx, |state, cx| {
                                        state.on_mouse_down_at_offset(&event, offset, window, cx);
                                    });
                                    window.prevent_default();
                                    cx.stop_propagation();
                                })
                                .into_any_element();
                            let suffix_hit_size = suffix_hitbox.layout_as_root(
                                size(
                                    gpui::AvailableSpace::MaxContent,
                                    gpui::AvailableSpace::Definite(line_height),
                                ),
                                window,
                                cx,
                            );
                            fold_selection_targets.push(super::state::FoldSelectionTarget {
                                bounds: Bounds::new(
                                    point(suffix_x, placeholder_y),
                                    suffix_hit_size,
                                ),
                                midpoint_x: click_midpoint.get(),
                                before_offset: before_suffix,
                                after_offset: trailing_end,
                                after_x: folded_line_end_x,
                            });
                            suffix_hitbox.prepaint_at(point(suffix_x, placeholder_y), window, cx);
                            icon_layout.placeholders.push(suffix_hitbox);
                        } else if let (Some(boundaries), Some(line_end)) =
                            (fold_boundaries, fold_line_end)
                        {
                            let after_close_x = closing_x + closing_size.width;
                            let text_right = if last_layout.gutter_side.is_right() {
                                viewport_right
                            } else {
                                bounds.right()
                            };
                            let remaining_width = (text_right - after_close_x).max(px(0.));
                            if remaining_width > px(0.) {
                                fold_selection_targets.push(super::state::FoldSelectionTarget {
                                    bounds: Bounds::new(
                                        point(after_close_x, placeholder_y),
                                        size(remaining_width, line_height),
                                    ),
                                    midpoint_x: after_close_x,
                                    before_offset: boundaries.after_close,
                                    after_offset: line_end,
                                    after_x: after_close_x,
                                });
                            }
                        }

                        if info.newline_is_selected {
                            let extension_x = folded_line_end_x - px(0.5);
                            let extension_width = (viewport_right - extension_x).max(px(0.));
                            if extension_width > px(0.) {
                                let mut newline_fill = gpui::div()
                                    .w(extension_width)
                                    .h(line_height)
                                    .bg(selection_bg)
                                    .into_any_element();
                                let _ = newline_fill.layout_as_root(
                                    size(
                                        gpui::AvailableSpace::Definite(extension_width),
                                        gpui::AvailableSpace::Definite(line_height),
                                    ),
                                    window,
                                    cx,
                                );
                                newline_fill.prepaint_at(
                                    point(extension_x, placeholder_y),
                                    window,
                                    cx,
                                );
                                icon_layout.placeholders.push(newline_fill);
                            }
                        }
                    }
                }
            }
        }

        self.state.update(cx, |state, _| {
            state.fold_selection_targets = fold_selection_targets
        });

        icon_layout
    }

    /// The background of each folded line and the placeholder right after
    /// its text, as set with `set_fold_background` and
    /// `set_fold_placeholder_renderer`. Rows below `ghost_rows.0` move down by the
    /// inline completion's ghost lines, `ghost_rows.1` tall, as the text does.
    fn layout_folded_lines(
        &self,
        original_x: Pixels,
        bounds: &Bounds<Pixels>,
        last_layout: &LastLayout,
        ghost_rows: Option<(usize, Pixels)>,
        window: &mut Window,
        cx: &mut App,
    ) -> FoldedLines {
        let mut folded_lines = FoldedLines::default();
        let line_height = last_layout.line_height;
        let (background, render, folded) = {
            let state = self.state.read(cx);
            if !state.mode.is_folding()
                || state.fold_background.is_none() && state.fold_placeholder_renderer.is_none()
            {
                return folded_lines;
            }

            // Each folded line on screen, the top of its first row, how many
            // rows it wraps to, and where its text ends.
            let mut folded = Vec::new();
            let mut offset_y = last_layout.visible_top;
            for (ix, (line, &buffer_line)) in last_layout
                .lines
                .iter()
                .zip(last_layout.visible_buffer_lines.iter())
                .enumerate()
            {
                let (spacer_above, spacer_below) = last_layout.spacers(ix);
                offset_y += spacer_above;
                let rows = line.wrapped_lines.len();
                if state.display_map.is_folded_at(buffer_line)
                    && let Some(last) = line.wrapped_lines.last()
                {
                    let end = line.row_x(rows - 1, last_layout.content_width) + last.width;
                    folded.push((buffer_line, offset_y, rows, end));
                }
                offset_y += rows * line_height;
                if let Some((row, height)) = ghost_rows
                    && row == buffer_line
                {
                    offset_y += height;
                }
                offset_y += spacer_below;
            }
            (
                state.fold_background,
                state.fold_placeholder_renderer.clone(),
                folded,
            )
        };

        let origin = bounds.origin + point(last_layout.text_origin_x, px(0.));
        for (buffer_line, top, rows, end) in folded {
            if let Some(color) = background {
                let bounds = Bounds::new(
                    point(original_x, bounds.origin.y + top),
                    size(bounds.size.width, rows * line_height),
                );
                folded_lines.backgrounds.push(fill(bounds, color));
            }
            let Some(render) = render.as_ref() else {
                continue;
            };
            // Centered on the row, but only the placeholder itself takes the
            // pointer and the click.
            let unfold = gpui::div()
                .id(("fold-placeholder", buffer_line))
                .cursor_pointer()
                .child(render(buffer_line))
                .on_mouse_down(MouseButton::Left, {
                    let state = self.state.clone();
                    move |_, _: &mut Window, cx: &mut App| {
                        cx.stop_propagation();
                        state.update(cx, |state, cx| {
                            state.display_map.set_folded(buffer_line, false);
                            cx.notify();
                        });
                    }
                })
                .track_unfocused_cursor();
            let mut placeholder = gpui::div()
                .h(line_height)
                .flex()
                .items_center()
                .child(unfold)
                .into_any_element();
            placeholder.prepaint_as_root(
                origin + point(end, top + (rows - 1) * line_height),
                size(gpui::AvailableSpace::MinContent, line_height.into()),
                window,
                cx,
            );
            folded_lines.placeholders.push(placeholder);
        }
        folded_lines
    }

    /// Ask the spacer provider for the spacers of every line, when the rows have
    /// moved since it was last asked or it was told to be asked again.
    ///
    /// The provider is asked outside of any update of the state, so it may read
    /// this editor as well as others.
    fn ask_for_spacers(&self, cx: &mut App) {
        let (provider, lines, version) = {
            let state = self.state.read(cx);
            let version = state.display_map.rows_version();
            if state.spacers_asked == Some(version) {
                return;
            }
            (
                state.extras.spacer_provider(),
                0..state.display_map.buffer_line_count(),
                version,
            )
        };
        let spacers = provider
            .map(|provider| provider.spacers(lines, cx))
            .unwrap_or_default();
        self.state.update(cx, |state, _| {
            state.display_map.set_spacers(spacers);
            state.spacers_asked = Some(version);
        });
    }

    /// Layout line decoration backgrounds and gutter icons for the visible rows.
    ///
    /// Gutter icons are only laid out while their column has a width.
    fn layout_line_decorations(
        &self,
        origin_x: Pixels,
        bounds: &Bounds<Pixels>,
        last_layout: &LastLayout,
        cx: &App,
    ) -> LineDecorationLayout {
        let (Some(&first), Some(&last)) = (
            last_layout.visible_buffer_lines.first(),
            last_layout.visible_buffer_lines.last(),
        ) else {
            return LineDecorationLayout::default();
        };
        let state = self.state.read(cx);
        let decorations = state.extras.line_decorations(first..last + 1, cx);
        if decorations.is_empty() {
            return LineDecorationLayout::default();
        }

        let line_height = last_layout.line_height;
        let rows: Vec<_> = last_layout.row_extents().collect();
        let icon_size = line_height * GUTTER_ICON_SIZE;
        let icon_x = origin_x + gutter_icon_x(last_layout, state.mode.is_folding(), icon_size);

        let mut layout = LineDecorationLayout::default();
        for decoration in &decorations {
            let Ok(ix) = last_layout
                .visible_buffer_lines
                .binary_search(&decoration.row())
            else {
                continue;
            };
            let Some(&(top, height)) = rows.get(ix) else {
                continue;
            };
            if let Some(color) = decoration.background() {
                layout.backgrounds.push((top, height, color));
            }
            if let Some((icon, color)) = decoration.gutter_icon()
                && last_layout.gutter_icon_width > px(0.)
            {
                let origin = point(
                    icon_x,
                    bounds.origin.y + top + (line_height - icon_size).half(),
                );
                let bounds = Bounds::new(origin, size(icon_size, icon_size));
                layout.icons.push((bounds, icon.clone(), color));
            }
        }
        layout
    }

    /// Paint fold icons using prepaint hitboxes.
    ///
    /// This handles:
    /// - Rendering fold icons (chevron-right for folded, chevron-down for expanded)
    /// - Mouse click handling to toggle fold state
    /// - Cursor style changes on hover
    /// - Only show icon on hover or for current line
    fn paint_fold_icons(
        &mut self,
        fold_icon_layout: &mut FoldIconLayout,
        current_row: Option<usize>,
        window: &mut Window,
        cx: &mut App,
    ) {
        // The gutter is not text: show the arrow there, as code editors do,
        // rather than the text cursor of the editor around it.
        window.set_cursor_style(
            gpui::CursorStyle::Arrow,
            &fold_icon_layout.line_number_hitbox,
        );
        crate::register_unfocused_cursor(
            gpui::CursorStyle::Arrow,
            &fold_icon_layout.line_number_hitbox,
            window,
        );
        let is_hovered = fold_icon_layout.line_number_hitbox.is_hovered(window);
        if !fold_icon_layout.icons.is_empty() {
            // Mouse moves do not repaint the editor, so repaint when the pointer
            // enters or leaves the gutter to show or hide the hover chevrons.
            let hitbox = fold_icon_layout.line_number_hitbox.clone();
            let entity_id = self.state.entity_id();
            window.on_mouse_event(move |_: &MouseMoveEvent, phase, window, cx| {
                if phase.bubble() && hitbox.is_hovered(window) != is_hovered {
                    cx.notify(entity_id);
                }
            });
        }
        for (display_row, is_folded, icon) in fold_icon_layout.icons.iter_mut() {
            let is_current_line = current_row == Some(*display_row);

            if !is_hovered && !is_current_line && !*is_folded {
                continue;
            }

            icon.paint(window, cx);
        }
    }

    fn token_element(
        &self,
        token: &super::InlineTokenContext,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        use gpui::{
            InteractiveElement as _, StatefulInteractiveElement as _, prelude::FluentBuilder as _,
        };
        let presentation = self.state.read(cx).token_presentation.clone();
        let child = presentation.render(token, window, cx);
        // Preserve interaction state only for the same token occurrence and
        // hover eligibility. Replacements and re-enabling start fresh.
        let start = token.range().start;
        let down_state = self.state.clone();
        let click_state = self.state.clone();
        let move_state = self.state.clone();
        let hover_state = self.state.clone();
        let hover_token = token.token().clone();
        let disabled = token.is_disabled();
        let hover_enabled = presentation.has_hover_listener() && !disabled;
        let id = gpui::ElementId::from(("inline-token", start));
        let id = gpui::ElementId::from((id, token.token().id().clone()));
        let id = gpui::ElementId::from((id, token.token().text().clone()));
        let id = gpui::ElementId::from((id, token.token().label().clone()));
        let id = gpui::ElementId::from((
            id,
            gpui::SharedString::from(if hover_enabled {
                "hover-enabled"
            } else {
                "hover-disabled"
            }),
        ));
        let accessible = presentation.has_listener() && !disabled;
        let accessible_state = self.state.clone();
        gpui::div()
            .id(id)
            .flex()
            .items_center()
            .h(token.line_height())
            .max_w(token.available_width())
            .overflow_hidden()
            // A token is an object, not text: the arrow, never the I-beam.
            .cursor_default()
            .when(accessible, |this| {
                this.role(gpui::Role::Button)
                    .aria_label(token.token().label().clone())
                    .on_a11y_action(gpui::AccessibleAction::Click, move |_, window, cx| {
                        let state = accessible_state.read(cx);
                        let activation = state
                            .token_spans()
                            .iter()
                            .find(|s| s.range().start == start)
                            .and_then(|span| {
                                state.range_to_bounds(&span.range()).and_then(|bounds| {
                                    state.token_activation(
                                        start,
                                        bounds,
                                        gpui::ClickEvent::Keyboard(gpui::KeyboardClickEvent {
                                            bounds,
                                            ..Default::default()
                                        }),
                                    )
                                })
                            });
                        if let Some((listener, event)) = activation {
                            listener(&event, window, cx);
                        }
                    })
            })
            .capture_any_mouse_down(move |_, window, cx| {
                if disabled {
                    window.prevent_default();
                    cx.stop_propagation();
                }
            })
            .capture_any_mouse_up(move |_, window, cx| {
                if disabled {
                    window.prevent_default();
                    cx.stop_propagation();
                }
            })
            .capture_key_down(move |_, _, cx| {
                if disabled {
                    cx.stop_propagation();
                }
            })
            .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                if window.default_prevented() {
                    return;
                }
                down_state.update(cx, |state, cx| {
                    state.pressed_token = None;
                    if event.click_count == 2 {
                        if let Some(span) = state
                            .token_spans()
                            .iter()
                            .find(|s| s.range().start == start)
                        {
                            state.set_selected_range(span.range(), cx);
                            state.focus(window, cx);
                            window.prevent_default();
                        }
                    } else if event.click_count == 1
                        && !event.modifiers.shift
                        && !event.modifiers.alt
                    {
                        state.pressed_token =
                            Some((start, state.document_revision, event.position));
                    }
                });
            })
            .on_mouse_move(move |event, _, cx| {
                move_state.update(cx, |state, _| {
                    if state.pressed_token.as_ref().is_some_and(|(_, _, p)| {
                        (event.position.x - p.x).abs() + (event.position.y - p.y).abs() > px(4.)
                    }) {
                        state.pressed_token = None;
                    }
                });
            })
            .on_click(move |event, window, cx| {
                let activation = click_state.update(cx, |state, cx| {
                    let (pressed, revision, _) = state.pressed_token.take()?;
                    if pressed != start || revision != state.document_revision {
                        return None;
                    }
                    if event.modifiers().shift || event.modifiers().alt {
                        return None;
                    }
                    let span = state
                        .token_spans()
                        .iter()
                        .find(|s| s.range().start == start)?
                        .clone();
                    // A click selects the whole token; opening it is the
                    // listener's decision.
                    state.set_selected_range(span.range(), cx);
                    let bounds = state.range_to_bounds(&span.range())?;
                    state.token_activation(start, bounds, event.clone())
                });
                if let Some((listener, event)) = activation {
                    listener(&event, window, cx);
                }
            })
            .on_hover(move |hovered, window, cx| {
                // Hover never selects or edits; it only reports presence so the
                // application can show a tooltip or run custom logic.
                let hovered = *hovered;
                let activation = hover_state.update(cx, |state, _| {
                    // Anchor to the real laid-out token rect, not the
                    // range-to-bounds guess: a token at a soft-wrap boundary
                    // would otherwise report a zero/negative width or a
                    // two-row height.
                    let bounds = if hovered {
                        state.token_bounds.get(&start).copied()?
                    } else {
                        // Exits use entry geometry even if an earlier callback
                        // removed the token and its current bounds.
                        Bounds::default()
                    };
                    state.token_hover(start, bounds, hovered, Some(&hover_token))
                });
                if let Some((listener, event)) = activation {
                    listener(&event, window, cx);
                }
            })
            .child(child)
            .track_unfocused_cursor()
            .into_any_element()
    }

    fn measure_tokens(
        &self,
        width: Pixels,
        line_height: Pixels,
        viewport: Pixels,
        window: &mut Window,
        cx: &mut App,
    ) -> std::collections::HashMap<usize, (AnyElement, Size<Pixels>)> {
        let style = window.text_style();
        let state = self.state.read(cx);
        let key = (
            style.font(),
            style.font_size.to_pixels(window.rem_size()),
            width,
            line_height,
            state.is_single_line() || !state.soft_wrap,
        );
        if !state.tokens_visible() {
            if state.token_layout_cache.is_none() {
                let mut exit = self.state.update(cx, |state, _| {
                    state.token_bounds.clear();
                    state.reconcile_token_hover()
                });
                while let Some((listener, event)) = exit {
                    listener(&event, window, cx);
                    exit = self
                        .state
                        .update(cx, |state, _| state.reconcile_token_hover());
                }
                return Default::default();
            }
            self.state.update(cx, |state, cx| {
                state.display_map.set_inline_metrics(Rc::from([]), cx)
            });
            let mut exit = self.state.update(cx, |state, _| {
                state.token_bounds.clear();
                state.reconcile_token_hover()
            });
            while let Some((listener, event)) = exit {
                listener(&event, window, cx);
                exit = self
                    .state
                    .update(cx, |state, _| state.reconcile_token_hover());
            }
            return Default::default();
        }
        let revision = state.document_revision;
        let cache = state.token_layout_cache.as_ref();
        let all = cache.is_none_or(|cache| {
            cache.key.as_ref() != Some(&key)
                || cache.revision != revision
                || state
                    .token_spans()
                    .iter()
                    .any(|span| !cache.widths.contains_key(span.token()))
        });
        let scroll_y = state
            .deferred_scroll_y_f64
            .unwrap_or_else(|| state.effective_scroll_y_f64());
        let (visible, _, _, _, _) =
            self.calculate_visible_range(state, line_height, viewport, scroll_y);
        let start = state.text.line_start_offset(visible.start);
        let end = state.text.line_end_offset(visible.end.saturating_sub(1));
        let spans = state.token_spans();
        let first = if all {
            0
        } else {
            spans.partition_point(|s| s.range().end <= start)
        };
        let contexts: Vec<_> = spans[first..]
            .iter()
            .take_while(|s| all || s.range().start <= end)
            .filter(|span| {
                let range = span.range();
                (range.start <= end && range.end >= start)
                    || cache.is_none_or(|cache| {
                        cache.key.as_ref() != Some(&key) || !cache.widths.contains_key(span.token())
                    })
            })
            .map(|span| state.token_context(span, line_height, width))
            .collect();
        let mut elements = std::collections::HashMap::new();
        let mut measured = Vec::new();
        for token in contexts {
            let mut element = self.token_element(&token, window, cx);
            let size = element.layout_as_root(
                size(
                    gpui::AvailableSpace::MaxContent,
                    gpui::AvailableSpace::Definite(line_height),
                ),
                window,
                cx,
            );
            measured.push((token.token().clone(), size.width.min(width).max(px(1.))));
            elements.insert(token.range().start, (element, size));
        }
        self.state.update(cx, |state, cx| {
            let mut cache = state.token_layout_cache.take().unwrap_or_default();
            let mut changed = cache.key.as_ref() != Some(&key) || cache.revision != revision;
            if cache.key.as_ref() != Some(&key) {
                cache.widths.clear();
            }
            for (token, width) in measured {
                changed |= cache.widths.get(&token) != Some(&width);
                cache.widths.insert(token, width);
            }
            cache.key = Some(key);
            if changed {
                let spans = state.token_spans();
                let tokens: std::collections::HashSet<_> =
                    spans.iter().map(|s| s.token()).collect();
                cache.widths.retain(|token, _| tokens.contains(token));
                cache.metrics = spans
                    .iter()
                    .filter_map(|span| {
                        cache
                            .widths
                            .get(span.token())
                            .map(|width| (span.range(), *width))
                    })
                    .collect();
                cache.revision = revision;
                if state.is_single_line() || !state.soft_wrap {
                    let mut rows: Vec<_> = spans
                        .iter()
                        .map(|s| state.text.offset_to_point(s.range().start).row)
                        .collect();
                    rows.push(state.display_map.longest_row());
                    rows.sort_unstable();
                    rows.dedup();
                    cache.unwrapped_width = rows
                        .into_iter()
                        .map(|row| {
                            let start = state.text.line_start_offset(row);
                            let text = state.text.slice_line(row).to_string();
                            let mut offset = 0;
                            let mut width = px(0.);
                            let first = spans.partition_point(|s| s.range().end <= start);
                            for span in spans[first..]
                                .iter()
                                .take_while(|s| s.range().start < start + text.len())
                            {
                                let local = span.range().start - start..span.range().end - start;
                                let part = &text[offset..local.start];
                                width += window
                                    .text_system()
                                    .shape_line(
                                        part.to_owned().into(),
                                        style.font_size.to_pixels(window.rem_size()),
                                        &[style.to_run(part.len())],
                                        None,
                                    )
                                    .width;
                                width +=
                                    cache.widths.get(span.token()).copied().unwrap_or_default();
                                offset = local.end;
                            }
                            let part = &text[offset..];
                            width
                                + window
                                    .text_system()
                                    .shape_line(
                                        part.to_owned().into(),
                                        style.font_size.to_pixels(window.rem_size()),
                                        &[style.to_run(part.len())],
                                        None,
                                    )
                                    .width
                        })
                        .max()
                        .unwrap_or_default();
                }
            }
            let metrics = cache.metrics.clone();
            state.token_layout_cache = Some(cache);
            state.display_map.set_inline_metrics(metrics, cx);
            if state.mode.is_auto_grow() {
                let rows = state.mode.rows();
                state.mode.update_auto_grow(&state.display_map);
                if state.mode.rows() != rows {
                    cx.notify();
                }
            }
        });
        elements
    }

    fn layout_token_lines(
        state: &InputBaseState<M>,
        last_layout: &LastLayout,
        font_size: Pixels,
        runs: &[TextRun],
        window: &mut Window,
    ) -> Vec<LineLayout> {
        use crate::input::display_map::{InlineFragment, InputLine};
        let spans = state.token_spans();
        let cache = state
            .token_layout_cache
            .as_ref()
            .expect("tokens measured before shaping");
        let mut run_offset = 0;
        last_layout
            .visible_buffer_lines
            .iter()
            .map(|&row| {
                let line_start = state.text.line_start_offset(row);
                let text: String = state.text.slice_line(row).into();
                let ranges = if state.is_single_line() {
                    smallvec::smallvec![0..text.len()]
                } else {
                    state
                        .display_map
                        .line(row)
                        .expect("prepared line")
                        .wrapped_lines
                        .clone()
                };
                let mut lines: SmallVec<[InputLine; 1]> = SmallVec::new();
                for range in ranges {
                    let mut fragments = Vec::new();
                    let mut offset = range.start;
                    let mut x = px(0.);
                    let first =
                        spans.partition_point(|s| s.range().end <= line_start + range.start);
                    for span in spans[first..]
                        .iter()
                        .take_while(|s| s.range().start < line_start + range.end)
                    {
                        let local = span.range().start - line_start..span.range().end - line_start;
                        if offset < local.start {
                            let part = offset..local.start;
                            let shaped = window.text_system().shape_line(
                                text[part.clone()].to_owned().into(),
                                font_size,
                                &runs_for_range(runs, run_offset, &part),
                                None,
                            );
                            let width = shaped.width;
                            fragments.push(InlineFragment {
                                range: part.start - range.start..part.end - range.start,
                                x,
                                width,
                                text: Some(shaped),
                                cells: None,
                                caret_before: false,
                            });
                            x += width;
                        }
                        let width = cache.widths.get(span.token()).copied().unwrap_or_default();
                        fragments.push(InlineFragment {
                            range: local.start - range.start..local.end - range.start,
                            x,
                            width,
                            text: None,
                            cells: None,
                            caret_before: false,
                        });
                        x += width;
                        offset = local.end;
                    }
                    if offset < range.end {
                        let part = offset..range.end;
                        let shaped = window.text_system().shape_line(
                            text[part.clone()].to_owned().into(),
                            font_size,
                            &runs_for_range(runs, run_offset, &part),
                            None,
                        );
                        let width = shaped.width;
                        fragments.push(InlineFragment {
                            range: part.start - range.start..part.end - range.start,
                            x,
                            width,
                            text: Some(shaped),
                            cells: None,
                            caret_before: false,
                        });
                    }
                    lines.push(InputLine::inline(text[range].to_owned().into(), fragments));
                }
                let indent = state.display_map.line(row).map_or(0, |line| line.indent);
                let wrap_indent = if indent > 0 && lines.len() > 1 {
                    let bytes = text
                        .char_indices()
                        .nth(indent as usize)
                        .map_or(text.len(), |(ix, _)| ix);
                    lines[0].x_for_index(bytes)
                } else {
                    px(0.)
                };
                run_offset += text.len() + 1;
                LineLayout::new()
                    .inline_lines(lines)
                    .wrap_indent(wrap_indent)
            })
            .collect()
    }

    /// Asks the scroll containers around a focused input to bring it into
    /// view, once when it gains focus and again whenever the fully visible
    /// part of the window changes, so manual scrolling in between is left
    /// alone. Ancestors must support autoscroll requests; inset-only keyboard
    /// avoidance additionally requires the ancestor to use the fully visible
    /// viewport for its scrolling bounds and scroll range. Stock GPUI's List
    /// uses layout bounds and does not avoid inset-only occlusion.
    ///
    /// A single-line input asks for all of itself. A taller one asks for the
    /// line with the caret, or its top part when it has no caret.
    fn request_reveal(
        &self,
        input_bounds: Bounds<Pixels>,
        cursor_infos: &[CursorRenderInfo],
        _cursor_scroll_offset: Point<Pixels>,
        line_height: Pixels,
        window: &mut Window,
        cx: &mut App,
    ) {
        /// Room left around the request for the field's padding and border.
        const REVEAL_MARGIN: Pixels = px(8.);
        /// How much of a caretless multi-line input is revealed.
        const REVEAL_MAX_HEIGHT: Pixels = px(120.);

        let focused = self.state.read(cx).focus_handle.is_focused(window);
        let viewport = window.fully_visible_bounds();
        let reveal = self.state.update(cx, |state, _| {
            let target = focused.then_some(viewport);
            let changed = state.revealed_viewport != target;
            state.revealed_viewport = target;
            focused && changed
        });
        if !reveal || input_bounds.size.height <= px(0.) {
            return;
        }

        let (top, height) = if !self.state.read(cx).is_multi_line() {
            (input_bounds.top(), input_bounds.size.height)
        } else if let Some(caret) = cursor_infos.iter().find(|info| info.is_active) {
            let top = caret
                .bounds
                .top()
                .clamp(input_bounds.top(), input_bounds.bottom());
            (top, line_height.min(input_bounds.bottom() - top))
        } else {
            (
                input_bounds.top(),
                input_bounds.size.height.min(REVEAL_MAX_HEIGHT),
            )
        };
        let request = Bounds::new(
            point(input_bounds.left(), top),
            size(input_bounds.size.width, height),
        );
        window.request_autoscroll(request.dilate(REVEAL_MARGIN));
    }

    fn prepaint_tokens(
        &self,
        layout: &LastLayout,
        bounds: Bounds<Pixels>,
        mut measured: std::collections::HashMap<usize, (AnyElement, Size<Pixels>)>,
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<AnyElement> {
        let state = self.state.read(cx);
        if !state.tokens_visible() {
            let mut exit = self.state.update(cx, |state, _| {
                state.token_bounds.clear();
                state.reconcile_token_hover()
            });
            while let Some((listener, event)) = exit {
                listener(&event, window, cx);
                exit = self
                    .state
                    .update(cx, |state, _| state.reconcile_token_hover());
            }
            return vec![];
        }
        let width = state
            .token_layout_cache
            .as_ref()
            .and_then(|c| c.key.as_ref())
            .map_or(bounds.size.width, |k| k.2);
        let mut placements = Vec::new();
        let mut y = layout.visible_top;
        for (ix, &row) in layout.visible_buffer_lines.iter().enumerate() {
            let (spacer_above, spacer_below) = layout.spacers(ix);
            y += spacer_above;
            let start = state.text.line_start_offset(row);
            let end = state.text.line_end_offset(row);
            let spans = state.token_spans();
            let first = spans.partition_point(|s| s.range().end <= start);
            for span in spans[first..].iter().take_while(|s| s.range().start < end) {
                if let Some(position) =
                    layout.lines[ix].position_for_index(span.range().start - start, layout, false)
                {
                    placements.push((
                        state.token_context(span, layout.line_height, width),
                        bounds.origin + position + point(layout.text_origin_x, y),
                    ));
                }
            }
            y += layout.lines[ix].size(layout.line_height).height + spacer_below;
        }
        let mut out = Vec::new();
        let mut token_bounds = std::collections::HashMap::new();
        for (token, origin) in placements {
            let (mut element, element_size) = match measured.remove(&token.range().start) {
                Some(found) => found,
                None => {
                    let mut element = self.token_element(&token, window, cx);
                    let element_size = element.layout_as_root(
                        size(
                            gpui::AvailableSpace::MaxContent,
                            gpui::AvailableSpace::Definite(layout.line_height),
                        ),
                        window,
                        cx,
                    );
                    (element, element_size)
                }
            };
            element.prepaint_at(origin, window, cx);
            token_bounds.insert(token.range().start, Bounds::new(origin, element_size));
            out.push(element);
        }
        let mut exit = self.state.update(cx, |state, _| {
            state.token_bounds = token_bounds;
            state.reconcile_token_hover()
        });
        while let Some((listener, event)) = exit {
            listener(&event, window, cx);
            exit = self
                .state
                .update(cx, |state, _| state.reconcile_token_hover());
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn layout_lines(
        state: &InputBaseState<M>,
        display_text: &Rope,
        last_layout: &LastLayout,
        shaped_display_rows: Range<usize>,
        text_window: Option<&Range<Pixels>>,
        font_size: Pixels,
        runs: &[TextRun],
        bg_segments: &[(Range<usize>, Hsla)],
        whitespace_indicators: Option<WhitespaceIndicators>,
        window: &mut Window,
    ) -> Vec<LineLayout> {
        let is_single_line = state.is_single_line();
        if state.tokens_visible() {
            return Self::layout_token_lines(state, last_layout, font_size, runs, window);
        }

        let tab_stop = tab_stop_width(
            window.text_system(),
            &window.text_style().font(),
            font_size,
            state.mode.tab_size().tab_size,
        );

        if is_single_line {
            let text: SharedString = display_text.to_string().into();
            let aligned_runs = align_runs_to_char_boundaries(&text, runs);
            let line_runs = aligned_runs.as_deref().unwrap_or(runs);
            let mut shaped_line = window
                .text_system()
                .shape_line(text, font_size, line_runs, None);
            expand_tabs(&mut shaped_line, tab_stop);

            let line_layout = LineLayout::new()
                .lines(smallvec::smallvec![shaped_line])
                .with_background(has_background(line_runs))
                .with_whitespaces(whitespace_indicators);
            return vec![line_layout];
        }

        // Empty to use placeholder, the placeholder is not in the wrapper map.
        if state.text.len() == 0 {
            let placeholder_text = display_text.to_string();
            let mut placeholder_lines = SmallVec::new();
            let mut line_has_background = false;

            for (line, line_runs) in placeholder_line_runs(&placeholder_text, runs) {
                let shaped_line = window.text_system().shape_line(
                    line.to_string().into(),
                    font_size,
                    &line_runs,
                    None,
                );
                line_has_background |= has_background(&line_runs);
                placeholder_lines.push(shaped_line);
            }

            // Keep placeholder lines in a single layout to stay parallel with visible_* metadata.
            let line_layout = LineLayout::new()
                .lines(placeholder_lines)
                .with_background(line_has_background)
                .with_whitespaces(whitespace_indicators);
            return vec![line_layout];
        }

        use crate::input::display_map::InputLine;

        let mut lines = Vec::with_capacity(last_layout.visible_buffer_lines.len());
        // run_offset tracks position in the runs vec coordinate space (only visible line bytes).
        // This is separate from the visible_text offset because runs from highlight_lines
        // only cover visible (non-folded) lines.
        let mut run_offset = 0;
        let run_index = RunIndex::new(runs);

        for (vi, &buffer_line) in last_layout.visible_buffer_lines.iter().enumerate() {
            // Shape only the visible window of a long monospace line.
            if let Some(visible) = text_window
                && let Some(line) = Self::layout_windowed_line(
                    state,
                    display_text,
                    last_layout,
                    WindowedLine {
                        visible_index: vi,
                        buffer_line,
                        visible,
                        run_offset,
                    },
                    &run_index,
                    font_size,
                    bg_segments,
                    whitespace_indicators.clone(),
                    window,
                )
            {
                // +1 for the `\n`
                run_offset += line.len() + 1;
                lines.push(line);
                continue;
            }
            let line_text: String = display_text.slice_line(buffer_line).into();
            let line_item = state
                .display_map
                .line(buffer_line)
                .expect("line should exists in wrapper");

            debug_assert_eq!(line_item.len(), line_text.len());

            let mut wrapped_lines: SmallVec<[InputLine; 1]> = SmallVec::with_capacity(1);
            let mut line_has_background = false;
            // One logical line can wrap into far more rows than the viewport shows. Rows away
            // from it keep their length unshaped, so offsets and row positions stay exact. The
            // first row is always shaped: continuation rows are indented by its glyphs.
            let first_display_row = state
                .display_map
                .buffer_line_to_display_row_range(buffer_line)
                .map(|rows| rows.start);

            for (row, range) in line_item.wrapped_lines.iter().enumerate() {
                let near_viewport = row == 0
                    || first_display_row
                        .is_none_or(|first| shaped_display_rows.contains(&(first + row)));
                if !near_viewport {
                    wrapped_lines.push(InputLine::unshaped(range.len()));
                    continue;
                }
                let line_runs = run_index.runs_for_range(run_offset, range);
                let line_runs = if bg_segments.is_empty() {
                    line_runs
                } else {
                    split_runs_by_bg_segments(
                        last_layout.visible_line_byte_offsets[vi] + (range.start),
                        &line_runs,
                        bg_segments,
                    )
                };

                let sub_line: SharedString = line_text[range.clone()].to_string().into();
                let line_runs =
                    align_runs_to_char_boundaries(&sub_line, &line_runs).unwrap_or(line_runs);
                let mut shaped_line = window
                    .text_system()
                    .shape_line(sub_line, font_size, &line_runs, None);
                expand_tabs(&mut shaped_line, tab_stop);

                line_has_background |= has_background(&line_runs);
                wrapped_lines.push(InputLine::from(shaped_line));
            }

            // Use the first visual line's indentation width for continuation lines.
            let wrap_indent = if line_item.indent > 0 && wrapped_lines.len() > 1 {
                let indent_byte_len = line_text
                    .char_indices()
                    .nth(line_item.indent as usize)
                    .map(|(ix, _)| ix)
                    .unwrap_or(line_text.len());
                wrapped_lines[0].x_for_index(indent_byte_len)
            } else {
                px(0.)
            };

            let line_layout = LineLayout::new()
                .inline_lines(wrapped_lines)
                .wrap_indent(wrap_indent)
                .with_background(line_has_background)
                .with_whitespaces(whitespace_indicators.clone());
            lines.push(line_layout);

            // +1 for the `\n`
            run_offset += line_text.len() + 1;
        }

        lines
    }

    /// Lay out a long line whose characters are all one monospace cell by shaping
    /// only the columns around the visible text x range. Returns `None` (full shaping) for short,
    /// wrapped, or ineligible lines.
    #[allow(clippy::too_many_arguments)]
    fn layout_windowed_line(
        state: &InputBaseState<M>,
        display_text: &Rope,
        last_layout: &LastLayout,
        line: WindowedLine<'_>,
        run_index: &RunIndex<'_>,
        font_size: Pixels,
        bg_segments: &[(Range<usize>, Hsla)],
        whitespace_indicators: Option<WhitespaceIndicators>,
        window: &mut Window,
    ) -> Option<LineLayout> {
        use crate::input::display_map::InputLine;

        let slice = display_text.slice_line(line.buffer_line);
        if slice.len() < WINDOWED_LINE_MIN_BYTES {
            return None;
        }
        let line_item = state.display_map.line(line.buffer_line)?;
        if line_item.wrapped_lines.len() != 1 {
            return None;
        }
        let cells = state.long_lines.borrow_mut().index(
            line.buffer_line,
            slice,
            state.document_revision,
            window,
        )?;
        let advance = cells.x_for_column(1);
        let columns = window_columns(line.visible, advance, cells.columns());
        let range = cells.byte_for_column(columns.start)..cells.byte_for_column(columns.end);

        let line_runs = run_index.runs_for_range(line.run_offset, &range);
        let line_runs = if bg_segments.is_empty() {
            line_runs
        } else {
            split_runs_by_bg_segments(
                last_layout.visible_line_byte_offsets[line.visible_index] + range.start,
                &line_runs,
                bg_segments,
            )
        };
        let sub_line: SharedString = cells.text()[range.clone()].to_string().into();
        let line_runs = align_runs_to_char_boundaries(&sub_line, &line_runs).unwrap_or(line_runs);
        let shaped = window
            .text_system()
            .shape_line(sub_line, font_size, &line_runs, None);
        if !state.long_lines.borrow_mut().check_window(
            line.buffer_line,
            &cells,
            range.clone(),
            &shaped,
        ) {
            return None;
        }
        let has_background = has_background(&line_runs);
        Some(
            LineLayout::new()
                .inline_lines(smallvec::smallvec![InputLine::windowed(
                    cells, range, shaped
                )])
                .with_background(has_background)
                .with_whitespaces(whitespace_indicators),
        )
    }

    /// The text x range visible at horizontal scroll offset `scroll_x`, when
    /// long lines may be shaped one window at a time.
    fn text_window(
        state: &InputBaseState<M>,
        scroll_x: Pixels,
        text_width: Pixels,
        window: &Window,
    ) -> Option<Range<Pixels>> {
        let eligible = state.is_multi_line()
            && !state.soft_wrap
            && !state.masked
            && !state.tokens_visible()
            && state.text_align == TextAlign::Left
            && state.text.len() > 0;
        (eligible && state.long_lines.borrow_mut().advance(window).is_some())
            .then(|| -scroll_x..(-scroll_x + text_width.max(px(0.))))
    }

    /// First usize is the offset of skipped.
    fn highlight_lines(
        &mut self,
        visible_buffer_lines: &[usize],
        _visible_top: Pixels,
        visible_byte_range: Range<usize>,
        cx: &mut App,
    ) -> Option<Vec<(Range<usize>, HighlightStyle)>> {
        let state = self.state.read(cx);
        let text = &state.text;
        let is_multi_line = state.is_multi_line();

        let (mut highlighter, diagnostics) = match &state.mode {
            LayoutMode::CodeEditor {
                highlighter,
                diagnostics,
                ..
            } => (highlighter.borrow_mut(), diagnostics),
            _ => {
                // The words misspelled, under every decoration the app set.
                let style = diagnostic_highlight_style(
                    DiagnosticSeverity::Error,
                    &[],
                    state.editor_style.diagnostics,
                );
                let misspelled: Vec<_> = (state.misspellings_shown(cx).into_iter())
                    .map(|range| crate::input::TextDecoration::new(range, style))
                    .collect();
                return (!state.masked)
                    .then(|| {
                        compose_decoration_collections(
                            Vec::new(),
                            (state.extras.decoration_layers().into_iter())
                                .chain(std::iter::once(&misspelled[..])),
                            visible_byte_range,
                        )
                    })
                    .flatten();
            }
        };
        let Some(highlighter) = highlighter.as_mut() else {
            return (!state.masked)
                .then(|| {
                    compose_decoration_collections(
                        Vec::new(),
                        state.extras.decoration_layers().into_iter(),
                        visible_byte_range,
                    )
                })
                .flatten();
        };

        let mut styles = Vec::with_capacity(visible_buffer_lines.len());
        // Byte ranges of the flushed line groups; the composed styles are
        // clipped to these at the end so the resulting runs cover exactly the
        // visible (non-folded) lines' bytes.
        let mut group_ranges: Vec<Range<usize>> = Vec::new();

        // Helper to flush a contiguous range of lines. These ranges are disjoint,
        // so appending avoids repeatedly cloning and recombining prior styles.
        let mut flush_range =
            |start_line: usize, end_line: usize, skip: bool, styles: &mut Vec<_>| {
                let byte_start = text.line_start_offset(start_line);
                let byte_end = if is_multi_line {
                    // +1 for `\n`
                    text.line_start_offset(end_line + 1)
                } else {
                    text.line_end_offset(end_line)
                };
                let range_styles = if skip {
                    vec![(byte_start..byte_end, HighlightStyle::default())]
                } else {
                    highlighter.styles(
                        &(byte_start..byte_end),
                        state.editor_style.highlight_styles.as_ref(),
                    )
                };

                group_ranges.push(byte_start..byte_end);
                styles.extend(range_styles);
            };

        // Group contiguous visible lines into ranges and call styles() once per range
        let mut visible_iter = visible_buffer_lines.iter().peekable();
        let mut range_start: Option<usize> = None;

        while let Some(&line) = visible_iter.next() {
            // Check if this line is too long for highlighting
            let line_len = text.slice_line(line).len();
            if line_len > MAX_HIGHLIGHT_LINE_LENGTH {
                // Flush any accumulated range first
                if let Some(start) = range_start.take() {
                    flush_range(start, line - 1, false, &mut styles);
                }

                flush_range(line, line, true, &mut styles);
                continue;
            }

            range_start.get_or_insert(line);

            // Check if next line is contiguous, if so keep accumulating
            if visible_iter
                .peek()
                .map(|&&next| next == line + 1)
                .unwrap_or(false)
            {
                continue;
            }

            // Flush the contiguous range
            let start_line = range_start.take().unwrap();
            flush_range(start_line, line, false, &mut styles);
        }

        let diagnostic_styles = diagnostic_highlights(
            diagnostics.range(visible_byte_range.clone()),
            state.editor_style.diagnostics,
        );

        // Range semantic tokens, resolved from the LSP provider's cached
        // result through the active highlight theme so it shares the same
        // colour vocabulary as the tree-sitter path. Empty Vec when no
        // provider is set, so composition leaves the syntax styles unchanged.
        let custom_styles = state.extras.semantic_token_styles(
            text,
            &visible_byte_range,
            state.editor_style.highlight_styles.as_ref(),
        );

        // Compose tree-sitter, semantic, application, then diagnostic styles.
        styles = combine_highlights(styles, custom_styles);
        if !state.masked {
            styles = compose_decoration_collections(
                styles,
                state.extras.decoration_layers().into_iter(),
                visible_byte_range,
            )
            .unwrap_or_default();
        }
        styles = combine_highlights(styles, diagnostic_styles);

        // Some sources reach outside the flushed groups — a diagnostic
        // straddling the viewport edge, or any range inside a folded region —
        // which would inject extra bytes into the runs coordinate space and
        // shift every later run boundary (see `layout_lines`). Clip the
        // composed styles back to the groups.
        styles = clip_styles_to_ranges(styles, &group_ranges);

        Some(styles)
    }
}

/// Layout data for a single caret, produced by [`TextElement::layout_cursors`].
#[derive(Clone, Debug)]
struct CursorRenderInfo {
    bounds: Bounds<Pixels>,
    is_active: bool,
}

pub(super) struct PrepaintState {
    /// The lines of entire lines.
    last_layout: LastLayout,
    token_elements: Vec<AnyElement>,
    /// The lines only contains the visible lines in the viewport, based on `visible_range`.
    ///
    /// Each is the shaped number and the count of soft wrapped rows it spans.
    line_numbers: Option<Vec<(ShapedLine, usize)>>,
    line_number_baseline_offset: Pixels,
    /// Size of the scrollable area by entire lines.
    scroll_size: Size<Pixels>,
    /// Caret bounds for every selection, active flagged.
    cursor_infos: Vec<CursorRenderInfo>,
    #[allow(dead_code)]
    cursor_scroll_offset: Point<Pixels>,
    /// row index (zero based), no wrap, same line as the cursor.
    current_row: Option<usize>,
    active_row: Option<usize>,
    selection_paths: Vec<Path>,
    hover_highlight_path: Option<Path>,
    search_match_paths: Vec<(Path, bool)>,
    document_color_paths: Vec<(Path, Hsla)>,
    range_decoration_fills: Vec<(Path, Hsla)>,
    range_decoration_frames: Vec<(Path, Hsla)>,
    gutter_decorations: Vec<PaintQuad>,
    indent_guides_path: Option<crate::input::indent::IndentGuidePaths>,
    gutter_hitbox: Option<Hitbox>,
    gutter_hover: Option<AnyElement>,
    /// The whole input, for deciding whether a long press started in it.
    hitbox: Hitbox,
    bounds: Bounds<Pixels>,
    /// Fold icon layout data
    fold_icon_layout: FoldIconLayout,
    folded_lines: FoldedLines,
    /// Line decoration layout data
    line_decoration_layout: LineDecorationLayout,
    /// (top, height, color) of the spacer rows that have a background, top
    /// relative to the content origin.
    spacer_backgrounds: Vec<(Pixels, Pixels, Hsla)>,
    // Inline completion rendering data
    /// Shaped ghost lines to paint after cursor row (completion lines 2+)
    ghost_lines: Vec<ShapedLine>,
    /// First line of inline completion (painted after cursor on same line)
    ghost_first_line: Option<ShapedLine>,
    ghost_lines_height: Pixels,
}

impl PrepaintState {
    /// Returns all cursor infos (already resolved into screen-space window coordinates).
    fn cursor_infos_with_scroll(&self) -> Vec<CursorRenderInfo> {
        self.cursor_infos.clone()
    }
}

/// Align a caret to whole device pixels.
///
/// Text positions are fractional, and a one-pixel caret at a fractional x is
/// spread over two device pixels by antialiasing, which draws it faint and
/// thin. Rounding its edges to the device grid keeps every caret crisp.
fn snap_caret_to_device_pixels(bounds: Bounds<Pixels>, scale_factor: f32) -> Bounds<Pixels> {
    let x = (bounds.origin.x * scale_factor).round() / scale_factor;
    let width = (bounds.size.width * scale_factor).round().max(px(1.)) / scale_factor;
    Bounds::new(point(x, bounds.origin.y), size(width, bounds.size.height))
}

/// A debug function to print points as SVG path.
#[allow(unused)]
fn print_points_as_svg_path(
    line_corners: &Vec<gpui::Corners<Pixels>>,
    points: &Vec<Point<Pixels>>,
) {
    for corners in line_corners {
        println!(
            "tl: ({}, {}), tr: ({}, {}), bl: ({}, {}), br: ({}, {})",
            corners.top_left.as_f32() as i32,
            corners.top_left.as_f32() as i32,
            corners.top_right.as_f32() as i32,
            corners.top_right.as_f32() as i32,
            corners.bottom_left.as_f32() as i32,
            corners.bottom_left.as_f32() as i32,
            corners.bottom_right.as_f32() as i32,
            corners.bottom_right.as_f32() as i32,
        );
    }

    if points.len() > 0 {
        println!(
            "M{},{}",
            points[0].x.as_f32() as i32,
            points[0].y.as_f32() as i32
        );
        for p in points.iter().skip(1) {
            println!("L{},{}", p.x.as_f32() as i32, p.y.as_f32() as i32);
        }
    }
}

fn frame_outline_points(corners: &[Corners<Point<Pixels>>]) -> Vec<Point<Pixels>> {
    let rects = corners
        .iter()
        .map(|corners| (corners.top_left, corners.bottom_right))
        .collect::<Vec<_>>();
    let mut points = Vec::with_capacity(rects.len() * 4);
    let first = rects[0];
    let last = rects[rects.len() - 1];
    points.push(first.0);
    points.push(point(first.1.x, first.0.y));
    for pair in rects.windows(2) {
        let current = pair[0];
        let next = pair[1];
        points.push(current.1);
        points.push(point(next.1.x, current.1.y));
        points.push(point(next.1.x, next.1.y));
    }
    if points.last() != Some(&last.1) {
        points.push(last.1);
    }
    points.push(point(last.0.x, last.1.y));
    for pair in rects.windows(2).rev() {
        let current = pair[1];
        let next = pair[0];
        points.push(point(current.0.x, current.0.y));
        points.push(point(next.0.x, current.0.y));
        points.push(point(next.0.x, next.0.y));
    }
    if points.last() != points.first() {
        points.push(points[0]);
    }
    points
}

fn pad_frame_corners(
    corners: &[Corners<Point<Pixels>>],
    horizontal_padding: Pixels,
) -> Vec<Corners<Point<Pixels>>> {
    corners
        .iter()
        .map(|corners| Corners {
            top_left: point(corners.top_left.x - horizontal_padding, corners.top_left.y),
            top_right: point(
                corners.top_right.x + horizontal_padding,
                corners.top_right.y,
            ),
            bottom_left: point(
                corners.bottom_left.x - horizontal_padding,
                corners.bottom_left.y,
            ),
            bottom_right: point(
                corners.bottom_right.x + horizontal_padding,
                corners.bottom_right.y,
            ),
        })
        .collect()
}

fn snap_frame_outline(
    points: &[Point<Pixels>],
    stroke_width: Pixels,
    scale_factor: f32,
) -> (Pixels, Vec<Point<Pixels>>) {
    let physical_width = ((stroke_width.as_f32() * scale_factor).abs() - 0.5)
        .ceil()
        .max(1.);
    let stroke_width = px(physical_width / scale_factor);
    let center_offset = if physical_width % 2. == 0. { 0. } else { 0.5 };
    let snap = |value: Pixels| {
        px(
            ((value.as_f32() * scale_factor - center_offset).round() + center_offset)
                / scale_factor,
        )
    };
    (
        stroke_width,
        points
            .iter()
            .map(|point| point.map(snap))
            .collect::<Vec<_>>(),
    )
}

fn clamp_frame_to_content_mask(
    points: Vec<Point<Pixels>>,
    stroke_width: Pixels,
    content_mask: Bounds<Pixels>,
) -> Vec<Point<Pixels>> {
    let half_width = stroke_width / 2.;
    let min_x = content_mask.left() + half_width;
    let max_x = (content_mask.right() - half_width).max(min_x);
    points
        .into_iter()
        .map(|p| point(p.x.max(min_x).min(max_x), p.y))
        .collect()
}

impl<M: InputModeKind, R: EditorLineNumberRenderer> Element for TextElement<M, R> {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        // A new font re-wraps the text at the same width: an auto-growing
        // field takes the new row count now, before its height is laid out,
        // rather than from a later frame (a notify raised during paint is
        // dropped with the frame's dirty flags).
        if self.state.read(cx).mode.is_auto_grow() {
            let style = window.text_style();
            let font = style.font();
            let text_size = style.font_size.to_pixels(window.rem_size());
            self.state.update(cx, |state, cx| {
                let rows = state.display_map.wrap_row_count();
                state.display_map.set_font(font, text_size, cx);
                if state.display_map.wrap_row_count() != rows {
                    state.mode.update_auto_grow(&state.display_map);
                }
            });
        }

        let state = self.state.read(cx);
        let line_height = window.line_height();

        let mut style = Style::default();
        style.size.width = relative(1.).into();
        if state.is_multi_line() {
            style.flex_grow = 1.0;
            style.size.height = relative(1.).into();
            // At least `rows` tall (auto grow: the content's rows, capped at
            // `max_rows`); a taller parent still fills it.
            let rows = state.mode.max_rows().min(state.mode.rows());
            // Round up to a whole device pixel: taffy snaps lengths to the
            // nearest device pixel, which at fractional scales (e.g. 5/3)
            // would make the box shorter than its rows.
            style.min_size.height =
                ceil_to_device_pixel(rows * line_height, window.scale_factor()).into();
        } else {
            // For single-line inputs, the minimum height should be the line height
            style.size.height = line_height.into();
        };

        if !(state.mode.is_auto_grow() && state.soft_wrap) {
            return (window.request_layout(style, [], cx), ());
        }
        // Auto grow: the rows are only known once the text is wrapped at the
        // width layout gives the field, which a plain node would first learn
        // in prepaint, a frame late. Measured, the field wraps at the offered
        // width and takes its rows in the same layout pass, so it is drawn at
        // its full height in the first frame it is drawn.
        let field = self.state.clone();
        let scale_factor = window.scale_factor();
        let layout_id = window.request_measured_layout(
            style,
            move |known_dimensions, available_space, _, cx| {
                let width = known_dimensions.width.or(match available_space.width {
                    AvailableSpace::Definite(width) => Some(width),
                    _ => None,
                });
                let rows = field.update(cx, |state, cx| {
                    if let Some(width) = width {
                        state.display_map.ensure_text_prepared(&state.text, cx);
                        // No gutter in auto grow; only a left scrollbar's
                        // clearance comes off the width, as in prepaint.
                        let (_, _, reserved) = Self::text_columns(state, px(0.), width, cx);
                        let wrap_width = Self::wrap_width(state, width - reserved);
                        state.display_map.on_layout_changed(wrap_width, cx);
                        state.mode.update_auto_grow(&state.display_map);
                    }
                    state.mode.max_rows().min(state.mode.rows())
                });
                size(
                    width.unwrap_or_default(),
                    ceil_to_device_pixel(rows * line_height, scale_factor),
                )
            },
        );
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let style = window.text_style();
        let font = style.font();
        let text_size = style.font_size.to_pixels(window.rem_size());
        // Past the end of a line there are no glyphs to hit-test against, so a pointer
        // out there is measured in spaces instead.
        let space_width = {
            let font_id = window.text_system().resolve_font(&font);
            window.text_system().layout_width(font_id, text_size, ' ')
        };

        // Text stretched past an end is drawn that far from where it scrolled
        // to, inside the frame that clips it, and springs back over the next
        // frames. Scrolling and everything measured from it stay exact.
        self.state.update(cx, |state, cx| {
            state.display_map.set_font(font, text_size, cx);
            let tab_size = state.mode.tab_size().tab_size;
            state.display_map.set_tab_size(tab_size, cx);
            state.sync_font_spans(cx);
            state.display_map.ensure_text_prepared(&state.text, cx);
        });

        let state = self.state.read(cx);
        let text = state.text.clone();
        let is_empty = text.len() == 0;
        let placeholder = self.placeholder.clone();

        let text_style = window.text_style();
        let disabled = state.disabled;
        let dim = |color: Hsla| if disabled { color.opacity(0.5) } else { color };
        let fg = dim(text_style.color);
        let (display_text, text_color) = if is_empty {
            (
                &Rope::from(placeholder.as_str()),
                dim(state.editor_style.muted_foreground),
            )
        } else if state.masked {
            (
                &Rope::from(MASK_CHAR.to_string().repeat(text.chars().count())),
                fg,
            )
        } else {
            (&text, fg)
        };

        // Wrapping and pointer mapping must share the gutter geometry used for painting.
        let (line_number_width, gutter_gap) =
            self.layout_line_numbers(&state, &text, &text_style, window);
        let line_number_baseline_offset = if state.mode.line_number() {
            self.line_number_renderer
                .resolve_line_number_baseline_offset(&text_style, window)
        } else {
            px(0.)
        };
        let code_left_padding = if state.is_code_editor() {
            CODE_LEFT_PADDING
        } else {
            px(0.)
        };
        let effective_gutter_gap = gutter_gap + code_left_padding;

        let gutter_side = state.gutter_side;
        let (text_origin_x, gutter_origin_x, reserved_width) =
            Self::text_columns(&state, line_number_width, bounds.size.width, cx);
        let text_width = bounds.size.width - reserved_width;

        let mut bounds = bounds;
        let wrap_width = Self::wrap_width(&state, text_width);

        let wrapping_indent = state.wrapping_indent;
        let line_height = window.line_height();
        self.state.update(cx, |state, cx| {
            state.display_map.set_wrapping_indent(wrapping_indent, cx);
        });
        self.wrap_for_frame(wrap_width, line_height, bounds.size.height, window, cx);

        let token_elements = self.measure_tokens(
            (text_width - RIGHT_MARGIN).max(px(1.)),
            line_height,
            bounds.size.height,
            window,
            cx,
        );
        // Spacers move every row below them, so they are placed once the text
        // is wrapped to this width and before anything is laid out by row.
        self.ask_for_spacers(cx);
        if self.state.read(cx).center_cursor_on_next_layout {
            self.state.update(cx, |state, _| {
                state.center_cursor_on_next_layout = false;
                if state.is_single_line() {
                    return;
                }
                let cursor = state.text.offset_to_point(state.cursor());
                let display = state.display_map.buffer_pos_to_display_pos(
                    crate::input::BufferPoint::new(cursor.row, cursor.column),
                );
                let line_height_f64 = f64::from(f32::from(line_height));
                let content_height_f64 =
                    line_height_f64 * state.display_map.display_row_count() as f64;
                let viewport_height_f64 = f64::from(f32::from(bounds.size.height));
                let minimum_f64 = (viewport_height_f64 - content_height_f64).min(0.0);
                let target_y_f64 = ((viewport_height_f64 - line_height_f64) / 2.0
                    - line_height_f64 * display.row as f64)
                    .clamp(minimum_f64, 0.0);
                let current_x = state
                    .deferred_scroll_offset
                    .map_or_else(|| state.scroll_handle.offset().x, |offset| offset.x);
                state.deferred_scroll_y_f64 = Some(target_y_f64);
                state.deferred_scroll_offset = Some(point(current_x, px(target_y_f64 as f32)));
            });
        }
        let (mut resolved_scroll_y_f64, reveal_on_resize, resize_reveal_owned) =
            self.resolve_vertical_scroll_f64(bounds.size, line_height, window, cx);
        // The scroll can land on lines still waiting to be wrapped.
        let state = self.state.read(cx);
        if state.display_map.has_stale_lines()
            && let Some(anchor) =
                state.scroll_anchor(resolved_scroll_y_f64, line_height, bounds.size.height)
        {
            let scale_factor = window.scale_factor();
            let anchored = |state: &mut InputBaseState<M>| {
                let y = state.anchored_scroll_y(anchor, line_height, bounds.size.height);
                state.clamp_scroll_y(y, line_height, bounds.size.height, scale_factor)
            };
            self.wrap_visible_lines(line_height, bounds.size.height, cx, anchored);
            resolved_scroll_y_f64 = self.state.update(cx, |state, _| anchored(state));
        }
        let state = self.state.read(cx);

        let (
            visible_range,
            visible_buffer_lines,
            anchor_display_row,
            visible_top,
            visible_display_rows,
        ) = self.calculate_visible_range(
            &state,
            line_height,
            bounds.size.height,
            resolved_scroll_y_f64,
        );
        let spacer_rows = if state.display_map.spacer_row_count() > 0 {
            visible_buffer_lines
                .iter()
                .map(|&line| state.display_map.spacer_rows_beside(line))
                .collect()
        } else {
            Vec::new()
        };
        // The display rows of the spacers that have a background; placed once
        // the layout knows where its rows are.
        let spacer_background_rows: Vec<(Range<usize>, Hsla)> =
            match (visible_buffer_lines.first(), visible_buffer_lines.last()) {
                (Some(&first), Some(&last)) => state
                    .display_map
                    .spacer_backgrounds(first..last + 1)
                    .collect(),
                _ => Vec::new(),
            };
        let visible_start_offset = state.text.line_start_offset(visible_range.start);
        let visible_end_offset = state
            .text
            .line_end_offset(visible_range.end.saturating_sub(1));

        let highlight_styles = self.highlight_lines(
            &visible_buffer_lines,
            visible_top,
            visible_start_offset..visible_end_offset,
            cx,
        );

        let state = self.state.read(cx);

        let visible_line_byte_offsets: Vec<usize> = visible_buffer_lines
            .iter()
            .map(|&bl| state.text.line_start_offset(bl))
            .collect();

        // For password input (masked: true), convert byte offsets to masked display byte offsets so that
        // layout_match_range and position_for_index work in the correct coordinate space.
        let (visible_line_byte_offsets, visible_range_offset) = if state.masked {
            let offsets = visible_line_byte_offsets
                .iter()
                .map(|&o| masked_display_offset(&text, o))
                .collect();
            let range_offset = masked_display_offset(&text, visible_start_offset)
                ..masked_display_offset(&text, visible_end_offset);
            (offsets, range_offset)
        } else {
            (
                visible_line_byte_offsets,
                visible_start_offset..visible_end_offset,
            )
        };

        let mut last_layout = LastLayout {
            visible_range,
            visible_buffer_lines,
            visible_line_byte_offsets,
            visible_top,
            anchor_display_row,
            visible_range_offset,
            line_height,
            wrap_width,
            wrapping_indent,
            line_number_width,
            gutter_gap: effective_gutter_gap,
            gutter_icon_width: Self::gutter_icon_width(state, line_height),
            gutter_decorations_width: Self::gutter_decorations_width(state),
            ghost_lines: None,
            spacer_rows,
            gutter_side,
            gutter_order: state.gutter_order,
            text_origin_x,
            gutter_origin_x,
            text_width,
            space_width,
            lines: Rc::new(vec![]),
            cursor_bounds: None,
            text_align: state.text_align,
            content_width: bounds.size.width,
        };

        let run = TextRun {
            len: display_text.len(),
            font: style.font(),
            color: text_color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let marked_run = TextRun {
            len: 0,
            font: style.font(),
            color: text_color,
            background_color: None,
            underline: Some(UnderlineStyle {
                thickness: px(1.),
                color: Some(text_color),
                wavy: false,
            }),
            strikethrough: None,
        };

        let ime_marked_range = ime_marked_display_range(
            &text,
            state.ime_marked_range.as_ref().map(|m| m.start..m.end),
            state.masked,
        );

        let runs = if let (false, Some(highlight_styles)) = (is_empty, highlight_styles) {
            let mut runs = Vec::with_capacity(highlight_styles.len() + 2);

            for (range, style) in &highlight_styles {
                let mut run = text_style.clone().highlight(*style).to_run(range.len());
                if disabled {
                    run.color = run.color.opacity(0.5);
                }

                runs.extend(split_run_for_ime_underline(
                    run,
                    range.clone(),
                    ime_marked_range.clone(),
                    marked_run.underline,
                ));
            }
            runs
        } else {
            split_run_for_ime_underline(
                run,
                0..display_text.len(),
                ime_marked_range,
                marked_run.underline,
            )
            .into_vec()
        };

        let document_colors = state
            .extras
            .document_color_swatches(&text, &last_layout.visible_range);

        // Create shaped lines for whitespace indicators before layout
        let whitespace_indicators =
            Self::layout_whitespace_indicators(&state, text_size, &text_style, window, cx);

        // Rows within a screen of the viewport are shaped, so a short scroll paints shaped rows.
        let margin = visible_display_rows.len();
        let shaped_display_rows = visible_display_rows.start.saturating_sub(margin)
            ..visible_display_rows.end.saturating_add(margin);
        // Long monospace lines are shaped only around the visible x range.
        state
            .long_lines
            .borrow_mut()
            .begin_frame(&style.font(), text_size);
        let text_width = bounds.size.width - line_number_width;
        let scroll_x = state
            .deferred_scroll_offset
            .map_or_else(|| state.scroll_handle.offset().x, |offset| offset.x);
        let text_window = Self::text_window(&state, scroll_x, text_width, window);
        let mut lines = Self::layout_lines(
            &state,
            &display_text,
            &last_layout,
            shaped_display_rows.clone(),
            text_window.as_ref(),
            text_size,
            &runs,
            &document_colors,
            whitespace_indicators.clone(),
            window,
        );
        // A text area starts each paragraph at the edge it reads from, the way
        // a native text view's natural alignment does; a field and a code
        // editor keep one alignment for the whole.
        for line in &mut lines {
            line.align = if state.is_single_line() || state.is_code_editor() {
                state.text_align
            } else {
                line.start_align()
            };
        }

        let mut longest_line_width = wrap_width.unwrap_or(px(0.));
        // 1. Single line
        // 2. Multi-line with soft wrap disabled.
        if state.is_single_line() || !state.soft_wrap {
            // The longest line by byte length is only a candidate: a shorter
            // line can render wider (wide glyphs, proportional fonts). The
            // visible lines have already been shaped, so keep their widest
            // measured width as a lower bound. Caching it with the candidate
            // keeps the scroll extent stable while scrolling the line away.
            // Empty inputs lay out the placeholder, which is not scrollable content.
            let widest_laid_out_line = if is_empty {
                px(0.)
            } else {
                lines
                    .iter()
                    .map(|line| line.longest_width)
                    .max()
                    .unwrap_or(px(0.))
            };

            let longest_row = state.display_map.longest_row();
            let longest_line = state.text.slice_line(longest_row);
            let key = LongestLineKey {
                document_revision: state.document_revision,
                row: longest_row,
                len: longest_line.len(),
                font: style.font(),
                text_size,
                wrap_width,
                tab_size: state.mode.tab_size().tab_size,
            };
            let cached = state
                .longest_line_width
                .take()
                .filter(|(cached_key, _)| *cached_key == key);
            longest_line_width = match cached {
                Some((_, width)) => width.max(widest_laid_out_line),
                None if text_window.is_some()
                    && longest_line.len() >= WINDOWED_LINE_MIN_BYTES
                    && let Some(cells) = state.long_lines.borrow_mut().index(
                        longest_row,
                        longest_line,
                        state.document_revision,
                        window,
                    ) =>
                {
                    // A cell-indexed line is measured without shaping it.
                    cells.width().max(widest_laid_out_line)
                }
                None => {
                    let longest_line: SharedString = longest_line.to_string().into();
                    let tab_stop =
                        tab_stop_width(window.text_system(), &key.font, text_size, key.tab_size);
                    let shaped = window.text_system().shape_line(
                        longest_line.clone(),
                        text_size,
                        &[TextRun {
                            len: longest_line.len(),
                            font: key.font.clone(),
                            color: gpui::black(),
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        }],
                        wrap_width,
                    );
                    expanded_width(&shaped, &longest_line, tab_stop).max(widest_laid_out_line)
                }
            };
            state
                .longest_line_width
                .set(Some((key, longest_line_width)));
        }
        if state.tokens_visible() {
            longest_line_width = if let Some(width) = wrap_width {
                width
            } else {
                state
                    .token_layout_cache
                    .as_ref()
                    .map_or(px(0.), |cache| cache.unwrapped_width)
            };
        }
        last_layout.lines = Rc::new(lines);

        let (ghost_first_line, ghost_lines) = Self::layout_inline_completion(
            state,
            &last_layout.visible_range,
            text_size,
            window,
            cx,
        );
        let ghost_line_count = ghost_lines.len();
        let ghost_lines_height = ghost_line_count as f32 * line_height;

        let display_rows = state.display_map.display_row_count();
        let empty_bottom_height = empty_bottom_height(
            state.is_code_editor(),
            state.scroll_beyond_last_line,
            bounds.size.height,
            line_height,
        );

        // Empty bottom and ghost lines both describe extra height past the
        // last content row, so take the max rather than summing — summing
        // left a band of empty space the cursor could never reach.
        let scroll_height_f64 = fit_content_height_f64(
            display_rows as f64 * f64::from(f32::from(line_height))
                + f64::from(f32::from(empty_bottom_height.max(ghost_lines_height))),
            f64::from(f32::from(bounds.size.height)),
            window.scale_factor(),
        );
        let final_scroll_y_f64 = if state.is_single_line() {
            0.0
        } else {
            clamp_vertical_scroll_offset_f64(
                resolved_scroll_y_f64,
                scroll_height_f64,
                f64::from(f32::from(bounds.size.height)),
            )
        };
        let mut scroll_size = size(
            if longest_line_width + reserved_width + RIGHT_MARGIN > bounds.size.width {
                longest_line_width + reserved_width + RIGHT_MARGIN
            } else {
                longest_line_width
            },
            px(scroll_height_f64 as f32),
        );

        // TODO: should be add some gap to right, to convenient to focus on boundary position
        if last_layout.text_align == TextAlign::Right || last_layout.text_align == TextAlign::Center
        {
            scroll_size.width = longest_line_width + reserved_width;
        }

        // `position_for_index` for example
        //
        // #### text
        //
        // Hello 世界，this is GPUI component.
        // The GPUI Component is a collection of UI components for
        // GPUI framework, including Button, Input, Checkbox, Radio,
        // Dropdown, Tab, and more...
        //
        // wrap_width: 444px, line_height: 20px
        //
        // #### lines[0]
        //
        // | index | pos              | line |
        // |-------|------------------|------|
        // | 5     | (37 px, 0.0)     | 0    |
        // | 38    | (261.7 px, 20.0) | 0    |
        // | 40    | None             | -    |
        //
        // #### lines[1]
        //
        // | index | position              | line |
        // |-------|-----------------------|------|
        // | 5     | (43.578125 px, 0.0)   | 0    |
        // | 56    | (422.21094 px, 0.0)   | 0    |
        // | 57    | (11.6328125 px, 20.0) | 1    |
        // | 114   | (429.85938 px, 20.0)  | 1    |
        // | 115   | (11.3125 px, 40.0)    | 2    |

        // Calculate the scroll offset to keep the cursor in view

        // Save the unscrolled x before layout_cursors modifies bounds.origin with scroll_offset.
        // Fold icons and their hitboxes must use this value so they stay fixed in the gutter
        // regardless of horizontal scroll position.
        let input_bounds = bounds;
        let original_x = bounds.origin.x;

        let (cursor_infos, mut cursor_scroll_offset, current_row, resize_reveal_owned) = self
            .layout_cursors(
                &last_layout,
                &mut bounds,
                scroll_size,
                reveal_on_resize,
                resize_reveal_owned,
                window,
                cx,
            );
        cursor_scroll_offset.y = px(final_scroll_y_f64 as f32);
        // When following the caret scrolled past the shaped window band, lay the lines out
        // again for the final offset so this frame never paints unshaped text.
        if let Some(previous) = text_window.as_ref() {
            let visible =
                -cursor_scroll_offset.x..(-cursor_scroll_offset.x + text_width.max(px(0.)));
            let state = self.state.read(cx);
            let advance = state.long_lines.borrow_mut().advance(window);
            if let Some(advance) = advance
                && window_columns(previous, advance, usize::MAX)
                    != window_columns(&visible, advance, usize::MAX)
            {
                let mut lines = Self::layout_lines(
                    state,
                    &display_text,
                    &last_layout,
                    shaped_display_rows,
                    Some(&visible),
                    text_size,
                    &runs,
                    &document_colors,
                    whitespace_indicators,
                    window,
                );
                for line in &mut lines {
                    line.align = if state.is_single_line() || state.is_code_editor() {
                        state.text_align
                    } else {
                        line.start_align()
                    };
                }
                last_layout.lines = Rc::new(lines);
            }
        }
        last_layout.ghost_lines = current_row
            .filter(|_| ghost_line_count > 0)
            .map(|row| (row, ghost_lines_height));
        let active_row = {
            let state = self.state.read(cx);
            current_row
                .map(|row| {
                    if state.display_map.is_buffer_line_hidden(row) {
                        state
                            .display_map
                            .fold_covering_line(row)
                            .map_or(row, |fold| fold.start_line)
                    } else {
                        row
                    }
                })
                .filter(|_| {
                    !state.mode.is_active_line_only_when_focused()
                        || state.has_selection_focus(window, cx)
                })
        };
        // Ghost lines follow the cursor row's text, so they push down the
        // spacers below it as well as every row after it.
        let ghost_end = last_layout.ghost_lines.and_then(|(row, _)| {
            let rows = self
                .state
                .read(cx)
                .display_map
                .buffer_line_to_display_row_range(row)?;
            Some(rows.end)
        });
        let spacer_backgrounds =
            place_spacer_backgrounds(&last_layout, spacer_background_rows, ghost_end);
        // Completion/code-action menus position at the active caret.
        last_layout.cursor_bounds = cursor_infos
            .iter()
            .find(|info| info.is_active)
            .map(|info| info.bounds);

        // Stash the fresh caret geometry for caret-anchored popups. Their
        // deferred prepaint runs after this prepaint but before paint, so
        // they anchor to the current frame's caret instead of the previous
        // frame's. The rest of the layout is published at the end of prepaint.
        let caret_geometry = last_layout.cursor_bounds.map(|cursor_bounds| {
            let mut scroll_offset = point(cursor_scroll_offset.x, px(0.));
            scroll_offset.x = clamp_horizontal_scroll_offset(
                scroll_offset.x,
                scroll_size.width,
                input_bounds.size.width,
                last_layout.text_align,
            );
            let mut geometry =
                PrepaintCaretGeometry::new(cursor_bounds, line_height, input_bounds, scroll_offset);
            geometry.scroll_y_f64 = final_scroll_y_f64;
            geometry.resize_reveal_owned = resize_reveal_owned;
            geometry
        });
        self.state.update(cx, |state, _| {
            state.prepaint_caret_geometry = caret_geometry;
        });

        let selection_viewport = {
            let left = input_bounds.left() + last_layout.text_origin_x;
            let right =
                if last_layout.gutter_side.is_right() && last_layout.line_number_width > px(0.) {
                    input_bounds.left() + last_layout.gutter_origin_x
                } else {
                    input_bounds.right() + self.state.read(cx).editor_paddings.right
                };
            left..right
        };
        let search_match_paths = self.layout_search_matches(&last_layout, &mut bounds, cx);
        let selection_paths =
            self.layout_selections(&last_layout, &mut bounds, &selection_viewport, window, cx);
        let hover_highlight_path = self.layout_hover_highlight(&last_layout, &mut bounds, cx);
        let document_color_paths =
            self.layout_document_colors(&document_colors, &last_layout, &bounds, cx);
        let (range_decoration_fills, range_decoration_frames) = self.layout_range_decorations(
            &last_layout,
            &bounds,
            window,
            window.content_mask().bounds,
            cx,
        );

        let state = self.state.read(cx);
        let line_numbers = if state.mode.line_number() {
            let mut line_numbers = Vec::with_capacity(last_layout.visible_buffer_lines.len());
            let mut other_line_style = text_style.clone();
            other_line_style.color = state.editor_style.muted_foreground;
            let mut current_line_style = text_style.clone();
            current_line_style.color = state
                .editor_style
                .editor_active_line_number
                .unwrap_or(state.editor_style.foreground);
            if let Some(font_size) = state.gutter_line_number_font_size {
                other_line_style.font_size = font_size.into();
                current_line_style.font_size = font_size.into();
            }

            // build line numbers
            for (line, &buffer_line) in last_layout
                .lines
                .iter()
                .zip(last_layout.visible_buffer_lines.iter())
            {
                let is_active = active_row == Some(buffer_line);
                let number_style = if is_active {
                    &current_line_style
                } else {
                    &other_line_style
                };

                let line_no = self.line_number_renderer.shape_line_number(
                    displayed_line_number(buffer_line + 1),
                    is_active,
                    number_style,
                    window,
                    cx,
                );
                line_numbers.push((line_no, line.wrapped_lines.len()));
            }
            Some(line_numbers)
        } else {
            None
        };

        let indent_guides_path =
            self.layout_indent_guides(state, &bounds, &last_layout, &text_style, window);
        state
            .editor_scrollbar_snapshot
            .set(Some(EditorScrollbarSnapshot::new(
                input_bounds,
                &last_layout,
                scroll_size,
                scroll_height_f64,
                cursor_scroll_offset,
                final_scroll_y_f64,
                state,
            )));
        let gutter_visual_width = (last_layout.line_number_width - code_left_padding).max(px(0.));
        let gutter_hitbox = (line_numbers.is_some() || state.mode.is_folding()).then(|| {
            let bounds = editor_gutter_bounds(
                input_bounds,
                gutter_visual_width,
                ghost_lines_height,
                state.editor_paddings,
                last_layout.gutter_side,
            );
            window.insert_hitbox(bounds, HitboxBehavior::Normal)
        });
        let (gutter_hover, icon_opacity) =
            self.layout_gutter_hover(input_bounds, &last_layout, ghost_lines_height, window, cx);
        let fold_icon_layout = self.layout_fold_icons(
            original_x,
            &bounds,
            &last_layout,
            selection_viewport.end,
            icon_opacity,
            window,
            cx,
        );
        let folded_lines = self.layout_folded_lines(
            original_x,
            &bounds,
            &last_layout,
            current_row.map(|row| (row, ghost_lines_height)),
            window,
            cx,
        );
        let ghost_rows = current_row.filter(|_| !ghost_lines.is_empty()).map(|row| {
            let display_map = &self.state.read(cx).display_map;
            let rows = display_map
                .buffer_line_to_display_row_range(row)
                .unwrap_or_default();
            (rows.end.saturating_sub(1), ghost_lines_height)
        });
        let gutter_decorations_x = {
            let state = self.state.read(cx);
            gutter_decorations_x(
                &last_layout,
                state.mode.is_folding(),
                state.extras.gutter_decorations_width().unwrap_or_default(),
            )
        };
        let gutter_decorations = self.layout_gutter_decorations(
            original_x + gutter_decorations_x,
            &bounds,
            &input_bounds,
            &last_layout,
            ghost_rows,
            cx,
        );
        let line_decoration_layout =
            self.layout_line_decorations(original_x, &bounds, &last_layout, cx);
        let hitbox = window.insert_hitbox(input_bounds, HitboxBehavior::Normal);
        self.request_reveal(
            input_bounds,
            &cursor_infos,
            cursor_scroll_offset,
            line_height,
            window,
            cx,
        );

        let token_elements = self.prepaint_tokens(&last_layout, bounds, token_elements, window, cx);

        // The layout is published here, at the end of prepaint, not in paint.
        // Under GPUI Fast a view drawn again from the last frame around a view
        // built again was checked before the nested view paints, so a write
        // while painting reads as a change to what it read, and it is built
        // again on the next frame, every frame this input is painted.
        let (focused, selected_range) = {
            let state = self.state.read(cx);
            (
                state.focus_handle.is_focused(window),
                *state.active_selection(),
            )
        };
        self.state.update(cx, |state, cx| {
            // What the input draws depends on where it is only through what
            // reads its caret, as an open menu does, and only a focused input
            // has one of those. Otherwise a list scrolling inputs would render
            // each of them again on every frame.
            let origin = state.last_bounds.map(|last| last.origin);
            let moved = origin != Some(bounds.origin);
            // Places inside the bounds, from window coordinates that carry
            // float error once the input has moved.
            let same_place = |a: Point<Pixels>, b: Point<Pixels>| {
                (a.x - b.x).abs() < px(0.01) && (a.y - b.y).abs() < px(0.01)
            };
            let geometry_changed = (focused && moved)
                || state.last_bounds.map(|last| last.size) != Some(bounds.size)
                || state.input_bounds.size != input_bounds.size
                || origin.is_none_or(|origin| {
                    !same_place(
                        state.input_bounds.origin - origin,
                        input_bounds.origin - bounds.origin,
                    )
                })
                || state.scroll_size != scroll_size
                || state.last_layout.as_ref().is_none_or(|layout| {
                    let caret_moved = origin.is_none_or(|origin| {
                        match (layout.cursor_bounds, last_layout.cursor_bounds) {
                            (Some(last), Some(caret)) => {
                                last.size != caret.size
                                    || !same_place(
                                        last.origin - origin,
                                        caret.origin - bounds.origin,
                                    )
                            }
                            (last, caret) => last.is_some() != caret.is_some(),
                        }
                    });
                    caret_moved || layout.line_height != last_layout.line_height
                });
            state.last_gutter_bounds = (gutter_visual_width > px(0.)).then(|| {
                editor_gutter_bounds(
                    input_bounds,
                    gutter_visual_width,
                    ghost_lines_height,
                    state.editor_paddings,
                    last_layout.gutter_side,
                )
            });
            state.last_layout = Some(last_layout.clone());
            state.last_bounds = Some(bounds);
            state.last_cursor = Some(state.cursor());
            state.set_input_bounds(input_bounds, cx);
            state.last_selected_range = Some(selected_range);
            state.scroll_size = scroll_size;
            state.scroll_height_f64 = scroll_height_f64;
            state.update_scroll_offset_parts(cursor_scroll_offset.x, final_scroll_y_f64, cx);
            state.deferred_scroll_offset = None;
            state.deferred_scroll_y_f64 = None;
            state.deferred_reveal = None;

            // Layout consumers need changed geometry, not another notification
            // for every paint of an unchanged input.
            if geometry_changed {
                cx.notify();
            }
        });

        PrepaintState {
            token_elements,
            hitbox,
            bounds,
            last_layout,
            scroll_size,
            line_numbers,
            line_number_baseline_offset,
            cursor_infos,
            cursor_scroll_offset,
            current_row,
            active_row,
            selection_paths,
            search_match_paths,
            hover_highlight_path,
            document_color_paths,
            range_decoration_fills,
            range_decoration_frames,
            gutter_decorations,
            indent_guides_path,
            gutter_hitbox,
            gutter_hover,
            fold_icon_layout,
            folded_lines,
            line_decoration_layout,
            spacer_backgrounds,
            ghost_first_line,
            ghost_lines,
            ghost_lines_height,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        input_bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let (focus_handle, show_cursor, disabled, editor_style, editor_paddings) = {
            let state = self.state.read(cx);
            (
                state.focus_handle.clone(),
                state.show_cursor(window, cx),
                state.disabled,
                state.editor_style.clone(),
                state.editor_paddings,
            )
        };
        let focused = focus_handle.is_focused(window);
        let bounds = prepaint.bounds;
        let text_align = prepaint.last_layout.text_align;

        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.state.clone()),
            cx,
        );
        // The platform's IME panel opens at the caret; tell it when that moves.
        if focused {
            let anchor = (bounds.origin, prepaint.last_layout.cursor_bounds);
            let moved = self.state.update(cx, |state, _| {
                state.ime_anchor.replace(anchor) != Some(anchor)
            });
            if moved {
                window.invalidate_character_coordinates();
            }
        } else if self.state.read(cx).ime_anchor.is_some() {
            // Focused again, it reports its caret again.
            self.state.update(cx, |state, _| state.ime_anchor = None);
        }

        // Paint multi line text
        let line_height = window.line_height();
        let origin = bounds.origin;

        let active_line_color = editor_style
            .editor_active_line
            .map(|color| if disabled { color.opacity(0.5) } else { color });
        let editor_background = if disabled {
            editor_style.background.opacity(0.5)
        } else {
            editor_style.background
        };
        let line_backgrounds = prepaint
            .line_decoration_layout
            .backgrounds
            .iter()
            .chain(&prepaint.spacer_backgrounds)
            .map(|&(top, height, color)| {
                (
                    origin.y + top,
                    height,
                    if disabled { color.opacity(0.5) } else { color },
                )
            })
            .collect::<Vec<_>>();

        let row_bg_width =
            (input_bounds.right() + editor_paddings.right - input_bounds.origin.x).max(px(0.));
        for &(y, height, color) in &line_backgrounds {
            window.paint_quad(fill(
                Bounds::new(point(input_bounds.origin.x, y), size(row_bg_width, height)),
                color,
            ));
        }

        for background in std::mem::take(&mut prepaint.folded_lines.backgrounds) {
            window.paint_quad(background);
        }

        // Paint active line
        if let Some(line_numbers) = prepaint.line_numbers.as_ref() {
            // Each item is the normal lines, painted where its row is laid out.
            for (((_, rows), &buffer_line), (top, _)) in line_numbers
                .iter()
                .zip(prepaint.last_layout.visible_buffer_lines.iter())
                .zip(prepaint.last_layout.row_extents())
            {
                let is_active = prepaint.active_row == Some(buffer_line);
                let p = point(input_bounds.origin.x, origin.y + top);
                let height = line_height * *rows as f32;
                // Paint the current line background
                if is_active {
                    if let Some(bg_color) = active_line_color {
                        window.paint_quad(fill(
                            Bounds::new(p, size(row_bg_width, height)),
                            bg_color,
                        ));
                    }
                }
            }
        }

        // Keep scrollbar offset always be positive，Start from the left position
        let scroll_offset = if text_align == TextAlign::Right {
            (prepaint.scroll_size.width - prepaint.bounds.size.width).max(px(0.))
        } else if text_align == TextAlign::Center {
            (prepaint.scroll_size.width - prepaint.bounds.size.width)
                .half()
                .max(px(0.))
        } else {
            px(0.)
        };

        let code_left_padding = if self.state.read(cx).is_code_editor() {
            CODE_LEFT_PADDING
        } else {
            px(0.)
        };
        let gutter_visual_width =
            (prepaint.last_layout.line_number_width - code_left_padding).max(px(0.));
        let gutter_bounds = editor_gutter_bounds(
            input_bounds,
            gutter_visual_width,
            prepaint.ghost_lines_height,
            editor_paddings,
            prepaint.last_layout.gutter_side,
        );
        let text_mask = (prepaint.last_layout.line_number_width > px(0.)).then(|| ContentMask {
            bounds: editor_text_bounds(
                window.content_mask().bounds,
                gutter_bounds,
                prepaint.last_layout.gutter_side,
            ),
        });

        let cursor_row_y = window.with_content_mask(text_mask, |window| {
            // Paint glyph backgrounds
            //
            // gpui's `paint` only draws glyphs, underlines, and strikethroughs, so decoration
            // backgrounds need their own pass. It runs ahead of the indent guides, selections,
            // and text so a highlighted range sits under them instead of covering them.
            //
            // Every row is painted where it is laid out: past the ghost lines
            // and the spacers above it.
            for (line, (top, _)) in prepaint
                .last_layout
                .lines
                .iter()
                .zip(prepaint.last_layout.row_extents())
            {
                let p = point(
                    origin.x + prepaint.last_layout.text_origin_x + scroll_offset,
                    origin.y + top,
                );

                line.paint_background(
                    p,
                    line_height,
                    prepaint.last_layout.content_width,
                    window,
                    cx,
                );
            }

            // Paint indent guides
            if let Some(guides) = prepaint.indent_guides_path.take() {
                if let Some(path) = guides.normal {
                    let color = editor_style
                        .editor_invisible
                        .unwrap_or_else(|| editor_style.border.opacity(0.85))
                        .opacity(0.5);
                    window.paint_path(path, color);
                }
                if let Some(path) = guides.active {
                    window.paint_path(path, editor_style.muted_foreground.opacity(0.6));
                }
            }

            // Application decorations sit below the user's selection.
            for (path, color) in &prepaint.range_decoration_fills {
                window.paint_path(path.clone(), *color);
            }
            for (path, color) in &prepaint.range_decoration_frames {
                window.paint_path(path.clone(), *color);
            }

            // Keep the user's selection visible when the window loses focus, as
            // native editors do. Search and hover highlights remain focus-only.
            let secondary_selection = Hsla {
                s: 0.1,
                ..editor_style.selection
            };
            if window.is_window_active() {
                for (path, is_active) in prepaint.search_match_paths.iter() {
                    window.paint_path(
                        path.clone(),
                        self.state
                            .read(cx)
                            .search_match_background
                            .unwrap_or(secondary_selection),
                    );

                    if *is_active {
                        window.paint_path(path.clone(), editor_style.selection);
                    }
                }

                // Paint hover highlight
                if let Some(path) = prepaint.hover_highlight_path.take() {
                    window.paint_path(path, secondary_selection);
                }
            }
            for path in prepaint.selection_paths.drain(..) {
                window.paint_path(path, editor_style.selection);
            }

            // Paint document colors
            for (path, color) in prepaint.document_color_paths.iter() {
                let color = if disabled { color.opacity(0.5) } else { *color };
                window.paint_path(path.clone(), color);
            }

            // Paint text with inline completion ghost line support
            let ghost_lines = &prepaint.ghost_lines;
            let has_ghost_lines = !ghost_lines.is_empty();

            // Track the y-position of the cursor row for positioning the first line suffix
            let mut cursor_row_y = None;

            for ((line, &buffer_line), (top, height)) in prepaint
                .last_layout
                .lines
                .iter()
                .zip(prepaint.last_layout.visible_buffer_lines.iter())
                .zip(prepaint.last_layout.row_extents())
            {
                let row = buffer_line;
                let line_y = origin.y + top;
                let p = point(
                    origin.x + prepaint.last_layout.text_origin_x + (scroll_offset),
                    line_y,
                );

                // Paint the actual line
                line.paint(
                    p,
                    line_height,
                    prepaint.last_layout.content_width,
                    window,
                    cx,
                );

                if Some(row) == prepaint.current_row {
                    cursor_row_y = Some(line_y);
                }

                // After the cursor row, paint ghost lines (which shifts subsequent content down)
                if has_ghost_lines && Some(row) == prepaint.current_row {
                    let ghost_x = origin.x + prepaint.last_layout.text_origin_x;
                    let mut ghost_y = line_y + height;

                    for ghost_line in ghost_lines {
                        let ghost_p = point(ghost_x, ghost_y);

                        // Paint semi-transparent background for ghost line
                        let ghost_bounds = Bounds::new(
                            ghost_p,
                            size(prepaint.last_layout.text_width, line_height),
                        );
                        window.paint_quad(fill(ghost_bounds, editor_background));

                        // Paint ghost line text
                        _ = ghost_line.paint(
                            ghost_p,
                            line_height,
                            text_align,
                            Some(prepaint.last_layout.content_width),
                            window,
                            cx,
                        );
                        ghost_y += line_height;
                    }
                }
            }

            for element in &mut prepaint.token_elements {
                element.paint(window, cx);
            }
            for placeholder in &mut prepaint.folded_lines.placeholders {
                placeholder.paint(window, cx);
            }
            for &(buffer_line, mask_bounds, color) in &prepaint.fold_icon_layout.inline_masks {
                window.paint_quad(fill(
                    mask_bounds,
                    if disabled { color.opacity(0.5) } else { color },
                ));
                if prepaint.active_row == Some(buffer_line) {
                    if let Some(bg_color) = active_line_color {
                        window.paint_quad(fill(mask_bounds, bg_color));
                    }
                }
            }
            for placeholder in &mut prepaint.fold_icon_layout.placeholders {
                placeholder.paint(window, cx);
            }

            // Paint blinking cursors (shared blink state for all carets)
            if focused && show_cursor {
                for cursor_info in prepaint.cursor_infos_with_scroll() {
                    window.paint_quad(fill(
                        snap_caret_to_device_pixels(cursor_info.bounds, window.scale_factor()),
                        editor_style.caret,
                    ));
                }
            }

            cursor_row_y
        });

        // Paint line numbers
        if let Some(line_numbers) = prepaint.line_numbers.as_ref() {
            // The gutter is a fixed overlay above horizontally scrolling text.
            // Always give it an opaque editor background when the theme does not
            // provide a dedicated gutter color, and cover the complete gutter so
            // text cannot show through its right-side spacing/fold-icon area.
            let gutter_bg = editor_style
                .editor_gutter_background
                .unwrap_or(editor_background);
            window.paint_quad(fill(gutter_bounds, gutter_bg));
            for &(y, height, color) in &line_backgrounds {
                window.paint_quad(fill(
                    Bounds::new(
                        point(gutter_bounds.origin.x, y),
                        size(gutter_bounds.size.width, height),
                    ),
                    color,
                ));
            }

            let state = self.state.read(cx);
            let folding = state.mode.is_folding();
            let gutter_left_padding =
                window.text_style().font_size.to_pixels(window.rem_size())
                    * state.gutter_left_padding_em;
            let number_column_width =
                (line_number_column_width(&prepaint.last_layout, folding) - gutter_left_padding)
                    .max(px(1.));
            let align_right = prepaint.last_layout.gutter_side.is_left();

            // Each item is the normal lines, numbered where its row is laid
            // out, so a spacer row has no number.
            for (((line_no, rows), &buffer_line), (top, _)) in line_numbers
                .iter()
                .zip(prepaint.last_layout.visible_buffer_lines.iter())
                .zip(prepaint.last_layout.row_extents())
            {
                let y = origin.y + top;
                let is_active = prepaint.active_row == Some(buffer_line);

                let height = line_height * *rows as f32;
                if is_active {
                    if let Some(bg_color) = active_line_color {
                        window.paint_quad(fill(
                            Bounds::new(
                                point(gutter_bounds.origin.x, y),
                                size(gutter_bounds.size.width, height),
                            ),
                            bg_color,
                        ));
                    }
                }

                let x = line_number_x(&prepaint.last_layout, folding, line_no.width);
                let number_origin = point(
                    input_bounds.origin.x + x,
                    y + prepaint.line_number_baseline_offset,
                );
                paint_line_number(
                    line_no,
                    number_origin,
                    number_column_width,
                    align_right,
                    line_height,
                    window,
                    cx,
                );
            }

            let separator_x = if prepaint.last_layout.gutter_side.is_left() {
                gutter_bounds.right() - px(1.)
            } else {
                gutter_bounds.origin.x
            };
            window.paint_quad(fill(
                Bounds::new(
                    point(separator_x, gutter_bounds.origin.y),
                    size(px(1.), gutter_bounds.size.height),
                ),
                editor_style
                    .editor_invisible
                    .unwrap_or(editor_style.muted_foreground)
                    .opacity(0.5),
            ));
        }

        for mark in std::mem::take(&mut prepaint.gutter_decorations) {
            window.paint_quad(mark);
        }

        if let Some(gutter) = prepaint.gutter_hover.as_mut() {
            gutter.paint(window, cx);
        }
        if let Some(hitbox) = &prepaint.gutter_hitbox {
            window.set_cursor_style(gpui::CursorStyle::Arrow, hitbox);
            crate::register_unfocused_cursor(gpui::CursorStyle::Arrow, hitbox, window);
        }

        // Paint fold icons (only visible on hover or for current line)
        self.paint_fold_icons(
            &mut prepaint.fold_icon_layout,
            prepaint.active_row,
            window,
            cx,
        );

        for (bounds, icon, color) in std::mem::take(&mut prepaint.line_decoration_layout.icons) {
            let _ = window.paint_svg(
                bounds,
                icon,
                None,
                gpui::TransformationMatrix::default(),
                color,
                cx,
            );
        }

        // Paint inline completion first line suffix (after cursor on same line)
        window.with_content_mask(text_mask, |window| {
            if focused {
                if let Some(first_line) = &prepaint.ghost_first_line {
                    let active_cursor = prepaint
                        .cursor_infos_with_scroll()
                        .into_iter()
                        .find(|info| info.is_active);
                    if let (Some(cursor_info), Some(cursor_row_y)) = (active_cursor, cursor_row_y) {
                        let cursor_bounds = cursor_info.bounds;
                        let first_line_x = cursor_bounds.origin.x + cursor_bounds.size.width;
                        let p = point(first_line_x, cursor_row_y);

                        // Paint background to cover any existing text
                        let bg_bounds =
                            Bounds::new(p, size(first_line.width + px(4.), line_height));
                        window.paint_quad(fill(bg_bounds, editor_background));

                        // Paint first line completion text
                        _ = first_line.paint(p, line_height, text_align, None, window, cx);
                    }
                }
            }
        });

        self.paint_mouse_listeners(&prepaint.hitbox, window, cx);
    }
}

/// Split placeholder text into display lines and trim runs to each line.
fn placeholder_line_runs<'a>(
    display_text: &'a str,
    runs: &[TextRun],
) -> Vec<(&'a str, Vec<TextRun>)> {
    let mut result = Vec::new();
    let mut line_offset = 0;

    for line in display_text.split('\n') {
        let line_runs = runs_for_range(runs, line_offset, &(0..line.len()));
        debug_assert_eq!(
            line_runs.iter().map(|run| run.len).sum::<usize>(),
            line.len()
        );
        result.push((line, line_runs));
        // Advance in the whole-placeholder coordinate space, including the separator.
        line_offset += line.len() + 1;
    }

    result
}

/// Get the runs for the given range.
///
/// The range is the byte range of the wrapped line.
pub(super) fn runs_for_range(
    runs: &[TextRun],
    line_offset: usize,
    range: &Range<usize>,
) -> Vec<TextRun> {
    let mut result = vec![];
    let range = (line_offset + range.start)..(line_offset + range.end);
    let mut cursor = 0;

    for run in runs {
        let run_start = cursor;
        let run_end = cursor + run.len;

        if run_end <= range.start {
            cursor = run_end;
            continue;
        }

        if run_start >= range.end {
            break;
        }

        let start = range.start.max(run_start) - run_start;
        let end = range.end.min(run_end) - run_start;
        let len = end - start;

        if len > 0 {
            result.push(TextRun { len, ..run.clone() });
        }

        cursor = run_end;
    }

    result
}

/// Where a windowed line sits in the current layout.
struct WindowedLine<'a> {
    visible_index: usize,
    buffer_line: usize,
    visible: &'a Range<Pixels>,
    run_offset: usize,
}

/// Start offsets of `runs`, so a row deep into a long line finds its runs without rescanning
/// every run before it.
struct RunIndex<'a> {
    runs: &'a [TextRun],
    starts: Vec<usize>,
}

impl<'a> RunIndex<'a> {
    fn new(runs: &'a [TextRun]) -> Self {
        let starts = runs
            .iter()
            .scan(0, |start, run| {
                let run_start = *start;
                *start += run.len;
                Some(run_start)
            })
            .collect();
        Self { runs, starts }
    }

    /// Same as [`runs_for_range`] over all the runs.
    fn runs_for_range(&self, line_offset: usize, range: &Range<usize>) -> Vec<TextRun> {
        let start = line_offset + range.start;
        // The last run starting at or before `start` is the first one that can overlap it.
        let first = self
            .starts
            .partition_point(|&s| s <= start)
            .saturating_sub(1);
        let Some(&skipped) = self.starts.get(first) else {
            return Vec::new();
        };
        runs_for_range(
            &self.runs[first..],
            0,
            &(start - skipped..line_offset + range.end - skipped),
        )
    }
}

/// Clip sorted `styles` to the sorted, disjoint `ranges`, splitting styles
/// that span several ranges and dropping coverage in the gaps between them.
fn clip_styles_to_ranges(
    styles: Vec<(Range<usize>, HighlightStyle)>,
    ranges: &[Range<usize>],
) -> Vec<(Range<usize>, HighlightStyle)> {
    let mut result = Vec::with_capacity(styles.len());
    let mut range_ix = 0;

    for (style_range, style) in styles {
        while range_ix < ranges.len() && ranges[range_ix].end <= style_range.start {
            range_ix += 1;
        }

        let mut ix = range_ix;
        while ix < ranges.len() && ranges[ix].start < style_range.end {
            let start = style_range.start.max(ranges[ix].start);
            let end = style_range.end.min(ranges[ix].end);
            if start < end {
                result.push((start..end, style));
            }
            ix += 1;
        }
    }

    result
}

/// Snap run boundaries to char boundaries of `text` and cap them at its
/// length. Style ranges are byte offsets that can drift off char boundaries
/// (a stale syntax tree, a range in the wrong coordinate space) and the
/// platform text system panics when a run splits a multi-byte character.
///
/// Returns `None` when the runs are already aligned (the common case).
pub(super) fn align_runs_to_char_boundaries(text: &str, runs: &[TextRun]) -> Option<Vec<TextRun>> {
    let mut end = 0;
    let aligned = runs.iter().all(|run| {
        end += run.len;
        end <= text.len() && text.is_char_boundary(end)
    });
    if aligned {
        return None;
    }

    let mut result = Vec::with_capacity(runs.len());
    let mut cursor = 0;
    let mut raw_end = 0;
    for run in runs {
        raw_end = (raw_end + run.len).min(text.len());
        let mut end = raw_end;
        while !text.is_char_boundary(end) {
            end += 1;
        }
        if end > cursor {
            result.push(TextRun {
                len: end - cursor,
                ..run.clone()
            });
            cursor = end;
        }
    }

    Some(result)
}

fn split_run_for_ime_underline(
    run: TextRun,
    run_range: Range<usize>,
    marked_range: Option<Range<usize>>,
    marked_underline: Option<UnderlineStyle>,
) -> SmallVec<[TextRun; 3]> {
    if run.len == 0 {
        return SmallVec::new();
    }

    let Some(marked) = marked_range else {
        return [run].into_iter().collect();
    };

    let intersection_start = run_range.start.max(marked.start);
    let intersection_end = run_range.end.min(marked.end);
    if intersection_start >= intersection_end {
        return [run].into_iter().collect();
    }

    [
        TextRun {
            len: intersection_start - run_range.start,
            ..run.clone()
        },
        TextRun {
            len: intersection_end - intersection_start,
            underline: marked_underline,
            ..run.clone()
        },
        TextRun {
            len: run_range.end - intersection_end,
            ..run
        },
    ]
    .into_iter()
    .filter(|run| run.len > 0)
    .collect()
}

/// Whether any of these runs paints a glyph background, used to skip the background
/// paint pass for lines without highlights.
fn has_background(runs: &[TextRun]) -> bool {
    runs.iter().any(|run| run.background_color.is_some())
}

fn split_runs_by_bg_segments(
    start_offset: usize,
    runs: &[TextRun],
    bg_segments: &[(Range<usize>, Hsla)],
) -> Vec<TextRun> {
    let mut result = vec![];

    let mut cursor = start_offset;
    for run in runs {
        let mut run_start = cursor;
        let run_end = cursor + run.len;

        for (bg_range, bg_color) in bg_segments {
            if run_end <= bg_range.start || run_start >= bg_range.end {
                continue;
            }

            // Overlap exists
            if run_start < bg_range.start {
                // Add the part before the background range
                result.push(TextRun {
                    len: bg_range.start - run_start,
                    ..run.clone()
                });
            }

            // Add the overlapping part with background color
            let overlap_start = run_start.max(bg_range.start);
            let overlap_end = run_end.min(bg_range.end);
            let text_color = if bg_color.l >= 0.5 {
                gpui::black()
            } else {
                gpui::white()
            };

            let run_len = overlap_end.saturating_sub(overlap_start);
            if run_len > 0 {
                result.push(TextRun {
                    len: run_len,
                    color: text_color,
                    ..run.clone()
                });

                cursor = bg_range.end;
                run_start = cursor;
            }
        }

        if run_end > cursor {
            // Add the part after the background range
            result.push(TextRun {
                len: run_end - cursor,
                ..run.clone()
            });
        }

        cursor = run_end;
    }

    result
}
