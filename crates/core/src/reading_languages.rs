//! Reading languages: which languages each user wants their Library in, and
//! which of a Document's titles they are shown.

use std::io;

use crate::files::document::WrittenText;
use crate::library::{Document, Library, User};

/// The languages a user who hasn't chosen reads in.
pub const DEFAULT_READING_LANGUAGES: &[&str] = &["EN"];

impl User {
    /// Their Reading languages, in order of preference.
    pub fn reading_languages(&self) -> Vec<String> {
        if self.file.reading_languages.is_empty() {
            DEFAULT_READING_LANGUAGES
                .iter()
                .map(|&code| code.to_owned())
                .collect()
        } else {
            self.file.reading_languages.clone()
        }
    }
}

impl Document {
    /// The title and summary a user reading in `languages` is shown: in the
    /// Document's own language, when that is one of theirs and was written;
    /// else in the first of theirs that was; else in whatever language it has
    /// a title in. None before it is read.
    pub fn shown_text(&self, languages: &[String]) -> Option<&WrittenText> {
        let texts = &self.file.texts;
        let titled = |code: &str| texts.get(code).filter(|t| !t.title.is_empty());
        let own = self
            .file
            .languages
            .iter()
            .flatten()
            .find(|code| languages.contains(code) && titled(code).is_some());
        own.and_then(|code| titled(code))
            .or_else(|| languages.iter().find_map(|code| titled(code)))
            .or_else(|| texts.values().find(|t| !t.title.is_empty()))
    }
}

/// How many Reading languages one user keeps.
pub const MAX_READING_LANGUAGES: usize = 4;

impl Library {
    /// Replace this user's Reading languages, already checked by
    /// [`reading_languages_from`]. Nothing is read again and nothing written
    /// in a language left out is discarded.
    pub fn set_reading_languages(
        &mut self,
        user_id: &str,
        languages: Vec<String>,
    ) -> io::Result<()> {
        self.change_user(user_id, |file| file.reading_languages = languages)
    }
}

/// A list of Reading languages as asked for, or why it is not one: 1 to 4
/// ISO 639-1 codes in order of preference, none twice, taken in either case
/// and kept uppercase.
pub fn reading_languages_from(value: &serde_json::Value) -> Result<Vec<String>, String> {
    let values = match value.as_array() {
        Some(values) if !values.is_empty() => values,
        _ => return Err("choose at least one language".into()),
    };
    if values.len() > MAX_READING_LANGUAGES {
        return Err(format!("choose at most {MAX_READING_LANGUAGES} languages"));
    }
    let mut languages: Vec<String> = Vec::new();
    for v in values {
        let code = v
            .as_str()
            .map(|s| s.trim().to_uppercase())
            .unwrap_or_default();
        if !LANGUAGES.iter().any(|&(c, _)| c == code) {
            return Err(format!("not an ISO 639-1 language: {}", js_string(v)));
        }
        if languages.contains(&code) {
            return Err(format!("{} is chosen twice", language_name(&code)));
        }
        languages.push(code);
    }
    Ok(languages)
}

/// A value as JavaScript's `String()` writes it, for saying what was refused.
pub(crate) fn js_string(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Object(_) => "[object Object]".into(),
        serde_json::Value::Array(items) => items
            .iter()
            .map(|item| match item {
                serde_json::Value::Null => String::new(),
                other => js_string(other),
            })
            .collect::<Vec<_>>()
            .join(","),
        other => other.to_string(),
    }
}

/// A language's English name ("DE" → "German"), as the browser's
/// `Intl.DisplayNames` gives it; the code, in lowercase, when it has none.
pub fn language_name(code: &str) -> String {
    let upper = code.to_uppercase();
    LANGUAGES
        .iter()
        .find(|&&(c, _)| c == upper)
        .map_or_else(|| code.to_lowercase(), |&(_, name)| name.to_owned())
}

