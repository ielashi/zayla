//! Reading: a Document read by a model at its user's Provider, and what it
//! read filed with the Document, along with which model read it, the address
//! it was sent to, and when.
//!
//! A reading is two steps, each a call of its own that can fail, be tried
//! again and be filed without the other ([`Step`]): understanding the
//! Document, which gives its Enrichment, and transcribing it, which gives its
//! Transcription. Both look at the Document's pages.
//!
//! The Provider is any server speaking the OpenAI-compatible chat completions
//! protocol. It is sent only what that protocol defines: the instructions as
//! the system message and the pages as data-URL `image_url` parts, a PDF's
//! drawn by the [`Renderer`]; plus, for OpenRouter's Zero retention, its one
//! field of its own.
//!
//! Reading ([`Provider::read`]) and filing ([`Library::file_reading`]) are
//! apart, so that a server can let go of the Library while the model reads;
//! the calls block, so their caller needs no async runtime (see the crate's
//! documentation for the one `reqwest::blocking` keeps out of sight).
//! [`Library::enrich_document`] does both, for a caller that holds the
//! Library throughout, like the CLI.

use std::fmt;
use std::path::Path;

use base64::Engine;
use chrono::Utc;
use indexmap::IndexMap;
use serde_json::{Value, json};

use crate::files;
use crate::files::document::{Enrichment, Party, Status, TranscriptionProvenance, WrittenText};
use crate::js_compat;
use crate::library::{Document, Library};
use crate::provider::{JsonBody, SavedProvider, unreachable};
use crate::reading_languages::language_name;
use crate::render::{self, Renderer};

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

/// One of the two steps of a reading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Its details, as JSON: what becomes its Enrichment.
    Understand,
    /// Its text, word for word: what becomes its Transcription.
    Transcribe,
}

impl Step {
    /// Both of them, in the order they are made.
    pub const ALL: &'static [Step] = &[Step::Understand, Step::Transcribe];

    /// The step a user names by what it gives: `details` or `text`.
    pub fn named(word: &str) -> Option<Step> {
        match word {
            "details" => Some(Step::Understand),
            "text" => Some(Step::Transcribe),
            _ => None,
        }
    }
}

/// What a model read in a Document: its details.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ReadFields {
    /// The title and summary in each language written, by uppercase code.
    pub texts: IndexMap<String, WrittenText>,
    pub people: Vec<String>,
    pub sender: Party,
    pub receiver: Party,
    /// `yyyy-mm-dd`, or None when it has no clear date.
    pub date: Option<String>,
    /// Uppercase codes.
    pub languages: Vec<String>,
    pub keywords: Vec<String>,
}

/// A Document's text as a model read it back.
#[derive(Debug, Clone, PartialEq)]
pub struct ReadText {
    /// Word for word; empty for a Document without words.
    pub text: String,
    /// Whether any of it was cut off or is missing; None when the Provider
    /// didn't say why the model stopped.
    pub truncated: Option<bool>,
    /// Why the model stopped: `length` when any call hit its output ceiling.
    pub finish_reason: Option<String>,
    /// Which pages couldn't be read, and why, when others could.
    pub missing: Option<String>,
}

/// What came of reading one Document: of each step, what it read or why it
/// couldn't, and None for a step that wasn't asked for.
#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    pub details: Option<Result<ReadFields, EnrichError>>,
    pub text: Option<Result<ReadText, EnrichError>>,
    /// In USD, for every call made, when the Provider says.
    pub cost_usd: Option<f64>,
}

/// What filing a reading came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// At least one step's reading was filed.
    Filed {
        /// The title its user is shown ("" when none).
        title: String,
        /// Whether the Document has its details, from this reading or before.
        enriched: bool,
        /// What couldn't be read, in words for its user.
        problem: Option<String>,
    },
    /// Deleted while it was being read, so the reading was thrown away.
    Deleted,
}

/// The largest image sent: a conservative ceiling for base64 inputs.
const MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;

/// How many pages go in one call: all that Understand looks at, and what each
/// of Transcribe's batches holds.
const PAGES_PER_CALL: u32 = 10;

/// What a model answers for pages that have no words on them.
const NO_TEXT: &str = "[no text]";

