//! What a web page with a video player shows, worked out from the few accessibility elements
//! [`crate::macos::read_front_page`] collects: whether it is a YouTube video, its title, where
//! it is (time and length), whether it plays, where the player is on the screen, and the
//! transcript lines around the current time when the transcript panel is open.
//!
//! Pure: it only reads what was collected, so every rule here is tested without a browser.

use crate::Frame;

/// One element collected from a web page.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PageItem {
    /// The accessibility role without its `AX` prefix: `Slider`, `Button`, `StaticText`.
    pub role: String,
    /// Its title or description.
    pub title: Option<String>,
    /// Its value: a slider's number, a text's words.
    pub value: Option<String>,
    /// A slider's value in words, such as `1:23 of 10:00`.
    pub value_text: Option<String>,
    /// A slider's largest value.
    pub max_value: Option<String>,
    /// Where it is on the screen, in points; read for sliders and for the items that
    /// [`is_ad_sign`] matches only.
    pub frame: Option<Frame>,
    /// Its page element id (`AXDOMIdentifier`); read for buttons, and kept for a `Group`
    /// item only when [`is_ad_mark`] holds for it.
    pub dom_id: Option<String>,
}

/// The frontmost window and what was collected from its page.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FrontPage {
    /// The app's display name.
    pub app_name: String,
    /// The app's bundle identifier, when it has one.
    pub bundle_id: Option<String>,
    /// The app's process id.
    pub process_id: i32,
    /// The focused window's title.
    pub window_title: Option<String>,
    /// The focused window's frame.
    pub window_frame: Option<Frame>,
    /// The page's address, for a browser.
    pub address: Option<String>,
    /// Sliders, buttons and texts, in the page's order.
    pub items: Vec<PageItem>,
    /// True when the time budget ran out before the whole page was read.
    pub is_partial: bool,
}

/// Page sections (by their element id) that are skipped while collecting: long lists that
/// never hold the player or the transcript, and would use up the time budget.
pub const SKIPPED_SECTIONS: [&str; 5] = ["comments", "related", "masthead-container", "guide", "chat"];

/// True when the section with element id `id` is not worth reading.
pub fn is_skipped_section(id: &str) -> bool {
    SKIPPED_SECTIONS.contains(&id)
}

/// True when `address` is a YouTube video page: a watch page, a short, or a youtu.be link.
pub fn is_youtube_video(address: &str) -> bool {
    let Some(rest) = address.strip_prefix("https://").or_else(|| address.strip_prefix("http://")) else {
        return false;
    };
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    // A fragment is never part of the video's identity: `youtu.be/#t=5` names no video.
    let path = path.split('#').next().unwrap_or_default();
    // A port or credentials would not appear on a real YouTube address.
    let host = host.to_ascii_lowercase();
    match host.as_str() {
        "youtu.be" => !path.is_empty() && !path.starts_with('?'),
        "youtube.com" | "www.youtube.com" | "m.youtube.com" | "music.youtube.com" => {
            let (route, query) = path.split_once('?').unwrap_or((path, ""));
            let has_video_id =
                query.split('&').any(|pair| pair.strip_prefix("v=").is_some_and(|id| !id.is_empty()));
            (route == "watch" && has_video_id)
                || route.strip_prefix("shorts/").is_some_and(|id| !id.is_empty())
        }
        _ => false,
    }
}

/// The video's title from a browser window's title: `(3) How TCP works - YouTube - Google
/// Chrome` gives `How TCP works`. `None` when nothing is left.
pub fn video_title(window_title: &str) -> Option<String> {
    let mut title = window_title.trim();
    // A count of notifications in brackets comes first.
    if let Some(rest) = title.strip_prefix('(')
        && let Some((count, after)) = rest.split_once(')')
        && !count.is_empty()
        && count.chars().all(|c| c.is_ascii_digit() || c == '+')
    {
        title = after.trim_start();
    }
    if let Some(index) = title.rfind("- YouTube")
        && (index == 0 || title[..index].ends_with(char::is_whitespace))
    {
        title = &title[..index];
    }
    let title = title.trim();
    (!title.is_empty()).then(|| title.to_owned())
}

/// Seconds from a clock such as `4:05`, `1:02:03` or `0:07`. `None` for anything else.
pub fn parse_clock(text: &str) -> Option<f64> {
    let text = text.trim();
    let parts: Vec<&str> = text.split(':').collect();
    if !(2..=3).contains(&parts.len()) {
        return None;
    }
    let mut seconds = 0u64;
    for (index, part) in parts.iter().enumerate() {
        let is_digits = !part.is_empty() && part.len() <= 2 && part.chars().all(|c| c.is_ascii_digit());
        // Hours or minutes in front may be one digit; what follows a colon has two.
        if !is_digits || (index > 0 && part.len() != 2) {
            return None;
        }
        let value: u64 = part.parse().ok()?;
        if index > 0 && value >= 60 {
            return None;
        }
        seconds = seconds * 60 + value;
    }
    Some(seconds as f64)
}

/// A line of a transcript.
#[derive(Debug, Clone, PartialEq)]
pub struct TranscriptLine {
    /// When it is said, in seconds.
    pub time_s: f64,
    /// What is said.
    pub text: String,
}

/// What the player shows.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlayerState {
    /// The current time, in seconds.
    pub time_s: Option<f64>,
    /// The length, in seconds.
    pub duration_s: Option<f64>,
    /// Whether it plays, when a play or pause button says so.
    pub is_playing: Option<bool>,
    /// Where the video is on the screen, in points, worked out from its progress bar.
    pub player: Option<Frame>,
    /// The transcript, when its panel is open.
    pub transcript: Vec<TranscriptLine>,
}

/// The fewest transcript lines that count as an open transcript, and the widest median gap
/// between them: a description's chapter list also pairs times with words, but sparsely.
const MIN_TRANSCRIPT_LINES: usize = 6;
const MAX_TRANSCRIPT_MEDIAN_GAP_S: f64 = 20.0;
/// The widest step forward between two lines of one transcript; a longer pause in speech is
/// rare, while a jump from the player's clock to the transcript's first line is often longer.
const MAX_TRANSCRIPT_STEP_S: f64 = 120.0;
/// YouTube's progress bar sits this far inside the player on each side, and the control bar
/// under it is about this tall, in points.
const PROGRESS_INSET: f64 = 12.0;
const CONTROLS_BELOW: f64 = 44.0;
/// Players are 16:9 unless the window says otherwise.
const VIDEO_ASPECT: f64 = 16.0 / 9.0;

