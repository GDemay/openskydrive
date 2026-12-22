//! What happens when the app is opened with no arguments, the way a person opens an app:
//! anything still missing (the API key, the permissions) is set up in a few dialogs, then a
//! session starts.

use crate::OpenOptions;
use crate::doctor::{self, MicrophoneAccess};
use crate::key_store;
use anyhow::Context;
use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly, sel};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSApplication, NSApplicationActivationPolicy, NSEventModifierFlags,
    NSMenu, NSMenuItem, NSSecureTextField, NSWorkspace,
};
use objc2_foundation::{NSBundle, NSPoint, NSRect, NSSize, NSString, NSURL, ns_string};
use osd_engine::key_check::{self, KeyCheck};
use osd_engine::provider::Provider;
use osd_engine::realtime::ApiKey;

/// Said when the service refuses a key.
fn key_refused_text(provider: Provider) -> String {
    format!(
        "{} refused that key. Check that it is copied whole and has not been revoked, then paste it again.",
        provider.title()
    )
}
/// Said once, when setup is done.
const READY_TEXT: &str = "It is listening now: just say what you need. Look for “◉ OSD” in the menu bar to stop it or quit.\n\nPress Escape twice at any time to stop what it is doing.";

/// A permission a session needs that is not granted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Missing {
    /// The app may not control the mouse and keyboard or read other apps.
    Accessibility,
    /// The app may not take pictures of the screen.
    ScreenRecording,
    /// The microphone was refused. Not yet asked is fine: macOS asks on first use.
    Microphone,
}

impl Missing {
    /// The name of the permission's list in System Settings.
    fn pane_name(self) -> &'static str {
        match self {
            Self::Accessibility => "Accessibility",
            Self::ScreenRecording => "Screen & System Audio Recording",
            Self::Microphone => "Microphone",
        }
    }

    /// The address that opens the permission's list in System Settings.
    fn settings_url(self) -> &'static str {
        match self {
            Self::Accessibility => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
            }
            Self::ScreenRecording => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"
            }
            Self::Microphone => "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone",
        }
    }

    /// Why the app needs it, in one line.
    fn reason(self) -> &'static str {
        match self {
            Self::Accessibility => "Accessibility, to move the pointer, type and read what apps show.",
            Self::ScreenRecording => "Screen Recording, to see what is on your screen.",
            Self::Microphone => "Microphone, to hear you.",
        }
    }
}

/// The permissions the app has, read once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Readiness {
    /// Accessibility is granted and input can be posted.
    pub can_control: bool,
    /// Screen Recording is granted.
    pub can_capture: bool,
    /// The state of the Microphone permission.
    pub microphone: MicrophoneAccess,
}

impl Readiness {
    /// The permissions still to be granted, in the order they are asked for.
    pub fn missing_permissions(self) -> Vec<Missing> {
        let mut missing = Vec::new();
        if !self.can_control {
            missing.push(Missing::Accessibility);
        }
        if !self.can_capture {
            missing.push(Missing::ScreenRecording);
        }
        if self.microphone == MicrophoneAccess::Denied {
            missing.push(Missing::Microphone);
        }
        missing
    }
}

/// Why pasted text cannot be an API key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyProblem {
    /// Nothing was entered.
    Empty,
    /// It has spaces, line breaks or characters a key never has.
    BadCharacters,
    /// It does not start the way OpenAI keys do.
    NotAnOpenAiKey,
    /// It is too short or too long to be a key.
    BadLength,
}

impl KeyProblem {
    /// What to tell the person.
    pub fn message(self) -> &'static str {
        match self {
            Self::Empty => "Paste your key into the field first.",
            Self::BadCharacters => {
                "That has spaces or other characters a key never has. Copy the key again, on its own."
            }
            Self::NotAnOpenAiKey => "OpenAI keys start with sk-. Copy the whole key and paste it again.",
            Self::BadLength => "That is not the length of a key. Copy the whole key and paste it again.",
        }
    }
}

/// The key in `text` with the space around it removed, if it can be an OpenAI API key.
///
/// # Errors
/// Returns what is wrong with the text.
#[cfg(test)]
pub fn clean_api_key(text: &str) -> Result<String, KeyProblem> {
    clean_api_key_for(Provider::OpenAi, text)
}

