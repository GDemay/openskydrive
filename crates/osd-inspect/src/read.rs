//! `read`: the front window as a short page of text, the way a person would describe it.
//!
//! One line per thing that matters: headings, text, images with a name, and the controls
//! (links, buttons, fields, boxes to tick, menus). Controls get a number and the middle of
//! their box in picture pixels, so they can be clicked exactly. Only what is on the screen
//! is listed; what lies outside is counted. Containers without text are left out, and text
//! that only repeats a control's own name is not listed twice.

use crate::{Element, Frame, Snapshot};
use std::fmt::Write;

/// The most characters a reading takes, so it stays cheap to send.
pub const MAX_READING_CHARS: usize = 4000;
/// The most characters kept of one name or value.
const MAX_NAME_CHARS: usize = 120;

/// A control listed in a reading, by its number.
#[derive(Debug, Clone, PartialEq)]
pub struct Ref {
    /// The number shown as `#N`, from 1.
    pub number: usize,
    /// The control's box on the screen, in screen points: the part that shows.
    pub frame: Frame,
    /// Its whole box, which is larger than `frame` when the control runs past what shows
    /// (a long text area in a scrolled view).
    pub whole: Frame,
    /// What kind of control it is, as `read` names it: `link`, `button`, `field` ...
    pub kind: &'static str,
    /// Its name as shown, if it has one.
    pub name: Option<String>,
    /// What it holds or shows as chosen, as shown; never a password's.
    pub value: Option<String>,
    /// True for a combo box, a menu whose text can also be typed in.
    pub is_editable: bool,
    /// The last line of plain text or heading before it, which tells apart controls with
    /// the same name in a list (the "Delete" of one row from that of the next).
    pub context: Option<String>,
    /// True when another control in the same reading has the same kind and name.
    pub is_name_shared: bool,
}

/// The index of the menu item titled `option`: the same words ignoring case, or else the
/// only item whose title starts with them as [`is_picked`] allows. `None` when no item, or
/// more than one, could be meant.
pub fn choose_item(titles: &[String], option: &str) -> Option<usize> {
    let wanted = option.trim().to_lowercase();
    if wanted.is_empty() {
        return None;
    }
    if let Some(index) = titles.iter().position(|title| title.trim().to_lowercase() == wanted) {
        return Some(index);
    }
    let mut matches = titles.iter().enumerate().filter(|(_, title)| is_picked(title, option));
    let (index, _) = matches.next()?;
    matches.next().is_none().then_some(index)
}

/// True when the element with the keyboard focus is the control whose whole box is
/// `target`: its middle lies inside it, and it is no bigger (a web field's focus can be its
/// inner text area or its outer box with the border).
pub fn is_focus_on(target: &Frame, focused: Option<&Frame>) -> bool {
    let Some(focused) = focused else { return false };
    // Never a container: the page or window that holds the focus after a click on a
    // disabled field also holds the field.
    let is_small_enough =
        focused.width <= target.width + FOCUS_MARGIN && focused.height <= target.height + FOCUS_MARGIN;
    is_small_enough && contains_middle(target, focused, FOCUS_MARGIN)
}

/// How much bigger, in points, a focused element may be than the control it belongs to
/// (a web field's outer box with its border).
const FOCUS_MARGIN: f64 = 8.0;

/// True when the middle of `inner` lies inside `outer` grown by `margin` on every side.
fn contains_middle(outer: &Frame, inner: &Frame, margin: f64) -> bool {
    let (x, y) = (inner.x + inner.width / 2.0, inner.y + inner.height / 2.0);
    x >= outer.x - margin
        && x <= outer.x + outer.width + margin
        && y >= outer.y - margin
        && y <= outer.y + outer.height + margin
}

/// True when a menu at `menu` can be the list `control` opened: pop-up lists open over
/// their control's column, on it or right above or below it. A menu with no frame cannot
/// be placed.
pub fn is_menu_by(menu: Option<&Frame>, control: &Frame) -> bool {
    let Some(menu) = menu else { return false };
    let is_over_column = menu.x <= control.x + control.width && menu.x + menu.width >= control.x;
    let is_by_row =
        menu.y <= control.y + control.height + MENU_REACH && menu.y + menu.height >= control.y - MENU_REACH;
    is_over_column && is_by_row && menu.width > 0.0 && menu.height > 0.0
}

/// How far, in points, above or below its control a pop-up list may open.
const MENU_REACH: f64 = 40.0;

/// True when a menu showing `shown` has `option` chosen: the same words, ignoring case and
/// the spaces around them, or `shown` starting with them followed by more words, as in
/// "Mexico (MX)" for "Mexico".
pub fn is_picked(shown: &str, option: &str) -> bool {
    let shown = shown.trim().to_lowercase();
    let option = option.trim().to_lowercase();
    if option.is_empty() {
        return false;
    }
    shown == option || shown.strip_prefix(&option).is_some_and(|rest| rest.starts_with([' ', '(', ',', '-']))
}

/// How far, in screen points, a control's middle may have moved and still be the same one.
const SAME_PLACE: f64 = 12.0;

/// The control in `fresh` that is `old` from an earlier reading: the same kind and name,
/// with its middle within [`SAME_PLACE`]. `None` when the page has changed so much that it
/// cannot be told, and the model must read again.
pub fn find_again<'a>(old: &Ref, fresh: &'a [Ref]) -> Option<&'a Ref> {
    let namesakes: Vec<&Ref> =
        fresh.iter().filter(|candidate| candidate.kind == old.kind && candidate.name == old.name).collect();
    // The text before a control tells apart controls that share a name (the "Delete" of each
    // row). A control alone with its name keeps its identity when that text changes, as a
    // character count does when a field is filled.
    let must_share_context = old.is_name_shared || namesakes.len() > 1;
    nearest(
        old,
        namesakes.into_iter().filter(|candidate| !must_share_context || candidate.context == old.context),
    )
}

/// The control in `fresh` of the same kind as `old` and at its place, whatever its name now:
/// a menu whose name is the option it shows changes name when an option is picked.
pub fn find_at<'a>(old: &Ref, fresh: &'a [Ref]) -> Option<&'a Ref> {
    nearest(old, fresh.iter().filter(|candidate| candidate.kind == old.kind))
}

