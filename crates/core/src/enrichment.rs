//! Enrichment: a Document read by a model at its user's Provider, and what it
//! read filed with the Document, along with which model read it, the address
//! it was sent to, and when.
//!
//! The Provider is any server speaking the OpenAI-compatible chat completions
//! protocol. It is sent only what that protocol defines: the instructions as
//! the system message, an image as a data-URL `image_url` part, a PDF as a
//! `file` part; plus, for OpenRouter's Zero retention, its one field of its own.
//!
//! Reading ([`Provider::read`]) and filing ([`Library::file_reading`]) are apart,
//! so that a server can let go of the Library while the model reads; the call
//! blocks, so the core needs no async runtime. [`Library::enrich_document`]
//! does both, for a caller that holds the Library throughout, like the CLI.

use std::fmt;
use std::path::Path;

use base64::Engine;
use chrono::{SecondsFormat, Utc};
use indexmap::IndexMap;
use serde_json::{Value, json};

use crate::files;
use crate::files::document::{
    Deadline, Enrichment, Party, Status, TranscriptionProvenance, WrittenText,
};
use crate::library::Library;
use crate::provider::{JsonBody, SavedProvider, unreachable};
use crate::reading_languages::{js_string, language_name};

/// A run's departures from the saved Provider, as the CLI names them. None of
/// them is saved.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RunOverrides {
    pub base_url: Option<String>,
    pub model: Option<String>,
    /// For this run's address; without one, the saved key goes only to its own.
    pub api_key: Option<String>,
}

/// Why there is nothing to read a Document with: no Provider saved, and none
/// named whole for the run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoProvider;

impl fmt::Display for NoProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("there is no provider to read the documents")
    }
}

impl std::error::Error for NoProvider {}

/// Why a Document couldn't be read or filed, in words for its user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnrichError(pub String);

impl fmt::Display for EnrichError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for EnrichError {}

impl From<std::io::Error> for EnrichError {
    fn from(e: std::io::Error) -> Self {
        EnrichError(e.to_string())
    }
}

/// A Provider as a run reaches it: a model at an address, with a key if any.
#[derive(Debug, Clone, PartialEq)]
pub struct Provider {
    /// Where Documents are sent, recorded with every Enrichment.
    pub base_url: String,
    pub model: String,
    api_key: Option<String>,
    /// OpenRouter's Zero retention: send only to hosts that keep nothing.
    zero_retention: bool,
}

/// The Provider a run reads with: the user's saved one with the run's
/// overrides. Which server reads a Document is a choice, never an assumption,
/// so with no saved Provider a run that names no complete one has none. The
/// saved key, and Zero retention, belong to the saved Provider's address: a
/// run sent elsewhere carries neither there.
pub fn provider_for(
    saved: Option<&SavedProvider>,
    run: &RunOverrides,
) -> Result<Provider, NoProvider> {
    let base_url = run
        .base_url
        .clone()
        .or_else(|| saved.map(|s| s.base_url.clone()))
        .filter(|u| !u.is_empty())
        .ok_or(NoProvider)?;
    let model = run
        .model
        .clone()
        .or_else(|| saved.map(|s| s.model.clone()))
        .filter(|m| !m.is_empty())
        .ok_or(NoProvider)?;
    let at_saved = saved.filter(|s| s.base_url == base_url);
    let api_key = run
        .api_key
        .clone()
        .or_else(|| at_saved.and_then(|s| s.api_key.clone()))
        .filter(|k| !k.is_empty());
    Ok(Provider {
        base_url,
        model,
        api_key,
        zero_retention: at_saved.is_some_and(|s| s.zero_retention),
    })
}

/// What a model read in a Document.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ReadFields {
    /// The title and summary in each language written, by uppercase code.
    pub texts: IndexMap<String, WrittenText>,
    pub people: Vec<String>,
    pub sender: Party,
    pub receiver: Party,
    pub deadlines: Vec<Deadline>,
    /// `yyyy-mm-dd`, or None when it has no clear date.
    pub date: Option<String>,
    /// Uppercase codes.
    pub languages: Vec<String>,
    pub keywords: Vec<String>,
}