/// The key in `text` with surrounding space removed, validated for `provider`.
///
/// # Errors
/// Returns what is wrong with the text.
pub fn clean_api_key_for(provider: Provider, text: &str) -> Result<String, KeyProblem> {
    let key = text.trim();
    if key.is_empty() {
        return Err(KeyProblem::Empty);
    }
    if !key.chars().all(|character| character.is_ascii_graphic()) {
        return Err(KeyProblem::BadCharacters);
    }
    if !key.starts_with(provider.key_prefix()) {
        return Err(KeyProblem::NotAnOpenAiKey);
    }
    if !(20..=512).contains(&key.len()) {
        return Err(KeyProblem::BadLength);
    }
    Ok(key.to_owned())
}

/// The text of the permissions dialog for what is `missing`.
pub fn permissions_text(missing: &[Missing]) -> String {
    let mut text = String::from("OpenSkyDrive still needs:\n\n");
    for item in missing {
        text.push_str("•  ");
        text.push_str(item.reason());
        text.push('\n');
    }
    if let Some(first) = missing.first() {
        text.push_str(&format!(
            "\nOpen System Settings, turn on OpenSkyDrive under {}, then come back and choose Check Again.",
            first.pane_name()
        ));
    }
    if missing.contains(&Missing::ScreenRecording) {
        text.push_str(" Screen Recording only takes effect after OpenSkyDrive is reopened: choose Reopen once it is on.");
    }
    text
}

/// What the person chose in a dialog, by the order of its buttons.
fn choice(alert: &NSAlert) -> isize {
    alert.runModal() - NSAlertFirstButtonReturn
}

fn alert(mtm: MainThreadMarker, title: &str, text: &str, buttons: &[&str]) -> Retained<NSAlert> {
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str(title));
    alert.setInformativeText(&NSString::from_str(text));
    for button in buttons {
        alert.addButtonWithTitle(&NSString::from_str(button));
    }
    alert
}

fn open_address(address: &str) {
    match NSURL::URLWithString(&NSString::from_str(address)) {
        Some(url) => {
            if !NSWorkspace::sharedWorkspace().openURL(&url) {
                tracing::warn!(address, "could not be opened");
            }
        }
        None => tracing::warn!(address, "is not an address"),
    }
}

/// Gives the app an Edit menu. Without one, Command-V does nothing in a text field, because
/// the shortcut belongs to the menu item.
fn install_edit_menu(mtm: MainThreadMarker, app: &NSApplication) {
    let item = |title: &NSString, action, key: &NSString| {
        // SAFETY: a standard initialiser with a valid title, a selector of the first
        // responder (no target is set) and a key equivalent.
        unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(NSMenuItem::alloc(mtm), title, Some(action), key)
        }
    };
    let edit = NSMenu::new(mtm);
    edit.setTitle(ns_string!("Edit"));
    edit.addItem(&item(ns_string!("Cut"), sel!(cut:), ns_string!("x")));
    edit.addItem(&item(ns_string!("Copy"), sel!(copy:), ns_string!("c")));
    edit.addItem(&item(ns_string!("Paste"), sel!(paste:), ns_string!("v")));
    edit.addItem(&item(ns_string!("Select All"), sel!(selectAll:), ns_string!("a")));
    let edit_item = NSMenuItem::new(mtm);
    edit_item.setSubmenu(Some(&edit));

    let app_menu = NSMenu::new(mtm);
    let quit = item(ns_string!("Quit OpenSkyDrive"), sel!(terminate:), ns_string!("q"));
    quit.setKeyEquivalentModifierMask(NSEventModifierFlags::Command);
    app_menu.addItem(&quit);
    let app_item = NSMenuItem::new(mtm);
    app_item.setSubmenu(Some(&app_menu));

    let main = NSMenu::new(mtm);
    main.addItem(&app_item);
    main.addItem(&edit_item);
    app.setMainMenu(Some(&main));
}

/// Brings the app's dialogs to the front and gives them the keyboard.
fn come_forward(mtm: MainThreadMarker, app: &NSApplication) {
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    install_edit_menu(mtm, app);
    #[expect(deprecated, reason = "`activate` alone does not bring a just-started app to the front")]
    app.activateIgnoringOtherApps(true);
}

/// Gives the front back to the app the person was using. A session types into the frontmost
/// app, and that must never be this one. The menu goes too, so that a Command-Q pressed for
/// another app cannot end the session without releasing held keys.
fn step_back(app: &NSApplication) {
    app.setMainMenu(None);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    app.hide(None);
    app.deactivate();
}

