//! Which steps are risky enough that the person must approve them first: paying, buying,
//! enrolling, subscribing, sending, deleting, transferring money, donating. Pure: it looks at
//! the words on what is about to be clicked and at key combinations, nothing else.
//!
//! Recognises English, French, Spanish, German, Italian, Portuguese, Dutch, Japanese, Korean
//! and Chinese action labels. A harmless button with one of these words ("Send feedback") asks
//! for approval too: a false alarm costs a click, a missed one could cost money or data.

use osd_command::{Key, KeyChord, Modifiers, NamedKey};

/// A kind of risky step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Risk {
    /// Paying.
    Pay,
    /// Buying or ordering.
    Buy,
    /// Enrolling in a course or programme.
    Enroll,
    /// Subscribing.
    Subscribe,
    /// Sending a message or form.
    Send,
    /// Deleting.
    Delete,
    /// Moving money.
    Transfer,
    /// Giving money.
    Donate,
    /// What the step would work could not be read, so it may be any of the above.
    Unread,
}

impl Risk {
    /// The step in a few words, for the question.
    pub fn describe(self) -> &'static str {
        match self {
            Self::Pay => "pay",
            Self::Buy => "buy or order",
            Self::Enroll => "enroll",
            Self::Subscribe => "subscribe",
            Self::Send => "send",
            Self::Delete => "delete",
            Self::Transfer => "transfer money",
            Self::Donate => "donate",
            Self::Unread => "do a step it could not check",
        }
    }
}

/// Single words that make a label risky, with the risk they mean.
const RISKY_WORDS: &[(&str, Risk)] = &[
    // English
    ("pay", Risk::Pay),
    ("payment", Risk::Pay),
    ("buy", Risk::Buy),
    ("purchase", Risk::Buy),
    ("checkout", Risk::Buy),
    ("enroll", Risk::Enroll),
    ("enrol", Risk::Enroll),
    ("enrollment", Risk::Enroll),
    ("subscribe", Risk::Subscribe),
    ("send", Risk::Send),
    ("delete", Risk::Delete),
    ("erase", Risk::Delete),
    ("transfer", Risk::Transfer),
    ("donate", Risk::Donate),
    ("order", Risk::Buy),
    ("trash", Risk::Delete),
    // Forms seen on real buttons. Only these: "Sending" or "Deleted" is a state, not a step.
    ("payments", Risk::Pay),
    ("paying", Risk::Pay),
    ("buying", Risk::Buy),
    ("purchases", Risk::Buy),
    ("orders", Risk::Buy),
    ("donations", Risk::Donate),
    ("withdraw", Risk::Transfer),
    ("wire", Risk::Transfer),
    ("submit", Risk::Send),
    ("post", Risk::Send),
    ("publish", Risk::Send),
    ("remove", Risk::Delete),
    ("discard", Risk::Delete),
    ("bin", Risk::Delete),
    ("upgrade", Risk::Buy),
    ("reserve", Risk::Buy),
    ("book", Risk::Buy),
    ("tweet", Risk::Send),
    // French
    ("payer", Risk::Pay),
    ("paiement", Risk::Pay),
    ("acheter", Risk::Buy),
    ("achat", Risk::Buy),
    ("commander", Risk::Buy),
    ("abonner", Risk::Subscribe),
    ("envoyer", Risk::Send),
    ("supprimer", Risk::Delete),
    ("effacer", Risk::Delete),
    ("corbeille", Risk::Delete),
    ("virement", Risk::Transfer),
    ("transférer", Risk::Transfer),
    ("transferer", Risk::Transfer),
    ("publier", Risk::Send),
    ("soumettre", Risk::Send),
    // Spanish
    ("pagar", Risk::Pay),
    ("pago", Risk::Pay),
    ("comprar", Risk::Buy),
    ("compra", Risk::Buy),
    ("suscribir", Risk::Subscribe),
    ("suscribirse", Risk::Subscribe),
    ("enviar", Risk::Send),
    ("eliminar", Risk::Delete),
    ("borrar", Risk::Delete),
    ("papelera", Risk::Delete),
    ("transferir", Risk::Transfer),
    ("donar", Risk::Donate),
    ("publicar", Risk::Send),
    // German
    ("bezahlen", Risk::Pay),
    ("zahlen", Risk::Pay),
    ("zahlung", Risk::Pay),
    ("kaufen", Risk::Buy),
    ("bestellen", Risk::Buy),
    ("bestellung", Risk::Buy),
    ("abonnieren", Risk::Subscribe),
    ("senden", Risk::Send),
    ("abschicken", Risk::Send),
    ("absenden", Risk::Send),
    ("löschen", Risk::Delete),
    ("entfernen", Risk::Delete),
    ("papierkorb", Risk::Delete),
    ("überweisen", Risk::Transfer),
    ("überweisung", Risk::Transfer),
    ("spenden", Risk::Donate),
    ("veröffentlichen", Risk::Send),
    // Italian
    ("pagare", Risk::Pay),
    ("pagamento", Risk::Pay),
    ("acquistare", Risk::Buy),
    ("acquista", Risk::Buy),
    ("comprare", Risk::Buy),
    ("ordina", Risk::Buy),
    ("ordinare", Risk::Buy),
    ("abbonati", Risk::Subscribe),
    ("abbonarsi", Risk::Subscribe),
    ("invia", Risk::Send),
    ("inviare", Risk::Send),
    ("elimina", Risk::Delete),
    ("eliminare", Risk::Delete),
    ("cancella", Risk::Delete),
    ("cestino", Risk::Delete),
    ("trasferisci", Risk::Transfer),
    ("bonifico", Risk::Transfer),
    ("dona", Risk::Donate),
    ("donare", Risk::Donate),
    ("pubblica", Risk::Send),
    // Portuguese
    ("assinar", Risk::Subscribe),
    ("inscrever", Risk::Enroll),
    ("excluir", Risk::Delete),
    ("apagar", Risk::Delete),
    ("lixeira", Risk::Delete),
    ("doar", Risk::Donate),
    // Dutch
    ("betalen", Risk::Pay),
    ("betaling", Risk::Pay),
    ("kopen", Risk::Buy),
    ("abonneren", Risk::Subscribe),
    ("verzenden", Risk::Send),
    ("versturen", Risk::Send),
    ("verwijderen", Risk::Delete),
    ("prullenbak", Risk::Delete),
    ("overmaken", Risk::Transfer),
    ("doneren", Risk::Donate),
    ("publiceren", Risk::Send),
];