const UNDERSTAND: &str = "You extract structured metadata from a personal document. You are looking at the pages of the document itself, or the first of them when it is long.
Write the title and summary in each of the languages listed below, whatever language the document is in; every other field stays as the document has it. If a field
is genuinely absent, use an empty array, an empty string, or null for the date.
Pay particular attention to identifying:
1. sender — who issued the document. The organization matters most: give the top-level institution, company, or authority (e.g. 'Stadt Porto'), NOT a department or sub-unit within it. Add the signing or contact person's name only if one is given, and name exactly ONE person: where several people signed, give the one who signed first, and never put two names in that field.
2. receiver — who the document is directed at (the addressee), same organization rule and the same one-person rule.
The title must be short and state the document's absolute key point, and MUST NOT exceed 60 characters in any language.
Keywords are search terms, not a summary. They are never shown to anyone — their only job is to let someone find this document by typing a word they remember. So:
- Do NOT repeat words that already appear in the title or summary; those are searched anyway and a keyword that echoes them is wasted.
- Keywords stay in the document's own language, whatever languages the title and summary are written in.
- DO include the document's own words in its original language ('Mietvertrag', 'Quellensteuer', 'Veranlagung'), official abbreviations and form codes ('BVG', 'KVG', 'F2'), and the general category someone would browse by ('insurance', 'tax', 'medical', 'rental').
Respond with the JSON the schema requires, and nothing else.";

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
- date: ISO \"yyyy-mm-dd\" string, or null
- languages: array of uppercase language codes (e.g. \"DE\", \"EN\", \"AR\")
- keywords: array of search terms, per the keyword rule above
- summary: {}",
        keyed("short, the document's absolute key point, at most 60 characters"),
        keyed("the summary")
    )
}

/// The system message for transcribing.
const TRANSCRIBE: &str = "You transcribe a personal document word for word. You are looking at pages of the document itself, in order.
- Reproduce the text exactly as written, in its original language. Do not translate, summarize, correct or reorder anything.
- Keep paragraph breaks. Render tables as Markdown tables.
- Mark anything you cannot read as [illegible]. Never guess at it, and never skip it silently.
- Transcribe text only. Do not describe photos, logos, signatures or stamps.
- If there are no words on the pages at all, answer exactly [no text].
Output only the transcription, with nothing before or after it.";

/// The system message for understanding, in `languages`.
fn understand_instructions(languages: &[String]) -> String {
    format!(
        "{UNDERSTAND}\n{}\n\n{}",
        languages_spec(languages),
        json_shape(languages)
    )
}

/// A Document's pages, as a call carries them.
struct Pages<'a> {
    root: &'a Path,
    document: &'a Document,
    renderer: &'a dyn Renderer,
    /// How many there are; an image is one.
    count: u32,
}

impl<'a> Pages<'a> {
    fn of(
        root: &'a Path,
        document: &'a Document,
        renderer: &'a dyn Renderer,
    ) -> Result<Self, EnrichError> {
        let file = &document.file;
        if file.mime != "application/pdf" && !file.mime.starts_with("image/") {
            return Err(EnrichError(format!(
                "unsupported document type: {}",
                file.mime
            )));
        }
        let count = render::page_count(root, document, renderer).ok_or_else(|| {
            EnrichError(format!("the pages of {} couldn't be drawn", file.filename))
        })?;
        Ok(Pages {
            root,
            document,
            renderer,
            count,
        })
    }

    /// The pages of each call it takes to send them all, first and last.
    fn batches(&self) -> impl Iterator<Item = (u32, u32)> {
        let count = self.count;
        (1..=count)
            .step_by(PAGES_PER_CALL as usize)
            .map(move |first| (first, count.min(first + PAGES_PER_CALL - 1)))
    }

    /// Pages `first` to `last` as `image_url` parts: an image as it was filed,
    /// a PDF's pages drawn. One that can't be drawn fails them all, so that a
    /// model is never asked about pages it wasn't shown.
    fn parts(&self, first: u32, last: u32) -> Result<Vec<Value>, EnrichError> {
        let file = &self.document.file;
        if file.mime.starts_with("image/") {
            let path = files::object_path(self.root, &self.document.hash, &file.ext);
            let size = std::fs::metadata(&path)?.len();
            if size > MAX_FILE_BYTES {
                return Err(EnrichError(format!(
                    "{}: {:.1}MB exceeds the 32MB API limit",
                    file.filename,
                    size as f64 / 1024.0 / 1024.0
                )));
            }
            return Ok(vec![image_part(&path, &file.mime)?]);
        }
        (first..=last)
            .map(|n| {
                let jpeg =
                    render::page(self.root, self.document, n, self.renderer).ok_or_else(|| {
                        EnrichError(format!("page {n} of {} couldn't be drawn", file.filename))
                    })?;
                image_part(&jpeg, "image/jpeg")
            })
            .collect()
    }
}