/// The candidate whose middle is nearest that of `old`, if within [`SAME_PLACE`].
fn nearest<'a>(old: &Ref, candidates: impl Iterator<Item = &'a Ref>) -> Option<&'a Ref> {
    let middle = |frame: &Frame| (frame.x + frame.width / 2.0, frame.y + frame.height / 2.0);
    let (x, y) = middle(&old.frame);
    candidates
        .map(|candidate| {
            let (cx, cy) = middle(&candidate.frame);
            (candidate, (cx - x).hypot(cy - y))
        })
        .filter(|(_, distance)| *distance <= SAME_PLACE)
        .min_by(|(_, first), (_, second)| first.total_cmp(second))
        .map(|(candidate, _)| candidate)
}

/// What `read` gives: the text for the model, and the numbered controls.
#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    /// The text sent to the model.
    pub text: String,
    /// The numbered controls, in order.
    pub refs: Vec<Ref>,
}

/// How a role is shown, and whether it is a control that gets a number.
fn kind_of(role: &str) -> Option<(&'static str, bool)> {
    Some(match role {
        "Link" => ("link", true),
        "Button" | "MenuButton" => ("button", true),
        "TextField" | "TextArea" | "SearchField" | "SecureTextField" => ("field", true),
        "CheckBox" => ("checkbox", true),
        "RadioButton" => ("option", true),
        "PopUpButton" | "ComboBox" => ("menu", true),
        "MenuItem" | "MenuBarItem" => ("menu item", true),
        "Tab" => ("tab", true),
        "Slider" | "Incrementor" | "Stepper" => ("slider", true),
        "DisclosureTriangle" => ("disclosure", true),
        "Heading" => ("heading", false),
        "StaticText" | "Text" => ("text", false),
        "Image" => ("image", false),
        _ => return None,
    })
}

/// Reads `snapshot`. `to_picture` gives an element's box in picture pixels
/// (left, top, right, bottom), or `None` when it is outside the picture.
pub fn read(snapshot: &Snapshot, to_picture: impl Fn(Frame) -> Option<[i64; 4]>) -> Reading {
    let mut reader = Reader {
        to_picture: &to_picture,
        lines: Vec::new(),
        refs: Vec::new(),
        numbered: 0,
        off_screen: 0,
        last_text: None,
    };
    // A window on another display is not in the picture at all: say so, rather than
    // suggesting a scroll that would never bring it into view.
    if snapshot.root.frame.is_some_and(|frame| to_picture(frame).is_none()) {
        return Reading {
            text: format!(
                "{}\nThe front window is not on the screen in the picture (it may be on another display).\n",
                shorten(&snapshot.app_name)
            ),
            refs: Vec::new(),
        };
    }
    reader.visit(&snapshot.root, None, None);
    let window = snapshot.root.title.as_deref().map(str::trim).filter(|title| !title.is_empty());
    // Shortened like any name: a web page sets its own title, and it must not crowd out
    // the page or pass for something else.
    let mut text = match window {
        Some(title) => format!("{}, window \"{}\"\n", shorten(&snapshot.app_name), shorten(title)),
        None => format!("{}\n", shorten(&snapshot.app_name)),
    };
    let mut shown = 0;
    let mut kept_numbers = 0;
    for (line, numbered) in &reader.lines {
        // Room is kept for the closing line.
        if text.len() + line.len() + 1 > MAX_READING_CHARS - 80 {
            break;
        }
        text.push_str(line);
        text.push('\n');
        shown += 1;
        kept_numbers = *numbered;
    }
    let cut = reader.lines.len() - shown;
    if cut > 0 {
        // Writing to a String cannot fail.
        let _ = writeln!(text, "… {cut} more lines not shown");
    }
    if reader.off_screen > 0 {
        let _ =
            writeln!(text, "… {} more elements outside the screen; scroll to see them", reader.off_screen);
    }
    // A control whose line was cut cannot be referred to.
    reader.refs.retain(|item| item.number <= kept_numbers);
    let shared: Vec<bool> = reader
        .refs
        .iter()
        .map(|item| {
            reader.refs.iter().filter(|other| other.kind == item.kind && other.name == item.name).count() > 1
        })
        .collect();
    for (item, is_shared) in reader.refs.iter_mut().zip(shared) {
        item.is_name_shared = is_shared;
    }
    Reading { text, refs: reader.refs }
}

struct Reader<'a, F: Fn(Frame) -> Option<[i64; 4]>> {
    to_picture: &'a F,
    /// Each line, with the number of controls listed up to and including it.
    lines: Vec<(String, usize)>,
    refs: Vec<Ref>,
    /// Controls numbered so far.
    numbered: usize,
    /// The last line of plain text or heading so far.
    last_text: Option<String>,
    off_screen: usize,
}

