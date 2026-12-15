//! Reads the frontmost app's interface as a text outline.
//!
//! The model asks for this with `inspect` when a picture alone is not enough, for example to
//! read small text or to find a control's exact position.

#[cfg(target_os = "macos")]
pub mod macos;

use std::fmt::Write;

/// A rectangle in global screen points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frame {
    /// Left edge.
    pub x: f64,
    /// Top edge.
    pub y: f64,
    /// Width.
    pub width: f64,
    /// Height.
    pub height: f64,
}

/// One interface element and its children.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Element {
    /// The accessibility role without its `AX` prefix, such as `Button`.
    pub role: String,
    /// The element's title or description.
    pub title: Option<String>,
    /// The element's value, such as a text field's contents.
    pub value: Option<String>,
    /// Where the element is on screen.
    pub frame: Option<Frame>,
    /// Child elements.
    pub children: Vec<Element>,
}

/// The frontmost app and the interface of its focused window.
#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    /// The app's display name.
    pub app_name: String,
    /// The app's bundle identifier, when it has one.
    pub bundle_id: Option<String>,
    /// The app's process id.
    pub process_id: i32,
    /// The focused window, or the whole app when no window is focused.
    pub root: Element,
}

/// Why the interface could not be read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InspectError {
    /// Accessibility permission is missing.
    #[error("Accessibility permission is missing. Run `openskydrive doctor --request`.")]
    PermissionDenied,
    /// No app is frontmost.
    #[error("There is no frontmost app to inspect.")]
    NoFrontmostApp,
}

/// Limits that keep the outline small enough to send to the model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RenderLimits {
    /// Most lines in the outline.
    pub max_lines: usize,
    /// Most characters kept from any title or value.
    pub max_text: usize,
}

impl Default for RenderLimits {
    fn default() -> Self {
        Self { max_lines: 250, max_text: 160 }
    }
}

/// Renders `snapshot` as an indented outline, one element per line:
/// `Role "title" = "value" [left,top,right,bottom]`.
///
/// `to_picture` converts a screen frame to picture pixels and returns `None` for elements
/// outside the picture; those are listed without coordinates. Containers that carry no text
/// are left out and their children are shown in their place.
pub fn render(
    snapshot: &Snapshot,
    to_picture: impl Fn(Frame) -> Option<[i64; 4]>,
    limits: RenderLimits,
) -> String {
    let mut lines = Vec::new();
    collect(&snapshot.root, 0, &to_picture, limits.max_text, &mut lines);
    let mut out = format!("Frontmost app: {}\n", snapshot.app_name);
    for line in lines.iter().take(limits.max_lines) {
        out.push_str(line);
        out.push('\n');
    }
    if lines.len() > limits.max_lines {
        // Writing to a String cannot fail.
        let _ = writeln!(out, "... {} more elements not shown", lines.len() - limits.max_lines);
    }
    out
}

fn collect(
    element: &Element,
    depth: usize,
    to_picture: &impl Fn(Frame) -> Option<[i64; 4]>,
    max_text: usize,
    lines: &mut Vec<String>,
) {
    let title = element.title.as_deref().map(str::trim).filter(|text| !text.is_empty());
    let value = element.value.as_deref().map(str::trim).filter(|text| !text.is_empty());
    let is_informative = title.is_some() || value.is_some() || element.children.is_empty();
    let child_depth = if is_informative || depth == 0 {
        let mut line = format!("{}{}", "  ".repeat(depth), element.role);
        // Writing to a String cannot fail.
        if let Some(title) = title {
            let _ = write!(line, " \"{}\"", shorten(title, max_text));
        }
        if let Some(value) = value {
            let _ = write!(line, " = \"{}\"", shorten(value, max_text));
        }
        if let Some([left, top, right, bottom]) = element.frame.and_then(to_picture) {
            let _ = write!(line, " [{left},{top},{right},{bottom}]");
        }
        lines.push(line);
        depth + 1
    } else {
        depth
    };
    for child in &element.children {
        collect(child, child_depth, to_picture, max_text, lines);
    }
}

/// Keeps at most `max` characters on one line, marking any cut with an ellipsis.
fn shorten(text: &str, max: usize) -> String {
    let single_line: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    if single_line.chars().count() <= max {
        return single_line;
    }
    let kept: String = single_line.chars().take(max).collect();
    format!("{kept}…")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leaf(role: &str, title: Option<&str>, value: Option<&str>) -> Element {
        Element {
            role: role.to_owned(),
            title: title.map(str::to_owned),
            value: value.map(str::to_owned),
            frame: Some(Frame { x: 10.0, y: 20.0, width: 30.0, height: 40.0 }),
            children: Vec::new(),
        }
    }

    fn snapshot(root: Element) -> Snapshot {
        Snapshot { app_name: "Notes".to_owned(), bundle_id: None, process_id: 1, root }
    }

    fn whole(frame: Frame) -> Option<[i64; 4]> {
        Some([
            frame.x as i64,
            frame.y as i64,
            (frame.x + frame.width) as i64,
            (frame.y + frame.height) as i64,
        ])
    }

    #[test]
    fn renders_titles_values_and_frames() {
        let root = Element {
            role: "Window".to_owned(),
            title: Some("Untitled".to_owned()),
            children: vec![leaf("Button", Some("Save"), None), leaf("TextArea", None, Some("hello"))],
            ..Element::default()
        };
        let text = render(&snapshot(root), whole, RenderLimits::default());
        assert_eq!(
            text,
            "Frontmost app: Notes\nWindow \"Untitled\"\n  Button \"Save\" [10,20,40,60]\n  TextArea = \"hello\" [10,20,40,60]\n"
        );
    }

    #[test]
    fn textless_containers_are_flattened() {
        let group = Element {
            role: "Group".to_owned(),
            children: vec![leaf("Button", Some("OK"), None)],
            ..Element::default()
        };
        let root = Element { role: "Window".to_owned(), children: vec![group], ..Element::default() };
        let text = render(&snapshot(root), whole, RenderLimits::default());
        assert!(!text.contains("Group"));
        assert!(text.contains("\n  Button \"OK\""));
    }

    #[test]
    fn elements_outside_the_picture_have_no_coordinates() {
        let text = render(&snapshot(leaf("Button", Some("Far"), None)), |_| None, RenderLimits::default());
        assert!(text.ends_with("Button \"Far\"\n"));
    }

    #[test]
    fn long_text_and_long_outlines_are_cut() {
        let children =
            (0..10).map(|index| leaf("Row", Some(&format!("row {index} with a long title")), None)).collect();
        let root = Element { role: "Window".to_owned(), children, ..Element::default() };
        let text = render(&snapshot(root), whole, RenderLimits { max_lines: 4, max_text: 5 });
        assert_eq!(text.lines().count(), 6);
        assert!(text.contains("Row \"row 0…\""));
        assert!(text.ends_with("... 7 more elements not shown\n"));
    }

    #[test]
    fn control_characters_become_spaces() {
        let text = render(&snapshot(leaf("Text", None, Some("a\nb"))), whole, RenderLimits::default());
        assert!(text.contains("= \"a b\""));
    }
}
