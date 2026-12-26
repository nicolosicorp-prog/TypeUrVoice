//! Which language a transcript is really in.
//!
//! A shortcut's language is the *output* language, so the pipeline has to know
//! when something else was spoken: only then does it translate. The local
//! engine checks the audio before transcribing (`local.rs`). This check runs
//! on the finished transcript, for both engines, from two sources: the
//! languages the cloud API says it heard, and the text itself.

use whatlang::{Detector, Lang};

/// ISO 639-1 codes the app offers (see `LANGUAGES` in constants.ts).
const LANGUAGES: &[(Lang, &str)] = &[
    (Lang::Ces, "cs"), (Lang::Slk, "sk"), (Lang::Eng, "en"), (Lang::Deu, "de"),
    (Lang::Fra, "fr"), (Lang::Spa, "es"), (Lang::Ita, "it"), (Lang::Por, "pt"),
    (Lang::Pol, "pl"), (Lang::Nld, "nl"), (Lang::Rus, "ru"), (Lang::Ukr, "uk"),
    (Lang::Jpn, "ja"), (Lang::Kor, "ko"), (Lang::Cmn, "zh"), (Lang::Ara, "ar"),
    (Lang::Hin, "hi"), (Lang::Tur, "tr"), (Lang::Swe, "sv"), (Lang::Dan, "da"),
    (Lang::Nob, "no"), (Lang::Fin, "fi"), (Lang::Hun, "hu"), (Lang::Ron, "ro"),
    (Lang::Hrv, "hr"), (Lang::Bul, "bg"), (Lang::Ell, "el"), (Lang::Heb, "he"),
    (Lang::Tha, "th"), (Lang::Vie, "vi"), (Lang::Ind, "id"),
];

/// Below this the text alone doesn't decide. On 276 real dictations and
/// translations every wrong guess scored 0.60 or less.
const MIN_TEXT_CONFIDENCE: f64 = 0.8;
/// Enough when choosing only among the user's own languages.
const MIN_OWN_CONFIDENCE: f64 = 0.5;
/// Shorter texts say too little about their language.
const MIN_WORDS: usize = 3;

/// Czech and Slovak are too close to tell apart reliably; the user's choice wins.
pub(crate) fn same_or_close(a: &str, b: &str) -> bool {
    a == b || matches!((a, b), ("cs", "sk") | ("sk", "cs"))
}

/// Languages (of those the app offers) that aren't written in the Latin alphabet.
const NON_LATIN: &[&str] = &["ru", "uk", "bg", "el", "he", "ja", "ko", "zh", "ar", "hi", "th"];

/// A word in an alphabet none of the user's languages use: speech recognition
/// misheard ("Děkuju." came back in Ukrainian). Single letters don't count
/// ("α"), nor does anything for users who dictate in a non-Latin language.
pub(crate) fn wrong_alphabet(text: &str, known: &[&str]) -> bool {
    let latin = |c: char| matches!(c, 'A'..='Z' | 'a'..='z' | '\u{aa}' | '\u{ba}' | '\u{c0}'..='\u{2af}' | '\u{1e00}'..='\u{1eff}' | '\u{fb00}'..='\u{fb06}');
    !known.iter().any(|l| NON_LATIN.contains(l))
        && text.split(|c: char| !c.is_alphanumeric()).any(|word| {
            let letters = || word.chars().filter(|c| c.is_alphabetic());
            letters().count() >= 2 && !letters().any(latin)
        })
}