impl<F: Fn(Frame) -> Option<[i64; 4]>> Reader<'_, F> {
    /// Lists `element` and what is inside it. `named` is the name of the control it sits
    /// in, whose repeats are skipped.
    /// `clip` is the visible part of the nearest window, web page or scrolled area around it,
    /// in screen points: what lies outside it is hidden even when it is inside the picture.
    fn visit(&mut self, element: &Element, named: Option<&str>, clip: Option<Frame>) {
        let mut title = element.title.as_deref().map(str::trim).filter(|text| !text.is_empty());
        let mut value = element.value.as_deref().map(str::trim).filter(|text| !text.is_empty());
        // A box with no size (a wrapper on a web page) says nothing about where its contents
        // are: it is looked into as if it had none.
        let frame = element.frame.filter(|frame| frame.width > 0.0 && frame.height > 0.0);
        let visible = frame.map(|frame| match clip {
            Some(clip) => intersection(frame, clip),
            None => Some(frame),
        });
        // A box hidden by the area around it counts as outside the screen, like one outside the
        // picture; a visible one is kept to the part that shows.
        let box_in_picture = match (frame, visible) {
            (Some(whole), Some(None)) => Some((whole, None)),
            (_, Some(Some(shown))) => Some((shown, (self.to_picture)(shown))),
            _ => None,
        };
        let clip = match (visible, CLIPPING_ROLES.contains(&element.role.as_str())) {
            (Some(Some(frame)), true) => Some(frame),
            _ => clip,
        };
        // Something with a box outside the picture is off the screen, with all it holds.
        if let Some((_, None)) = box_in_picture {
            self.off_screen += count_listed(element);
            return;
        }
        let Some((kind, is_control)) = kind_of(&element.role) else {
            for child in &element.children {
                self.visit(child, named, clip);
            }
            return;
        };
        // A web heading keeps its level in the value and its words in the text inside it.
        let heading_words;
        if kind == "heading" {
            value = None;
            if title.is_none() {
                heading_words = words_inside(element);
                title = Some(heading_words.as_str()).filter(|words| !words.is_empty());
            }
        }
        // Plain text keeps its words in the value: they are its name.
        if !is_control && title.is_none() {
            title = value.take();
        }
        let is_field = kind == "field";
        let is_repeat = !is_control
            && named.is_some_and(|name| [title, value].into_iter().flatten().all(|text| name.contains(text)));
        let has_text = title.is_some() || value.is_some();
        if !is_repeat && (has_text || is_control) {
            let mut line = String::new();
            // Only a control with a known place gets a number: one without could not be acted on.
            if is_control && box_in_picture.is_some() {
                self.numbered += 1;
                let number = self.numbered;
                // Writing to a String cannot fail.
                let _ = write!(line, "#{number} ");
                if let Some((frame, _)) = box_in_picture {
                    self.refs.push(Ref {
                        number,
                        frame,
                        whole: element.frame.unwrap_or(frame),
                        kind,
                        name: title.map(shorten),
                        value: value.filter(|_| element.role != "SecureTextField").map(shorten),
                        is_editable: element.role == "ComboBox",
                        context: self.last_text.clone(),
                        is_name_shared: false,
                    });
                }
            }
            line.push_str(kind);
            if let Some(title) = title {
                let _ = write!(line, " \"{}\"", shorten(title));
            }
            if let Some(value) = value {
                let shown = match (element.role.as_str(), kind, value) {
                    // A password is never sent, whatever the field reports.
                    ("SecureTextField", ..) => "hidden".to_owned(),
                    (_, "checkbox", "1") => "ticked".to_owned(),
                    (_, "checkbox", "0") => "not ticked".to_owned(),
                    _ => format!("\"{}\"", shorten(value)),
                };
                let _ = write!(line, " = {shown}");
            }
            if let Some((_, Some([left, top, right, bottom]))) = box_in_picture
                && is_control
            {
                let _ = write!(line, " at {},{}", (left + right) / 2, (top + bottom) / 2);
            }
            if !is_control {
                self.last_text = title.or(value).map(shorten);
            }
            self.lines.push((line, self.numbered));
        }
        // What was typed in a field shows inside it again; a control's name inside it too.
        if is_field {
            return;
        }
        let inner_name = if is_control || kind == "heading" { title.or(named) } else { named };
        for child in &element.children {
            self.visit(child, inner_name, clip);
        }
    }
}

/// Roles whose visible part hides what lies outside it: what is scrolled out of a page or a
/// list is still inside the picture, under or beside it.
const CLIPPING_ROLES: [&str; 4] = ["Window", "WebArea", "ScrollArea", "SplitGroup"];

/// The part two boxes share, if any.
fn intersection(first: Frame, second: Frame) -> Option<Frame> {
    let left = first.x.max(second.x);
    let top = first.y.max(second.y);
    let right = (first.x + first.width).min(second.x + second.width);
    let bottom = (first.y + first.height).min(second.y + second.height);
    (right > left && bottom > top).then_some(Frame {
        x: left,
        y: top,
        width: right - left,
        height: bottom - top,
    })
}

/// The words of the text inside `element`, joined with spaces.
fn words_inside(element: &Element) -> String {
    let mut words = Vec::new();
    let mut pending: Vec<&Element> = element.children.iter().rev().collect();
    while let Some(inner) = pending.pop() {
        if matches!(inner.role.as_str(), "StaticText" | "Text") {
            words.extend(inner.value.as_deref().or(inner.title.as_deref()).map(str::trim));
        }
        pending.extend(inner.children.iter().rev());
    }
    words.into_iter().filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ")
}

/// How many lines `element` and what it holds would give, for the count of what is off the
/// screen.
fn count_listed(element: &Element) -> usize {
    let own = usize::from(kind_of(&element.role).is_some());
    own + element.children.iter().map(count_listed).sum::<usize>()
}

/// Text on one line, without control characters.
fn clean(text: &str) -> String {
    text.chars().map(|character| if character.is_control() { ' ' } else { character }).collect()
}