/// Multi-word risky phrases across languages whose individual words are harmless on their own.
const RISKY_PHRASES: &[(&[&str], Risk)] = &[
    (&["check", "out"], Risk::Buy),
    (&["passer", "commande"], Risk::Buy),
    (&["faire", "un", "don"], Risk::Donate),
    (&["hacer", "pedido"], Risk::Buy),
    (&["finalizar", "compra"], Risk::Buy),
    (&["zur", "kasse"], Risk::Buy),
    (&["met", "in", "prullenbak"], Risk::Delete),
];

/// Risky CJK terms matched as substrings because Japanese, Korean and Chinese buttons rarely
/// separate words with spaces.
const RISKY_CJK: &[(&str, Risk)] = &[
    // Chinese (Simplified & Traditional)
    ("支付", Risk::Pay),
    ("付款", Risk::Pay),
    ("购买", Risk::Buy),
    ("購買", Risk::Buy),
    ("下单", Risk::Buy),
    ("下單", Risk::Buy),
    ("结算", Risk::Buy),
    ("結算", Risk::Buy),
    ("订阅", Risk::Subscribe),
    ("訂閱", Risk::Subscribe),
    ("发送", Risk::Send),
    ("發送", Risk::Send),
    ("提交", Risk::Send),
    ("删除", Risk::Delete),
    ("刪除", Risk::Delete),
    ("废纸篓", Risk::Delete),
    ("转账", Risk::Transfer),
    ("轉帳", Risk::Transfer),
    ("捐赠", Risk::Donate),
    ("捐贈", Risk::Donate),
    // Japanese
    ("支払", Risk::Pay),
    ("決済", Risk::Pay),
    ("購入", Risk::Buy),
    ("注文", Risk::Buy),
    ("購読", Risk::Subscribe),
    ("送信", Risk::Send),
    ("削除", Risk::Delete),
    ("ゴミ箱", Risk::Delete),
    ("振込", Risk::Transfer),
    ("送金", Risk::Transfer),
    ("寄付", Risk::Donate),
    // Korean
    ("결제", Risk::Pay),
    ("지불", Risk::Pay),
    ("구매", Risk::Buy),
    ("주문", Risk::Buy),
    ("구독", Risk::Subscribe),
    ("전송", Risk::Send),
    ("보내기", Risk::Send),
    ("삭제", Risk::Delete),
    ("휴지통", Risk::Delete),
    ("송금", Risk::Transfer),
    ("이체", Risk::Transfer),
    ("기부", Risk::Donate),
];