/// What was most likely spoken when the transcript is in the wrong alphabet:
/// the shortcut's language, but on the English shortcut the user's other one
/// (English isn't mistaken for a Cyrillic language, Czech is).
pub(crate) fn likely_spoken<'a>(requested: &'a str, known: &[&'a str]) -> &'a str {
    if requested != "en" {
        return requested;
    }
    known.iter().find(|&&l| l != "en" && l != "auto" && !l.is_empty()).copied().unwrap_or(requested)
}

/// Language of `text` going by its letters and words, if clear enough.
/// `known`: the languages this user dictates in.
fn from_text(text: &str, known: &[&str]) -> Option<&'static str> {
    if text.split_whitespace().count() < MIN_WORDS {
        return None;
    }
    let detect = |allowed: Vec<Lang>| {
        let info = Detector::with_allowlist(allowed).detect(text)?;
        let code = LANGUAGES.iter().find(|(l, _)| *l == info.lang())?.1;
        Some((code, info.confidence()))
    };
    let (best, confidence) = detect(LANGUAGES.iter().map(|(l, _)| *l).collect())?;
    if confidence >= MIN_TEXT_CONFIDENCE {
        return Some(best);
    }
    // Short everyday sentences are hopeless among 31 languages ("Zavolej mi,
    // až budeš doma." → Croatian) but clear among the user's own. Not trusted
    // for English, whose words turn up in dictations in any language.
    let own: Vec<Lang> = LANGUAGES.iter().filter(|(_, c)| known.contains(c)).map(|(l, _)| *l).collect();
    if own.len() < 2 {
        return None;
    }
    let (code, confidence) = detect(own)?;
    (code != "en" && confidence >= MIN_OWN_CONFIDENCE).then_some(code)
}

/// Everyday Czech and Slovak words written without accents that are not
/// English words. Leave out anything that is both ("to", "ten", "den", "pan",
/// "ale", "no", "co", "super"). Accented words don't need to be listed.
const CS_SK_WORDS: &[&str] = &[
    // answers, greetings, interjections
    "ano", "ne", "jo", "nie", "hej", "ahoj", "nazdar", "zdar", "hotovo", "pravda", "pozor", "pomoc",
    "souhlas", "konec", "dobre", "dobra", "jasne", "fajn",
    // questions
    "kdo", "kde", "kdy", "kam", "jak", "kolik", "odkud", "kto", "kedy", "ako", "kolko",
    // to be, to have, to want
    "je", "jsem", "jsi", "jsme", "jste", "jsou", "nejsem", "nejsou", "som", "sme", "ste",
    "bude", "budu", "budou", "budeme", "budete", "nebude", "nebudu", "budem", "byl", "byla", "bylo", "byly",
    "chci", "nechci", "chceme", "chcem", "nechcem", "mohu", "mohou", "nemohu", "nejde", "jde", "jdu", "jdeme",
    "funguje", "nefunguje", "platit",
    // instructions
    "uprav", "oprav", "zkus", "zavolej", "zapni", "vypni", "sprav", "skus", "zavolaj",
    // little words
    "tady", "tam", "tohle", "toho", "tomu", "teda", "tedy", "taky", "nebo", "alebo", "jestli", "aby", "kdyby",
    "asi", "pak", "potom", "hned", "zase", "znova", "znovu", "dnes", "dneska", "teraz",
    "nic", "moc", "trochu", "jenom", "iba", "bez", "jeho", "jejich", "nikdo", "nikdy", "nikto", "jeden", "jedna", "dva",
];

/// Words that mark a text as English whatever else is in it.
const EN_WORDS: &[&str] = &[
    "the", "is", "are", "was", "and", "of", "you", "your", "it", "this", "that", "these", "in", "for", "with",
    "not", "can", "will", "have", "has", "we", "they", "he", "she", "me", "what", "how", "why", "when", "where",
    "who", "yes", "please", "an", "at", "from", "be", "if", "or", "but", "so", "there",
];

/// Czech or Slovak without a single accent ("Ano.", "Kdo to bude platit?"):
/// too little for letter statistics, so go by the words.
fn by_words(text: &str, known: &[&str]) -> Option<String> {
    let code = known.iter().find(|l| matches!(**l, "cs" | "sk"))?;
    let lower = text.to_lowercase();
    let words: Vec<&str> = lower.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let hits = words.iter().filter(|w| CS_SK_WORDS.contains(w)).count();
    let english = words.iter().any(|w| EN_WORDS.contains(w));
    (hits > 0 && !english && hits * 5 >= words.len()).then(|| code.to_string())
}