/// Reads the player out of the collected `items`. `window` is the window's frame, which the
/// player is kept inside.
pub fn read_player(items: &[PageItem], window: Option<Frame>) -> PlayerState {
    let slider = seek_slider(items);
    let (time_s, duration_s) = slider.map(slider_times).unwrap_or_default();
    PlayerState {
        time_s,
        duration_s,
        is_playing: play_state(items),
        player: player_of(items, window),
        transcript: transcript_lines(items),
    }
}

/// Where the player is on the screen, in points, from the progress bar among `items`, kept
/// inside `window`; `None` when there is no progress bar with a frame.
pub fn player_of(items: &[PageItem], window: Option<Frame>) -> Option<Frame> {
    seek_slider(items).and_then(|slider| slider.frame).and_then(|bar| player_frame(bar, window))
}

/// The progress bar: a slider named for seeking, else the widest slider (the volume slider
/// is small).
fn seek_slider(items: &[PageItem]) -> Option<&PageItem> {
    let sliders: Vec<&PageItem> = items.iter().filter(|item| item.role == "Slider").collect();
    let named = sliders.iter().copied().find(|item| {
        item.title.as_deref().is_some_and(|title| {
            let title = title.to_ascii_lowercase();
            title.contains("seek") || title.contains("progress")
        })
    });
    named.or_else(|| {
        sliders
            .iter()
            .copied()
            .filter(|item| item.frame.is_some_and(|frame| frame.width > 200.0))
            .max_by(|a, b| width(a).total_cmp(&width(b)))
    })
}

fn width(item: &PageItem) -> f64 {
    item.frame.map_or(0.0, |frame| frame.width)
}

/// The time and length a progress bar shows: from its words (`1:23 of 10:00`) when it has
/// them, else from its numbers.
fn slider_times(slider: &PageItem) -> (Option<f64>, Option<f64>) {
    if let Some(words) = &slider.value_text {
        let clocks: Vec<f64> = words.split_whitespace().filter_map(parse_clock).collect();
        match clocks.as_slice() {
            [time, duration, ..] => return (Some(*time), Some(*duration)),
            [time] => return (Some(*time), number(slider.max_value.as_deref())),
            [] => {}
        }
    }
    (number(slider.value.as_deref()), number(slider.max_value.as_deref()))
}

fn number(text: Option<&str>) -> Option<f64> {
    text?.trim().parse::<f64>().ok().filter(|value| value.is_finite() && *value >= 0.0)
}

/// Whether the video plays, from the play/pause button: YouTube names it for what a click
/// does, `Pause (k)` while playing and `Play (k)` while paused.
fn play_state(items: &[PageItem]) -> Option<bool> {
    items.iter().filter(|item| item.role == "Button").find_map(|item| {
        let title = item.title.as_deref()?.trim().to_ascii_lowercase();
        if !title.contains("(k)") {
            return None;
        }
        if title.starts_with("pause") {
            Some(true)
        } else if title.starts_with("play") || title.starts_with("replay") {
            Some(false)
        } else {
            None
        }
    })
}

/// The player's frame from its progress bar `bar`: as wide as the bar plus its insets, the
/// control bar below it, and 16:9 above that, kept inside `window`.
pub fn player_frame(bar: Frame, window: Option<Frame>) -> Option<Frame> {
    let is_usable = [bar.x, bar.y, bar.width, bar.height].iter().all(|value| value.is_finite());
    if !is_usable || bar.width <= 0.0 {
        return None;
    }
    let width = bar.width + 2.0 * PROGRESS_INSET;
    let bottom = bar.y + bar.height + CONTROLS_BELOW;
    let height = width / VIDEO_ASPECT;
    let mut frame = Frame { x: bar.x - PROGRESS_INSET, y: bottom - height, width, height };
    if let Some(window) = window {
        let left = frame.x.max(window.x);
        let top = frame.y.max(window.y);
        let right = (frame.x + frame.width).min(window.x + window.width);
        let lower = (frame.y + frame.height).min(window.y + window.height);
        if right <= left || lower <= top {
            return None;
        }
        frame = Frame { x: left, y: top, width: right - left, height: lower - top };
    }
    Some(frame)
}

/// The transcript lines among `items`: a text that is only a clock followed by a text with
/// words, or one text that starts with a clock and goes on with words. Accepted only when
/// there are enough lines close together, so a chapter list is not taken for a transcript.
pub fn transcript_lines(items: &[PageItem]) -> Vec<TranscriptLine> {
    let texts: Vec<&str> = items
        .iter()
        .filter(|item| item.role == "StaticText")
        .filter_map(|item| item.value.as_deref().or(item.title.as_deref()))
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .collect();
    let mut lines = Vec::new();
    let mut index = 0;
    while index < texts.len() {
        let text = texts[index];
        if let Some(time_s) = parse_clock(text) {
            if let Some(words) = texts.get(index + 1).filter(|next| parse_clock(next).is_none()) {
                lines.push(TranscriptLine { time_s, text: (*words).to_owned() });
                index += 2;
                continue;
            }
        } else if let Some((head, rest)) = text.split_once(char::is_whitespace)
            && let Some(time_s) = parse_clock(head)
            && !rest.trim().is_empty()
        {
            lines.push(TranscriptLine { time_s, text: rest.trim().to_owned() });
        }
        index += 1;
    }
    // Times shown before the panel (the player's clock, chapter marks) pair up with words too;
    // the transcript is the longest stretch of lines whose times rise in small steps.
    let lines = longest_rising_run(lines);
    let mut gaps: Vec<f64> = lines.windows(2).map(|pair| pair[1].time_s - pair[0].time_s).collect();
    if lines.len() < MIN_TRANSCRIPT_LINES {
        return Vec::new();
    }
    gaps.sort_by(f64::total_cmp);
    let median = gaps.get(gaps.len() / 2).copied().unwrap_or(f64::INFINITY);
    if median > MAX_TRANSCRIPT_MEDIAN_GAP_S {
        return Vec::new();
    }
    lines
}

