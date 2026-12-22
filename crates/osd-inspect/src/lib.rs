//! Reads the frontmost app's interface as a text outline.
//!
//! The model asks for this with `inspect` when a picture alone is not enough, for example to
//! read small text or to find a control's exact position.

#[cfg(target_os = "macos")]
pub mod macos;
pub mod read;
pub mod video;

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
    /// The frontmost app has no window to act on.
    #[error("The frontmost app has no window to arrange.")]
    NoWindow,
    /// The screen could not be asked what lies at a point, or did not answer in time.
    #[error("Could not read what is at that point.")]
    NotRead,
    /// The app did not carry out a change to its window.
    #[error("The app did not let its window {0}.")]
    WindowRefused(&'static str),
}

/// Where `window` puts a window inside the usable part of the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    /// The left half.
    LeftHalf,
    /// The right half.
    RightHalf,
    /// The top half.
    TopHalf,
    /// The bottom half.
    BottomHalf,
    /// The top-left quarter.
    TopLeft,
    /// The top-right quarter.
    TopRight,
    /// The bottom-left quarter.
    BottomLeft,
    /// The bottom-right quarter.
    BottomRight,
    /// Centered with comfortable margins (70% width x 78% height).
    Center,
    /// The left third.
    LeftThird,
    /// The center third.
    CenterThird,
    /// The right third.
    RightThird,
    /// All of it.
    Full,
}

/// A change to the frontmost window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WindowChange {
    /// Move and resize it to this frame.
    Place(Frame),
    /// Send it to the Dock.
    Minimize,
    /// Close it.
    Close,
}