/// Every ISO 639-1 language, by its uppercase code, with its English name.
const LANGUAGES: &[(&str, &str)] = &[
    ("AA", "Afar"),
    ("AB", "Abkhazian"),
    ("AE", "Avestan"),
    ("AF", "Afrikaans"),
    ("AK", "Akan"),
    ("AM", "Amharic"),
    ("AN", "Aragonese"),
    ("AR", "Arabic"),
    ("AS", "Assamese"),
    ("AV", "Avaric"),
    ("AY", "Aymara"),
    ("AZ", "Azerbaijani"),
    ("BA", "Bashkir"),
    ("BE", "Belarusian"),
    ("BG", "Bulgarian"),
    ("BI", "Bislama"),
    ("BM", "Bambara"),
    ("BN", "Bangla"),
    ("BO", "Tibetan"),
    ("BR", "Breton"),
    ("BS", "Bosnian"),
    ("CA", "Catalan"),
    ("CE", "Chechen"),
    ("CH", "Chamorro"),
    ("CO", "Corsican"),
    ("CR", "Cree"),
    ("CS", "Czech"),
    ("CU", "Church Slavic"),
    ("CV", "Chuvash"),
    ("CY", "Welsh"),
    ("DA", "Danish"),
    ("DE", "German"),
    ("DV", "Dhivehi"),
    ("DZ", "Dzongkha"),
    ("EE", "Ewe"),
    ("EL", "Greek"),
    ("EN", "English"),
    ("EO", "Esperanto"),
    ("ES", "Spanish"),
    ("ET", "Estonian"),
    ("EU", "Basque"),
    ("FA", "Persian"),
    ("FF", "Fula"),
    ("FI", "Finnish"),
    ("FJ", "Fijian"),
    ("FO", "Faroese"),
    ("FR", "French"),
    ("FY", "Western Frisian"),
    ("GA", "Irish"),
    ("GD", "Scottish Gaelic"),
    ("GL", "Galician"),
    ("GN", "Guarani"),
    ("GU", "Gujarati"),
    ("GV", "Manx"),
    ("HA", "Hausa"),
    ("HE", "Hebrew"),
    ("HI", "Hindi"),
    ("HO", "Hiri Motu"),
    ("HR", "Croatian"),
    ("HT", "Haitian Creole"),
    ("HU", "Hungarian"),
    ("HY", "Armenian"),
    ("HZ", "Herero"),
    ("IA", "Interlingua"),
    ("ID", "Indonesian"),
    ("IE", "Interlingue"),
    ("IG", "Igbo"),
    ("II", "Liangshan Yi"),
    ("IK", "Inupiaq"),
    ("IO", "Ido"),
    ("IS", "Icelandic"),
    ("IT", "Italian"),
    ("IU", "Inuktitut"),
    ("JA", "Japanese"),
    ("JV", "Javanese"),
    ("KA", "Georgian"),
    ("KG", "Kongo"),
    ("KI", "Kikuyu"),
    ("KJ", "Kuanyama"),
    ("KK", "Kazakh"),
    ("KL", "Kalaallisut"),
    ("KM", "Khmer"),
    ("KN", "Kannada"),
    ("KO", "Korean"),
    ("KR", "Kanuri"),
    ("KS", "Kashmiri"),
    ("KU", "Kurdish"),
    ("KV", "Komi"),
    ("KW", "Cornish"),
    ("KY", "Kyrgyz"),
    ("LA", "Latin"),
    ("LB", "Luxembourgish"),
    ("LG", "Ganda"),
    ("LI", "Limburgish"),
    ("LN", "Lingala"),
    ("LO", "Lao"),
    ("LT", "Lithuanian"),
    ("LU", "Luba-Katanga"),
    ("LV", "Latvian"),
    ("MG", "Malagasy"),
    ("MH", "Marshallese"),
    ("MI", "Māori"),
    ("MK", "Macedonian"),
    ("ML", "Malayalam"),
    ("MN", "Mongolian"),
    ("MR", "Marathi"),
    ("MS", "Malay"),
    ("MT", "Maltese"),
    ("MY", "Burmese"),
    ("NA", "Nauru"),
    ("NB", "Norwegian Bokmål"),
    ("ND", "North Ndebele"),
    ("NE", "Nepali"),
    ("NG", "Ndonga"),
    ("NL", "Dutch"),
    ("NN", "Norwegian Nynorsk"),
    ("NO", "Norwegian"),
    ("NR", "South Ndebele"),
    ("NV", "Navajo"),
    ("NY", "Nyanja"),
    ("OC", "Occitan"),
    ("OJ", "Ojibwa"),
    ("OM", "Oromo"),
    ("OR", "Odia"),
    ("OS", "Ossetic"),
    ("PA", "Punjabi"),
    ("PI", "Pali"),
    ("PL", "Polish"),
    ("PS", "Pashto"),
    ("PT", "Portuguese"),
    ("QU", "Quechua"),
    ("RM", "Romansh"),
    ("RN", "Rundi"),
    ("RO", "Romanian"),
    ("RU", "Russian"),
    ("RW", "Kinyarwanda"),
    ("SA", "Sanskrit"),
    ("SC", "Sardinian"),
    ("SD", "Sindhi"),
    ("SE", "North Sámi"),
    ("SG", "Sango"),
    ("SI", "Sinhala"),
    ("SK", "Slovak"),
    ("SL", "Slovenian"),
    ("SM", "Samoan"),
    ("SN", "Shona"),
    ("SO", "Somali"),
    ("SQ", "Albanian"),
    ("SR", "Serbian"),
    ("SS", "Swati"),
    ("ST", "Southern Sotho"),
    ("SU", "Sundanese"),
    ("SV", "Swedish"),
    ("SW", "Swahili"),
    ("TA", "Tamil"),
    ("TE", "Telugu"),
    ("TG", "Tajik"),
    ("TH", "Thai"),
    ("TI", "Tigrinya"),
    ("TK", "Turkmen"),
    ("TL", "Tagalog"),
    ("TN", "Tswana"),
    ("TO", "Tongan"),
    ("TR", "Turkish"),
    ("TS", "Tsonga"),
    ("TT", "Tatar"),
    ("TW", "Twi"),
    ("TY", "Tahitian"),
    ("UG", "Uyghur"),
    ("UK", "Ukrainian"),
    ("UR", "Urdu"),
    ("UZ", "Uzbek"),
    ("VE", "Venda"),
    ("VI", "Vietnamese"),
    ("VO", "Volapük"),
    ("WA", "Walloon"),
    ("WO", "Wolof"),
    ("XH", "Xhosa"),
    ("YI", "Yiddish"),
    ("YO", "Yoruba"),
    ("ZA", "Zhuang"),
    ("ZH", "Chinese"),
    ("ZU", "Zulu"),
];