/// The longest stretch of `lines` whose times never go back and never jump forward by more
/// than [`MAX_TRANSCRIPT_STEP_S`]; of equally long ones, the last, as the panel comes last.
fn longest_rising_run(mut lines: Vec<TranscriptLine>) -> Vec<TranscriptLine> {
    let mut best = 0..0;
    let mut start = 0;
    for index in 1..=lines.len() {
        let is_break = index == lines.len()
            || !(0.0..=MAX_TRANSCRIPT_STEP_S).contains(&(lines[index].time_s - lines[index - 1].time_s));
        if is_break {
            if index - start >= best.len() {
                best = start..index;
            }
            start = index;
        }
    }
    lines.truncate(best.end);
    lines.drain(..best.start);
    lines
}

/// The transcript from `before_s` seconds before `time_s` to `after_s` after it, one line per
/// entry with its clock, at most `max_chars` characters; the lines nearest the time are kept
/// when it is too long.
pub fn transcript_around(
    lines: &[TranscriptLine],
    time_s: f64,
    before_s: f64,
    after_s: f64,
    max_chars: usize,
) -> String {
    let mut chosen: Vec<&TranscriptLine> = lines
        .iter()
        .filter(|line| line.time_s >= time_s - before_s && line.time_s <= time_s + after_s)
        .collect();
    let length = |chosen: &[&TranscriptLine]| -> usize {
        chosen.iter().map(|line| line.text.chars().count() + 8).sum()
    };
    while length(&chosen) > max_chars && !chosen.is_empty() {
        // Drop from the end farther from the current time.
        let first_gap = time_s - chosen[0].time_s;
        let last_gap = chosen[chosen.len() - 1].time_s - time_s;
        if first_gap >= last_gap {
            chosen.remove(0);
        } else {
            chosen.pop();
        }
    }
    chosen.iter().map(|line| format!("[{}] {}", clock(line.time_s), line.text)).collect::<Vec<_>>().join("\n")
}

/// What the player shows of an ad.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AdState {
    /// True when an ad plays in the player instead of the video.
    pub is_playing: bool,
    /// True when the ad shows a button that skips it.
    pub has_skip_button: bool,
}

/// Element id parts YouTube gives its ad interface: the ad module, its badge and text, the
/// skip button and its countdown, the advertiser link. Matched at the start of the id (ids
/// carry a `:N` suffix), except the `ytp-ad`/`ad-showing` class-style names, matched anywhere.
const AD_ID_PREFIXES: [&str; 7] = [
    "ad-text",
    "ad-badge",
    "simple-ad-badge",
    "skip-button",
    "preskip-component",
    "visit-advertiser",
    "ad-preview",
];
const AD_ID_PARTS: [&str; 2] = ["ytp-ad", "ad-showing"];

/// The longest label read as ad interface: badges and buttons are a few words, while a title
/// or a transcript line that merely mentions an ad is longer.
const MAX_AD_LABEL_CHARS: usize = 24;

/// True when the element id `id` belongs to YouTube's ad interface.
pub fn is_ad_mark(id: &str) -> bool {
    let id = id.trim().to_ascii_lowercase();
    AD_ID_PREFIXES.iter().any(|prefix| id.starts_with(prefix))
        || AD_ID_PARTS.iter().any(|part| id.contains(part))
}

/// True when `label` is a skip button's whole label: `Skip`, `Skip ad`, `Skip ads`.
fn is_skip_label(label: &str) -> bool {
    matches!(label, "skip" | "skip ad" | "skip ads" | "skip ad(s)")
}

/// True when `label` alone shows that an ad plays: the `Ad` badge, `Ad · 0:15`, `Ad 1 of 2`,
/// `Visit advertiser`.
fn is_strong_ad_label(label: &str) -> bool {
    if label == "ad" || label == "visit advertiser" || label == "video will play after ad" {
        return true;
    }
    if let Some(rest) = label.strip_prefix("ad ") {
        let rest = rest.trim_start();
        if rest.starts_with('·') || rest.starts_with('•') {
            return true;
        }
        // `Ad 1 of 2`, with nothing after it but a separator and a clock.
        let words: Vec<&str> = rest.split_whitespace().collect();
        if let [first, "of", second, after @ ..] = words.as_slice() {
            let is_count = |word: &str| !word.is_empty() && word.chars().all(|c| c.is_ascii_digit());
            let is_tail = |word: &&str| {
                let word = word.trim_matches(['·', '•']);
                word.is_empty() || parse_clock(word).is_some()
            };
            return is_count(first)
                && is_count(second.trim_end_matches(['·', '•']))
                && after.iter().all(is_tail);
        }
    }
    false
}

/// A button's or text's whole label, trimmed and in lower case, when it is short enough to be
/// ad interface.
fn short_label(item: &PageItem) -> Option<String> {
    if !matches!(item.role.as_str(), "Button" | "StaticText") {
        return None;
    }
    let label = item.title.as_deref().or(item.value.as_deref())?.trim();
    (label.chars().count() <= MAX_AD_LABEL_CHARS).then(|| label.to_lowercase())
}

/// True when `item` is the button that skips an ad, or the words inside it: a button whose
/// element id starts with `skip-button`, or a button or text labelled `Skip`, `Skip ad` or
/// `Skip ads`. Used both to read an ad and to find the button to press.
pub fn is_skip_item(item: &PageItem) -> bool {
    let has_skip_id = item.role == "Button"
        && item.dom_id.as_deref().is_some_and(|id| id.trim().to_ascii_lowercase().starts_with("skip-button"));
    has_skip_id || short_label(item).is_some_and(|label| is_skip_label(&label))
}

/// What came of trying to press an ad's skip button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipPress {
    /// The button was pressed.
    Pressed,
    /// No skip button was found on the page in time.
    NotFound,
    /// The front window is not a page where a press is allowed.
    NotAllowed,
    /// The button was found but did not take the press.
    Refused,
}