/// The image at `path` as a part of a message.
fn image_part(path: &Path, mime: &str) -> Result<Value, EnrichError> {
    let data = base64::engine::general_purpose::STANDARD.encode(std::fs::read(path)?);
    Ok(json!({
        "type": "image_url",
        "image_url": { "url": format!("data:{mime};base64,{data}") },
    }))
}

/// What a model said in one call, and why it stopped.
#[derive(Debug)]
struct Answer {
    content: String,
    finish_reason: Option<String>,
}

impl Answer {
    /// Whether the model ran out of room before it finished.
    fn cut_off(&self) -> bool {
        self.finish_reason.as_deref() == Some("length")
    }
}

/// The calls one reading makes, adding up what they cost.
struct Calls<'a> {
    provider: &'a Provider,
    client: reqwest::blocking::Client,
    cost_usd: Option<f64>,
}

impl Provider {
    /// Have the model read a Document of the Library at `root` in the `steps`
    /// asked for, writing its title and summary in `languages`. Blocks until
    /// they are done. One step failing doesn't keep the other from being made.
    pub fn read(
        &self,
        root: &Path,
        document: &Document,
        renderer: &dyn Renderer,
        languages: &[String],
        steps: &[Step],
    ) -> Reading {
        let mut reading = Reading {
            details: None,
            text: None,
            cost_usd: None,
        };
        // No timeout: a model may take its time over a long Document.
        let client = reqwest::blocking::Client::builder()
            .timeout(None)
            .build()
            .map_err(|e| EnrichError(e.to_string()));
        let ready = client.and_then(|c| Ok((c, Pages::of(root, document, renderer)?)));
        let (client, pages) = match ready {
            Ok(ready) => ready,
            Err(e) => {
                for step in steps {
                    match step {
                        Step::Understand => reading.details = Some(Err(e.clone())),
                        Step::Transcribe => reading.text = Some(Err(e.clone())),
                    }
                }
                return reading;
            }
        };
        let mut calls = Calls {
            provider: self,
            client,
            cost_usd: None,
        };
        for step in steps {
            match step {
                Step::Understand => {
                    reading.details = Some(calls.understand(&pages, languages));
                }
                Step::Transcribe => reading.text = Some(calls.transcribe(&pages)),
            }
        }
        reading.cost_usd = calls.cost_usd;
        reading
    }
}

