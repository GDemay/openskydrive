//! Multi-display metadata, selection, and formatting (pure; macOS discovery lives in [`crate::macos`]).

/// Geometry and identity of one active display in global screen points (origin at the primary
/// display's top-left corner; secondary displays to the left or above have negative origins).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DisplayInfo {
    /// macOS `CGDirectDisplayID`.
    pub id: u32,
    /// Deterministic 1-based display number (1 is always the main display; others sorted left to right).
    pub index: usize,
    /// True for the primary display (the one with the menu bar at origin 0,0).
    pub is_main: bool,
    /// Global X coordinate of the display's top-left corner in screen points.
    pub x: f64,
    /// Global Y coordinate of the display's top-left corner in screen points.
    pub y: f64,
    /// Width in screen points.
    pub width: f64,
    /// Height in screen points.
    pub height: f64,
}

impl DisplayInfo {
    /// True when the global screen point `(x, y)` lies inside this display's bounds.
    pub fn contains_point(self, x: f64, y: f64) -> bool {
        x >= self.x && x < self.x + self.width && y >= self.y && y < self.y + self.height
    }

    /// One-line human-readable summary of this display.
    pub fn summary(self) -> String {
        let tag = if self.is_main { " (main)" } else { "" };
        format!(
            "Display {}{tag}: {:.0}x{:.0} at ({:.0},{:.0}) [id={}]",
            self.index, self.width, self.height, self.x, self.y, self.id
        )
    }

    /// Short title for menus (for example `"Display 1 (Main) — 1512x982"`).
    pub fn menu_title(self) -> String {
        let tag = if self.is_main { " (Main)" } else { "" };
        format!("Display {}{tag}: {:.0}x{:.0}", self.index, self.width, self.height)
    }
}

/// Orders raw displays deterministically: main display first (`index = 1`), then remaining
/// displays sorted left-to-right by `x`, `y`, and `id`.
pub fn assign_indices(mut displays: Vec<DisplayInfo>) -> Vec<DisplayInfo> {
    displays.sort_by(|a, b| {
        b.is_main
            .cmp(&a.is_main)
            .then_with(|| a.x.total_cmp(&b.x))
            .then_with(|| a.y.total_cmp(&b.y))
            .then_with(|| a.id.cmp(&b.id))
    });
    for (idx, display) in displays.iter_mut().enumerate() {
        display.index = idx + 1;
    }
    displays
}

/// Resolves a CLI or command display selector (`"main"`, `"primary"`, a 1-based display index
/// like `"2"`, or a raw `CGDirectDisplayID`).
pub fn resolve_display<'a>(displays: &'a [DisplayInfo], selector: &str) -> Option<&'a DisplayInfo> {
    let trimmed = selector.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.eq_ignore_ascii_case("main") || trimmed.eq_ignore_ascii_case("primary") {
        return displays.iter().find(|display| display.is_main).or_else(|| displays.first());
    }
    if let Ok(number) = trimmed.parse::<u64>() {
        if let Ok(index) = usize::try_from(number)
            && let Some(found) = displays.iter().find(|display| display.index == index)
        {
            return Some(found);
        }
        if let Ok(id) = u32::try_from(number) {
            return displays.iter().find(|display| display.id == id);
        }
    }
    None
}

/// Returns the next display in index order after `current_id`, wrapping around to the first.
pub fn next_display(displays: &[DisplayInfo], current_id: u32) -> Option<&DisplayInfo> {
    if displays.is_empty() {
        return None;
    }
    let position = displays.iter().position(|display| display.id == current_id).unwrap_or(0);
    displays.get((position + 1) % displays.len())
}

/// Returns the display containing the global screen point `(x, y)`, if any.
pub fn display_containing_point(displays: &[DisplayInfo], x: f64, y: f64) -> Option<&DisplayInfo> {
    displays.iter().find(|display| display.contains_point(x, y))
}

/// Formats all connected displays, marking `active_id` when given.
pub fn format_display_list(displays: &[DisplayInfo], active_id: Option<u32>) -> String {
    if displays.is_empty() {
        return "No displays detected.".to_owned();
    }
    displays
        .iter()
        .map(|display| {
            let active = if active_id == Some(display.id) { " *active*" } else { "" };
            format!("{}{active}", display.summary())
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_displays() -> Vec<DisplayInfo> {
        assign_indices(vec![
            DisplayInfo {
                id: 200,
                index: 0,
                is_main: false,
                x: 1512.0,
                y: 0.0,
                width: 2560.0,
                height: 1440.0,
            },
            DisplayInfo { id: 100, index: 0, is_main: true, x: 0.0, y: 0.0, width: 1512.0, height: 982.0 },
            DisplayInfo {
                id: 300,
                index: 0,
                is_main: false,
                x: -1920.0,
                y: 0.0,
                width: 1920.0,
                height: 1080.0,
            },
        ])
    }

    #[test]
    fn assign_indices_puts_main_first_then_sorts_left_to_right() {
        let displays = sample_displays();
        assert_eq!(
            displays.iter().map(|d| (d.index, d.id)).collect::<Vec<_>>(),
            vec![(1, 100), (2, 300), (3, 200)]
        );
    }

    #[test]
    fn resolve_display_supports_main_index_and_raw_id() {
        let displays = sample_displays();
        assert_eq!(resolve_display(&displays, "main").map(|d| d.id), Some(100));
        assert_eq!(resolve_display(&displays, "PRIMARY").map(|d| d.id), Some(100));
        assert_eq!(resolve_display(&displays, "1").map(|d| d.id), Some(100));
        assert_eq!(resolve_display(&displays, "2").map(|d| d.id), Some(300));
        assert_eq!(resolve_display(&displays, "3").map(|d| d.id), Some(200));
        assert_eq!(resolve_display(&displays, "200").map(|d| d.id), Some(200));
        assert_eq!(resolve_display(&displays, "4"), None);
        assert_eq!(resolve_display(&displays, "bogus"), None);
    }

    #[test]
    fn next_display_wraps_and_point_lookup_handles_negative_origins() {
        let displays = sample_displays();
        assert_eq!(next_display(&displays, 100).map(|d| d.id), Some(300));
        assert_eq!(next_display(&displays, 300).map(|d| d.id), Some(200));
        assert_eq!(next_display(&displays, 200).map(|d| d.id), Some(100));

        assert_eq!(display_containing_point(&displays, -500.0, 200.0).map(|d| d.id), Some(300));
        assert_eq!(display_containing_point(&displays, 500.0, 200.0).map(|d| d.id), Some(100));
        assert_eq!(display_containing_point(&displays, 2000.0, 200.0).map(|d| d.id), Some(200));
        assert_eq!(display_containing_point(&displays, 9000.0, 200.0), None);
    }

    #[test]
    fn format_display_list_marks_active_display() {
        let displays = sample_displays();
        let text = format_display_list(&displays, Some(300));
        assert!(text.contains("Display 1 (main): 1512x982"));
        assert!(text.contains("Display 2: 1920x1080 at (-1920,0) [id=300] *active*"));
        assert!(text.contains("Display 3: 2560x1440"));
    }
}