/// Asks for the API key until the service accepts one, and stores it. `None` means the
/// person quit. `note` is shown under the explanation, for saying why the dialog is back.
fn ask_for_key(mtm: MainThreadMarker, provider: Provider, mut note: String) -> Option<ApiKey> {
    let title = format!("Add your {} API key", provider.title());
    let placeholder = format!("{}…", provider.key_prefix());
    loop {
        let text = format!(
            "OpenSkyDrive talks to {}'s realtime model with your own API key. Paste it below. It is kept in your Mac's keychain and sent only to {}.{note}",
            provider.title(),
            provider.title()
        );
        let dialog = alert(mtm, &title, &text, &["Save", "Get a Key…", "Quit"]);
        let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(320.0, 24.0));
        let field = NSSecureTextField::initWithFrame(NSSecureTextField::alloc(mtm), frame);
        field.setPlaceholderString(Some(&NSString::from_str(&placeholder)));
        dialog.setAccessoryView(Some(&field));
        dialog.window().setInitialFirstResponder(Some(&field));
        match choice(&dialog) {
            0 => match accept_key(provider, &field.stringValue().to_string()) {
                Ok(key) => return Some(key),
                Err(problem) => note = format!("\n\n{problem}"),
            },
            1 => open_address(provider.keys_page()),
            _ => return None,
        }
    }
}

/// Checks pasted text with the service and stores it as the app's key.
fn accept_key(provider: Provider, text: &str) -> Result<ApiKey, String> {
    let text = clean_api_key_for(provider, text).map_err(|problem| match problem {
        KeyProblem::NotAnOpenAiKey => format!(
            "{} keys start with {}. Copy the whole key and paste it again.",
            provider.title(),
            provider.key_prefix()
        ),
        other => other.message().to_owned(),
    })?;
    let key = ApiKey::new(&text);
    match key_check::check_for(provider, &key) {
        KeyCheck::Refused => return Err(key_refused_text(provider)),
        // No answer is not a refusal: the key is kept, and a session will tell.
        KeyCheck::Unknown(reason) => tracing::warn!(reason, "the key could not be checked"),
        KeyCheck::Accepted => {}
    }
    key_store::store_for(provider, &text)
        .map_err(|error| format!("The keychain refused to store the key: {error}"))?;
    Ok(key)
}

/// The arguments for the copy started by Reopen: the ones this copy was given, so the start
/// options are kept, marked as coming back from setup. A request to ask for the key again
/// is dropped: the key was just given. Global options before `open`, such as the ones
/// `scripts/osd` adds, are kept with it.
pub fn reopen_arguments(given: &[String]) -> Vec<String> {
    let mut arguments: Vec<String> =
        given.iter().filter(|argument| argument.as_str() != "--ask-for-key").cloned().collect();
    // A bare launch from Finder, or `setup`, has no `open` to carry the options.
    if !arguments.iter().any(|argument| argument == "open") {
        arguments = vec!["open".to_owned()];
    }
    if !arguments.iter().any(|argument| argument == "--after-setup") {
        arguments.push("--after-setup".to_owned());
    }
    arguments
}

/// Starts a new copy of this app and ends this one. Screen Recording, once granted, applies
/// only to a newly started process.
fn reopen() -> ! {
    let path = NSBundle::mainBundle().bundlePath().to_string();
    let given: Vec<String> = std::env::args().skip(1).collect();
    let opened = std::process::Command::new("/usr/bin/open")
        .args(["-n", "-a", &path, "--args"])
        .args(reopen_arguments(&given))
        .spawn();
    if let Err(error) = opened {
        tracing::error!(%error, "could not reopen the app");
    }
    std::process::exit(0)
}

fn readiness() -> Readiness {
    Readiness {
        can_control: osd_input::macos::is_accessibility_trusted() && osd_input::macos::can_post_events(),
        can_capture: doctor::can_capture_screen(),
        microphone: doctor::microphone_access(),
    }
}

/// Walks through the missing permissions until all are granted. `false` means the person quit.
fn ask_for_permissions(mtm: MainThreadMarker) -> bool {
    let mut has_requested = false;
    loop {
        let missing = readiness().missing_permissions();
        let Some(first) = missing.first().copied() else {
            return true;
        };
        if !std::mem::replace(&mut has_requested, true) {
            // Shows the system's own prompts and adds the app to the lists in System Settings.
            doctor::request_missing();
        }
        let dialog = alert(
            mtm,
            "Let OpenSkyDrive use your Mac",
            &permissions_text(&missing),
            &["Open System Settings", "Check Again", "Reopen", "Quit"],
        );
        match choice(&dialog) {
            0 => open_address(first.settings_url()),
            1 => {}
            2 => reopen(),
            _ => return false,
        }
    }
}