impl Calls<'_> {
    /// The Document's details, from its first pages.
    fn understand(
        &mut self,
        pages: &Pages,
        languages: &[String],
    ) -> Result<ReadFields, EnrichError> {
        let mut content = pages.parts(1, pages.count.min(PAGES_PER_CALL))?;
        content.push(json!({
            "type": "text",
            "text": format!("Original filename: {}", pages.document.file.filename),
        }));
        self.ask_until_usable(&understand_instructions(languages), content, |answer| {
            parse_read_fields(&answer.content, languages)
        })
    }

    /// The Document's text, from all its pages, a batch at a time. Batches
    /// that can't be read are left out, unless none can.
    fn transcribe(&mut self, pages: &Pages) -> Result<ReadText, EnrichError> {
        let mut texts: Vec<String> = Vec::new();
        let mut finish_reasons: Vec<Option<String>> = Vec::new();
        let mut truncated = Some(false);
        let mut failed: Vec<(String, EnrichError)> = Vec::new();
        for (first, last) in pages.batches() {
            match self.transcribe_batch(pages, first, last) {
                Ok(answer) => {
                    let text = answer.content.trim();
                    if answer.cut_off() {
                        truncated = Some(true);
                    } else if answer.finish_reason.is_none() && truncated == Some(false) {
                        // A Provider that gives no stop reason hasn't said the
                        // text is whole, and "unknown" mustn't be recorded as
                        // "whole".
                        truncated = None;
                    }
                    if !text.eq_ignore_ascii_case(NO_TEXT) {
                        texts.push(text.to_owned());
                    }
                    finish_reasons.push(answer.finish_reason);
                }
                Err(e) => {
                    let which = if first == last {
                        format!("page {first}")
                    } else {
                        format!("pages {first}–{last}")
                    };
                    failed.push((which, e));
                }
            }
        }
        if finish_reasons.is_empty() {
            // Every batch failed, and there is always at least one.
            let (_, e) = failed.swap_remove(0);
            return Err(e);
        }
        let missing = (!failed.is_empty()).then(|| {
            let each: Vec<String> = failed.iter().map(|(p, e)| format!("{p}: {e}")).collect();
            each.join("; ")
        });
        // Wordless pages say nothing of the ones that couldn't be read, so the
        // Document isn't known to have no text.
        if let Some(why) = missing.as_ref().filter(|_| texts.is_empty()) {
            return Err(EnrichError(why.clone()));
        }
        let cut_off = finish_reasons.iter().flatten().any(|f| f == "length");
        Ok(ReadText {
            text: texts.join("\n\n"),
            truncated: if missing.is_some() {
                Some(true)
            } else {
                truncated
            },
            finish_reason: if cut_off {
                Some("length".into())
            } else {
                finish_reasons.pop().flatten()
            },
            missing,
        })
    }

    /// The text of pages `first` to `last`, never empty.
    fn transcribe_batch(
        &mut self,
        pages: &Pages,
        first: u32,
        last: u32,
    ) -> Result<Answer, EnrichError> {
        let mut content = pages.parts(first, last)?;
        content.push(json!({ "type": "text", "text": "Transcribe the document." }));
        self.ask_until_usable(TRANSCRIBE, content, |answer| {
            if answer.content.trim().is_empty() {
                return Err(EnrichError("the model returned no text".into()));
            }
            Ok(answer)
        })
    }

    /// Ask the model, and once more when `take` can't use its answer. Asking
    /// again wouldn't help a model that ran out of room, or a Provider that
    /// answered with an error, so neither is asked twice.
    fn ask_until_usable<T>(
        &mut self,
        system: &str,
        content: Vec<Value>,
        take: impl Fn(Answer) -> Result<T, EnrichError>,
    ) -> Result<T, EnrichError> {
        let mut body = json!({
            "model": self.provider.model,
            "messages": [
                { "role": "system", "content": system },
                { "role": "user", "content": content },
            ],
        });
        if self.provider.zero_retention {
            body["provider"] = json!({ "zdr": true });
        }
        let body = body.to_string();
        let first = self.ask(&body)?;
        let cut_off = first.cut_off();
        match take(first) {
            Err(e) if cut_off => Err(EnrichError(format!(
                "the model ran out of room before it finished ({e})"
            ))),
            Err(_) => take(self.ask(&body)?),
            usable => usable,
        }
    }

    /// Send one request, and read the model's answer to it.
    fn ask(&mut self, body: &str) -> Result<Answer, EnrichError> {
        let provider = self.provider;
        let mut request = self
            .client
            .post(format!(
                "{}/chat/completions",
                provider.base_url.trim_end_matches('/')
            ))
            .header("Content-Type", "application/json")
            .body(body.to_owned());
        if let Some(key) = &provider.api_key {
            request = request.bearer_auth(key);
        }
        let response = request
            .send()
            .map_err(|e| EnrichError(unreachable(&provider.base_url, &e)))?;
        let status = response.status().as_u16();
        // OpenRouter answers 404 when no host it may route to serves the
        // model: under Zero retention, the Document waits rather than going
        // to a host that keeps it.
        if status == 404 && provider.zero_retention {
            let said = response.text().unwrap_or_default();
            return Err(EnrichError(format!(
                "no host keeps Zero retention for {}: choose another model, or turn Zero retention off ({})",
                provider.model,
                js_compat::slice(&said, 200)
            )));
        }
        if !response.status().is_success() {
            let said = response.text().unwrap_or_default();
            return Err(EnrichError(format!(
                "{} {status}: {}",
                provider.base_url,
                js_compat::slice(&said, 300)
            )));
        }
        let payload = response
            .json_value()
            .ok_or_else(|| EnrichError(format!("{}: no content in response", provider.base_url)))?;
        let cost = payload
            .get("usage")
            .and_then(|u| u.get("cost"))
            .and_then(Value::as_f64);
        if let Some(cost) = cost {
            *self.cost_usd.get_or_insert(0.0) += cost;
        }
        read_completion(&payload, &provider.base_url)
    }
}