/// A model's answer about one Document.
#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    pub fields: ReadFields,
    /// The Document word for word; None when the model wrote none.
    pub transcription: Option<String>,
    /// Why the model stopped: `length` when it hit its output ceiling.
    pub finish_reason: Option<String>,
    /// In USD, when the Provider says.
    pub cost_usd: Option<f64>,
}

/// What filing a reading came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Read, with the title its user is shown ("" when none).
    Enriched { title: String },
    /// Deleted while it was being read, so the reading was thrown away.
    Deleted,
}

/// The largest file sent: a conservative ceiling for base64 inputs.
const MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;

/// Marks where the fields end and the Transcription begins in an answer.
pub const TRANSCRIPTION_SENTINEL: &str = "---TRANSCRIPTION---";

const SYSTEM: &str = "You extract structured metadata from a personal document. You are looking at the document itself — a scan, a photo, or a digital PDF.
Write the title and summary in each of the languages listed below, whatever language the document is in; every other field stays as the document has it. If a field
is genuinely absent, use an empty array, an empty string, or null for the date.
Pay particular attention to identifying:
1. sender — who issued the document. The organization matters most: give the top-level institution, company, or authority (e.g. 'Stadt Porto'), NOT a department or sub-unit within it. Add the signing or contact person's name only if one is given, and name exactly ONE person: where several people signed, give the one who signed first, and never put two names in that field.
2. receiver — who the document is directed at (the addressee), same organization rule and the same one-person rule.
3. deadlines — every date by which an action is required (payment due, appeal period, appointment, expiry that demands action), each with a short label.
The title must be short and state the document's absolute key point, and MUST NOT exceed 60 characters in any language.
Keywords are search terms, not a summary. They are never shown to anyone — their only job is to let someone find this document by typing a word they remember. So:
- Do NOT repeat words that already appear in the title or summary; those are searched anyway and a keyword that echoes them is wasted.
- Keywords stay in the document's own language, whatever languages the title and summary are written in.
- DO include the document's own words in its original language ('Mietvertrag', 'Quellensteuer', 'Veranlagung'), official abbreviations and form codes ('BVG', 'KVG', 'F2'), and the general category someone would browse by ('insurance', 'tax', 'medical', 'rental').
Respond with the JSON the schema requires, then the transcription described below.";

/// The languages the title and summary are asked for: by name, which a model
/// follows more reliably than a bare code, with the code each is keyed by.
fn languages_spec(codes: &[String]) -> String {
    let named: Vec<String> = codes
        .iter()
        .map(|c| format!("{} (\"{c}\")", language_name(c)))
        .collect();
    format!(
        "Write the title and summary in these languages: {}.",
        named.join(", ")
    )
}