/// At most [`MAX_NAME_CHARS`] characters of `text` on one line, with an ellipsis when cut,
/// and with any double quote turned into a single one so the line stays readable.
fn shorten(text: &str) -> String {
    let cleaned = clean(text).replace('"', "'");
    let mut out: String = cleaned.chars().take(MAX_NAME_CHARS).collect();
    if cleaned.chars().count() > MAX_NAME_CHARS {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn element(role: &str, title: Option<&str>, value: Option<&str>, y: f64) -> Element {
        Element {
            role: role.to_owned(),
            title: title.map(str::to_owned),
            value: value.map(str::to_owned),
            frame: Some(Frame { x: 100.0, y, width: 200.0, height: 20.0 }),
            children: Vec::new(),
        }
    }

    fn with(mut parent: Element, children: Vec<Element>) -> Element {
        parent.children = children;
        parent
    }

    /// Boxes below y = 1000 are outside the picture; the picture is the screen halved.
    fn half(frame: Frame) -> Option<[i64; 4]> {
        (frame.y < 1000.0).then(|| {
            [frame.x, frame.y, frame.x + frame.width, frame.y + frame.height]
                .map(|value| (value / 2.0) as i64)
        })
    }

    fn page(children: Vec<Element>) -> Snapshot {
        // A window taller than the picture, so the picture decides what is on the screen.
        let frame = Some(Frame { x: 0.0, y: 0.0, width: 4000.0, height: 400_000.0 });
        let window = with(
            Element { frame, ..element("Window", Some("DuckDuckGo"), None, 0.0) },
            vec![with(Element { role: "Group".to_owned(), ..Element::default() }, children)],
        );
        Snapshot { app_name: "Safari".to_owned(), bundle_id: None, process_id: 1, root: window }
    }

    #[test]
    fn a_page_reads_as_numbered_controls_and_plain_text() {
        let reading = read(
            &page(vec![
                element("Heading", Some("Results"), None, 10.0),
                with(
                    element("TextField", Some("Search"), Some("ml course"), 40.0),
                    vec![element("StaticText", None, Some("ml course"), 40.0)],
                ),
                with(
                    element("Link", Some("Machine Learning, Coursera"), None, 80.0),
                    vec![element("StaticText", None, Some("Machine Learning"), 80.0)],
                ),
                element("StaticText", None, Some("42 results"), 120.0),
                element("CheckBox", Some("Safe search"), Some("1"), 160.0),
                element("Button", None, None, 200.0),
            ]),
            half,
        );
        assert_eq!(
            reading.text,
            "Safari, window \"DuckDuckGo\"\n\
             heading \"Results\"\n\
             #1 field \"Search\" = \"ml course\" at 100,25\n\
             #2 link \"Machine Learning, Coursera\" at 100,45\n\
             text \"42 results\"\n\
             #3 checkbox \"Safe search\" = ticked at 100,85\n\
             #4 button at 100,105\n"
        );
        assert_eq!(reading.refs.iter().map(|r| r.number).collect::<Vec<_>>(), vec![1, 2, 3, 4]);
        assert_eq!(reading.refs[1].frame.y, 80.0);
    }

    #[test]
    fn what_lies_outside_the_screen_is_counted_not_listed() {
        let reading = read(
            &page(vec![
                element("Link", Some("Seen"), None, 10.0),
                with(
                    element("Group", None, None, 2000.0),
                    vec![
                        element("Link", Some("Below"), None, 2000.0),
                        element("StaticText", None, Some("Also below"), 2020.0),
                    ],
                ),
            ]),
            half,
        );
        assert!(reading.text.contains("#1 link \"Seen\""), "{}", reading.text);
        assert!(!reading.text.contains("Below"));
        assert!(reading.text.ends_with("… 2 more elements outside the screen; scroll to see them\n"));
        assert_eq!(reading.refs.len(), 1);
    }

    #[test]
    fn a_long_page_is_cut_to_the_limit_and_says_so() {
        let links =
            (0..400).map(|index| element("Link", Some(&format!("Result number {index}")), None, 10.0));
        let reading = read(&page(links.collect()), half);
        assert!(reading.text.len() <= MAX_READING_CHARS, "{}", reading.text.len());
        assert!(reading.text.contains("more lines not shown"));
        let last_line = reading.text.lines().rev().nth(1).unwrap_or_default();
        let last_number = reading.refs.last().map(|r| r.number).unwrap_or_default();
        assert!(last_line.starts_with(&format!("#{last_number} ")), "{last_line}");
    }

    #[test]
    fn names_are_kept_short_on_one_line_and_quotes_stay_readable() {
        let long = "a".repeat(300);
        let reading = read(
            &page(vec![
                element("StaticText", None, Some(&long), 10.0),
                element("Link", Some("Say \"hi\"\nnow"), None, 30.0),
            ]),
            half,
        );
        let lines: Vec<&str> = reading.text.lines().collect();
        assert_eq!(lines[1], format!("text \"{}…\"", "a".repeat(MAX_NAME_CHARS)));
        assert_eq!(lines[2], "#1 link \"Say 'hi' now\" at 100,20");
    }

    #[test]
    fn what_a_scrolled_area_hides_is_counted_as_outside_the_screen() {
        // The area shows y 0 to 100; the second link is below it, though inside the picture.
        let area = Element {
            frame: Some(Frame { x: 0.0, y: 0.0, width: 400.0, height: 100.0 }),
            ..element("ScrollArea", None, None, 0.0)
        };
        let reading = read(
            &page(vec![with(
                area,
                vec![
                    element("Link", Some("Shown"), None, 40.0),
                    element("Link", Some("Hidden"), None, 300.0),
                ],
            )]),
            half,
        );
        assert!(reading.text.contains("#1 link \"Shown\""), "{}", reading.text);
        assert!(!reading.text.contains("Hidden"));
        assert!(reading.text.contains("1 more elements outside the screen"));
    }

    #[test]
    fn a_window_on_another_display_is_said_to_be_so() {
        let mut snapshot = page(vec![element("Link", Some("Away"), None, 10.0)]);
        snapshot.root.frame = Some(Frame { x: 0.0, y: 5000.0, width: 800.0, height: 600.0 });
        let reading = read(&snapshot, half);
        assert!(reading.text.contains("not on the screen in the picture"), "{}", reading.text);
        assert!(!reading.text.contains("scroll"));
        assert!(reading.refs.is_empty());
    }

    #[test]
    fn a_web_heading_reads_as_its_words_not_its_level() {
        let heading = with(
            element("Heading", None, Some("2"), 10.0),
            vec![element("StaticText", None, Some("Results"), 10.0)],
        );
        let titled = with(
            element("Heading", Some("Courses"), Some("3"), 40.0),
            vec![element("StaticText", None, Some("Courses"), 40.0)],
        );
        let reading = read(&page(vec![heading, titled]), half);
        let lines: Vec<&str> = reading.text.lines().skip(1).collect();
        assert_eq!(lines, vec!["heading \"Results\"", "heading \"Courses\""]);
    }

    #[test]
    fn a_wrapper_with_no_size_is_looked_into() {
        let wrapper = Element {
            frame: Some(Frame { x: 0.0, y: 0.0, width: 0.0, height: 0.0 }),
            ..element("Group", None, None, 0.0)
        };
        let reading =
            read(&page(vec![with(wrapper, vec![element("Link", Some("Inside"), None, 10.0)])]), half);
        assert!(reading.text.contains("#1 link \"Inside\""), "{}", reading.text);
        assert!(!reading.text.contains("outside the screen"));
    }

    #[test]
    fn a_password_field_never_shows_its_value() {
        let reading =
            read(&page(vec![element("SecureTextField", Some("Password"), Some("hunter2"), 10.0)]), half);
        assert!(reading.text.contains("#1 field \"Password\" = hidden"), "{}", reading.text);
        assert!(!reading.text.contains("hunter2"));
    }

    #[test]
    fn containers_without_a_box_are_looked_into() {
        let snapshot = page(vec![with(
            Element { role: "List".to_owned(), ..Element::default() },
            vec![element("Link", Some("Inside"), None, 10.0)],
        )]);
        assert!(read(&snapshot, half).text.contains("#1 link \"Inside\""));
    }

    fn bare(role: &str, children: Vec<Element>) -> Element {
        Element { role: role.to_owned(), children, ..Element::default() }
    }

    fn without_frame(mut item: Element) -> Element {
        item.frame = None;
        item
    }

    fn numbers_in(text: &str) -> Vec<usize> {
        text.lines()
            .filter_map(|line| line.strip_prefix('#'))
            .filter_map(|rest| rest.split(' ').next()?.parse().ok())
            .collect()
    }

    #[test]
    fn an_empty_window_without_a_title_reads_as_just_the_app_name() {
        let snapshot = Snapshot {
            app_name: "Safari".to_owned(),
            bundle_id: None,
            process_id: 1,
            root: bare("Window", Vec::new()),
        };
        let reading = read(&snapshot, half);
        assert_eq!(reading.text, "Safari\n");
        assert!(reading.refs.is_empty());
    }

    #[test]
    fn an_empty_window_with_a_title_still_names_the_window() {
        let snapshot = page(Vec::new());
        assert_eq!(read(&snapshot, half).text, "Safari, window \"DuckDuckGo\"\n");
    }

    #[test]
    fn a_blank_window_title_counts_as_no_title() {
        let mut snapshot = page(Vec::new());
        snapshot.root.title = Some("   ".to_owned());
        assert_eq!(read(&snapshot, half).text, "Safari\n");
    }

    #[test]
    fn a_link_deep_inside_a_list_inside_groups_is_still_listed() {
        let deep = bare(
            "Group",
            vec![bare(
                "Group",
                vec![bare("List", vec![bare("Group", vec![element("Link", Some("Deep"), None, 10.0)])])],
            )],
        );
        let reading = read(&page(vec![deep]), half);
        assert!(reading.text.contains("#1 link \"Deep\" at 100,10"), "{}", reading.text);
        assert_eq!(reading.refs.len(), 1);
    }

    #[test]
    fn a_control_without_a_box_is_listed_without_a_number_or_position() {
        let reading = read(
            &page(vec![
                element("Link", Some("First"), None, 10.0),
                without_frame(element("Button", Some("Hidden box"), None, 0.0)),
                element("Link", Some("Third"), None, 50.0),
            ]),
            half,
        );
        assert!(reading.text.contains("\nbutton \"Hidden box\"\n"), "{}", reading.text);
        assert!(reading.text.contains("#2 link \"Third\" at"), "{}", reading.text);
        let ref_numbers: Vec<usize> = reading.refs.iter().map(|item| item.number).collect();
        assert_eq!(ref_numbers, vec![1, 2]);
    }

    #[test]
    fn numbers_in_the_text_are_consecutive_and_every_ref_matches_one() {
        let reading = read(
            &page(vec![
                element("Link", Some("A"), None, 10.0),
                without_frame(element("Button", Some("B"), None, 0.0)),
                element("CheckBox", Some("C"), Some("0"), 30.0),
                element("Link", Some("Below"), None, 5000.0),
                element("Button", Some("D"), None, 50.0),
            ]),
            half,
        );
        let in_text = numbers_in(&reading.text);
        assert_eq!(in_text, vec![1, 2, 3]);
        let ref_numbers: Vec<usize> = reading.refs.iter().map(|item| item.number).collect();
        assert_eq!(ref_numbers, in_text, "every number shown can be acted on");
    }

    #[test]
    fn a_cut_page_keeps_refs_only_for_the_lines_shown() {
        let links =
            (0..400).map(|index| element("Link", Some(&format!("Result number {index}")), None, 10.0));
        let reading = read(&page(links.collect()), half);
        let shown = numbers_in(&reading.text);
        assert!(!shown.is_empty() && shown.len() < 400);
        let ref_numbers: Vec<usize> = reading.refs.iter().map(|item| item.number).collect();
        assert_eq!(ref_numbers, shown);
    }

    #[test]
    fn a_cut_page_with_multibyte_names_never_passes_the_limit() {
        for name in ["😀😀😀😀😀😀😀😀😀😀", "مرحبا بالعالم كيف حالك اليوم", "日本語のテキスト"]
        {
            let links = (0..300).map(|index| element("Link", Some(&format!("{name} {index}")), None, 10.0));
            let reading = read(&page(links.collect()), half);
            assert!(reading.text.len() <= MAX_READING_CHARS, "{name}: {}", reading.text.len());
            assert!(reading.text.contains("more lines not shown"));
            let ref_numbers: Vec<usize> = reading.refs.iter().map(|item| item.number).collect();
            assert_eq!(ref_numbers, numbers_in(&reading.text));
        }
    }

    #[test]
    fn a_cut_page_that_also_has_off_screen_elements_stays_within_the_limit() {
        let mut children: Vec<Element> = (0..400)
            .map(|index| element("Link", Some(&format!("Result number {index}")), None, 10.0))
            .collect();
        children.extend((0..99_999).map(|_| element("Link", Some("Far"), None, 5000.0)).take(100_000));
        let reading = read(&page(children), half);
        assert!(reading.text.contains("more lines not shown"));
        assert!(reading.text.contains("outside the screen"));
        assert!(reading.text.len() <= MAX_READING_CHARS, "{}", reading.text.len());
    }

    #[test]
    fn a_very_long_app_name_or_window_title_cannot_push_the_reading_past_the_limit() {
        let mut snapshot = page(vec![element("Link", Some("Seen"), None, 10.0)]);
        snapshot.app_name = "a".repeat(10_000);
        snapshot.root.title = Some("t".repeat(10_000));
        let reading = read(&snapshot, half);
        assert!(reading.text.len() <= MAX_READING_CHARS, "{}", reading.text.len());
    }

    #[test]
    fn a_checkbox_shows_ticked_not_ticked_and_any_other_value_as_it_is() {
        let reading = read(
            &page(vec![
                element("CheckBox", Some("On"), Some("1"), 10.0),
                element("CheckBox", Some("Off"), Some("0"), 30.0),
                element("CheckBox", Some("Mixed"), Some("2"), 50.0),
                element("CheckBox", Some("Words"), Some("yes"), 70.0),
                element("CheckBox", Some("Unknown"), None, 90.0),
            ]),
            half,
        );
        let lines: Vec<&str> = reading.text.lines().skip(1).collect();
        assert_eq!(lines[0], "#1 checkbox \"On\" = ticked at 100,10");
        assert_eq!(lines[1], "#2 checkbox \"Off\" = not ticked at 100,20");
        assert_eq!(lines[2], "#3 checkbox \"Mixed\" = \"2\" at 100,30");
        assert_eq!(lines[3], "#4 checkbox \"Words\" = \"yes\" at 100,40");
        assert_eq!(lines[4], "#5 checkbox \"Unknown\" at 100,50");
    }

    #[test]
    fn a_field_with_an_empty_or_blank_value_shows_no_value() {
        let reading = read(
            &page(vec![
                element("TextField", Some("Name"), Some(""), 10.0),
                element("TextField", Some("City"), Some("   "), 30.0),
            ]),
            half,
        );
        assert!(reading.text.contains("#1 field \"Name\" at 100,10\n"), "{}", reading.text);
        assert!(reading.text.contains("#2 field \"City\" at 100,20\n"), "{}", reading.text);
        assert!(!reading.text.contains('='));
    }

    #[test]
    fn text_in_a_button_that_differs_from_the_buttons_name_is_kept() {
        let button = with(
            element("Button", Some("Save"), None, 10.0),
            vec![element("StaticText", None, Some("Save changes"), 10.0)],
        );
        let reading = read(&page(vec![button]), half);
        assert!(reading.text.contains("#1 button \"Save\""), "{}", reading.text);
        assert!(reading.text.contains("text \"Save changes\""), "{}", reading.text);
    }

    #[test]
    fn an_image_in_a_link_with_the_same_name_is_not_listed_twice() {
        let link =
            with(element("Link", Some("Home"), None, 10.0), vec![element("Image", Some("Home"), None, 10.0)]);
        let reading = read(&page(vec![link]), half);
        assert!(!reading.text.contains("image"), "{}", reading.text);
        assert_eq!(reading.text.matches("Home").count(), 1);
    }

    #[test]
    fn controls_nested_in_controls_are_both_listed_even_with_the_same_name() {
        let link =
            with(element("Link", Some("Buy"), None, 10.0), vec![element("Button", Some("Buy"), None, 12.0)]);
        let reading = read(&page(vec![link]), half);
        assert!(reading.text.contains("#1 link \"Buy\""), "{}", reading.text);
        assert!(reading.text.contains("#2 button \"Buy\""), "{}", reading.text);
        assert_eq!(reading.refs.len(), 2);
    }

    #[test]
    fn control_characters_and_newlines_in_the_app_name_and_window_title_stay_on_one_line() {
        let mut snapshot = page(vec![element("Link", Some("Seen"), None, 10.0)]);
        snapshot.app_name = "Sa\nfari\t\u{7}".to_owned();
        snapshot.root.title = Some("One\r\nTwo\u{1b}[31m".to_owned());
        let reading = read(&snapshot, half);
        let first = reading.text.lines().next().unwrap_or_default();
        assert_eq!(first, "Sa fari  , window \"One  Two [31m\"");
        assert!(!reading.text.contains(|c: char| c.is_control() && c != '\n'));
        assert_eq!(reading.text.lines().count(), 2);
    }

    #[test]
    fn an_element_partly_on_screen_counts_as_on_screen() {
        let clipped = |frame: Frame| -> Option<[i64; 4]> {
            (frame.y < 1000.0 && frame.y + frame.height > 0.0).then(|| {
                let bottom = (frame.y + frame.height).min(1000.0);
                [frame.x as i64, frame.y.max(0.0) as i64, (frame.x + frame.width) as i64, bottom as i64]
            })
        };
        let reading = read(
            &page(vec![
                element("Link", Some("Half in"), None, 990.0),
                element("Link", Some("Half above"), None, -10.0),
            ]),
            clipped,
        );
        assert!(reading.text.contains("#1 link \"Half in\" at 200,995"), "{}", reading.text);
        assert!(reading.text.contains("#2 link \"Half above\" at 200,5"), "{}", reading.text);
        assert!(!reading.text.contains("outside the screen"));
        assert_eq!(reading.refs.len(), 2);
    }

    #[test]
    fn an_unknown_role_with_a_title_is_flattened_and_its_children_are_listed() {
        let toolbar = with(
            element("Toolbar", Some("Main toolbar"), None, 10.0),
            vec![element("Button", Some("Back"), None, 10.0)],
        );
        let reading = read(&page(vec![toolbar]), half);
        assert!(!reading.text.contains("Main toolbar"), "{}", reading.text);
        assert!(reading.text.contains("#1 button \"Back\""), "{}", reading.text);
    }

    #[test]
    fn an_unknown_role_with_a_value_but_no_controls_inside_adds_nothing() {
        let table = element("Table", Some("Orders"), Some("3 rows"), 10.0);
        assert_eq!(read(&page(vec![table]), half).text, "Safari, window \"DuckDuckGo\"\n");
    }

    #[test]
    fn a_picked_option_matches_the_same_words_or_a_longer_label() {
        assert!(is_picked("Mexico", "mexico"));
        assert!(is_picked(" Mexico (MX) ", "Mexico"));
        assert!(!is_picked("Malta", "Mexico"));
        assert!(!is_picked("Mexicoland", "Mexico"));
        assert!(!is_picked("Mexico", "  "));
    }

    #[test]
    fn a_combo_box_is_editable_and_a_password_value_is_never_kept() {
        let reading = read(
            &page(vec![
                element("ComboBox", Some("Country"), Some("Spain"), 10.0),
                element("PopUpButton", Some("Size"), Some("Large"), 50.0),
                element("SecureTextField", Some("Password"), Some("hunter2"), 90.0),
            ]),
            |frame: Frame| Some([0, frame.y as i64, 100, frame.y as i64 + 20]),
        );
        let refs = &reading.refs;
        assert_eq!(refs.len(), 3, "{refs:?}");
        assert!(refs[0].is_editable);
        assert_eq!(refs[0].value.as_deref(), Some("Spain"));
        assert!(!refs[1].is_editable);
        assert_eq!(refs[1].value.as_deref(), Some("Large"));
        assert_eq!(refs[2].value, None);
    }

    #[test]
    fn an_item_is_chosen_by_its_words_or_a_single_longer_title() {
        let titles: Vec<String> =
            ["United Arab Emirates", "United Kingdom", "Mexico (MX)", "Malta"].map(str::to_owned).to_vec();
        assert_eq!(choose_item(&titles, "united kingdom"), Some(1));
        assert_eq!(choose_item(&titles, "Mexico"), Some(2));
        assert_eq!(choose_item(&titles, "United"), None, "two items could be meant");
        assert_eq!(choose_item(&titles, "Spain"), None);
        assert_eq!(choose_item(&titles, " "), None);
    }

    #[test]
    fn focus_is_on_a_control_when_either_middle_lies_in_the_other() {
        let field = Frame { x: 100.0, y: 100.0, width: 200.0, height: 30.0 };
        let inner = Frame { x: 105.0, y: 105.0, width: 150.0, height: 20.0 };
        let elsewhere = Frame { x: 100.0, y: 300.0, width: 200.0, height: 30.0 };
        let page = Frame { x: 0.0, y: 0.0, width: 1200.0, height: 800.0 };
        let with_border = Frame { x: 97.0, y: 97.0, width: 206.0, height: 36.0 };
        assert!(is_focus_on(&field, Some(&inner)));
        assert!(is_focus_on(&field, Some(&with_border)));
        assert!(!is_focus_on(&field, Some(&page)), "the page holding the focus is not the field");
        assert!(!is_focus_on(&field, Some(&elsewhere)));
        assert!(!is_focus_on(&field, None));
    }

    #[test]
    fn only_a_menu_over_the_control_can_be_its_list() {
        let control = Frame { x: 100.0, y: 400.0, width: 120.0, height: 24.0 };
        let list = Frame { x: 95.0, y: 350.0, width: 160.0, height: 200.0 };
        let below = Frame { x: 95.0, y: 430.0, width: 160.0, height: 200.0 };
        let aside = Frame { x: 600.0, y: 400.0, width: 160.0, height: 300.0 };
        let far_below = Frame { x: 95.0, y: 900.0, width: 160.0, height: 200.0 };
        assert!(is_menu_by(Some(&list), &control));
        assert!(is_menu_by(Some(&below), &control));
        assert!(!is_menu_by(Some(&aside), &control));
        assert!(!is_menu_by(Some(&far_below), &control));
        assert!(!is_menu_by(None, &control));
    }

    #[test]
    fn the_same_button_in_another_row_is_not_found_again() {
        let rows = |first: &str, second: &str| {
            read(
                &page(vec![
                    element("StaticText", None, Some(first), 10.0),
                    element("Button", Some("Delete"), None, 30.0),
                    element("StaticText", None, Some(second), 60.0),
                    element("Button", Some("Delete"), None, 80.0),
                ]),
                half,
            )
            .refs
        };
        let before = rows("Invoice", "Holiday photos");
        assert_eq!(before[0].context.as_deref(), Some("Invoice"));
        // A new message came in at the top, and every row moved down by one.
        let after = rows("New message", "Invoice");
        assert!(find_again(&before[0], &after).is_none());
    }

    #[test]
    fn a_control_alone_with_its_name_survives_changed_text_before_it() {
        let form = |counter: &str| {
            read(
                &page(vec![
                    element("TextField", Some("Post"), None, 10.0),
                    element("StaticText", None, Some(counter), 40.0),
                    element("Button", Some("Send"), None, 70.0),
                ]),
                half,
            )
            .refs
        };
        let before = form("0/280");
        let after = form("2/280");
        assert_eq!(find_again(&before[1], &after).map(|found| found.number), Some(2));
    }

    #[test]
    fn a_menu_is_found_at_its_place_after_its_name_changed() {
        let old =
            Ref { name: Some("Large".to_owned()), ..reference("menu", Some("Large"), 0.0, 0.0, 100.0, 20.0) };
        let fresh = vec![reference("menu", Some("Small"), 1.0, 0.0, 100.0, 20.0)];
        assert!(find_again(&old, &fresh).is_none());
        assert_eq!(find_at(&old, &fresh).and_then(|found| found.name.as_deref()), Some("Small"));
        let button = vec![reference("button", Some("Small"), 0.0, 0.0, 100.0, 20.0)];
        assert!(find_at(&old, &button).is_none(), "only the same kind");
    }

    #[test]
    fn focus_on_a_long_text_area_is_judged_by_its_whole_box() {
        let whole = Frame { x: 0.0, y: -600.0, width: 500.0, height: 2000.0 };
        let shown = Frame { x: 0.0, y: 0.0, width: 500.0, height: 400.0 };
        assert!(is_focus_on(&whole, Some(&whole)));
        assert!(!is_focus_on(&shown, Some(&whole)));
    }

    #[test]
    fn a_name_shared_before_needs_the_same_text_even_when_alone_now() {
        let rows = |texts: &[&str]| {
            let mut children = Vec::new();
            for (index, text) in texts.iter().enumerate() {
                let y = 10.0 + 50.0 * index as f64;
                children.push(element("StaticText", None, Some(text), y));
                children.push(element("Button", Some("Delete"), None, y + 20.0));
            }
            read(&page(children), half).refs
        };
        let before = rows(&["Invoice", "Holiday photos"]);
        assert!(before[0].is_name_shared);
        // The Invoice row went, and the Holiday row moved up into its place.
        let after = rows(&["Holiday photos"]);
        assert!(!after[0].is_name_shared);
        assert!(find_again(&before[0], &after).is_none());
    }

    fn reference(kind: &'static str, name: Option<&str>, x: f64, y: f64, width: f64, height: f64) -> Ref {
        Ref {
            number: 1,
            frame: Frame { x, y, width, height },
            whole: Frame { x, y, width, height },
            kind,
            name: name.map(str::to_owned),
            value: None,
            is_editable: false,
            context: None,
            is_name_shared: false,
        }
    }

    fn link_at(x: f64) -> Ref {
        reference("link", Some("Home"), x, 0.0, 100.0, 20.0)
    }

    #[test]
    fn a_control_that_has_not_moved_is_found_again() {
        let old = link_at(0.0);
        let fresh = [link_at(0.0)];
        assert_eq!(find_again(&old, &fresh), Some(&fresh[0]));
    }

    #[test]
    fn a_control_that_moved_less_than_twelve_points_is_found_again() {
        let old = link_at(0.0);
        let fresh = [link_at(11.9)];
        assert_eq!(find_again(&old, &fresh), Some(&fresh[0]));
    }

    #[test]
    fn a_control_that_moved_exactly_twelve_points_is_found_again() {
        let old = link_at(0.0);
        let fresh = [link_at(12.0)];
        assert_eq!(find_again(&old, &fresh), Some(&fresh[0]));
    }

    #[test]
    fn a_control_that_moved_more_than_twelve_points_is_lost() {
        assert_eq!(find_again(&link_at(0.0), &[link_at(12.1)]), None);
    }

    #[test]
    fn a_control_that_moved_diagonally_is_measured_by_straight_distance() {
        let old = link_at(0.0);
        // 9 across and 9 down is about 12.7 points away, though each step is under 12.
        let fresh = [reference("link", Some("Home"), 9.0, 9.0, 100.0, 20.0)];
        assert_eq!(find_again(&old, &fresh), None);
    }

    #[test]
    fn a_control_with_another_name_is_not_the_same_control() {
        let fresh = [reference("link", Some("About"), 0.0, 0.0, 100.0, 20.0)];
        assert_eq!(find_again(&link_at(0.0), &fresh), None);
    }

    #[test]
    fn a_control_with_another_kind_is_not_the_same_control() {
        let fresh = [reference("button", Some("Home"), 0.0, 0.0, 100.0, 20.0)];
        assert_eq!(find_again(&link_at(0.0), &fresh), None);
    }

    #[test]
    fn a_control_without_a_name_matches_only_one_without_a_name() {
        let old = reference("button", None, 0.0, 0.0, 100.0, 20.0);
        let named = [reference("button", Some("Home"), 0.0, 0.0, 100.0, 20.0)];
        assert_eq!(find_again(&old, &named), None);
        let unnamed = [reference("button", None, 0.0, 0.0, 100.0, 20.0)];
        assert_eq!(find_again(&old, &unnamed), Some(&unnamed[0]));
        let named_old = reference("button", Some("Home"), 0.0, 0.0, 100.0, 20.0);
        assert_eq!(find_again(&named_old, &unnamed), None);
    }

    #[test]
    fn the_nearest_of_two_matching_controls_wins() {
        let old = link_at(0.0);
        let fresh = [link_at(10.0), link_at(-3.0)];
        assert_eq!(find_again(&old, &fresh), Some(&fresh[1]));
        let reversed = [link_at(-3.0), link_at(10.0)];
        assert_eq!(find_again(&old, &reversed), Some(&reversed[0]));
    }

    #[test]
    fn nothing_is_found_in_an_empty_page() {
        assert_eq!(find_again(&link_at(0.0), &[]), None);
    }

    #[test]
    fn a_control_whose_frame_grew_around_the_same_middle_is_found_again() {
        let old = reference("link", Some("Home"), 100.0, 100.0, 50.0, 20.0);
        // Middle stays at 125,110.
        let fresh = [reference("link", Some("Home"), 75.0, 90.0, 100.0, 40.0)];
        assert_eq!(find_again(&old, &fresh), Some(&fresh[0]));
    }

    #[test]
    fn a_control_whose_frame_grew_so_its_middle_moved_far_is_lost() {
        let old = reference("link", Some("Home"), 100.0, 100.0, 50.0, 20.0);
        // Same left edge, but the middle moved 50 points right.
        let fresh = [reference("link", Some("Home"), 100.0, 100.0, 150.0, 20.0)];
        assert_eq!(find_again(&old, &fresh), None);
    }

    #[test]
    fn each_ref_carries_the_kind_and_name_shown_on_its_line() {
        let reading = read(
            &page(vec![
                element("TextField", Some("Search"), Some("ml"), 40.0),
                element("Link", Some("Machine Learning"), None, 80.0),
                element("CheckBox", Some("Safe search"), Some("1"), 120.0),
                element("PopUpButton", Some("Country"), None, 160.0),
            ]),
            half,
        );
        let found: Vec<(usize, &str, Option<&str>)> =
            reading.refs.iter().map(|r| (r.number, r.kind, r.name.as_deref())).collect();
        assert_eq!(
            found,
            vec![
                (1, "field", Some("Search")),
                (2, "link", Some("Machine Learning")),
                (3, "checkbox", Some("Safe search")),
                (4, "menu", Some("Country")),
            ]
        );
        assert!(reading.text.contains("#2 link \"Machine Learning\""), "{}", reading.text);
    }

    #[test]
    fn a_long_name_is_shortened_the_same_way_in_the_ref_and_the_line() {
        let long = format!("{}\"{}", "a".repeat(100), "b".repeat(100));
        let reading = read(&page(vec![element("Link", Some(&long), None, 10.0)]), half);
        let name = reading.refs[0].name.clone().unwrap_or_default();
        assert_eq!(name.chars().count(), MAX_NAME_CHARS + 1);
        assert!(name.ends_with('…'));
        assert!(!name.contains('"'));
        assert!(reading.text.contains(&format!("#1 link \"{name}\"")), "{}", reading.text);
    }

    #[test]
    fn a_control_without_a_title_has_no_name_in_its_ref() {
        let reading = read(
            &page(vec![element("Button", None, None, 10.0), element("Button", Some("   "), None, 40.0)]),
            half,
        );
        assert_eq!(reading.refs.len(), 2);
        assert!(reading.refs.iter().all(|r| r.kind == "button" && r.name.is_none()), "{:?}", reading.refs);
    }
}