impl SkipPress {
    /// The outcome in a few words, for the session log.
    pub fn word(self) -> &'static str {
        match self {
            Self::Pressed => "pressed",
            Self::NotFound => "no skip button",
            Self::NotAllowed => "not a YouTube video",
            Self::Refused => "the button refused the press",
        }
    }
}

/// Where an item lies against the player.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Placement {
    /// Its centre is inside the player.
    Inside,
    /// Its centre is outside the player.
    Outside,
    /// The player's frame or the item's is not known.
    Unknown,
}

/// Where `item` lies against `player`, by the centre of its frame.
fn placement(item: &PageItem, player: Option<Frame>) -> Placement {
    let (Some(player), Some(frame)) = (player, item.frame) else { return Placement::Unknown };
    if is_inside(frame, player) { Placement::Inside } else { Placement::Outside }
}

/// True when the centre of `frame` lies inside `player`. A frame with numbers that are not
/// finite is never inside.
pub fn is_inside(frame: Frame, player: Frame) -> bool {
    let centre_x = frame.x + frame.width / 2.0;
    let centre_y = frame.y + frame.height / 2.0;
    centre_x.is_finite()
        && centre_y.is_finite()
        && centre_x >= player.x
        && centre_x <= player.x + player.width
        && centre_y >= player.y
        && centre_y <= player.y + player.height
}

/// True when `item` could be a sign of an ad, by its kind and words alone: a skip button, an
/// ad element id or a short ad label. Where it lies is what [`read_ad`] then checks, so the
/// page reader asks for the frame of these items only.
pub fn is_ad_sign(item: &PageItem) -> bool {
    is_skip_item(item)
        || item.dom_id.as_deref().is_some_and(is_ad_mark)
        || short_label(item).is_some_and(|label| is_strong_ad_label(&label))
}

/// Reads from the collected `items` whether an ad plays in the player at `player` (from
/// [`player_of`]) and whether it can be skipped. Only whole, short labels count, so a title
/// such as `Adobe tips` or a transcript line that mentions an ad does not.
///
/// Sponsored cards beside the player carry ad labels too, so a sign counts only when its
/// centre is inside the player. When the player's frame or the sign's is not known, only a
/// skip button or an ad element id counts, never a bare label.
pub fn read_ad(items: &[PageItem], player: Option<Frame>) -> AdState {
    let mut has_skip_button = false;
    let mut has_strong_sign = false;
    for item in items {
        let place = placement(item, player);
        if place == Placement::Outside {
            continue;
        }
        if is_skip_item(item) {
            has_skip_button = true;
            continue;
        }
        if item.dom_id.as_deref().is_some_and(is_ad_mark) {
            has_strong_sign = true;
        }
        let is_ad_label = short_label(item).is_some_and(|label| is_strong_ad_label(&label));
        if is_ad_label && place == Placement::Inside {
            has_strong_sign = true;
        }
    }
    AdState { is_playing: has_skip_button || has_strong_sign, has_skip_button }
}

/// True when an ad plays in the player at `player` instead of the video, from the collected
/// `items`; see [`read_ad`].
pub fn is_ad_playing(items: &[PageItem], player: Option<Frame>) -> bool {
    read_ad(items, player).is_playing
}