/// The shape of the JSON, stated in the prompt as no response_format is sent.
fn json_shape(codes: &[String]) -> String {
    let keys: Vec<String> = codes.iter().map(|c| format!("\"{c}\": string")).collect();
    let keyed = |what: &str| {
        format!(
            "object {{ {} }} — {what}, one entry per language, each written in that language",
            keys.join(", ")
        )
    };
    format!(
        "Return ONLY a JSON object (no prose, no markdown fences) with exactly these keys:
- title: {}
- people: array of strings
- sender: object {{ \"organization\": string, \"person\": string }} — issuing party; organization is the top-level institution/company/authority (not a department within it), person optional and exactly one name (never two); empty strings when absent
- receiver: object {{ \"organization\": string, \"person\": string }} — the addressee, same organization and one-person rules; empty strings when absent
- deadlines: array of objects, each {{ \"label\": string, \"date\": ISO \"yyyy-mm-dd\" string }}
- date: ISO \"yyyy-mm-dd\" string, or null
- languages: array of uppercase language codes (e.g. \"DE\", \"EN\", \"AR\")
- keywords: array of search terms, per the keyword rule above
- summary: {}",
        keyed("short, the document's absolute key point, at most 60 characters"),
        keyed("the summary")
    )
}

/// The verbatim Transcription asked for after the JSON, so that hitting the
/// output ceiling costs only the tail of the text.
fn transcription_spec() -> String {
    format!(
        "Then output {TRANSCRIPTION_SENTINEL} on a line of its own, and after it transcribe the document word for word:
- Reproduce the text exactly as written, in its original language. Do not translate, summarize, correct or reorder anything.
- Keep paragraph breaks. Render tables as Markdown tables.
- Mark anything you cannot read as [illegible]. Never guess at it, and never skip it silently.
- Transcribe text only. Do not describe photos, logos, signatures or stamps.
Output nothing after the transcription."
    )
}

/// The system message for a reading in `languages`.
fn instructions(languages: &[String]) -> String {
    format!(
        "{SYSTEM}\n{}\n\n{}\n\n{}",
        languages_spec(languages),
        json_shape(languages),
        transcription_spec()
    )
}

impl Provider {
    /// Have the model read the file at `path`, a `mime` added as `filename`,
    /// writing its title and summary in `languages`. Blocks until it answers.
    pub fn read(
        &self,
        path: &Path,
        mime: &str,
        filename: &str,
        languages: &[String],
    ) -> Result<Reading, EnrichError> {
        let size = std::fs::metadata(path)?.len();
        if size > MAX_FILE_BYTES {
            return Err(EnrichError(format!(
                "{filename}: {:.1}MB exceeds the 32MB API limit",
                size as f64 / 1024.0 / 1024.0
            )));
        }
        let data = base64::engine::general_purpose::STANDARD.encode(std::fs::read(path)?);
        let file_part = if mime == "application/pdf" {
            json!({
                "type": "file",
                "file": {
                    "filename": filename,
                    "file_data": format!("data:application/pdf;base64,{data}"),
                },
            })
        } else if mime.starts_with("image/") {
            json!({
                "type": "image_url",
                "image_url": { "url": format!("data:{mime};base64,{data}") },
            })
        } else {
            return Err(EnrichError(format!("unsupported document type: {mime}")));
        };
        let mut body = json!({
            "model": self.model,
            "messages": [
                { "role": "system", "content": instructions(languages) },
                {
                    "role": "user",
                    "content": [
                        file_part,
                        { "type": "text", "text": format!("Original filename: {filename}") },
                    ],
                },
            ],
        });
        if self.zero_retention {
            body["provider"] = json!({ "zdr": true });
        }

        // No timeout: a model may take its time over a long Document.
        let client = reqwest::blocking::Client::builder()
            .timeout(None)
            .build()
            .map_err(|e| EnrichError(e.to_string()))?;
        let mut request = client
            .post(format!(
                "{}/chat/completions",
                self.base_url.trim_end_matches('/')
            ))
            .header("Content-Type", "application/json")
            .body(body.to_string());
        if let Some(key) = &self.api_key {
            request = request.bearer_auth(key);
        }
        let response = request
            .send()
            .map_err(|e| EnrichError(unreachable(&self.base_url, &e)))?;
        let status = response.status().as_u16();
        // OpenRouter answers 404 when no host it may route to serves the
        // model: under Zero retention, the Document waits rather than going
        // to a host that keeps it.
        if status == 404 && self.zero_retention {
            let said = response.text().unwrap_or_default();
            return Err(EnrichError(format!(
                "no host keeps Zero retention for {}: choose another model, or turn Zero retention off ({})",
                self.model,
                js_slice(&said, 200)
            )));
        }
        if !response.status().is_success() {
            let said = response.text().unwrap_or_default();
            return Err(EnrichError(format!(
                "{} {status}: {}",
                self.base_url,
                js_slice(&said, 300)
            )));
        }
        let payload = response
            .json_value()
            .ok_or_else(|| EnrichError(format!("{}: no content in response", self.base_url)))?;
        read_completion(&payload, &self.base_url, languages)
    }
}

/// The reading a chat completion carries.
fn read_completion(
    payload: &Value,
    base_url: &str,
    languages: &[String],
) -> Result<Reading, EnrichError> {
    let choice = payload.get("choices").and_then(|c| c.get(0));
    let content = choice
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("content"))
        .and_then(Value::as_str)
        .ok_or_else(|| EnrichError(format!("{base_url}: no content in response")))?;
    let (json, transcription) = split_response(content);
    Ok(Reading {
        fields: parse_read_fields(json, languages)?,
        transcription,
        finish_reason: choice
            .and_then(|c| c.get("finish_reason"))
            .and_then(Value::as_str)
            .map(str::to_owned),
        cost_usd: payload
            .get("usage")
            .and_then(|u| u.get("cost"))
            .and_then(Value::as_f64),
    })
}

/// An answer split into its fields as JSON and the Transcription after the
/// first sentinel, which is None when absent or empty.
pub fn split_response(content: &str) -> (&str, Option<String>) {
    match content.find(TRANSCRIPTION_SENTINEL) {
        None => (content, None),
        Some(at) => {
            let text = content[at + TRANSCRIPTION_SENTINEL.len()..].trim();
            (&content[..at], (!text.is_empty()).then(|| text.to_owned()))
        }
    }
}

/// The JSON object in a model's text, without markdown fences or prose around it.
fn coerce_json_object(s: &str) -> String {
    let mut trimmed = s.trim();
    if let Some(rest) = trimmed.strip_prefix("```") {
        let rest = if rest.len() >= 4 && rest[..4].eq_ignore_ascii_case("json") {
            &rest[4..]
        } else {
            rest
        };
        trimmed = rest.trim_start();
    }
    if let Some(rest) = trimmed.strip_suffix("```") {
        trimmed = rest.trim_end();
    }
    let trimmed = trimmed.trim();
    if serde_json::from_str::<Value>(trimmed).is_ok() {
        return trimmed.to_owned();
    }
    match (trimmed.find('{'), trimmed.rfind('}')) {
        (Some(start), Some(end)) if end > start => trimmed[start..=end].to_owned(),
        _ => trimmed.to_owned(),
    }
}

/// A model's JSON, read tolerantly: a field of the wrong kind reads as empty.
/// A title or summary written as one plain string, as a model that ignored
/// the per-language shape writes it, is taken to be in the first of `languages`.
pub fn parse_read_fields(json: &str, languages: &[String]) -> Result<ReadFields, EnrichError> {
    let raw: Value = serde_json::from_str(&coerce_json_object(json))
        .map_err(|e| EnrichError(format!("JSON Parse error: {e}")))?;
    let field = |key: &str| raw.get(key).unwrap_or(&Value::Null);
    let strings = |v: &Value| -> Vec<String> {
        v.as_array()
            .map(|items| items.iter().map(js_string).collect())
            .unwrap_or_default()
    };
    let text_or_empty = |v: Option<&Value>| match v {
        None | Some(Value::Null) => String::new(),
        Some(v) => js_string(v),
    };
    let party = |v: &Value| Party {
        organization: text_or_empty(v.as_object().and_then(|p| p.get("organization"))),
        person: text_or_empty(v.as_object().and_then(|p| p.get("person"))),
    };
    let deadlines = field("deadlines")
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter(|d| d.is_object() || d.is_array())
                .map(|d| Deadline {
                    label: text_or_empty(d.get("label")),
                    date: text_or_empty(d.get("date")),
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(ReadFields {
        texts: texts_of(field("title"), field("summary"), languages.first()),
        people: strings(field("people")),
        sender: party(field("sender")),
        receiver: party(field("receiver")),
        deadlines,
        date: field("date")
            .as_str()
            .filter(|d| !d.is_empty())
            .map(str::to_owned),
        languages: strings(field("languages"))
            .into_iter()
            .map(|l| l.to_uppercase())
            .collect(),
        keywords: strings(field("keywords")),
    })
}

/// A reading's titles and summaries paired by language. A language written
/// in neither is left out, so nothing claims a language it wasn't written in.
fn texts_of(
    title: &Value,
    summary: &Value,
    first: Option<&String>,
) -> IndexMap<String, WrittenText> {
    let by_language = |v: &Value| -> IndexMap<String, String> {
        match v {
            Value::String(s) => first
                .filter(|_| !s.is_empty())
                .map(|code| IndexMap::from([(code.clone(), s.clone())]))
                .unwrap_or_default(),
            Value::Object(map) => map
                .iter()
                .map(|(code, text)| {
                    (
                        code.trim().to_uppercase(),
                        text.as_str().unwrap_or_default().to_owned(),
                    )
                })
                .collect(),
            _ => IndexMap::new(),
        }
    };
    let titles = by_language(title);
    let summaries = by_language(summary);
    let mut texts = IndexMap::new();
    for code in titles.keys().chain(summaries.keys()) {
        if texts.contains_key(code) {
            continue;
        }
        let text = WrittenText {
            title: titles.get(code).cloned().unwrap_or_default(),
            summary: summaries.get(code).cloned().unwrap_or_default(),
        };
        if !text.title.is_empty() || !text.summary.is_empty() {
            texts.insert(code.clone(), text);
        }
    }
    texts
}

/// The first `n` UTF-16 code units of `s`, as JavaScript's `slice(0, n)`
/// counts them, never splitting a character.
fn js_slice(s: &str, n: usize) -> &str {
    let mut units = 0;
    for (at, c) in s.char_indices() {
        units += c.len_utf16();
        if units > n {
            return &s[..at];
        }
    }
    s
}

/// The time now as JavaScript's `toISOString` writes it.
fn now() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

impl Library {
    /// Read the Document with this hash with `provider`, in `languages`, and
    /// file what was read, as [`Provider::read`] and [`Library::file_reading`]
    /// do. Returns what it came to and the cost, when the Provider says.
    pub fn enrich_document(
        &mut self,
        hash: &str,
        provider: &Provider,
        languages: &[String],
    ) -> Result<(Outcome, Option<f64>), EnrichError> {
        let document = self
            .document(hash)
            .ok_or_else(|| EnrichError(format!("no document with hash: {hash}")))?;
        let reading = provider.read(
            &self.original_path(document),
            &document.file.mime,
            &document.file.filename,
            languages,
        )?;
        let cost = reading.cost_usd;
        Ok((self.file_reading(hash, provider, reading, languages)?, cost))
    }

    /// File what `provider` read in the Document with this hash, replacing any
    /// reading it had; what its owner set is kept. The Transcription is
    /// written before the record, so an enriched Document always has its
    /// Transcription on disk. A re-reading with no text fails and replaces
    /// nothing, since dropping the Transcription would lose its words from
    /// search. A Document deleted while it was read stays deleted.
    pub fn file_reading(
        &mut self,
        hash: &str,
        provider: &Provider,
        reading: Reading,
        languages: &[String],
    ) -> Result<Outcome, EnrichError> {
        let root = self.root().to_owned();
        let record_path = files::document_path(&root, hash);
        let Some(document) = self.documents.get(hash).filter(|_| record_path.is_file()) else {
            return Ok(Outcome::Deleted);
        };
        let transcription_path = files::transcription_path(&root, hash);
        match &reading.transcription {
            Some(text) => files::write_atomic(&transcription_path, text.as_bytes())?,
            None => {
                let held = std::fs::read_to_string(&transcription_path).unwrap_or_default();
                if !held.is_empty() {
                    return Err(EnrichError(
                        "the model returned no text, so this document was left as it was".into(),
                    ));
                }
            }
        }
        let mut file = document.file.clone();
        let m = reading.fields;
        file.status = Status::Enriched;
        file.texts = m.texts;
        file.people = Some(m.people);
        file.date = m.date;
        file.languages = Some(m.languages);
        file.keywords = Some(m.keywords);
        file.sender = Some(m.sender);
        file.receiver = Some(m.receiver);
        file.deadlines = Some(m.deadlines);
        file.enrichment = Some(Enrichment {
            text_source: Some("vision".into()),
            base_url: Some(provider.base_url.clone()),
            model: Some(provider.model.clone()),
            enriched_at: Some(now()),
            provider: None,
        });
        file.transcription = reading.transcription.map(|text| {
            let finish = reading.finish_reason.clone();
            TranscriptionProvenance {
                model: provider.model.clone(),
                base_url: provider.base_url.clone(),
                // A Provider that gives no stop reason hasn't said the reading
                // is whole, and "unknown" mustn't be recorded as "whole".
                truncated: finish.as_ref().map(|f| f == "length"),
                finish_reason: finish,
                chars: text.encode_utf16().count() as u64,
                created_at: now(),
            }
        });
        files::write_yaml(&record_path, &file)?;
        let document = self
            .documents
            .get_mut(hash)
            .expect("the Document was found above");
        document.file = file;
        let title = document
            .shown_text(languages)
            .map(|t| t.title.clone())
            .unwrap_or_default();
        // Its Appearances, learning any new spelling into naming.yaml.
        self.record_appearances(hash)?;
        self.reindex_for_search(hash);
        Ok(Outcome::Enriched { title })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn codes(list: &[&str]) -> Vec<String> {
        list.iter().map(|&c| c.to_owned()).collect()
    }

    #[test]
    fn the_transcription_follows_the_first_sentinel_and_the_fields_come_before() {
        let answer = "{\"title\":{}}\n---TRANSCRIPTION---\n  Rent ---TRANSCRIPTION--- due \n";
        assert_eq!(
            split_response(answer),
            (
                "{\"title\":{}}\n",
                Some("Rent ---TRANSCRIPTION--- due".to_owned())
            )
        );
        assert_eq!(split_response("{}"), ("{}", None));
        assert_eq!(split_response("{}---TRANSCRIPTION---  "), ("{}", None));
    }

    #[test]
    fn fields_in_fences_or_prose_are_read_and_wrong_kinds_read_as_empty() {
        let read = parse_read_fields(
            "Here you go:\n```json\n{\"title\": {\"de \": \"Rechnung\", \"EN\": \"\"},\
             \"summary\": {\"EN\": \"An invoice.\", \"FR\": 7},\
             \"people\": [\"Ada\", 3], \"sender\": {\"organization\": \"Acme\"},\
             \"receiver\": null, \"deadlines\": [{\"label\": \"Pay\", \"date\": \"2026-03-01\"}, \"x\"],\
             \"date\": \"\", \"languages\": [\"de\"], \"keywords\": \"tax\"}\n```",
            &codes(&["EN"]),
        )
        .expect("readable");
        assert_eq!(
            read.texts.into_iter().collect::<Vec<_>>(),
            vec![
                (
                    "DE".to_owned(),
                    WrittenText {
                        title: "Rechnung".into(),
                        summary: String::new()
                    }
                ),
                (
                    "EN".to_owned(),
                    WrittenText {
                        title: String::new(),
                        summary: "An invoice.".into()
                    }
                ),
            ]
        );
        assert_eq!(read.people, codes(&["Ada", "3"]));
        assert_eq!(
            read.sender,
            Party {
                organization: "Acme".into(),
                person: String::new()
            }
        );
        assert_eq!(read.receiver, Party::default());
        assert_eq!(
            read.deadlines,
            vec![Deadline {
                label: "Pay".into(),
                date: "2026-03-01".into()
            }]
        );
        assert_eq!(read.date, None);
        assert_eq!(read.languages, codes(&["DE"]));
        assert!(read.keywords.is_empty());
    }

    #[test]
    fn a_title_written_as_plain_text_is_in_the_first_reading_language() {
        let read = parse_read_fields(
            "{\"title\": \"Lease\", \"summary\": \"A lease.\"}",
            &codes(&["DE", "EN"]),
        )
        .expect("readable");
        assert_eq!(
            read.texts.get("DE"),
            Some(&WrittenText {
                title: "Lease".into(),
                summary: "A lease.".into()
            })
        );
        assert_eq!(read.texts.len(), 1);
    }

    #[test]
    fn the_instructions_name_each_reading_language_with_its_code() {
        let system = instructions(&codes(&["EN", "DE"]));
        assert!(system.contains(
            "Write the title and summary in these languages: English (\"EN\"), German (\"DE\")."
        ));
        assert!(system.contains("object { \"EN\": string, \"DE\": string } — the summary"));
    }

    #[test]
    fn a_run_sent_elsewhere_carries_neither_the_saved_key_nor_zero_retention() {
        let saved = SavedProvider {
            kind: crate::provider::ProviderKind::OpenRouter,
            base_url: "https://or.test/v1".into(),
            model: "qwen".into(),
            api_key: Some("sk-saved".into()),
            zero_retention: true,
            chosen_at: String::new(),
        };
        let same = provider_for(Some(&saved), &RunOverrides::default()).expect("saved");
        assert_eq!(same.api_key.as_deref(), Some("sk-saved"));
        assert!(same.zero_retention);

        let elsewhere = RunOverrides {
            base_url: Some("http://local.test/v1".into()),
            ..Default::default()
        };
        let moved = provider_for(Some(&saved), &elsewhere).expect("named");
        assert_eq!((moved.api_key, moved.zero_retention), (None, false));
        assert_eq!(moved.model, "qwen");

        assert_eq!(provider_for(None, &elsewhere), Err(NoProvider));
    }
}