/// The answer a chat completion carries, or the error a Provider put in one:
/// OpenRouter answers 200 when a host fails after it was chosen.
fn read_completion(payload: &Value, base_url: &str) -> Result<Answer, EnrichError> {
    let choice = payload.get("choices").and_then(|c| c.get(0));
    let error = [Some(payload), choice]
        .into_iter()
        .flatten()
        .filter_map(|at| at.get("error"))
        .find(|e| !e.is_null());
    if let Some(error) = error {
        let said = error
            .get("message")
            .and_then(Value::as_str)
            .map_or_else(|| error.to_string(), str::to_owned);
        return Err(EnrichError(format!(
            "{base_url}: {}",
            js_compat::slice(&said, 300)
        )));
    }
    let message = choice
        .and_then(|c| c.get("message"))
        .ok_or_else(|| EnrichError(format!("{base_url}: no content in response")))?;
    Ok(Answer {
        // A model that said nothing at all may leave it null.
        content: message
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        finish_reason: choice
            .and_then(|c| c.get("finish_reason"))
            .and_then(Value::as_str)
            .map(str::to_owned),
    })
}

/// The first complete JSON object in a model's text, whatever fences, prose or
/// stray brackets are around it.
fn first_object(s: &str) -> Result<Value, EnrichError> {
    let unreadable =
        |why: &str| EnrichError(format!("the model's answer isn't readable JSON: {why}"));
    let start = s.find('{').ok_or_else(|| unreadable("no object in it"))?;
    serde_json::Deserializer::from_str(&s[start..])
        .into_iter::<Value>()
        .next()
        .ok_or_else(|| unreadable("no object in it"))?
        .map_err(|e| unreadable(&e.to_string()))
}