/// The frame a window gets for `placement` inside `area`, the part of the screen that the
/// menu bar and the Dock leave free.
pub fn placed(area: Frame, placement: Placement) -> Frame {
    let half_w = (area.width / 2.0).floor();
    let half_h = (area.height / 2.0).floor();
    let third_w = (area.width / 3.0).floor();
    let two_thirds_w = (area.width * 2.0 / 3.0).floor();
    match placement {
        Placement::LeftHalf => Frame { width: half_w, ..area },
        Placement::RightHalf => Frame { x: area.x + half_w, width: area.width - half_w, ..area },
        Placement::TopHalf => Frame { height: half_h, ..area },
        Placement::BottomHalf => Frame { y: area.y + half_h, height: area.height - half_h, ..area },
        Placement::TopLeft => Frame { width: half_w, height: half_h, ..area },
        Placement::TopRight => {
            Frame { x: area.x + half_w, y: area.y, width: area.width - half_w, height: half_h }
        }
        Placement::BottomLeft => {
            Frame { x: area.x, y: area.y + half_h, width: half_w, height: area.height - half_h }
        }
        Placement::BottomRight => Frame {
            x: area.x + half_w,
            y: area.y + half_h,
            width: area.width - half_w,
            height: area.height - half_h,
        },
        Placement::Center => {
            let width = (area.width * 0.70).floor();
            let height = (area.height * 0.78).floor();
            let x = area.x + ((area.width - width) / 2.0).floor();
            let y = area.y + ((area.height - height) / 2.0).floor();
            Frame { x, y, width, height }
        }
        Placement::LeftThird => Frame { width: third_w, ..area },
        Placement::CenterThird => Frame { x: area.x + third_w, width: two_thirds_w - third_w, ..area },
        Placement::RightThird => Frame { x: area.x + two_thirds_w, width: area.width - two_thirds_w, ..area },
        Placement::Full => area,
    }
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
        // A password field's value is never shown, whatever reached the tree.
        if element.role == "SecureTextField" {
            line.push_str(" = hidden");
        } else if let Some(value) = value {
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
    let mut out = String::with_capacity(max.min(text.len()));
    let mut chars = text.chars().map(|c| if c.is_control() { ' ' } else { c });
    out.extend(chars.by_ref().take(max));
    if chars.next().is_some() {
        out.push('…');
    }
    out
}

/// Roles whose value is what the person or the assistant typed, not what the app shows.
const EDITABLE_ROLES: [&str; 5] = ["TextField", "TextArea", "ComboBox", "SecureTextField", "SearchField"];

/// The text the interface shows: every title and value, one per line, in tree order. The
/// values of editable fields are left out, so text just typed into a search field is not
/// mistaken for the page answering. Nothing is cut short.
pub fn shown_text(root: &Element) -> String {
    let mut lines = Vec::new();
    let mut pending = vec![root];
    while let Some(element) = pending.pop() {
        if let Some(title) = element.title.as_deref().filter(|title| !title.trim().is_empty()) {
            lines.push(title);
        }
        let is_editable = EDITABLE_ROLES.contains(&element.role.as_str());
        if let Some(value) = element.value.as_deref().filter(|value| !is_editable && !value.trim().is_empty())
        {
            lines.push(value);
        }
        // A web field shows what was typed in it as text inside it too: skipped whole.
        if !is_editable {
            // Reversed, so the stack hands the children out in their own order.
            pending.extend(element.children.iter().rev());
        }
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shown_text_lists_titles_and_values_but_not_what_was_typed_into_fields() {
        let root = Element {
            role: "Window".to_owned(),
            title: Some("Results".to_owned()),
            children: vec![
                Element {
                    children: vec![leaf("StaticText", None, Some("mechanical keyboards"))],
                    ..leaf("TextField", Some("Search"), Some("mechanical keyboards"))
                },
                leaf("Link", Some("Top keyboards of 2026"), None),
                leaf("StaticText", None, Some("42 results")),
                leaf("ComboBox", None, Some("typed")),
                leaf("Group", Some("  "), None),
            ],
            ..Element::default()
        };
        assert_eq!(shown_text(&root), "Results\nSearch\nTop keyboards of 2026\n42 results");
    }

    #[test]
    fn the_outline_never_shows_a_password_value() {
        let root = Element {
            role: "Window".to_owned(),
            children: vec![leaf("SecureTextField", Some("Password"), Some("hunter2"))],
            ..Element::default()
        };
        let snapshot = Snapshot { app_name: "Safari".to_owned(), bundle_id: None, process_id: 1, root };
        let outline = render(&snapshot, |_| None, RenderLimits { max_lines: 50, max_text: 80 });
        assert!(outline.contains("SecureTextField \"Password\" = hidden"), "{outline}");
        assert!(!outline.contains("hunter2"));
    }

    #[test]
    fn halves_share_the_area_without_a_gap_or_an_overlap() {
        let area = Frame { x: 0.0, y: 25.0, width: 1511.0, height: 900.0 };
        let left = placed(area, Placement::LeftHalf);
        let right = placed(area, Placement::RightHalf);
        assert_eq!(left, Frame { x: 0.0, y: 25.0, width: 755.0, height: 900.0 });
        assert_eq!(right, Frame { x: 755.0, y: 25.0, width: 756.0, height: 900.0 });
        assert_eq!(left.x + left.width, right.x);
        assert_eq!(right.x + right.width, area.x + area.width);
        assert_eq!(placed(area, Placement::Full), area);
    }

    #[test]
    fn quarters_thirds_vertical_halves_and_center_tile_without_gaps_or_overlaps() {
        let area = Frame { x: -1920.0, y: 25.0, width: 1919.0, height: 1055.0 };
        let top = placed(area, Placement::TopHalf);
        let bottom = placed(area, Placement::BottomHalf);
        assert_eq!(top.y + top.height, bottom.y);
        assert_eq!(bottom.y + bottom.height, area.y + area.height);

        let tl = placed(area, Placement::TopLeft);
        let tr = placed(area, Placement::TopRight);
        let bl = placed(area, Placement::BottomLeft);
        let br = placed(area, Placement::BottomRight);
        assert_eq!(tl.x + tl.width, tr.x);
        assert_eq!(tr.x + tr.width, area.x + area.width);
        assert_eq!(tl.y + tl.height, bl.y);
        assert_eq!(bl.y + bl.height, area.y + area.height);
        assert_eq!(br.x, tr.x);
        assert_eq!(br.y, bl.y);

        let l3 = placed(area, Placement::LeftThird);
        let c3 = placed(area, Placement::CenterThird);
        let r3 = placed(area, Placement::RightThird);
        assert_eq!(l3.x + l3.width, c3.x);
        assert_eq!(c3.x + c3.width, r3.x);
        assert_eq!(r3.x + r3.width, area.x + area.width);

        let center = placed(area, Placement::Center);
        assert!(center.x > area.x && center.x + center.width < area.x + area.width);
        assert!(center.y > area.y && center.y + center.height < area.y + area.height);
    }

    #[test]
    fn an_area_that_does_not_start_at_the_left_edge_keeps_its_offset() {
        let area = Frame { x: 80.0, y: 0.0, width: 1000.0, height: 700.0 };
        assert_eq!(placed(area, Placement::LeftHalf).x, 80.0);
        assert_eq!(placed(area, Placement::RightHalf).x, 580.0);
    }

    #[test]
    fn odd_widths_give_the_extra_point_to_the_right_half() {
        for width in [1.0, 3.0, 1001.0, 2559.0] {
            let area = Frame { x: 10.0, y: 0.0, width, height: 50.0 };
            let left = placed(area, Placement::LeftHalf);
            let right = placed(area, Placement::RightHalf);
            assert_eq!(left.width, (width / 2.0).floor(), "{width}");
            assert!(right.width >= left.width, "{width}");
            assert_eq!(left.width + right.width, width, "{width}");
            assert_eq!(left.x + left.width, right.x, "{width}");
        }
    }

    #[test]
    fn empty_and_tiny_areas_never_produce_negative_sizes() {
        for width in [0.0, 0.4, 1.0] {
            let area = Frame { x: 0.0, y: 0.0, width, height: 0.0 };
            for placement in [Placement::LeftHalf, Placement::RightHalf, Placement::Full] {
                let frame = placed(area, placement);
                assert!(frame.width >= 0.0, "{width} {placement:?}");
                assert!(frame.width <= width, "{width} {placement:?}");
            }
        }
        let none = Frame { x: 5.0, y: 5.0, width: 0.0, height: 0.0 };
        assert_eq!(placed(none, Placement::LeftHalf), none);
        assert_eq!(placed(none, Placement::RightHalf), none);
    }

    #[test]
    fn a_screen_left_of_the_main_one_keeps_its_negative_origin() {
        let area = Frame { x: -1920.0, y: 25.0, width: 1920.0, height: 1055.0 };
        let left = placed(area, Placement::LeftHalf);
        let right = placed(area, Placement::RightHalf);
        assert_eq!(left.x, -1920.0);
        assert_eq!(right.x, -960.0);
        assert_eq!(right.x + right.width, 0.0);
    }

    #[test]
    fn fractional_sizes_still_tile_exactly_and_height_and_y_are_untouched() {
        let area = Frame { x: -0.5, y: -37.25, width: 1000.75, height: 612.5 };
        let left = placed(area, Placement::LeftHalf);
        let right = placed(area, Placement::RightHalf);
        assert_eq!(left.width, 500.0);
        assert_eq!(right.x, area.x + 500.0);
        assert_eq!(right.width, 500.75);
        for frame in [left, right, placed(area, Placement::Full)] {
            assert_eq!(frame.y, area.y);
            assert_eq!(frame.height, area.height);
        }
    }

    #[test]
    fn window_errors_read_as_sentences() {
        let messages = [InspectError::NoWindow.to_string(), InspectError::WindowRefused("close").to_string()];
        assert_eq!(messages[0], "The frontmost app has no window to arrange.");
        assert_eq!(messages[1], "The app did not let its window close.");
        for message in messages {
            assert!(message.starts_with(char::is_uppercase) && message.ends_with('.'), "{message}");
        }
    }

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

    #[test]
    fn shorten_handles_zero_exact_and_control_char_boundaries() {
        assert_eq!([shorten("", 0), shorten("a", 0)], ["", "…"]);
        assert_eq!([shorten("a\nb", 3), shorten("a\tb", 2), shorten("héllo", 2)], ["a b", "a …", "hé…"]);
    }
}