/// "Děkuji." or "Dobrý den" on the English shortcut: too short to go by words,
/// but no English word is spelled with those letters. Returns the user's other
/// language. Letters that English borrows (café, naïve, façade) don't count.
fn short_and_not_english(text: &str, known: &[&str]) -> Option<String> {
    let foreign = |c: char| c.is_alphabetic() && !c.is_ascii() && !"éèêïçñÉÈÊÏÇÑ".contains(c);
    if text.split_whitespace().count() >= MIN_WORDS || !text.chars().any(foreign) {
        return None;
    }
    known.iter().find(|&&l| l != "en").map(|l| l.to_string())
}

/// The spoken language, or None when there is no reason to doubt the
/// requested one. `reported`: languages the API heard (empty if it didn't say).
/// The text goes first: the API has reported the hinted language for Czech
/// speech that it transcribed in Czech.
/// `known`: the languages this user dictates in.
pub(crate) fn spoken(text: &str, reported: &[String], requested: Option<&str>, known: &[&str]) -> Option<String> {
    // Still in the wrong alphabet after the retry: whatever language it is, it
    // must be translated and not typed, even if the API claims it's as requested.
    if requested.is_some() && wrong_alphabet(text, known) {
        let info = Detector::with_allowlist(LANGUAGES.iter().map(|(l, _)| *l).collect()).detect(text);
        if let Some((_, code)) = info.and_then(|i| LANGUAGES.iter().find(|(l, _)| *l == i.lang())) {
            if NON_LATIN.contains(code) {
                return Some(code.to_string());
            }
        }
    }
    if let Some(code) = from_text(text, known) {
        return Some(code.to_string());
    }
    if requested == Some("en") {
        if let Some(code) = short_and_not_english(text, known).or_else(|| by_words(text, known)) {
            return Some(code);
        }
    }
    // The requested language is among those heard: mixed speech, keep it.
    if requested.is_some_and(|r| reported.iter().any(|l| same_or_close(l, r))) {
        return None;
    }
    let heard = reported.first()?;
    // "Deploy." or "Code review" is everyday vocabulary in other languages,
    // not a switch to English.
    if heard == "en" && requested.is_some() && text.split_whitespace().count() < MIN_WORDS {
        return None;
    }
    Some(heard.clone())
}

#[cfg(test)]
mod tests {
    fn spoken(text: &str, reported: &[String], requested: Option<&str>) -> Option<String> {
        super::spoken(text, reported, requested, &["cs", "en"])
    }

    fn heard(codes: &[&str]) -> Vec<String> {
        codes.iter().map(|c| c.to_string()).collect()
    }

    #[test]
    fn czech_on_the_english_shortcut_is_noticed() {
        let text = "Zítra ráno pojedeme vlakem do Brna a odpoledne se vrátíme zpátky domů.";
        // Reported by the API, not reported, and wrongly reported.
        for reported in [heard(&["cs"]), heard(&[]), heard(&["en"])] {
            assert_eq!(spoken(text, &reported, Some("en")).as_deref(), Some("cs"));
        }
    }

    #[test]
    fn everyday_czech_reported_as_english_is_noticed() {
        for text in [
            "Kolik to bude stát?", "Zavolej mi, až budeš doma.", "Dneska je venku hezky.",
            "Otevři okno, je tu horko.", "To je dobrý nápad.", "Tak to zkusíme znovu.",
            "Vypni to a zapni znova.", "Ta tabulka je moc malá.",
        ] {
            assert_eq!(spoken(text, &heard(&["en"]), Some("en")).as_deref(), Some("cs"), "{text}");
        }
        for text in [
            "How much will it cost?", "Call me when you get home.", "I do not know.",
            "Do it now, please.", "Make a list of it.", "To do list app.", "Send Pavel the invoice.",
        ] {
            assert!(matches!(spoken(text, &heard(&["en"]), Some("en")).as_deref(), None | Some("en")), "{text}");
        }
    }

    #[test]
    fn english_on_the_english_shortcut_stays() {
        let text = "Can you fix the connection to the network drive, please?";
        assert!(matches!(spoken(text, &[], Some("en")).as_deref(), None | Some("en")));
        assert_eq!(spoken("Yes.", &heard(&["en"]), Some("en")), None);
    }