/// A model's JSON, read tolerantly: a field of the wrong kind reads as empty.
/// A title or summary written as one plain string, as a model that ignored
/// the per-language shape writes it, is taken to be in the first of `languages`.
pub fn parse_read_fields(json: &str, languages: &[String]) -> Result<ReadFields, EnrichError> {
    let raw = first_object(json)?;
    let field = |key: &str| raw.get(key).unwrap_or(&Value::Null);
    let strings = |v: &Value| -> Vec<String> {
        v.as_array()
            .map(|items| items.iter().map(js_compat::string).collect())
            .unwrap_or_default()
    };
    let text_or_empty = |v: Option<&Value>| match v {
        None | Some(Value::Null) => String::new(),
        Some(v) => js_compat::string(v),
    };
    let party = |v: &Value| Party {
        organization: text_or_empty(v.as_object().and_then(|p| p.get("organization"))),
        person: text_or_empty(v.as_object().and_then(|p| p.get("person"))),
    };
    Ok(ReadFields {
        texts: texts_of(field("title"), field("summary"), languages.first()),
        people: strings(field("people")),
        sender: party(field("sender")),
        receiver: party(field("receiver")),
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

impl Library {
    /// Read the Document with this hash with `provider`, in the `steps` asked
    /// for and in `languages`, and file what was read, as [`Provider::read`]
    /// and [`Library::file_reading`] do. Returns what it came to, and the
    /// cost, when the Provider says, whether or not anything could be filed.
    pub fn enrich_document(
        &mut self,
        hash: &str,
        provider: &Provider,
        renderer: &dyn Renderer,
        languages: &[String],
        steps: &[Step],
    ) -> (Result<Outcome, EnrichError>, Option<f64>) {
        let Some(document) = self.document(hash) else {
            let e = EnrichError(format!("no document with hash: {hash}"));
            return (Err(e), None);
        };
        let reading = provider.read(self.root(), document, renderer, languages, steps);
        let cost = reading.cost_usd;
        (self.file_reading(hash, provider, reading, languages), cost)
    }

    /// File what `provider` read in the Document with this hash. Each step
    /// that worked replaces what the Document had of it; one that failed
    /// leaves that as it was, and so does a text missing some pages where
    /// there was text already. What its owner set is kept. An error when
    /// nothing could be filed. The Transcription is written before the
    /// record. A Document deleted while it was read stays deleted.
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
            // Pages may have been drawn for the model since it was Deleted.
            let _ = std::fs::remove_dir_all(files::derived_dir(&root, hash));
            return Ok(Outcome::Deleted);
        };
        let transcription_path = files::transcription_path(&root, hash);
        let has_text = std::fs::metadata(&transcription_path).is_ok_and(|m| m.len() > 0);
        let has_details = document.file.status == Status::Enriched;
        let (details, details_error) = split(reading.details);
        let (text, text_error) = match split(reading.text) {
            (
                Some(ReadText {
                    missing: Some(why), ..
                }),
                _,
            ) if has_text => (None, Some(EnrichError(why))),
            other => other,
        };
        if details.is_none() && text.is_none() {
            return Err(match (details_error, text_error) {
                (Some(d), Some(t)) if d != t => EnrichError(format!("details: {d}; text: {t}")),
                (Some(e), _) | (None, Some(e)) => e,
                (None, None) => EnrichError("nothing was asked for".into()),
            });
        }

        let mut problems: Vec<String> = Vec::new();
        if let Some(e) = details_error {
            let kept = if has_details {
                "; the ones it had were kept"
            } else {
                ""
            };
            problems.push(format!("the details couldn't be read: {e}{kept}"));
        }
        if let Some(e) = text_error {
            let kept = if has_text {
                "; the text it had was kept"
            } else {
                ""
            };
            problems.push(format!("the text couldn't be read: {e}{kept}"));
        }
        if let Some(why) = text.as_ref().and_then(|t| t.missing.as_ref()) {
            problems.push(format!("some of the text couldn't be read: {why}"));
        }

        let mut file = document.file.clone();
        let now = js_compat::iso(Utc::now());
        let reread = details.is_some();
        if let Some(m) = details {
            file.status = Status::Enriched;
            file.texts = m.texts;
            file.people = Some(m.people);
            file.date = m.date;
            file.languages = Some(m.languages);
            file.keywords = Some(m.keywords);
            file.sender = Some(m.sender);
            file.receiver = Some(m.receiver);
            file.enrichment = Some(Enrichment {
                text_source: Some("vision".into()),
                base_url: Some(provider.base_url.clone()),
                model: Some(provider.model.clone()),
                enriched_at: Some(now.clone()),
                provider: None,
            });
        }
        if let Some(t) = text {
            files::write_atomic(&transcription_path, t.text.as_bytes())?;
            file.transcription = Some(TranscriptionProvenance {
                model: provider.model.clone(),
                base_url: provider.base_url.clone(),
                truncated: t.truncated,
                finish_reason: t.finish_reason,
                chars: t.text.encode_utf16().count() as u64,
                created_at: now,
            });
        }
        files::write_yaml(&record_path, &file)?;
        let enriched = file.status == Status::Enriched;
        let document = self
            .documents
            .get_mut(hash)
            .expect("the Document was found above");
        document.file = file;
        let title = document
            .shown_text(languages)
            .map(|t| t.title.clone())
            .unwrap_or_default();
        if reread {
            // Its Appearances, learning any new spelling into naming.yaml.
            self.record_appearances(hash)?;
        }
        self.reindex_for_search(hash);
        Ok(Outcome::Filed {
            title,
            enriched,
            problem: (!problems.is_empty()).then(|| problems.join("; ")),
        })
    }
}

/// What a step read, and why it couldn't.
fn split<T>(step: Option<Result<T, EnrichError>>) -> (Option<T>, Option<EnrichError>) {
    match step {
        None => (None, None),
        Some(Ok(read)) => (Some(read), None),
        Some(Err(e)) => (None, Some(e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn codes(list: &[&str]) -> Vec<String> {
        list.iter().map(|&c| c.to_owned()).collect()
    }

    #[test]
    fn the_first_complete_object_is_read_and_a_cut_off_one_is_not_read_from_within() {
        let en = codes(&["EN"]);
        let read =
            parse_read_fields("{\"title\": {\"EN\": \"Lease\"}}} {}", &en).expect("readable");
        assert_eq!(read.texts["EN"].title, "Lease");
        assert!(parse_read_fields("{\"title\": {\"EN\": \"Lease\"}, \"people\": [", &en).is_err());
        assert!(parse_read_fields("I can't read this.", &en).is_err());
    }

    #[test]
    fn fields_in_fences_or_prose_are_read_and_wrong_kinds_read_as_empty() {
        let read = parse_read_fields(
            "Here you go:\n```json\n{\"title\": {\"de \": \"Rechnung\", \"EN\": \"\"},\
             \"summary\": {\"EN\": \"An invoice.\", \"FR\": 7},\
             \"people\": [\"Ada\", 3], \"sender\": {\"organization\": \"Acme\"},\
             \"receiver\": null,\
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
        let system = understand_instructions(&codes(&["EN", "DE"]));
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