/// Sets up what is missing, then runs a session until the person quits.
///
/// The app comes to the front only while it has something to ask. When everything is in
/// place it stays behind the app the person is using, which is where the session will act.
///
/// # Errors
/// Returns an error when the app is not on the main thread. A session that cannot start is
/// shown to the person in a dialog and is not an error here.
pub fn launch(options: OpenOptions) -> anyhow::Result<()> {
    let mtm = MainThreadMarker::new().context("the app must be started on the main thread")?;
    let app = NSApplication::sharedApplication(mtm);
    let start = options.start;
    let mut has_asked = options.after_setup;

    let provider = start.provider();
    let keychain_service = start.resolved_keychain_service();
    // The key is read once and handed on, so the keychain asks the person at most once.
    let stored = match options.ask_for_key {
        true => None,
        false => crate::live::load_api_key_for(provider, &keychain_service, &start.keychain_account).ok(),
    };
    let api_key = match stored {
        // A stored key the service now refuses would end the session without a word.
        Some(key) if key_check::check_for(provider, &key) != KeyCheck::Refused => key,
        other => {
            has_asked = true;
            come_forward(mtm, &app);
            let note =
                if other.is_some() { format!("\n\n{}", key_refused_text(provider)) } else { String::new() };
            let Some(key) = ask_for_key(mtm, provider, note) else {
                return Ok(());
            };
            key
        }
    };
    if !readiness().missing_permissions().is_empty() {
        has_asked = true;
        come_forward(mtm, &app);
        if !ask_for_permissions(mtm) {
            return Ok(());
        }
    }
    if has_asked {
        come_forward(mtm, &app);
        alert(mtm, "OpenSkyDrive is ready", READY_TEXT, &["Start"]).runModal();
    }
    step_back(&app);

    crate::live::show_failures_with(show_session_failure);
    if let Err(error) = crate::live::run_with_key(start, api_key) {
        tracing::error!(error = format!("{error:#}"), "the session could not start");
        come_forward(mtm, &app);
        alert(mtm, "OpenSkyDrive could not start", &format!("{error:#}"), &["Quit"]).runModal();
    }
    Ok(())
}

/// What the person reads when a running session ends with a failure.
pub fn failure_text(reason: &str) -> String {
    format!(
        "The session ended: {reason}.\n\nCheck the internet connection and that the API key may use the Realtime API, then open OpenSkyDrive again. The log is in ~/Library/Logs/OpenSkyDrive."
    )
}

/// Has a separate copy of this app show why the session ended. The failing process then
/// ends at once, as it would from a terminal, so nothing keeps listening or acting behind
/// the dialog. The reason goes as an argument: no shell is involved.
fn show_session_failure(reason: String) {
    let started = std::env::current_exe()
        .and_then(|app| std::process::Command::new(app).args(["failure-dialog", "--", &reason]).spawn());
    if let Err(error) = started {
        tracing::error!(%error, "could not show why the session ended");
    }
}