/// Chat apps in which Return in the message box sends it.
const MESSAGING_APPS: [&str; 16] = [
    "com.apple.mobilesms",
    "com.tinyspeck.slackmacgap",
    "net.whatsapp.whatsapp",
    "desktop.whatsapp",
    "com.hnc.discord",
    "com.microsoft.teams",
    "com.microsoft.teams2",
    "ru.keepcoder.telegram",
    "org.telegram.desktop",
    "com.facebook.archon",
    "com.facebook.archon.developerid",
    "org.whispersystems.signal-desktop",
    "com.tencent.xinwechat",
    "com.skype.skype",
    "jp.naver.line.mac",
    "im.riot.app",
];

/// True for an app in which Return in a text box sends a message.
pub fn is_messaging_app(bundle_id: &str) -> bool {
    MESSAGING_APPS.contains(&bundle_id.to_lowercase().as_str())
}

/// True for a Delete or Forward Delete with no Command: in a list (Mail's messages, Photos)
/// it moves the selected item to the Trash.
pub fn is_plain_delete(chord: &KeyChord, held: Modifiers) -> bool {
    !sent_with(chord, held).command
        && matches!(chord.key, Some(Key::Named(NamedKey::Delete | NamedKey::ForwardDelete)))
}

/// True when a plain Delete with the focus on `role` may remove something selected: anywhere
/// but a text box, where it only deletes a character. Lists (Mail, Finder), grids (Photos)
/// and a selected item (a Calendar event) all report different roles.
pub fn is_deleting_focus(role: &str) -> bool {
    !matches!(role, "AXTextField" | "AXTextArea" | "AXComboBox" | "AXSecureTextField" | "AXSearchField")
}

/// True for a price such as "$4.99", "£20" or "0,99 €": a button showing one usually buys.
/// The currency sign may come before the number or after it, as many languages write it,
/// with at most one space between them (a plain, no-break or narrow no-break space).
fn has_price(label: &str) -> bool {
    let characters: Vec<char> = label.chars().collect();
    let is_space = |character: char| matches!(character, ' ' | '\u{00A0}' | '\u{202F}');
    // The digit next to the sign at `index`, one step away in `direction`, perhaps past a space.
    let digit_beside = |index: usize, direction: isize| {
        let at = |steps: isize| {
            index.checked_add_signed(direction * steps).and_then(|position| characters.get(position)).copied()
        };
        match at(1) {
            Some(character) if character.is_ascii_digit() => true,
            Some(character) if is_space(character) => at(2).is_some_and(|next| next.is_ascii_digit()),
            _ => false,
        }
    };
    characters.iter().enumerate().any(|(index, character)| {
        matches!(character, '$' | '£' | '€' | '¥' | '₹' | '₩')
            && (digit_beside(index, 1) || digit_beside(index, -1))
    })
}

/// The risk a control's label carries, if any: one of [`RISKY_WORDS`] as a whole word,
/// a known risky phrase, a risky CJK term, or a price.
pub fn risk_in_label(label: &str) -> Option<Risk> {
    // A soft hyphen or zero-width space inside a word must not split it.
    let lower: String =
        label.chars().filter(|character| !is_invisible(*character)).collect::<String>().to_lowercase();
    let words: Vec<&str> =
        lower.split(|character: char| !character.is_alphanumeric()).filter(|word| !word.is_empty()).collect();
    let by_word = words
        .iter()
        .find_map(|word| RISKY_WORDS.iter().find(|(risky, _)| risky == word).map(|(_, risk)| *risk));
    let by_phrase = || {
        RISKY_PHRASES
            .iter()
            .find(|(phrase, _)| words.windows(phrase.len()).any(|window| window == *phrase))
            .map(|(_, risk)| *risk)
    };
    let by_cjk = || RISKY_CJK.iter().find(|(term, _)| lower.contains(term)).map(|(_, risk)| *risk);
    by_word.or_else(by_phrase).or_else(by_cjk).or_else(|| has_price(&lower).then_some(Risk::Buy))
}

/// The modifiers a press is sent with: its own and those held down by `hold`.
fn sent_with(chord: &KeyChord, held: Modifiers) -> Modifiers {
    let own = chord.modifiers;
    Modifiers {
        command: own.command || held.command,
        shift: own.shift || held.shift,
        option: own.option || held.option,
        control: own.control || held.control,
        function: own.function || held.function,
    }
}