fn clock(seconds: f64) -> String {
    let total = seconds.max(0.0) as u64;
    let (hours, minutes, seconds) = (total / 3600, total / 60 % 60, total % 60);
    if hours > 0 { format!("{hours}:{minutes:02}:{seconds:02}") } else { format!("{minutes}:{seconds:02}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(x: f64, y: f64, width: f64, height: f64) -> Frame {
        Frame { x, y, width, height }
    }

    fn text(words: &str) -> PageItem {
        PageItem { role: "StaticText".to_owned(), value: Some(words.to_owned()), ..PageItem::default() }
    }

    fn button(title: &str) -> PageItem {
        PageItem { role: "Button".to_owned(), title: Some(title.to_owned()), ..PageItem::default() }
    }

    fn slider(title: &str, value: &str, words: Option<&str>, max: &str, bar: Frame) -> PageItem {
        PageItem {
            role: "Slider".to_owned(),
            title: Some(title.to_owned()),
            value: Some(value.to_owned()),
            value_text: words.map(str::to_owned),
            max_value: Some(max.to_owned()),
            frame: Some(bar),
            ..PageItem::default()
        }
    }

    #[test]
    fn youtube_video_addresses_are_recognised() {
        for address in [
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
            "https://youtube.com/watch?list=x&v=abc&t=42s",
            "https://m.youtube.com/watch?v=abc",
            "http://www.YouTube.com/watch?v=abc",
            "https://www.youtube.com/shorts/abc123",
            "https://youtu.be/abc?t=10",
            "https://music.youtube.com/watch?v=abc",
        ] {
            assert!(is_youtube_video(address), "{address}");
        }
        for address in [
            "https://www.youtube.com/",
            "https://www.youtube.com/results?search_query=tcp",
            "https://www.youtube.com/watch?v=",
            "https://www.youtube.com/watch?vv=abc",
            "https://www.youtube.com/shorts/",
            "https://youtu.be/",
            "https://notyoutube.com/watch?v=abc",
            "https://www.youtube.com.evil.example/watch?v=abc",
            "https://evil.example/https://www.youtube.com/watch?v=abc",
            "file:///watch?v=abc",
            "youtube.com/watch?v=abc",
            "",
        ] {
            assert!(!is_youtube_video(address), "{address}");
        }
    }

    #[test]
    fn video_titles_come_out_of_window_titles() {
        assert_eq!(
            video_title("(3) How TCP works - YouTube - Google Chrome").as_deref(),
            Some("How TCP works")
        );
        assert_eq!(video_title("How TCP works - YouTube").as_deref(), Some("How TCP works"));
        assert_eq!(video_title("(99+) A - B - YouTube").as_deref(), Some("A - B"));
        assert_eq!(video_title("(Live) Concert - YouTube").as_deref(), Some("(Live) Concert"));
        assert_eq!(video_title("Plain page").as_deref(), Some("Plain page"));
        assert_eq!(video_title(" - YouTube"), None);
        assert_eq!(video_title("   "), None);
    }

    #[test]
    fn clocks_are_read_strictly() {
        assert_eq!(parse_clock("4:05"), Some(245.0));
        assert_eq!(parse_clock("0:07"), Some(7.0));
        assert_eq!(parse_clock("12:00"), Some(720.0));
        assert_eq!(parse_clock("1:02:03"), Some(3723.0));
        assert_eq!(parse_clock(" 10:59 "), Some(659.0));
        for bad in [
            "",
            "5",
            "4:5",
            "4:60",
            "1:2:03",
            "a:bc",
            "4:05:",
            ":05",
            "123:00",
            "1:02:03:04",
            "-1:00",
            "4.5:00",
        ] {
            assert_eq!(parse_clock(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_player_is_read_from_its_slider_and_button() {
        let bar = frame(36.0, 520.0, 616.0, 4.0);
        let items = vec![
            slider("Volume", "100", None, "100", frame(100.0, 560.0, 60.0, 4.0)),
            slider("Seek slider", "83", Some("1:23 of 10:00"), "600", bar),
            button("Pause (k)"),
        ];
        let state = read_player(&items, Some(frame(0.0, 0.0, 1512.0, 982.0)));
        assert_eq!(state.time_s, Some(83.0));
        assert_eq!(state.duration_s, Some(600.0));
        assert_eq!(state.is_playing, Some(true));
        assert_eq!(state.player, Some(frame(24.0, 208.0, 640.0, 360.0)));
        assert!(state.transcript.is_empty());
    }

    #[test]
    fn numbers_stand_in_when_the_slider_has_no_words() {
        let items = vec![
            slider("Seek slider", "125.5", None, "3600", frame(0.0, 0.0, 300.0, 4.0)),
            button("Play (k)"),
        ];
        let state = read_player(&items, None);
        assert_eq!(
            (state.time_s, state.duration_s, state.is_playing),
            (Some(125.5), Some(3600.0), Some(false))
        );
        let words_only_time = vec![slider("Seek", "x", Some("at 2:00"), "300", frame(0.0, 0.0, 300.0, 4.0))];
        let state = read_player(&words_only_time, None);
        assert_eq!((state.time_s, state.duration_s), (Some(120.0), Some(300.0)));
    }

    #[test]
    fn without_a_named_slider_the_widest_one_is_the_progress_bar() {
        let items = vec![
            slider("", "5", None, "10", frame(0.0, 0.0, 80.0, 4.0)),
            slider("", "30", None, "60", frame(0.0, 0.0, 900.0, 4.0)),
        ];
        assert_eq!(read_player(&items, None).time_s, Some(30.0));
        let only_small = vec![slider("", "5", None, "10", frame(0.0, 0.0, 80.0, 4.0))];
        assert_eq!(read_player(&only_small, None), PlayerState::default());
    }

    #[test]
    fn the_play_state_is_unknown_without_the_k_button() {
        assert_eq!(read_player(&[button("Pause")], None).is_playing, None);
        assert_eq!(read_player(&[button("Mute (m)")], None).is_playing, None);
        assert_eq!(read_player(&[button("Replay (k)")], None).is_playing, Some(false));
    }

    #[test]
    fn the_player_frame_stays_inside_the_window() {
        // Full screen: the bar spans the screen less its insets.
        let full = player_frame(frame(12.0, 1020.0, 1896.0, 4.0), Some(frame(0.0, 0.0, 1920.0, 1080.0)));
        assert_eq!(full, Some(frame(0.0, 0.0, 1920.0, 1068.0)));
        assert_eq!(player_frame(frame(f64::NAN, 0.0, 10.0, 4.0), None), None);
        assert_eq!(player_frame(frame(0.0, 0.0, 0.0, 4.0), None), None);
        assert_eq!(player_frame(frame(5000.0, 0.0, 100.0, 4.0), Some(frame(0.0, 0.0, 800.0, 600.0))), None);
    }

    fn transcript_items() -> Vec<PageItem> {
        let mut items = vec![text("Transcript"), text("Search in video")];
        for (index, words) in [
            "so the",
            "gradient flows",
            "backwards through",
            "each layer",
            "using the",
            "chain rule",
            "and that is",
            "backprop",
        ]
        .iter()
        .enumerate()
        {
            items.push(text(&format!("{}:{:02}", 4, index * 4)));
            items.push(text(words));
        }
        items
    }

    #[test]
    fn transcript_lines_pair_clocks_with_words() {
        let lines = transcript_lines(&transcript_items());
        assert_eq!(lines.len(), 8);
        assert_eq!(lines[1], TranscriptLine { time_s: 244.0, text: "gradient flows".to_owned() });
        // One text holding both also counts.
        let joined: Vec<PageItem> = (0..8).map(|n| text(&format!("0:{:02} line {n}", n * 3))).collect();
        assert_eq!(transcript_lines(&joined).len(), 8);
    }

    #[test]
    fn a_chapter_list_or_a_few_times_are_not_a_transcript() {
        let chapters: Vec<PageItem> =
            (0..8).flat_map(|n| [text(&format!("{n}:00")), text(&format!("Chapter {n}"))]).collect();
        assert!(transcript_lines(&chapters).is_empty(), "a minute apart is a chapter list");
        let few: Vec<PageItem> = transcript_items().into_iter().take(8).collect();
        assert!(transcript_lines(&few).is_empty());
        let mut shuffled = transcript_items();
        shuffled.swap(2, 14);
        assert!(transcript_lines(&shuffled).is_empty(), "times out of order");
        let buttons: Vec<PageItem> = transcript_items()
            .into_iter()
            .map(|item| PageItem { role: "Button".to_owned(), ..item })
            .collect();
        assert!(transcript_lines(&buttons).is_empty(), "only texts count");
    }

    #[test]
    fn times_before_the_panel_do_not_hide_the_transcript() {
        // The player's clock ("0:40 / 10:00") and a chapter mark come before the panel.
        let mut items: Vec<PageItem> = ["0:40", "/", "10:00", "Intro"].iter().map(|t| text(t)).collect();
        items.push(text("0:00 so today"));
        items.push(text("0:04 we look at"));
        for n in 2..8 {
            items.push(text(&format!("0:{:02} line {n}", n * 4)));
        }
        let lines = transcript_lines(&items);
        assert_eq!(lines.len(), 8, "{lines:?}");
        assert_eq!(lines[0], TranscriptLine { time_s: 0.0, text: "so today".to_owned() });
        assert_eq!(lines[1].text, "we look at");
        // Chapter marks after the panel are left out as well, not the panel.
        items.extend([text("12:00"), text("Outro")]);
        assert_eq!(transcript_lines(&items).len(), 8);
    }

    #[test]
    fn the_longest_rising_run_breaks_at_backward_and_long_jumps() {
        let at = |times: &[f64]| -> Vec<TranscriptLine> {
            times.iter().map(|&time_s| TranscriptLine { time_s, text: "w".to_owned() }).collect()
        };
        let times = |lines: Vec<TranscriptLine>| -> Vec<f64> { lines.iter().map(|l| l.time_s).collect() };
        assert_eq!(times(longest_rising_run(at(&[40.0, 600.0, 0.0, 4.0, 8.0]))), [0.0, 4.0, 8.0]);
        assert_eq!(
            times(longest_rising_run(at(&[0.0, 4.0, 500.0, 504.0]))),
            [500.0, 504.0],
            "a tie keeps the last"
        );
        assert_eq!(times(longest_rising_run(at(&[1.0, 1.0, f64::NAN, 2.0]))), [1.0, 1.0]);
        assert!(longest_rising_run(Vec::new()).is_empty());
    }

    #[test]
    fn the_transcript_around_the_time_keeps_the_nearest_lines() {
        let lines = transcript_lines(&transcript_items());
        let around = transcript_around(&lines, 252.0, 8.0, 4.0, 1000);
        assert_eq!(
            around,
            "[4:04] gradient flows\n[4:08] backwards through\n[4:12] each layer\n[4:16] using the"
        );
        let tight = transcript_around(&lines, 252.0, 60.0, 60.0, 40);
        assert_eq!(tight, "[4:12] each layer\n[4:16] using the");
        assert_eq!(transcript_around(&lines, 2000.0, 10.0, 10.0, 1000), "");
        assert_eq!(transcript_around(&[], 0.0, 10.0, 10.0, 1000), "");
    }

    #[test]
    fn lookalike_and_odd_addresses_are_not_youtube_videos() {
        for address in [
            "https://youtube.com.evil.com/watch?v=abc",
            "https://www.youtube.com.evil.com/shorts/abc",
            "https://youtu.be.evil.com/abc",
            "https://evilyoutu.be/abc",
            "https://evil-youtube.com/watch?v=abc",
            "https://www.youtube.com@evil.com/watch?v=abc",
            "https://user@www.youtube.com/watch?v=abc",
            "https://www.youtube.com:8443/watch?v=abc",
            "https://youtube.com?v=abc",
            "https://youtu.be?abc",
            "https://youtu.be/#t=5",
            "https://www.youtube.com/shorts/#x",
            "https://www.youtube.com/watch#v=abc",
            "https://www.youtube.com/watch/?v=abc",
            "https://www.youtube.com/embed/abc",
            "https://www.youtube.com/playlist?list=abc",
            "https://www.youtube.com/watch?x=1&v=",
            "ftp://www.youtube.com/watch?v=abc",
            "javascript:https://www.youtube.com/watch?v=abc",
            "data:text/html,https://www.youtube.com/watch?v=abc",
            "about:blank",
            " https://www.youtube.com/watch?v=abc",
        ] {
            assert!(!is_youtube_video(address), "{address}");
        }
    }

    #[test]
    fn youtube_addresses_with_extra_parts_or_mixed_case_hosts_are_videos() {
        for address in [
            "https://WWW.YOUTUBE.COM/watch?v=abc",
            "https://Music.YouTube.com/watch?v=abc&list=x",
            "https://www.youtube.com/watch?feature=share&v=abc#comments",
            "https://www.youtube.com/shorts/abc?feature=share",
            "https://youtu.be/abc#t=5",
            "https://youtu.be/abc/",
            "https://www.youtube.com/watch?v=\u{e9}\u{4e2d}",
        ] {
            assert!(is_youtube_video(address), "{address}");
        }
        // The path is case sensitive on YouTube, so a different case is another route.
        assert!(!is_youtube_video("https://www.youtube.com/Watch?v=abc"));
        assert!(!is_youtube_video("https://www.youtube.com/SHORTS/abc"));
    }

    #[test]
    fn clocks_with_odd_digits_or_spacing_are_not_read() {
        assert_eq!(parse_clock("0:00"), Some(0.0));
        assert_eq!(parse_clock("59:59"), Some(3599.0));
        assert_eq!(parse_clock("10:00:00"), Some(36000.0));
        assert_eq!(parse_clock("\t4:05\n"), Some(245.0));
        let bad_clocks = [
            "4 :05",
            "4: 05",
            "+4:05",
            "1:60:00",
            "1:00:60",
            "\u{ff14}:05",
            "1:2",
            "::",
            "4:05pm",
            "1:02:03 / 2:00:00",
        ];
        for bad in bad_clocks {
            assert_eq!(parse_clock(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn a_slider_reads_its_time_and_length_from_words_in_any_usual_form() {
        let bar = frame(0.0, 0.0, 300.0, 4.0);
        let read = |words: Option<&str>, value: &str, max: &str| {
            let state = read_player(&[slider("Seek", value, words, max, bar)], None);
            (state.time_s, state.duration_s)
        };
        assert_eq!(read(Some("1:02:03 / 2:00:00"), "x", "y"), (Some(3723.0), Some(7200.0)));
        assert_eq!(read(Some("1:23 of 10:00"), "x", "y"), (Some(83.0), Some(600.0)));
        assert_eq!(read(Some("1:23 of 10:00 of 20:00"), "x", "y"), (Some(83.0), Some(600.0)));
        assert_eq!(read(Some("0:00 of 0:00"), "0", "0"), (Some(0.0), Some(0.0)));
        // Garbage in the words falls back to the numbers, and garbage there to nothing.
        assert_eq!(read(Some("no time here"), "12", "90"), (Some(12.0), Some(90.0)));
        assert_eq!(read(Some("1:02:03/2:00:00"), "x", "y"), (None, None), "no spaces, not a clock");
        assert_eq!(read(None, "x", "y"), (None, None));
        assert_eq!(read(None, "", ""), (None, None));
        assert_eq!(read(Some(""), "7", "9"), (Some(7.0), Some(9.0)));
        for bad in ["-5", "NaN", "inf", "-inf", "1e999", "  "] {
            assert_eq!(read(None, bad, bad), (None, None), "{bad}");
        }
        assert_eq!(read(None, " 42 ", "100.5"), (Some(42.0), Some(100.5)));
    }

    #[test]
    fn a_slider_without_a_frame_or_with_no_items_gives_an_empty_player() {
        assert_eq!(read_player(&[], None), PlayerState::default());
        let no_frame = PageItem { frame: None, ..slider("Seek", "5", None, "10", frame(0.0, 0.0, 1.0, 1.0)) };
        let state = read_player(&[no_frame], None);
        assert_eq!((state.time_s, state.duration_s, state.player), (Some(5.0), Some(10.0), None));
        // Only the page's role names count: a text called "Seek slider" is not a slider.
        assert_eq!(read_player(&[text("Seek slider")], None), PlayerState::default());
    }

    #[test]
    fn the_player_frame_handles_a_window_that_cuts_or_misses_it() {
        let bar = frame(100.0, 500.0, 600.0, 4.0);
        // The window's top edge cuts the 16:9 frame, which is taller than the room above.
        let cut = player_frame(bar, Some(frame(0.0, 300.0, 2000.0, 700.0)));
        let cut = cut.expect("the part inside the window");
        assert_eq!(cut.y, 300.0);
        assert!(cut.x >= 0.0 && cut.x + cut.width <= 2000.0 && cut.y + cut.height <= 1000.0);
        // A window that has no area leaves nothing.
        assert_eq!(player_frame(bar, Some(frame(0.0, 0.0, 0.0, 0.0))), None);
        assert_eq!(player_frame(bar, Some(frame(0.0, 2000.0, 800.0, 600.0))), None, "window below the bar");
        assert_eq!(player_frame(frame(0.0, 0.0, -10.0, 4.0), None), None);
        assert_eq!(player_frame(frame(0.0, f64::INFINITY, 10.0, 4.0), None), None);
        assert_eq!(player_frame(frame(0.0, 0.0, 10.0, f64::NAN), None), None);
    }

    #[test]
    fn titles_keep_text_that_only_looks_like_a_site_suffix() {
        assert_eq!(video_title("Why -YouTube- is big").as_deref(), Some("Why -YouTube- is big"));
        assert_eq!(video_title("() Empty count - YouTube").as_deref(), Some("() Empty count"));
        assert_eq!(video_title("(12) ").as_deref(), None);
        assert_eq!(video_title("日本語のタイトル - YouTube").as_deref(), Some("日本語のタイトル"));
    }

    #[test]
    fn skipped_sections_are_the_long_lists() {
        assert!(is_skipped_section("comments") && is_skipped_section("related"));
        assert!(!is_skipped_section("player") && !is_skipped_section("panels") && !is_skipped_section(""));
    }
    fn marked(role: &str, id: &str) -> PageItem {
        PageItem { role: role.to_owned(), dom_id: Some(id.to_owned()), ..PageItem::default() }
    }

    /// The player in the live case: about x 24–1808, y 288–1292 in screen points.
    const PLAYER: Frame = Frame { x: 24.0, y: 288.0, width: 1784.0, height: 1004.0 };

    /// `item` placed at `place`.
    fn at(item: PageItem, place: Frame) -> PageItem {
        PageItem { frame: Some(place), ..item }
    }

    /// `item` placed in the player's lower left corner, where YouTube shows its ad badge.
    fn in_player(item: PageItem) -> PageItem {
        at(item, frame(40.0, 1220.0, 80.0, 20.0))
    }

    /// `item` placed in the related-videos list to the right of the player.
    fn beside_player(item: PageItem) -> PageItem {
        at(item, frame(1900.0, 400.0, 80.0, 20.0))
    }

    /// A video page without an ad: its title, a description and transcript lines that
    /// mention ads, a lone `Sponsored` card and ids that only look like ad ones.
    fn page_without_ad() -> Vec<PageItem> {
        vec![
            button("Pause (k)"),
            button("Skip navigation"),
            button("Ads and promotions"),
            button("Skip intro and go to the main part"),
            text("Adobe Illustrator in 10 minutes"),
            text("Why this ad worked so well for the brand"),
            text("Adding numbers"),
            text("Advertising 101"),
            text("Ad 3 of 10 ideas"),
            text("Sponsored"),
            marked("Group", "ad-free-banner"),
            marked("Button", "add-to-playlist"),
        ]
    }

    #[test]
    fn ad_interface_labels_in_the_player_show_an_ad() {
        for label in
            ["Ad", "Ad · 0:15", "Ad • 0:15", "Ad 1 of 2", "Ad 1 of 2 · 0:07", "Visit advertiser", " AD "]
        {
            let items = vec![button("Pause (k)"), in_player(text(label))];
            assert!(is_ad_playing(&items, Some(PLAYER)), "{label}");
            assert!(!read_ad(&items, Some(PLAYER)).has_skip_button, "{label}");
        }
    }

    #[test]
    fn an_ad_label_outside_the_player_is_not_an_ad() {
        assert!(is_ad_playing(&[in_player(text("Ad · 0:15"))], Some(PLAYER)));
        assert!(!is_ad_playing(&[beside_player(text("Ad · 0:15"))], Some(PLAYER)));
        assert!(!is_ad_playing(&[beside_player(button("Visit advertiser"))], Some(PLAYER)));
        // A label whose own frame is unknown is not placed, so it does not count either.
        assert!(!is_ad_playing(&[text("Ad · 0:15")], Some(PLAYER)));
    }

    #[test]
    fn a_sponsored_card_beside_the_player_is_not_an_ad() {
        // The live case: the ad was skipped, and the related-videos list shows a sponsored
        // card with `Sponsored` and `My Ad Center` (rects as x1, y1, x2, y2).
        let sponsored = at(text("Sponsored"), frame(1533.0, 330.0, 59.0, 15.0));
        let ad_center = at(button("My Ad Center"), frame(1664.0, 228.0, 40.0, 41.0));
        let items = vec![button("Pause (k)"), sponsored, ad_center];
        assert_eq!(read_ad(&items, Some(PLAYER)), AdState::default());
        assert_eq!(read_ad(&items, None), AdState::default());
        // Neither words count, wherever they are or whatever follows them.
        let in_view = vec![in_player(text("Sponsored · 1 of 2")), in_player(button("My Ad Center"))];
        assert!(!is_ad_playing(&in_view, Some(PLAYER)));
    }

    #[test]
    fn a_skip_button_in_the_player_shows_an_ad_that_can_be_skipped() {
        for label in ["Skip", "Skip ad", "Skip Ad", "Skip ads", "SKIP ADS"] {
            let ad = read_ad(&[button("Pause (k)"), in_player(button(label))], Some(PLAYER));
            assert_eq!(ad, AdState { is_playing: true, has_skip_button: true }, "{label}");
        }
        // The button's words may be a text inside it.
        assert!(read_ad(&[in_player(text("Skip"))], Some(PLAYER)).has_skip_button);
        // One beside the player is not the ad's.
        assert_eq!(read_ad(&[beside_player(button("Skip ad"))], Some(PLAYER)), AdState::default());
    }

    #[test]
    fn without_the_player_frame_only_a_skip_button_or_an_ad_id_counts() {
        for label in ["Ad", "Ad · 0:15", "Ad 1 of 2", "Visit advertiser", "Video will play after ad"] {
            assert!(!is_ad_playing(&[text(label)], None), "{label}");
            assert!(!is_ad_playing(&[beside_player(text(label))], None), "{label}");
        }
        assert_eq!(read_ad(&[button("Skip ad")], None), AdState { is_playing: true, has_skip_button: true });
        assert_eq!(
            read_ad(&[marked("Group", "ytp-ad-player-overlay")], None),
            AdState { is_playing: true, has_skip_button: false }
        );
        // With the frame known but the id's own frame not read, the id still counts.
        assert!(is_ad_playing(&[marked("Group", "ad-showing")], Some(PLAYER)));
    }

    #[test]
    fn the_player_is_found_for_ads_from_its_progress_bar() {
        let bar = frame(36.0, 1240.0, 1760.0, 8.0);
        let items = [slider("Seek slider", "5", None, "15", bar)];
        let player = player_of(&items, None).expect("a player");
        assert!(is_inside(frame(40.0, 1220.0, 80.0, 20.0), player));
        assert!(!is_inside(frame(1900.0, 400.0, 80.0, 20.0), player));
        assert!(!is_inside(frame(f64::NAN, 0.0, 1.0, 1.0), player));
        assert_eq!(player_of(&[text("Ad")], None), None);
    }

    #[test]
    fn the_skip_button_is_found_by_its_id_or_its_whole_label() {
        for item in [
            button("Skip"),
            button(" Skip Ads "),
            text("Skip ad"),
            marked("Button", "skip-button:6"),
            marked("Button", "Skip-Button:7"),
        ] {
            assert!(is_skip_item(&item), "{item:?}");
            assert!(is_ad_sign(&item), "{item:?}");
        }
        for item in [
            button("Skip navigation"),
            button("Skip intro and go to the main part"),
            text("Skip to the good part of this video"),
            marked("Group", "skip-button:6"),
            marked("Button", "preskip-component:4"),
            button(""),
            PageItem { role: "Slider".to_owned(), title: Some("Skip".to_owned()), ..PageItem::default() },
        ] {
            assert!(!is_skip_item(&item), "{item:?}");
        }
    }

    #[test]
    fn ad_signs_are_skip_buttons_ad_ids_and_ad_labels_only() {
        for item in [text("Ad · 0:15"), marked("Group", "ytp-ad-module"), button("Visit advertiser")] {
            assert!(is_ad_sign(&item), "{item:?}");
        }
        for item in [text("Sponsored"), button("My Ad Center"), text("Advertising 101"), button("Pause (k)")]
        {
            assert!(!is_ad_sign(&item), "{item:?}");
        }
    }

    #[test]
    fn ad_element_ids_show_an_ad() {
        assert_eq!(
            read_ad(&[in_player(marked("Group", "ytp-ad-module"))], Some(PLAYER)),
            AdState { is_playing: true, has_skip_button: false }
        );
        assert_eq!(
            read_ad(&[marked("Button", "skip-button:6")], None),
            AdState { is_playing: true, has_skip_button: true }
        );
        assert_eq!(
            read_ad(&[beside_player(marked("Group", "ad-badge:3"))], Some(PLAYER)),
            AdState::default()
        );
        for id in ["ad-text:5", "simple-ad-badge:3", "movie_player ad-showing", "preskip-component:4"] {
            assert!(is_ad_mark(id), "{id}");
        }
        for id in ["", "player", "add-to-playlist", "ad-free-banner", "masthead-ad-x", "badge"] {
            assert!(!is_ad_mark(id), "{id}");
        }
    }

    #[test]
    fn titles_and_transcript_lines_that_mention_ads_are_not_an_ad() {
        let items: Vec<PageItem> = page_without_ad().into_iter().map(in_player).collect();
        assert_eq!(read_ad(&items, Some(PLAYER)), AdState::default());
        assert!(!is_ad_playing(&[], Some(PLAYER)));
        assert!(!is_ad_playing(&[], None));
        // Long words that only start like ad interface.
        for label in [
            "Ad astra per aspera, a long talk",
            "Skip to the good part of this video",
            "Visit advertiser pages to learn more",
            "Ad 1 of 2 parts on taxes",
        ] {
            assert!(!is_ad_playing(&[in_player(text(label))], Some(PLAYER)), "{label}");
        }
    }
}
