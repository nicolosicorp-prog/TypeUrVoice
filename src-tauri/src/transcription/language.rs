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
    if let Some(code) = from_text(text, known) {
        return Some(code.to_string());
    }
    if requested == Some("en") {
        if let Some(code) = short_and_not_english(text, known) {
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
        assert_eq!(spoken("Ano.", &heard(&["cs"]), Some("en")).as_deref(), Some("cs"));
        assert_eq!(spoken("Ano.", &[], Some("en")), None);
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
    fn mixed_speech_keeps_the_requested_language() {
        assert_eq!(spoken("Merge request, branch.", &heard(&["en", "cs"]), Some("cs")), None);
    }

    #[test]
    fn automatic_uses_what_was_heard() {
        assert_eq!(spoken("Ano.", &heard(&["cs"]), None).as_deref(), Some("cs"));
        assert_eq!(spoken("Ano.", &[], None), None);
    }
}
