use std::collections::HashSet;

use gpui_kit::{Hsla, Pixels, SharedString, px, rgb};

pub(super) const TAB_GAP: f32 = 0.25;
pub(super) const TAB_STRIP_PADDING: f32 = 0.5;
pub(super) const NEW_TAB_WIDTH: f32 = 1.5;
const TAB_WIDTH: f32 = 10.0;
const TAB_MIN_WIDTH: f32 = 2.0;

pub(super) struct TabSlot {
    pub(super) index: usize,
    pub(super) left: Pixels,
    pub(super) width: Pixels,
}

pub(super) fn visible_tab_slots(
    viewport: Pixels,
    rem: Pixels,
    count: usize,
    active: usize,
) -> Vec<TabSlot> {
    let available = (viewport - rem * (3.0 * TAB_STRIP_PADDING + NEW_TAB_WIDTH)).max(px(0.0));
    if count == 0 || available == px(0.0) {
        return Vec::new();
    }
    let gap = rem * TAB_GAP;
    let preferred = rem * TAB_WIDTH;
    let minimum = rem * TAB_MIN_WIDTH;
    let active_width = preferred.min(available);
    let visible_inactive =
        (f32::from((available - active_width) / (minimum + gap)).floor() as usize).min(count - 1);
    let inactive_width = if visible_inactive == 0 {
        minimum
    } else {
        ((available - active_width) / visible_inactive as f32 - gap).clamp(minimum, preferred)
    };
    let visible = visible_inactive + 1;
    // Keep the selected tab visible even when it falls past the cutoff.
    let mut left = px(0.0);
    (0..visible)
        .map(|slot| {
            let index = if slot == visible - 1 {
                slot.max(active)
            } else {
                slot
            };
            let width = if index == active {
                active_width
            } else {
                inactive_width
            };
            let placement = TabSlot { index, left, width };
            left += width + gap;
            placement
        })
        .collect()
}

#[cfg(test)]
#[test]
fn tab_slots_shrink_before_hiding_and_keep_the_active_tab_at_the_cutoff() {
    let layout = |count, active| visible_tab_slots(px(21.75), px(1.0), count, active);
    let wide = visible_tab_slots(px(24.0), px(1.0), 2, 0);
    assert_eq!(wide[1].width, px(10.0));
    let shrunk = layout(4, 0);
    assert_eq!(shrunk.len(), 4);
    assert_eq!(shrunk[0].width, px(10.0));
    assert_eq!(shrunk[1].width, px(8.0 / 3.0));

    let overflow = layout(7, 6);
    assert_eq!(
        overflow.iter().map(|slot| slot.index).collect::<Vec<_>>(),
        [0, 1, 2, 6]
    );
    let after_closing = layout(3, 2);
    assert_eq!(
        after_closing
            .iter()
            .map(|slot| slot.index)
            .collect::<Vec<_>>(),
        [0, 1, 2]
    );
    let narrow = visible_tab_slots(px(8.0), px(1.0), 7, 6);
    assert_eq!(narrow[0].index, 6);
    assert_eq!(narrow[0].width, px(5.0));
}

const COLORS: [(&str, u32); 10] = [
    ("Blue", 0x66c5cc),
    ("Yellow", 0xf6cf71),
    ("Orange", 0xf89c74),
    ("Lilac", 0xdcb0f2),
    ("Green", 0x87c55f),
    ("Periwinkle", 0x9eb9f3),
    ("Pink", 0xfe88b1),
    ("Lime", 0xc9db74),
    ("Mint", 0x8be0a4),
    ("Violet", 0xb497e7),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct TabColor(usize);

impl TabColor {
    pub(super) fn sequence(slot: usize) -> Self {
        Self(slot % COLORS.len())
    }

    pub(super) fn all() -> impl Iterator<Item = Self> {
        (0..COLORS.len()).map(Self)
    }

    pub(super) fn index(self) -> usize {
        self.0
    }

    pub(super) fn next(self) -> Self {
        Self::sequence(self.0 + 1)
    }

    pub(super) fn name(self) -> &'static str {
        COLORS[self.0].0
    }

    pub(super) fn background(self) -> Hsla {
        rgb(COLORS[self.0].1).into()
    }
}

pub(super) fn default_tab_name(id: u32) -> SharedString {
    if id == 0 {
        "Request".into()
    } else {
        format!("Request {}", id + 1).into()
    }
}

pub(super) fn duplicate_tab_name(
    name: &str,
    open_names: impl IntoIterator<Item = SharedString>,
) -> SharedString {
    let base = name
        .strip_suffix(')')
        .and_then(|name| name.rsplit_once(" ("))
        .filter(|(base, suffix)| {
            !base.is_empty()
                && !suffix.is_empty()
                && !suffix.starts_with('0')
                && suffix.bytes().all(|byte| byte.is_ascii_digit())
        })
        .map_or(name, |(base, _)| base);
    let taken: HashSet<_> = open_names.into_iter().collect();
    (1..=taken.len() + 1)
        .map(|number| SharedString::from(format!("{base} ({number})")))
        .find(|candidate| !taken.contains(candidate))
        .expect("At least one numbered name is available")
}

#[cfg(test)]
#[test]
fn duplicate_tab_names_share_one_numbering_sequence() {
    let name = |source, open: &[&str]| {
        duplicate_tab_name(source, open.iter().copied().map(SharedString::from))
    };
    assert_eq!(name("Request", &["Request"]), "Request (1)");
    assert_eq!(
        name("Request (1)", &["Request", "Request (1)", "Request (2)"]),
        "Request (3)"
    );
    assert_eq!(name("Request (3)", &["Request (3)"]), "Request (1)");
    assert_eq!(name("Request (staging)", &[]), "Request (staging) (1)");
}

#[cfg(test)]
#[test]
fn default_color_sequence_wraps_after_the_full_palette() {
    let colors: Vec<_> = TabColor::all().collect();
    assert_eq!(colors.last().unwrap().next(), colors[0]);
    assert_eq!(TabColor::sequence(colors.len()), colors[0]);
}