    #[test]
    fn short_text_relies_on_the_api() {
        assert_eq!(spoken("Super.", &heard(&["cs"]), Some("en")).as_deref(), Some("cs"));
        assert_eq!(spoken("Super.", &[], Some("en")), None);
        // English loanwords on the Czech shortcut are not a language switch.
        assert_eq!(spoken("Deploy.", &heard(&["en"]), Some("cs")), None);
    }

    #[test]
    fn short_czech_reported_as_english_is_noticed() {
        for text in ["Děkuji.", "Dobrý den.", "Dobře."] {
            assert_eq!(spoken(text, &heard(&["en"]), Some("en")).as_deref(), Some("cs"), "{text}");
        }
        for text in ["Café.", "Thank you.", "Naïve résumé."] {
            assert_eq!(spoken(text, &heard(&["en"]), Some("en")), None, "{text}");
        }
        // On the Czech shortcut there is nothing to translate.
        assert_eq!(spoken("Děkuji.", &heard(&["cs"]), Some("cs")), None);
    }

    #[test]
    fn czech_without_accents_is_noticed() {
        for text in [
            "Ano.", "Ne.", "Jo.", "Ahoj!", "Hotovo.", "Pravda.", "Tak jo.", "Ano, ano.", "Kde to je?",
            "Kdo to bude platit?", "Uprav ten button v headeru.", "To nefunguje.",
        ] {
            assert_eq!(spoken(text, &heard(&["en"]), Some("en")).as_deref(), Some("cs"), "{text}");
        }
        for text in [
            "Yes.", "No.", "OK.", "Super.", "Hello.", "Done.", "Stop.", "To do.", "On top.", "Ten.",
            "Push it to main.", "Say ahoj to the team.", "Deploy.", "Hey.", "Go on.",
        ] {
            assert!(matches!(spoken(text, &heard(&["en"]), Some("en")).as_deref(), None | Some("en")), "{text}");
        }
        // Only for people who dictate in Czech or Slovak.
        assert_eq!(super::spoken("Ne.", &[], Some("en"), &["de", "en"]), None);
    }

    #[test]
    fn wrong_alphabet_is_noticed() {
        let wrong = |t: &str| super::wrong_alphabet(t, &["cs", "en"]);
        for text in ["Дякую.", "Спасибо!", "Ευχαριστώ.", "谢谢。", "ありがとう", "Tak jo, дякую."] {
            assert!(wrong(text), "{text}");
        }
        for text in ["Děkuju.", "Příliš žluťoučký kůň", "Łódź, größe, Việt Nam, ﬁne", "Úhel α je 5 μm.", "ΔT = 3 °C", "🙂 → 100 %", ""] {
            assert!(!wrong(text), "{text}");
        }
        // Someone who dictates in Ukrainian is not misheard.
        assert!(!super::wrong_alphabet("Дякую.", &["uk", "en"]));
    }

    #[test]
    fn wrong_alphabet_is_never_typed_as_is() {
        for requested in ["cs", "en"] {
            assert_eq!(spoken("Дякую.", &heard(&[requested]), Some(requested)).as_deref().map(|l| super::NON_LATIN.contains(&l)), Some(true));
        }
    }

    #[test]
    fn likely_spoken_is_the_users_other_language_on_the_english_shortcut() {
        assert_eq!(super::likely_spoken("en", &["cs", "en"]), "cs");
        assert_eq!(super::likely_spoken("cs", &["cs", "en"]), "cs");
        assert_eq!(super::likely_spoken("en", &["en"]), "en");
    }

    #[test]
    fn mixed_speech_keeps_the_requested_language() {
        assert_eq!(spoken("Merge request, branch.", &heard(&["en", "cs"]), Some("cs")), None);
    }

    #[test]
    fn automatic_uses_what_was_heard() {
        assert_eq!(spoken("Ano.", &heard(&["cs"]), None).as_deref(), Some("cs"));
        assert_eq!(spoken("Ano.", &[], None), None);
    }
}