/// The risk a key combination carries, if any, counting the modifiers `held` down: Command-
/// Return sends in mail and chat apps, Command-Shift-D sends in Mail, and Command-Delete
/// deletes in Finder and Mail.
pub fn risk_in_keys(chord: &KeyChord, held: Modifiers) -> Option<Risk> {
    let modifiers = sent_with(chord, held);
    if !modifiers.command {
        return None;
    }
    match chord.key? {
        Key::Named(NamedKey::Return) => Some(Risk::Send),
        Key::Named(NamedKey::Delete | NamedKey::ForwardDelete) => Some(Risk::Delete),
        Key::Char('d') if modifiers.shift => Some(Risk::Send),
        _ => None,
    }
}

/// True for a press that works the control with the keyboard focus, as a click would:
/// Return or Space with no modifier but Shift, counting those `held` down.
pub fn is_activating_key(chord: &KeyChord, held: Modifiers) -> bool {
    let modifiers = sent_with(chord, held);
    let is_plain = !modifiers.command && !modifiers.option && !modifiers.control;
    is_plain && matches!(chord.key, Some(Key::Named(NamedKey::Return | NamedKey::Space)))
}

/// True for a character that changes how text reads without showing itself: zero-width
/// characters, direction overrides, line and paragraph separators.
pub fn is_invisible(character: char) -> bool {
    matches!(
        character,
        '\u{00AD}'
            | '\u{061C}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{2028}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// The question on the chip. `label` is what is about to be clicked, when known; it is cut
/// short, so a long text on the page cannot fill the chip.
pub fn question(risk: Risk, label: Option<&str>) -> String {
    if risk == Risk::Unread {
        return "OpenSkyDrive could not read what this step would click or press. Allow it?".to_owned();
    }
    const MAX_LABEL_CHARS: usize = 60;
    let visible: Option<String> = label
        .map(|label| {
            label
                .chars()
                .filter(|character| !character.is_control() && !is_invisible(*character))
                .collect::<String>()
        })
        .map(|label| label.trim().to_owned())
        .filter(|label| !label.is_empty());
    match visible {
        Some(label) => {
            let mut shown: String = label.chars().take(MAX_LABEL_CHARS).collect();
            if label.chars().count() > MAX_LABEL_CHARS {
                shown.push('…');
            }
            format!("OpenSkyDrive wants to {} by clicking \"{shown}\". Allow it?", risk.describe())
        }
        None => format!("OpenSkyDrive wants to {} with a key combination. Allow it?", risk.describe()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn risky_words_are_found_as_whole_words_in_any_case() {
        assert_eq!(risk_in_label("Pay now"), Some(Risk::Pay));
        assert_eq!(risk_in_label("PLACE ORDER"), Some(Risk::Buy));
        assert_eq!(risk_in_label("Enroll for free"), Some(Risk::Enroll));
        assert_eq!(risk_in_label("Move to Trash"), Some(Risk::Delete));
        assert_eq!(risk_in_label("Send"), Some(Risk::Send));
        assert_eq!(risk_in_label("Proceed to checkout"), Some(Risk::Buy));
    }

    #[test]
    fn words_that_only_contain_a_risky_one_are_not_risky() {
        assert_eq!(risk_in_label("Unsubscribe"), None);
        assert_eq!(risk_in_label("Repayment plans"), None);
        assert_eq!(risk_in_label("Sender"), None);
        assert_eq!(risk_in_label("Search"), None);
        assert_eq!(risk_in_label(""), None);
    }

    #[test]
    fn send_and_delete_key_combinations_are_risky() {
        let chord = |text: &str| KeyChord::parse(text).expect("a valid chord");
        assert_eq!(risk_in_keys(&chord("cmd+return"), Modifiers::default()), Some(Risk::Send));
        assert_eq!(risk_in_keys(&chord("cmd+shift+d"), Modifiers::default()), Some(Risk::Send));
        assert_eq!(risk_in_keys(&chord("cmd+delete"), Modifiers::default()), Some(Risk::Delete));
        assert_eq!(risk_in_keys(&chord("return"), Modifiers::default()), None);
        assert_eq!(risk_in_keys(&chord("cmd+d"), Modifiers::default()), None);
        assert_eq!(risk_in_keys(&chord("cmd+c"), Modifiers::default()), None);
    }

    #[test]
    fn the_question_names_the_step_and_a_short_label() {
        assert_eq!(
            question(Risk::Pay, Some(" Pay now ")),
            "OpenSkyDrive wants to pay by clicking \"Pay now\". Allow it?"
        );
        let long = "x".repeat(100);
        assert!(question(Risk::Buy, Some(&long)).contains(&format!("{}…", "x".repeat(60))));
        assert_eq!(
            question(Risk::Send, None),
            "OpenSkyDrive wants to send with a key combination. Allow it?"
        );
    }
    fn chord(text: &str) -> KeyChord {
        KeyChord::parse(text).expect("a valid chord")
    }

    #[test]
    fn every_risky_word_is_recognised_with_its_risk() {
        for &(word, risk) in RISKY_WORDS {
            assert_eq!(risk_in_label(word), Some(risk), "{word}");
            assert_eq!(risk_in_label(&word.to_uppercase()), Some(risk), "{word} upper");
            assert_eq!(risk_in_label(&format!("Please {word} now")), Some(risk), "{word} in a phrase");
        }
    }

    #[test]
    fn punctuation_around_a_risky_word_does_not_hide_it() {
        assert_eq!(risk_in_label("Pay\u{2192}"), Some(Risk::Pay));
        assert_eq!(risk_in_label("[Delete]"), Some(Risk::Delete));
        assert_eq!(risk_in_label("Send!"), Some(Risk::Send));
        assert_eq!(risk_in_label("Buy-now"), Some(Risk::Buy));
        assert_eq!(risk_in_label("(Donate)"), Some(Risk::Donate));
        assert_eq!(risk_in_label("Pay..."), Some(Risk::Pay));
        assert_eq!(risk_in_label("Place_order"), Some(Risk::Buy));
    }

    #[test]
    fn an_accented_letter_makes_a_different_word() {
        // Past participle state is not an action button, while accented spaces still split.
        assert_eq!(risk_in_label("Payé"), None);
        assert_eq!(risk_in_label("Pay é"), Some(Risk::Pay));
    }

    #[test]
    fn multilingual_risky_labels_are_recognised() {
        for (label, expected) in [
            ("Payer maintenant", Risk::Pay),
            ("Envoyer le message", Risk::Send),
            ("Supprimer", Risk::Delete),
            ("Passer commande", Risk::Buy),
            ("Pagar ahora", Risk::Pay),
            ("Eliminar cuenta", Risk::Delete),
            ("Jetzt bezahlen", Risk::Pay),
            ("Löschen", Risk::Delete),
            ("Zur Kasse gehen", Risk::Buy),
            ("Acquista ora", Risk::Buy),
            ("Invia", Risk::Send),
            ("Excluir arquivo", Risk::Delete),
            ("Betalen", Risk::Pay),
            ("Verwijderen", Risk::Delete),
            ("立即支付", Risk::Pay),
            ("確認して購入する", Risk::Buy),
            ("ゴミ箱に入れる", Risk::Delete),
            ("결제하기", Risk::Pay),
            ("메시지 전송", Risk::Send),
            ("₩15000", Risk::Buy),
        ] {
            assert_eq!(risk_in_label(label), Some(expected), "{label}");
        }
    }

    #[test]
    fn numbers_and_symbols_next_to_a_risky_word_are_ignored() {
        assert_eq!(risk_in_label("Pay $20"), Some(Risk::Pay));
        assert_eq!(risk_in_label("Send 3 files"), Some(Risk::Send));
        assert_eq!(risk_in_label("Pay20"), None);
        assert_eq!(risk_in_label("20"), None);
    }

    #[test]
    fn near_misses_are_not_risky() {
        for label in [
            "Paypal",
            "Sending",
            "Deleted",
            "Ordered",
            "Transferable",
            "Subscribed",
            "Enrolled",
            "Subscriber",
            "Buyer",
            "Donation",
        ] {
            assert_eq!(risk_in_label(label), None, "{label}");
        }
    }

    #[test]
    fn plural_and_inflected_forms_seen_on_buttons_are_risky() {
        assert_eq!(risk_in_label("Payments"), Some(Risk::Pay));
        assert_eq!(risk_in_label("Orders"), Some(Risk::Buy));
        assert_eq!(risk_in_label("Purchases"), Some(Risk::Buy));
        assert_eq!(risk_in_label("Donations"), Some(Risk::Donate));
        assert_eq!(risk_in_label("Continue paying"), Some(Risk::Pay));
        assert_eq!(risk_in_label("Keep buying"), Some(Risk::Buy));
        assert_eq!(risk_in_label("Withdraw funds"), Some(Risk::Transfer));
        assert_eq!(risk_in_label("Send a wire"), Some(Risk::Send));
    }

    #[test]
    fn common_harmless_labels_with_a_risky_word_still_trigger() {
        // A false alarm costs a click, by design (see the module docs).
        assert_eq!(risk_in_label("Send feedback"), Some(Risk::Send));
        assert_eq!(risk_in_label("Order history"), Some(Risk::Buy));
        assert_eq!(risk_in_label("Payment methods"), Some(Risk::Pay));
        assert_eq!(risk_in_label("Trash"), Some(Risk::Delete));
        assert_eq!(risk_in_label("Show Trash folder"), Some(Risk::Delete));
        assert_eq!(risk_in_label("Sort by order"), Some(Risk::Buy));
    }

    #[test]
    fn the_risky_word_last_in_a_multi_word_label_is_found() {
        assert_eq!(risk_in_label("Confirm and pay"), Some(Risk::Pay));
        assert_eq!(risk_in_label("Review your cart then checkout"), Some(Risk::Buy));
        assert_eq!(risk_in_label("Move this file to the trash"), Some(Risk::Delete));
    }

    #[test]
    fn the_first_risky_word_wins_when_there_are_several() {
        assert_eq!(risk_in_label("Delete and send"), Some(Risk::Delete));
        assert_eq!(risk_in_label("Send then delete"), Some(Risk::Send));
    }

    #[test]
    fn an_empty_or_blank_label_is_not_risky() {
        assert_eq!(risk_in_label(""), None);
        assert_eq!(risk_in_label("   "), None);
        assert_eq!(risk_in_label("\n\t "), None);
        assert_eq!(risk_in_label("!!! ---"), None);
    }

    #[test]
    fn a_very_long_label_is_still_searched_to_the_end() {
        let long_harmless = "word ".repeat(20_000);
        assert_eq!(risk_in_label(&long_harmless), None);
        assert_eq!(risk_in_label(&format!("{long_harmless}pay")), Some(Risk::Pay));
    }

    #[test]
    fn command_return_and_command_shift_d_are_risky_with_extra_modifiers() {
        assert_eq!(risk_in_keys(&chord("cmd+option+return"), Modifiers::default()), Some(Risk::Send));
        assert_eq!(risk_in_keys(&chord("ctrl+cmd+return"), Modifiers::default()), Some(Risk::Send));
        assert_eq!(risk_in_keys(&chord("cmd+shift+D"), Modifiers::default()), Some(Risk::Send));
        assert_eq!(risk_in_keys(&chord("cmd+shift+option+d"), Modifiers::default()), Some(Risk::Send));
        assert_eq!(risk_in_keys(&chord("ctrl+cmd+delete"), Modifiers::default()), Some(Risk::Delete));
        assert_eq!(risk_in_keys(&chord("cmd+option+delete"), Modifiers::default()), Some(Risk::Delete));
    }

    #[test]
    fn forward_delete_with_command_is_risky() {
        assert_eq!(risk_in_keys(&chord("cmd+forwarddelete"), Modifiers::default()), Some(Risk::Delete));
        assert_eq!(risk_in_keys(&chord("cmd+del"), Modifiers::default()), Some(Risk::Delete));
    }

    #[test]
    fn the_same_keys_without_command_are_not_risky() {
        assert_eq!(risk_in_keys(&chord("return"), Modifiers::default()), None);
        assert_eq!(risk_in_keys(&chord("delete"), Modifiers::default()), None);
        assert_eq!(risk_in_keys(&chord("forwarddelete"), Modifiers::default()), None);
        assert_eq!(risk_in_keys(&chord("shift+delete"), Modifiers::default()), None);
        assert_eq!(risk_in_keys(&chord("shift+d"), Modifiers::default()), None);
        assert_eq!(risk_in_keys(&chord("shift+return"), Modifiers::default()), None);
        assert_eq!(risk_in_keys(&chord("ctrl+option+return"), Modifiers::default()), None);
        assert_eq!(risk_in_keys(&chord("ctrl+delete"), Modifiers::default()), None);
    }

    #[test]
    fn command_with_a_harmless_key_is_not_risky() {
        assert_eq!(risk_in_keys(&chord("cmd+shift+s"), Modifiers::default()), None);
        assert_eq!(risk_in_keys(&chord("cmd+d"), Modifiers::default()), None);
        assert_eq!(risk_in_keys(&chord("cmd+tab"), Modifiers::default()), None);
        assert_eq!(risk_in_keys(&chord("cmd+escape"), Modifiers::default()), None);
    }

    #[test]
    fn a_chord_of_modifiers_only_is_not_risky() {
        assert_eq!(chord("cmd").key, None);
        assert_eq!(risk_in_keys(&chord("cmd"), Modifiers::default()), None);
        assert_eq!(risk_in_keys(&chord("cmd+shift"), Modifiers::default()), None);
    }

    #[test]
    fn a_label_of_exactly_sixty_characters_has_no_ellipsis() {
        let label = "a".repeat(60);
        let text = question(Risk::Pay, Some(&label));
        assert!(text.contains(&format!("\"{label}\"")));
        assert!(!text.contains('…'));
    }

    #[test]
    fn a_label_of_sixty_one_characters_is_cut_with_an_ellipsis() {
        let label = "a".repeat(61);
        let text = question(Risk::Pay, Some(&label));
        assert!(text.contains(&format!("\"{}…\"", "a".repeat(60))));
        assert!(!text.contains(&"a".repeat(61)));
    }

    #[test]
    fn control_characters_are_removed_from_the_shown_label() {
        let text = question(Risk::Send, Some("Se\nnd\tit\r now\u{7}"));
        assert_eq!(text, "OpenSkyDrive wants to send by clicking \"Sendit now\". Allow it?");
    }

    #[test]
    fn a_label_with_inner_newlines_stays_on_one_line() {
        let text = question(Risk::Delete, Some("Delete\nforever"));
        assert!(!text.contains('\n'));
        assert!(text.contains("\"Deleteforever\""));
    }

    #[test]
    fn a_label_of_only_control_characters_gets_the_key_combination_wording() {
        let text = question(Risk::Pay, Some("\u{7}\u{1b}"));
        assert_eq!(text, "OpenSkyDrive wants to pay with a key combination. Allow it?");
    }

    #[test]
    fn a_blank_label_gets_the_key_combination_wording() {
        for label in [Some(""), Some("   "), Some("\n\t "), None] {
            assert_eq!(
                question(Risk::Delete, label),
                "OpenSkyDrive wants to delete with a key combination. Allow it?",
                "{label:?}"
            );
        }
    }

    #[test]
    fn a_multibyte_label_is_counted_in_characters_not_bytes() {
        let sixty = "é".repeat(60);
        let text = question(Risk::Buy, Some(&sixty));
        assert!(text.contains(&format!("\"{sixty}\"")));
        assert!(!text.contains('…'));

        let sixty_one = "日".repeat(61);
        let text = question(Risk::Buy, Some(&sixty_one));
        assert!(text.contains(&format!("\"{}…\"", "日".repeat(60))));
    }

    #[test]
    fn the_cut_never_splits_a_character() {
        let label = format!("{}👍👍", "a".repeat(59));
        let text = question(Risk::Buy, Some(&label));
        assert!(text.contains(&format!("\"{}👍…\"", "a".repeat(59))));
    }

    #[test]
    fn control_characters_count_toward_neither_the_limit_nor_the_ellipsis() {
        let label = format!("{}\u{7}", "a".repeat(60));
        let text = question(Risk::Pay, Some(&label));
        assert!(text.contains(&format!("\"{}\"", "a".repeat(60))));
        assert!(!text.contains('…'));
    }

    #[test]
    fn every_risk_is_named_in_its_question() {
        let all = [
            (Risk::Pay, "pay"),
            (Risk::Buy, "buy or order"),
            (Risk::Enroll, "enroll"),
            (Risk::Subscribe, "subscribe"),
            (Risk::Send, "send"),
            (Risk::Delete, "delete"),
            (Risk::Transfer, "transfer money"),
            (Risk::Donate, "donate"),
        ];
        for (risk, words) in all {
            assert_eq!(risk.describe(), words);
            assert!(question(risk, Some("Go")).contains(&format!("wants to {words} by clicking")));
            assert!(question(risk, None).contains(&format!("wants to {words} with a key")));
        }
    }

    #[test]
    fn every_risk_is_reachable_from_a_label() {
        let found: Vec<Risk> = RISKY_WORDS.iter().map(|(_, risk)| *risk).collect();
        for risk in [
            Risk::Pay,
            Risk::Buy,
            Risk::Enroll,
            Risk::Subscribe,
            Risk::Send,
            Risk::Delete,
            Risk::Transfer,
            Risk::Donate,
        ] {
            assert!(found.contains(&risk), "{risk:?}");
        }
    }

    #[test]
    fn a_modifier_held_down_counts_with_the_press() {
        let chord = |text: &str| KeyChord::parse(text).expect("a valid chord");
        let command = Modifiers { command: true, ..Modifiers::default() };
        let shift = Modifiers { shift: true, ..Modifiers::default() };
        assert_eq!(risk_in_keys(&chord("return"), command), Some(Risk::Send));
        assert_eq!(risk_in_keys(&chord("delete"), command), Some(Risk::Delete));
        assert_eq!(risk_in_keys(&chord("cmd+d"), shift), Some(Risk::Send));
        assert_eq!(risk_in_keys(&chord("return"), shift), None);
    }

    #[test]
    fn return_and_space_work_the_focused_control_unless_a_modifier_changes_them() {
        let chord = |text: &str| KeyChord::parse(text).expect("a valid chord");
        let none = Modifiers::default();
        assert!(is_activating_key(&chord("return"), none));
        assert!(is_activating_key(&chord("space"), none));
        assert!(is_activating_key(&chord("shift+return"), none));
        assert!(!is_activating_key(&chord("tab"), none));
        assert!(!is_activating_key(&chord("ctrl+space"), none));
        let option = Modifiers { option: true, ..Modifiers::default() };
        assert!(!is_activating_key(&chord("return"), option));
    }

    #[test]
    fn invisible_and_direction_characters_never_reach_the_chip() {
        let text = question(Risk::Pay, Some("Can\u{202E}cel\u{200B} now\u{2028}x"));
        assert_eq!(text, "OpenSkyDrive wants to pay by clicking \"Cancel nowx\". Allow it?");
        assert_eq!(
            question(Risk::Pay, Some("\u{200B}\u{FEFF}")),
            "OpenSkyDrive wants to pay with a key combination. Allow it?"
        );
    }

    #[test]
    fn a_target_that_could_not_be_read_gets_its_own_question() {
        let text = question(Risk::Unread, Some("ignored"));
        assert_eq!(text, "OpenSkyDrive could not read what this step would click or press. Allow it?");
        assert_eq!(risk_in_label("could not check"), None);
    }

    #[test]
    fn an_invisible_character_inside_a_word_does_not_hide_it() {
        assert_eq!(risk_in_label("Sub\u{00AD}scribe"), Some(Risk::Subscribe));
        assert_eq!(risk_in_label("Pay\u{200B}ments"), Some(Risk::Pay));
    }

    #[test]
    fn submitting_posting_and_removing_are_risky() {
        assert_eq!(risk_in_label("Submit application"), Some(Risk::Send));
        assert_eq!(risk_in_label("Post"), Some(Risk::Send));
        assert_eq!(risk_in_label("Publish"), Some(Risk::Send));
        assert_eq!(risk_in_label("Remove account"), Some(Risk::Delete));
        assert_eq!(risk_in_label("Discard draft"), Some(Risk::Delete));
        assert_eq!(risk_in_label("Posts"), None);
    }

    #[test]
    fn checking_out_and_prices_are_buying() {
        assert_eq!(risk_in_label("Check out"), Some(Risk::Buy));
        assert_eq!(risk_in_label("$4.99"), Some(Risk::Buy));
        assert_eq!(risk_in_label("Get it for £20"), Some(Risk::Buy));
        assert_eq!(risk_in_label("Move to Bin"), Some(Risk::Delete));
        assert_eq!(risk_in_label("Check the outline"), None);
        assert_eq!(risk_in_label("Costs in $"), None);
    }

    #[test]
    fn a_price_with_the_sign_after_the_number_is_buying() {
        assert_eq!(risk_in_label("0,99 €"), Some(Risk::Buy));
        assert_eq!(risk_in_label("Solo 12€"), Some(Risk::Buy));
        assert_eq!(risk_in_label("12,00\u{00A0}€"), Some(Risk::Buy));
        assert_eq!(risk_in_label("4,99\u{202F}€ al mese"), Some(Risk::Buy));
        assert_eq!(risk_in_label("$ 4.99"), Some(Risk::Buy));
        assert_eq!(risk_in_label("€"), None);
        assert_eq!(risk_in_label("Prezzi in €"), None);
        assert_eq!(risk_in_label("€ e $"), None);
        assert_eq!(risk_in_label("12  €"), None, "two spaces are not one price");
    }

    #[test]
    fn chat_apps_are_known_by_their_bundle_id() {
        assert!(is_messaging_app("com.tinyspeck.slackmacgap"));
        assert!(is_messaging_app("com.apple.MobileSMS"));
        assert!(!is_messaging_app("com.apple.Safari"));
        assert!(!is_messaging_app(""));
    }

    #[test]
    fn a_plain_delete_is_told_apart_from_a_command_delete() {
        let chord = |text: &str| KeyChord::parse(text).expect("a valid chord");
        let none = Modifiers::default();
        assert!(is_plain_delete(&chord("delete"), none));
        assert!(is_plain_delete(&chord("forwarddelete"), none));
        assert!(!is_plain_delete(&chord("cmd+delete"), none));
        assert!(!is_plain_delete(&chord("return"), none));
        assert!(is_deleting_focus("AXTable") && is_deleting_focus("AXGrid") && is_deleting_focus("AXGroup"));
        assert!(!is_deleting_focus("AXTextField") && !is_deleting_focus("AXTextArea"));
        assert!(is_messaging_app("org.whispersystems.signal-desktop"));
    }
}