/// Shows why a session ended, until the person clicks Quit. Run by the copy that
/// [`show_session_failure`] starts.
///
/// # Errors
/// Returns an error when not on the main thread.
pub fn show_failure_dialog(reason: &str) -> anyhow::Result<()> {
    let mtm = MainThreadMarker::new().context("the dialog must be shown on the main thread")?;
    let app = NSApplication::sharedApplication(mtm);
    come_forward(mtm, &app);
    alert(mtm, "OpenSkyDrive stopped", &failure_text(reason), &["Quit"]).runModal();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(arguments: &[&str]) -> Vec<String> {
        arguments.iter().map(|argument| (*argument).to_owned()).collect()
    }

    #[test]
    fn reopen_keeps_the_start_options() {
        let given =
            strings(&["open", "--keychain-service", "com.example.key", "--voice", "cedar", "--no-cursor"]);
        assert_eq!(
            reopen_arguments(&given),
            strings(&[
                "open",
                "--keychain-service",
                "com.example.key",
                "--voice",
                "cedar",
                "--no-cursor",
                "--after-setup"
            ])
        );
    }

    #[test]
    fn reopen_from_a_bare_launch_or_setup_opens_with_defaults() {
        assert_eq!(reopen_arguments(&[]), strings(&["open", "--after-setup"]));
        assert_eq!(reopen_arguments(&strings(&["setup"])), strings(&["open", "--after-setup"]));
        // Finder can pass a process serial number argument on older systems.
        assert_eq!(reopen_arguments(&strings(&["-psn_0_12345"])), strings(&["open", "--after-setup"]));
    }

    #[test]
    fn reopen_keeps_the_options_scripts_osd_puts_before_open() {
        let given = strings(&["--working-dir", "/p", "--launch-id", "abc", "open", "--voice", "cedar"]);
        assert_eq!(
            reopen_arguments(&given),
            strings(&[
                "--working-dir",
                "/p",
                "--launch-id",
                "abc",
                "open",
                "--voice",
                "cedar",
                "--after-setup"
            ])
        );
    }

    #[test]
    fn reopen_marks_once_and_does_not_ask_for_the_key_again() {
        let given = strings(&["open", "--ask-for-key", "--after-setup", "--model", "m"]);
        assert_eq!(reopen_arguments(&given), strings(&["open", "--after-setup", "--model", "m"]));
    }

    #[test]
    fn the_failure_text_names_the_reason_and_the_log() {
        let text = failure_text("the service closed the connection");
        assert!(text.contains("the service closed the connection."));
        assert!(text.contains("Logs/OpenSkyDrive"));
    }

    const READY: Readiness =
        Readiness { can_control: true, can_capture: true, microphone: MicrophoneAccess::Granted };

    #[test]
    fn nothing_is_missing_when_everything_is_granted() {
        assert!(READY.missing_permissions().is_empty());
    }

    #[test]
    fn a_microphone_not_asked_yet_is_not_missing() {
        let state = Readiness { microphone: MicrophoneAccess::NotAsked, ..READY };
        assert!(state.missing_permissions().is_empty());
    }

    #[test]
    fn missing_permissions_come_in_the_order_they_are_asked_for() {
        let state =
            Readiness { can_control: false, can_capture: false, microphone: MicrophoneAccess::Denied };
        assert_eq!(
            state.missing_permissions(),
            [Missing::Accessibility, Missing::ScreenRecording, Missing::Microphone]
        );
    }

    #[test]
    fn a_key_is_trimmed_and_accepted() {
        let key = "sk-test-1234567890abcdefghij";
        assert_eq!(clean_api_key(&format!("  {key}\n")), Ok(key.to_owned()));
    }

    #[test]
    fn gemini_keys_require_the_aiza_prefix() {
        let key = "AIzaSyTest1234567890abcdefghij";
        assert_eq!(clean_api_key_for(Provider::Gemini, &format!(" {key}\n")), Ok(key.to_owned()));
        assert_eq!(
            clean_api_key_for(Provider::Gemini, "sk-test-1234567890abcdefghij"),
            Err(KeyProblem::NotAnOpenAiKey)
        );
    }

    #[test]
    fn text_that_cannot_be_a_key_is_refused_with_the_reason() {
        assert_eq!(clean_api_key("   "), Err(KeyProblem::Empty));
        assert_eq!(clean_api_key("sk-test 1234567890abcdefghij"), Err(KeyProblem::BadCharacters));
        assert_eq!(clean_api_key("sk-test-1234567890abcdéfghij"), Err(KeyProblem::BadCharacters));
        assert_eq!(clean_api_key("pk-test-1234567890abcdefghij"), Err(KeyProblem::NotAnOpenAiKey));
        assert_eq!(clean_api_key("sk-short"), Err(KeyProblem::BadLength));
        assert_eq!(clean_api_key(&format!("sk-{}", "a".repeat(600))), Err(KeyProblem::BadLength));
    }

    #[test]
    fn the_permissions_text_names_the_first_list_to_open() {
        let text = permissions_text(&[Missing::ScreenRecording, Missing::Microphone]);
        assert!(text.contains("Screen Recording, to see"));
        assert!(text.contains("Microphone, to hear"));
        assert!(text.contains("under Screen & System Audio Recording"));
        assert!(text.contains("choose Reopen"));
        let text = permissions_text(&[Missing::Accessibility]);
        assert!(text.contains("under Accessibility"));
        assert!(!text.contains("Reopen"));
    }

    #[test]
    fn key_length_is_accepted_from_20_to_512_bytes_and_refused_outside() {
        let key_of = |length: usize| format!("sk-{}", "a".repeat(length - 3));
        assert_eq!(clean_api_key(&key_of(19)), Err(KeyProblem::BadLength));
        assert_eq!(clean_api_key(&key_of(20)), Ok(key_of(20)));
        assert_eq!(clean_api_key(&key_of(512)), Ok(key_of(512)));
        assert_eq!(clean_api_key(&key_of(513)), Err(KeyProblem::BadLength));
    }

    #[test]
    fn a_key_that_is_only_the_prefix_is_too_short() {
        assert_eq!(clean_api_key("sk-"), Err(KeyProblem::BadLength));
    }

    #[test]
    fn tabs_and_line_breaks_inside_a_key_are_refused_but_around_it_are_trimmed() {
        assert_eq!(clean_api_key("sk-test-1234567\n890abcdefghij"), Err(KeyProblem::BadCharacters));
        assert_eq!(clean_api_key("sk-test-1234567\t890abcdefghij"), Err(KeyProblem::BadCharacters));
        assert_eq!(clean_api_key("sk-test-1234567\r\n890abcdefghij"), Err(KeyProblem::BadCharacters));
        let key = "sk-test-1234567890abcdefghij";
        assert_eq!(clean_api_key(&format!("\t\r\n {key} \t\r\n")), Ok(key.to_owned()));
    }

    #[test]
    fn characters_are_checked_before_the_prefix_and_the_length() {
        assert_eq!(clean_api_key("é"), Err(KeyProblem::BadCharacters));
        assert_eq!(clean_api_key("pk test"), Err(KeyProblem::BadCharacters));
        assert_eq!(clean_api_key("sk-é"), Err(KeyProblem::BadCharacters));
        assert_eq!(clean_api_key("SK-test-1234567890abcdefghij"), Err(KeyProblem::NotAnOpenAiKey));
    }

    #[test]
    fn every_key_problem_has_a_message_ending_in_a_period() {
        for problem in
            [KeyProblem::Empty, KeyProblem::BadCharacters, KeyProblem::NotAnOpenAiKey, KeyProblem::BadLength]
        {
            let message = problem.message();
            assert!(!message.is_empty(), "{problem:?}");
            assert!(message.ends_with('.'), "{problem:?}");
        }
    }

    #[test]
    fn each_single_missing_permission_is_listed_and_names_its_own_pane() {
        for item in [Missing::Accessibility, Missing::ScreenRecording, Missing::Microphone] {
            let text = permissions_text(&[item]);
            assert!(text.starts_with("OpenSkyDrive still needs:"), "{item:?}");
            assert!(text.contains(item.reason()), "{item:?}");
            assert!(text.contains(&format!("under {}, then", item.pane_name())), "{item:?}");
            assert_eq!(text.contains("choose Reopen"), item == Missing::ScreenRecording, "{item:?}");
        }
    }

    #[test]
    fn the_permissions_text_for_an_empty_list_has_no_instructions() {
        let text = permissions_text(&[]);
        assert_eq!(text, "OpenSkyDrive still needs:\n\n");
    }

    #[test]
    fn the_permissions_text_lists_items_in_order_and_points_at_the_first() {
        let text = permissions_text(&[Missing::Accessibility, Missing::ScreenRecording, Missing::Microphone]);
        let accessibility = text.find("Accessibility, to").expect("accessibility listed");
        let screen = text.find("Screen Recording, to").expect("screen recording listed");
        let microphone = text.find("Microphone, to").expect("microphone listed");
        assert!(accessibility < screen && screen < microphone);
        assert!(text.contains("under Accessibility, then"));
        assert!(text.contains("choose Reopen"));
    }

    #[test]
    fn each_denied_permission_alone_is_reported_alone() {
        let only = |can_control, can_capture, microphone| {
            Readiness { can_control, can_capture, microphone }.missing_permissions()
        };
        assert_eq!(only(false, true, MicrophoneAccess::Granted), [Missing::Accessibility]);
        assert_eq!(only(true, false, MicrophoneAccess::Granted), [Missing::ScreenRecording]);
        assert_eq!(only(true, true, MicrophoneAccess::Denied), [Missing::Microphone]);
    }

    #[test]
    fn every_permission_opens_its_own_list() {
        for item in [Missing::Accessibility, Missing::ScreenRecording, Missing::Microphone] {
            assert!(item.settings_url().starts_with("x-apple.systempreferences:"), "{item:?}");
            assert!(!item.pane_name().is_empty());
        }
    }
}
