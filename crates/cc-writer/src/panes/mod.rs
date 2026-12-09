//! Balanced, auto-hiding Left (Library) and Right (Tools) side panes.

pub mod archive_tab;
pub mod comments_tab;
pub mod library;
pub mod tools;

/// Width in pixels of the invisible left/right screen-edge hover hot zone (4px grid).
pub const EDGE_HOT_ZONE_PX: f32 = 8.0;

/// Anti-flicker debounce delay before auto-hiding a side pane after pointer exit.
pub const PANE_HIDE_DEBOUNCE_MS: u64 = 220;

/// Width in pixels of the inner-edge drag handle for resizing panes (4px grid).
pub const RESIZE_HANDLE_PX: f32 = 8.0;

/// Match an unshifted digit key `1`–`9` (returning `0..9`).
pub fn unshifted_digit_index(key: &str, shift: bool, control: bool, alt: bool) -> Option<usize> {
    if shift || control || alt || key.len() != 1 {
        return None;
    }
    let b = key.as_bytes()[0];
    if (b'1'..=b'9').contains(&b) {
        Some((b - b'1') as usize)
    } else {
        None
    }
}

/// Match `Ctrl+1`–`Ctrl+9` (returning `0..9`).
pub fn ctrl_digit_index(key: &str, shift: bool, control: bool, alt: bool) -> Option<usize> {
    if shift || !control || alt || key.len() != 1 {
        return None;
    }
    let b = key.as_bytes()[0];
    if (b'1'..=b'9').contains(&b) {
        Some((b - b'1') as usize)
    } else {
        None
    }
}

/// Match `Shift+1`–`Shift+9` (returning `0..9`), accounting for GPUI on macOS
/// translating shifted number-row keys to `!`, `@`, `#`, `$`, `%`, `^`, `&`, `*`, `(`
/// (with or without `modifiers.shift` preserved).
pub fn shift_digit_index(key: &str, shift: bool, control: bool, alt: bool) -> Option<usize> {
    if control || alt {
        return None;
    }
    match key {
        "!" => Some(0),
        "@" => Some(1),
        "#" => Some(2),
        "$" => Some(3),
        "%" => Some(4),
        "^" => Some(5),
        "&" => Some(6),
        "*" => Some(7),
        "(" => Some(8),
        "1" if shift => Some(0),
        "2" if shift => Some(1),
        "3" if shift => Some(2),
        "4" if shift => Some(3),
        "5" if shift => Some(4),
        "6" if shift => Some(5),
        "7" if shift => Some(6),
        "8" if shift => Some(7),
        "9" if shift => Some(8),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digit_key_helpers_match_unshifted_ctrl_and_shift_variants() {
        assert_eq!(unshifted_digit_index("1", false, false, false), Some(0));
        assert_eq!(unshifted_digit_index("9", false, false, false), Some(8));
        assert_eq!(unshifted_digit_index("0", false, false, false), None);
        assert_eq!(unshifted_digit_index("1", true, false, false), None);
        assert_eq!(unshifted_digit_index("1", false, true, false), None);

        assert_eq!(ctrl_digit_index("1", false, true, false), Some(0));
        assert_eq!(ctrl_digit_index("4", false, true, false), Some(3));
        assert_eq!(ctrl_digit_index("1", false, false, false), None);
        assert_eq!(ctrl_digit_index("1", true, true, false), None);

        // Both shifted digit key and macOS shifted symbol forms are recognized.
        for (idx, (digit, sym)) in [
            ("1", "!"),
            ("2", "@"),
            ("3", "#"),
            ("4", "$"),
            ("5", "%"),
            ("6", "^"),
            ("7", "&"),
            ("8", "*"),
            ("9", "("),
        ]
        .into_iter()
        .enumerate()
        {
            assert_eq!(shift_digit_index(digit, true, false, false), Some(idx));
            assert_eq!(shift_digit_index(sym, true, false, false), Some(idx));
            assert_eq!(shift_digit_index(sym, false, false, false), Some(idx));
            assert_eq!(shift_digit_index(digit, false, false, false), None);
            assert_eq!(shift_digit_index(digit, true, true, false), None);
        }
    }
}
