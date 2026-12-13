use gpui_kit::component::input::{BufferPoint, EditorState, RopeExt as _};
use gpui_kit::{Context, Window};

pub(crate) fn apply_prepared_replacement(
    editor: &mut EditorState,
    preparation: gpui_kit::base::input::InputPreparation,
    selection: Option<(std::ops::Range<usize>, bool)>,
    window: &mut Window,
    cx: &mut Context<EditorState>,
) -> bool {
    let old_cursor = editor.cursor();
    let old_scroll_y = editor.scroll_y_f64();
    let line_height = editor
        .line_height()
        .map(|h| f64::from(f32::from(h)))
        .filter(|&h| h > 0.0);
    let viewport_height = f64::from(f32::from(editor.input_bounds().size.height));
    let visible_cursor_y = selection.as_ref().and_then(|_| {
        line_height.and_then(|lh| {
            if viewport_height <= 0.0 {
                return None;
            }
            let point = editor.text().offset_to_point(old_cursor);
            let row = editor
                .display_map()
                .buffer_pos_to_display_pos(BufferPoint::new(point.row, point.column))
                .row;
            let y = row as f64 * lh + old_scroll_y;
            (y >= -lh && y < viewport_height)
                .then(|| y.clamp(0.0, (viewport_height - lh).max(0.0)))
        })
    });

    let preserve_scroll = selection.is_some();
    if !editor.replace_all_prepared(preparation, selection, window, cx) {
        return false;
    }

    if preserve_scroll {
        if let (Some(lh), Some(cursor_y)) = (line_height, visible_cursor_y) {
            let new_cursor = editor.cursor();
            let new_point = editor.text().offset_to_point(new_cursor);
            let new_row = editor
                .display_map()
                .buffer_pos_to_display_pos(BufferPoint::new(new_point.row, new_point.column))
                .row;
            editor.set_scroll_y_f64((cursor_y - new_row as f64 * lh).min(0.0), cx);
        } else {
            editor.center_cursor(cx);
        }
    }
    true
}

#[allow(dead_code)]
pub(crate) fn indent_document(
    editor: &mut EditorState,
    width: usize,
    window: &mut Window,
    cx: &mut Context<EditorState>,
) {
    let current = editor.text().to_string();
    let selection = editor.selected_range();
    let reversed = editor.is_selection_reversed();
    let (formatted, mapped) =
        crate::json5_format::auto_indent_with_selection(&current, width, selection);
    if formatted != current {
        replace_all_with_mapped_selection(editor, formatted, mapped, reversed, window, cx);
    }
}

#[allow(dead_code)]
pub(crate) fn apply_converted_json(
    editor: &mut EditorState,
    content: String,
    window: &mut Window,
    cx: &mut Context<EditorState>,
) {
    if editor.text() == content.as_str() {
        return;
    }
    let current = editor.text().to_string();
    let selection = editor.selected_range();
    let reversed = editor.is_selection_reversed();
    let mapped = crate::json5_format::map_json5_to_json_selection(&current, &content, selection);
    replace_all_with_mapped_selection(editor, content, mapped, reversed, window, cx);
}

fn replace_all_with_mapped_selection(
    editor: &mut EditorState,
    new_text: String,
    new_selection: std::ops::Range<usize>,
    reversed: bool,
    window: &mut Window,
    cx: &mut Context<EditorState>,
) {
    let old_cursor = editor.cursor();
    let old_scroll_y = editor.scroll_y_f64();
    let line_height = editor
        .line_height()
        .map(|h| f64::from(f32::from(h)))
        .filter(|&h| h > 0.0);
    let viewport_height = f64::from(f32::from(editor.input_bounds().size.height));
    let visible_cursor_y = line_height.and_then(|lh| {
        if viewport_height <= 0.0 {
            return None;
        }
        let point = editor.text().offset_to_point(old_cursor);
        let row = editor
            .display_map()
            .buffer_pos_to_display_pos(BufferPoint::new(point.row, point.column))
            .row;
        let y = row as f64 * lh + old_scroll_y;
        (y >= -lh && y < viewport_height).then(|| y.clamp(0.0, (viewport_height - lh).max(0.0)))
    });

    editor.replace_all(new_text, window, cx);
    editor.set_selected_range_with_direction(new_selection, reversed, cx);

    if let (Some(lh), Some(cursor_y)) = (line_height, visible_cursor_y) {
        let new_cursor = editor.cursor();
        let new_point = editor.text().offset_to_point(new_cursor);
        let new_row = editor
            .display_map()
            .buffer_pos_to_display_pos(BufferPoint::new(new_point.row, new_point.column))
            .row;
        editor.set_scroll_y_f64((cursor_y - new_row as f64 * lh).min(0.0), cx);
    } else {
        editor.center_cursor(cx);
    }
}
