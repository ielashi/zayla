//! `/mcp`: the Library as an agent reads it, over MCP's Streamable HTTP
//! transport (ADR 0004), served by `rmcp`. Every request carries an access
//! token from [`crate::oauth`] and is answered as that token's Connection's
//! user. Nothing here writes: an agent's instructions can come from text
//! inside any Document it read.
//!
//! No MCP session is kept between requests and every answer is plain JSON: a
//! token is all that says who is asking, so a request is answered the same
//! whichever server process, or restart, it reaches.

use std::cmp::Ordering;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::any;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    JsonObject, ListToolsResult, PaginatedRequestParams, ResourceContents, ServerCapabilities,
    ServerConfig, Tool, ToolAnnotations,
};
use rmcp::service::RequestContext;
use rmcp::transport::streamable_http_server::session::never::NeverSessionManager;
use rmcp::transport::{StreamableHttpServerConfig, StreamableHttpService};
use rmcp::{ErrorData, RoleServer, ServerHandler};
use serde_json::{Map, Value, json};
use tower_service::Service;
use zayla_core::Library;
use zayla_core::document_edits::is_calendar_date;
use zayla_core::files::{self, document::Party};
use zayla_core::library::Document;
use zayla_core::search::newest_first;

use crate::AppState;
use crate::oauth::{PROTECTED_RESOURCE_PATH, issuer, no_connected_apps, token_connection};

pub fn routes() -> Router<AppState> {
    Router::new().route("/mcp", any(mcp))
}

/// Who a request to `/mcp` reads as, put in the request's extensions by the
/// bearer check for the tools to read.
#[derive(Debug, Clone)]
struct Caller {
    user_id: String,
    issuer: String,
}

/// The bearer token a request carries, if it carries one in the one form
/// allowed.
fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    let header = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = header.split_once(|c: char| c.is_ascii_whitespace())?;
    let token = token.trim_start();
    (scheme.eq_ignore_ascii_case("bearer")
        && !token.is_empty()
        && !token.contains(|c: char| c.is_ascii_whitespace()))
    .then_some(token)
}

/// The answer to a request carrying no token this server issued (RFC 9728 §5.1).
fn unauthorized(issuer: &str) -> Response {
    let challenge = format!("Bearer resource_metadata=\"{issuer}{PROTECTED_RESOURCE_PATH}\"");
    (
        StatusCode::UNAUTHORIZED,
        [(
            header::WWW_AUTHENTICATE,
            HeaderValue::from_str(&challenge).unwrap_or(HeaderValue::from_static("Bearer")),
        )],
        Json(json!({ "error": "invalid_token" })),
    )
        .into_response()
}

async fn mcp(State(state): State<AppState>, mut request: Request) -> Response {
    let Some(issuer) = issuer(&state).map(str::to_owned) else {
        return no_connected_apps();
    };
    let connection =
        bearer_token(request.headers()).and_then(|token| token_connection(&state, token));
    let Some(connection) = connection else {
        return unauthorized(&issuer);
    };
    // Without sessions there is no stream to hold open for the server to
    // speak first, and nothing to end.
    if request.method() != Method::POST {
        return (
            StatusCode::METHOD_NOT_ALLOWED,
            [(header::ALLOW, HeaderValue::from_static("POST"))],
        )
            .into_response();
    }
    request.extensions_mut().insert(Caller {
        user_id: connection.user_id,
        issuer,
    });

    // Remote agents reach Zayla at ZAYLA_URL's host; rmcp otherwise takes
    // loopback only.
    let mut allowed_hosts = vec!["localhost".to_owned(), "127.0.0.1".into(), "::1".into()];
    allowed_hosts.extend(state.zayla_url.as_ref().map(|url| url.host.clone()));
    let config = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_json_response(true)
        .with_sse_keep_alive(None)
        .with_allowed_hosts(allowed_hosts);
    let mut service = StreamableHttpService::new(
        move || Ok(Tools(state.clone())),
        Arc::new(NeverSessionManager::default()),
        config,
    );
    match service.call(request).await {
        Ok(response) => response.map(Body::new),
        Err(never) => match never {},
    }
}

/// The seven tools, all of them only reading.
struct Tools(AppState);

impl ServerHandler for Tools {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_tool_list_changed()
                .build(),
        )
        .with_server_info(Implementation::new("zayla", "1.0.0"))
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(tools()))
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        tools().into_iter().find(|t| t.name == name)
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let caller = context
            .extensions
            .get::<axum::http::request::Parts>()
            .and_then(|parts| parts.extensions.get::<Caller>())
            .cloned()
            .ok_or_else(|| ErrorData::internal_error("no reader for this request", None))?;
        let arguments = request.arguments.unwrap_or_default();
        let state = self.0.clone();
        let name = request.name.into_owned();
        // Searching may build the index, and opening reads files: off the
        // async workers, with the Library held only for the call.
        let answered = tokio::task::spawn_blocking(move || {
            let mut library = state.library();
            call(&mut library, &caller, &name, &arguments)
        })
        .await
        .map_err(|e| ErrorData::internal_error(e.to_string(), None))?;
        Ok(answered?.into())
    }
}

/// What the search tool tells an agent about how to use it.
const SEARCH_DESCRIPTION: &str = r#"Search the user's Zayla library of personal documents — letters, bills, contracts, scans — with Zayla's own search, the one its search box uses.

Every word of the query must match somewhere in a document: its title, summary, keywords, sender, receiver or transcription. So use a few distinctive words rather than a sentence. Titles and summaries are written in the user's reading languages, while keywords and transcriptions are in the document's own language.

When nothing is found, retry with synonyms and with translations into the languages the documents may be written in (for example "Mietvertrag" for "rental contract"). For a broad question, search more than once with different words.

Each result has the document's hash, its title in the user's reading languages (null for a document not yet read), its date, its sender and receiver, and, for a document found only through its transcription, the passage that matched."#;

/// What the get_document tool tells an agent it gives.
const GET_DOCUMENT_DESCRIPTION: &str = r#"Open one document of the user's Zayla library and get everything Zayla's model read out of it: its title and summary in each of the user's reading languages (and "title"/"summary" in the one the user is shown), the languages it is written in, its date, sender, receiver and keywords, the people and organizations it involves with the part each played, which model read these at which address and when ("readBy"), and whether it has a transcription, whether that is empty because the document has no text, and whether it is complete.

A document with "unread": true is still waiting to be read by a model: its fields are empty because they have not been read out of it yet, not because the document is empty. Its original can still be opened with get_original, and its transcription may be there already: when "transcription" has "exists": true, get_transcription gives it. "exists": false means no text has been read from it yet, not that it has none."#;

/// What the get_transcription tool tells an agent it gives.
const GET_TRANSCRIPTION_DESCRIPTION: &str = r#"Read the transcription of one document of the user's Zayla library: what the document says, word for word, as a model read it, in the document's own language.

A transcription is a best-effort reading, so the original (get_original) is the authority on what the document says. "complete" is false when part of the document could not be read or the model ran out of room, so some of the text is missing; null when that is not known. "text" is null when there is no transcription yet: the document may well have text, but none has been read from it. "text" is an empty string when the document was read and has no text in it, such as a photo."#;

/// What the get_original tool tells an agent it gives.
const GET_ORIGINAL_DESCRIPTION: &str = r#"Open the original file of one document of the user's Zayla library: the exact bytes that were filed, which are the authority on what the document says. An image comes back as an image; a PDF or any other file comes back as an embedded file with its media type.

Use it to check something the transcription may have misread, to read what an incomplete transcription is missing, or to look at a document that has not been read yet."#;

/// What the list_documents tool tells an agent it gives.
const LIST_DOCUMENTS_DESCRIPTION: &str = r#"List the documents of the user's Zayla library, newest first by each document's own date (the date on the letter, not when it was filed). Documents whose date is unknown come last.

Given "from" and/or "to" (yyyy-mm-dd, both ends included), only documents dated within that range are listed, so documents with no known date are left out. To find documents about something, use search instead.

Each entry has the document's hash, its title in the user's reading languages, its date, sender and receiver, and "unread": true for a document still waiting to be read by a model, whose title and other fields are therefore empty."#;

/// What the list_entities tool tells an agent.
const LIST_ENTITIES_DESCRIPTION: &str = r#"List every person and organization the user's Zayla library of personal documents involves, most documents first.

Each has an id to pass to get_entity, whether it is a person or an organization, the name it is shown under, and how many documents it appears in. Names the user has said are the same are one entry, under one name. The person the user has marked as themselves has "me": true."#;

/// What the get_entity tool tells an agent.
const GET_ENTITY_DESCRIPTION: &str = r#"Everything the user's Zayla library knows about one person or organization, by the id list_entities gave it.

It has the name it is shown under, every spelling of it the documents used, whether it is the person the user has marked as themselves ("me"), and its documents grouped by the part it played in them: "sender", "receiver" or "mentioned". A document is under one part only: "sender" if it played that, else "receiver", else "mentioned". Each document has its hash, its title in the user's reading languages (null for a document not yet read) and its date, newest first."#;

/// The JSON Schema of a tool's input, as the TypeScript backend's SDK wrote
/// it from its zod schema: `properties` and which of them are required.
fn input_schema(properties: Value, required: &[&str]) -> Arc<JsonObject> {
    let mut schema = Map::new();
    schema.insert("type".into(), "object".into());
    schema.insert("properties".into(), properties);
    if !required.is_empty() {
        schema.insert("required".into(), json!(required));
    }
    schema.insert(
        "$schema".into(),
        "http://json-schema.org/draft-07/schema#".into(),
    );
    Arc::new(schema)
}

fn hash_input() -> Arc<JsonObject> {
    input_schema(
        json!({ "hash": {
            "type": "string",
            "description": "The document's hash, as search or list_documents gives it, in full or its first 12 characters",
        }}),
        &["hash"],
    )
}

fn tool(
    name: &'static str,
    title: &str,
    description: &'static str,
    schema: Arc<JsonObject>,
) -> Tool {
    Tool::new(name, description, schema)
        .with_title(title)
        .with_annotations(ToolAnnotations::new().read_only(true).open_world(false))
}

/// Every tool an agent is given, all of them only reading.
fn tools() -> Vec<Tool> {
    let day = |end: &str| {
        json!({
            "description": format!("The {end} document date to include, yyyy-mm-dd"),
            "type": "string",
        })
    };
    let mut no_input = Map::new();
    no_input.insert("type".into(), "object".into());
    no_input.insert("properties".into(), json!({}));
    vec![
        tool(
            "search",
            "Search documents",
            SEARCH_DESCRIPTION,
            input_schema(
                json!({ "query": { "type": "string", "description": "The words to search for" } }),
                &["query"],
            ),
        ),
        tool(
            "get_document",
            "Open a document's details",
            GET_DOCUMENT_DESCRIPTION,
            hash_input(),
        ),
        tool(
            "get_transcription",
            "Read a document's transcription",
            GET_TRANSCRIPTION_DESCRIPTION,
            hash_input(),
        ),
        tool(
            "get_original",
            "Open a document's original file",
            GET_ORIGINAL_DESCRIPTION,
            hash_input(),
        ),
        tool(
            "list_documents",
            "List documents",
            LIST_DOCUMENTS_DESCRIPTION,
            input_schema(json!({ "from": day("earliest"), "to": day("latest") }), &[]),
        ),
        tool(
            "list_entities",
            "List people and organizations",
            LIST_ENTITIES_DESCRIPTION,
            Arc::new(no_input),
        ),
        tool(
            "get_entity",
            "Get a person or organization",
            GET_ENTITY_DESCRIPTION,
            input_schema(
                json!({ "id": {
                    "type": "integer",
                    "minimum": -9007199254740991_i64,
                    "maximum": 9007199254740991_i64,
                    "description": "The id list_entities gave it",
                }}),
                &["id"],
            ),
        ),
    ]
}

/// What a tool answers with: `value` as JSON text.
fn answer(value: &Value) -> CallToolResult {
    CallToolResult::success(vec![ContentBlock::text(value.to_string())])
}

/// A tool's answer that it could not do what it was asked, in words.
struct Refused(String);

impl From<Refused> for CallToolResult {
    fn from(Refused(text): Refused) -> Self {
        CallToolResult::error(vec![ContentBlock::text(text)])
    }
}

fn refusal(text: impl Into<String>) -> Refused {
    Refused(text.into())
}

/// The answer to arguments that don't fit a tool's input, worded as the
/// TypeScript backend's SDK words it.
fn invalid_arguments(tool: &str, why: &str, at: &str) -> Refused {
    refusal(format!(
        "MCP error -32602: Input validation error: Invalid arguments for tool {tool}: {why} at {at}"
    ))
}

/// What a value is called in a validation error, as zod calls it.
fn kind_of(value: Option<&Value>) -> &'static str {
    match value {
        None => "undefined",
        Some(Value::Null) => "null",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::String(_)) => "string",
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
    }
}

/// The string argument `key`, or the answer saying it is missing.
fn string_argument<'a>(
    tool: &str,
    arguments: &'a JsonObject,
    key: &str,
) -> Result<&'a str, Refused> {
    let value = arguments.get(key);
    value.and_then(Value::as_str).ok_or_else(|| {
        invalid_arguments(
            tool,
            &format!(
                "Invalid input: expected string, received {}",
                kind_of(value)
            ),
            key,
        )
    })
}

/// Answer the call of tool `name` with `arguments`, as `caller`.
fn call(
    library: &mut Library,
    caller: &Caller,
    name: &str,
    arguments: &JsonObject,
) -> Result<CallToolResult, ErrorData> {
    let languages = library
        .user(&caller.user_id)
        .map(|user| user.reading_languages())
        .unwrap_or_default();
    let answered = match name {
        "search" => string_argument(name, arguments, "query")
            .and_then(|query| search(library, &languages, query)),
        "get_document" | "get_transcription" | "get_original" => {
            string_argument(name, arguments, "hash").and_then(|hash| {
                let document = document_at(library, hash)?;
                Ok(match name {
                    "get_document" => answer(&document_out(library, document, &languages)),
                    "get_transcription" => transcription_out(library, document),
                    _ => original_out(library, document, &caller.issuer),
                })
            })
        }
        "list_documents" => list_documents(library, &languages, arguments),
        "list_entities" => Ok(list_entities(library, caller)),
        "get_entity" => get_entity(library, caller, &languages, arguments),
        _ => Err(refusal(format!("MCP error -32602: Tool {name} not found"))),
    };
    Ok(answered.unwrap_or_else(CallToolResult::from))
}

/// A Sender or Receiver as an agent is given one: a part left blank is null.
fn party_out(party: Option<&Party>) -> Value {
    let blank_as_null = |s: &str| if s.is_empty() { Value::Null } else { s.into() };
    match party {
        Some(p) => json!({
            "organization": blank_as_null(&p.organization),
            "person": blank_as_null(&p.person),
        }),
        None => Value::Null,
    }
}

/// A Document's title as a user reading in `languages` is shown it, until it is read null.
fn title(document: &Document, languages: &[String]) -> Value {
    document
        .shown_text(languages)
        .map_or(Value::Null, |t| t.title.clone().into())
}

/// A Document in brief, as an agent is given one in a list.
fn brief(document: &Document, languages: &[String]) -> Value {
    json!({
        "hash": document.hash,
        "title": title(document, languages),
        "date": document.date(),
    })
}

fn search(
    library: &mut Library,
    languages: &[String],
    query: &str,
) -> Result<CallToolResult, Refused> {
    let hits = library
        .search(query)
        .map_err(|e| refusal(format!("MCP error -32603: {e}")))?;
    let results: Vec<Value> = hits
        .into_iter()
        .filter_map(|hit| {
            let document = library.document(&hit.hash)?;
            let mut result = brief(document, languages);
            result["sender"] = party_out(document.file.sender.as_ref());
            result["receiver"] = party_out(document.file.receiver.as_ref());
            result["snippet"] = hit.snippet.map_or(Value::Null, |s| s.text.into());
            Some(result)
        })
        .collect();
    Ok(answer(&json!({ "results": results })))
}

/// The one Document `reference` names, or what to tell the agent when it
/// names none.
fn document_at<'a>(library: &'a Library, reference: &str) -> Result<&'a Document, Refused> {
    let asked = reference.trim().to_lowercase();
    let matches = if asked.is_empty() {
        Vec::new()
    } else {
        library.find_documents_by_prefix(&asked)
    };
    match matches.as_slice() {
        [only] => Ok(only),
        [] => Err(refusal(format!(
            "No document has the hash \"{reference}\". Search or list_documents gives each document's hash."
        ))),
        many => Err(refusal(format!(
            "\"{reference}\" is the start of {} documents' hashes; give more of it.",
            many.len()
        ))),
    }
}

/// Whether a Transcription is known to be complete: false when any of it was
/// cut off or is missing, null when that was never recorded.
fn is_complete(document: &Document) -> Value {
    document
        .file
        .transcription
        .as_ref()
        .and_then(|t| t.truncated)
        .map_or(Value::Null, |truncated| (!truncated).into())
}

/// A Document with its whole Enrichment, and what is known of its
/// Transcription, as `get_document` gives it.
fn document_out(library: &Library, document: &Document, languages: &[String]) -> Value {
    let f = &document.file;
    let shown = document.shown_text(languages);
    let texts: Map<String, Value> = languages
        .iter()
        .filter_map(|code| {
            let text = f.texts.get(code).filter(|t| !t.title.is_empty())?;
            let summary = Some(&text.summary).filter(|s| !s.is_empty());
            Some((
                code.clone(),
                json!({ "title": text.title, "summary": summary }),
            ))
        })
        .collect();
    let involved: Vec<Value> = library
        .involved_in(&document.hash)
        .into_iter()
        .map(|e| {
            json!({
                "kind": e.kind.as_str(),
                "name": e.display_name,
                "roles": e.roles.iter().map(|r| r.as_str()).collect::<Vec<_>>(),
                "actingFor": e.affiliations.iter().map(|o| o.display_name.as_str()).collect::<Vec<_>>(),
            })
        })
        .collect();
    let enrichment = f.enrichment.as_ref();
    let model = document.read_by();
    let address = enrichment.and_then(|e| e.base_url.as_deref());
    let at = enrichment.and_then(|e| e.enriched_at.as_deref());
    let read_by = if model.is_some() || address.is_some() || at.is_some() {
        json!({ "model": model, "address": address, "at": at })
    } else {
        Value::Null
    };
    let transcription =
        std::fs::metadata(files::transcription_path(library.root(), &document.hash)).ok();
    json!({
        "hash": document.hash,
        "filename": f.filename,
        "mediaType": f.mime,
        "unread": document.file.status.is_unread(),
        "title": shown.map(|t| t.title.as_str()),
        "summary": shown.map(|t| t.summary.as_str()).filter(|s| !s.is_empty()),
        "texts": texts,
        "languages": f.languages.clone().unwrap_or_default(),
        "date": document.date(),
        "readDate": f.date,
        "dateSetByOwner": f.owner.is_some(),
        "sender": party_out(f.sender.as_ref()),
        "receiver": party_out(f.receiver.as_ref()),
        "keywords": f.keywords.clone().unwrap_or_default(),
        "involved": involved,
        "readBy": read_by,
        "transcription": {
            "exists": transcription.is_some(),
            "empty": transcription.as_ref().map(|t| t.len() == 0),
            "complete": if transcription.is_some() { is_complete(document) } else { Value::Null },
        },
    })
}

fn transcription_out(library: &Library, document: &Document) -> CallToolResult {
    let text = std::fs::read(files::transcription_path(library.root(), &document.hash))
        .ok()
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned());
    let complete = match text {
        Some(_) => is_complete(document),
        None => Value::Null,
    };
    let note = match text.as_deref() {
        None => Some(
            "This document has no transcription yet, which doesn't mean it has no text. The original, from get_original, shows what it says.",
        ),
        Some("") => Some("This document was read, and has no text in it."),
        Some(_) if complete == Value::Bool(false) => Some(
            "This transcription is incomplete: part of the document's text is missing from it. The original, from get_original, has the rest.",
        ),
        Some(_) => None,
    };
    let mut answered =
        answer(&json!({ "hash": document.hash, "text": text, "complete": complete }));
    if let Some(note) = note {
        answered.content.push(ContentBlock::text(note));
    }
    answered
}

/// A Document's Original, as MCP carries a file: an image as an image, which
/// a model can look at, and anything else as an embedded file at the address
/// Zayla serves it from.
fn original_out(library: &Library, document: &Document, issuer: &str) -> CallToolResult {
    let bytes = match std::fs::read(library.original_path(document)) {
        Ok(bytes) => bytes,
        Err(e) => return refusal(format!("MCP error -32603: {e}")).into(),
    };
    let data = STANDARD.encode(bytes);
    let mime = &document.file.mime;
    let content = if mime.starts_with("image/") {
        ContentBlock::image(data, mime.clone())
    } else {
        ContentBlock::resource(
            ResourceContents::blob(
                data,
                format!("{issuer}/api/documents/{}/original", document.hash),
            )
            .with_mime_type(mime.clone()),
        )
    };
    CallToolResult::success(vec![content])
}

/// The day argument `key`, if given, or the answer saying it isn't a day.
fn day_argument<'a>(arguments: &'a JsonObject, key: &str) -> Result<Option<&'a str>, Refused> {
    match arguments.get(key) {
        None => Ok(None),
        Some(Value::String(day)) if is_calendar_date(day) => Ok(Some(day)),
        Some(Value::String(_)) => Err(invalid_arguments(
            "list_documents",
            "a day written yyyy-mm-dd, such as 2024-03-01",
            key,
        )),
        other => Err(invalid_arguments(
            "list_documents",
            &format!(
                "Invalid input: expected string, received {}",
                kind_of(other)
            ),
            key,
        )),
    }
}

/// Documents newest first by their own date, as the gallery's Newest sorts
/// them: an undated one last, since an unknown date is not an old one. Given
/// a range, only the Documents dated within it, both ends included.
fn list_documents(
    library: &Library,
    languages: &[String],
    arguments: &JsonObject,
) -> Result<CallToolResult, Refused> {
    let from = day_argument(arguments, "from")?;
    let to = day_argument(arguments, "to")?;
    let ranged = from.is_some() || to.is_some();
    let mut within: Vec<&Document> = library
        .list_documents()
        .into_iter()
        .filter(|d| {
            !ranged
                || d.date().is_some_and(|date| {
                    from.is_none_or(|from| date >= from) && to.is_none_or(|to| date <= to)
                })
        })
        .collect();
    within.sort_by(|a, b| newest_first(a, b));
    let documents: Vec<Value> = within
        .into_iter()
        .map(|d| {
            json!({
                "hash": d.hash,
                "title": title(d, languages),
                "date": d.date(),
                "sender": party_out(d.file.sender.as_ref()),
                "receiver": party_out(d.file.receiver.as_ref()),
                "unread": d.file.status.is_unread(),
            })
        })
        .collect();
    Ok(answer(&json!({ "documents": documents })))
}

fn list_entities(library: &Library, caller: &Caller) -> CallToolResult {
    let me = library.marked_as_me(&caller.user_id);
    let entities: Vec<Value> = library
        .list_entities()
        .into_iter()
        .map(|e| {
            json!({
                "id": e.id,
                "kind": e.kind.as_str(),
                "name": e.display_name,
                "documents": e.documents,
                "me": Some(e.id) == me,
            })
        })
        .collect();
    answer(&json!({ "entities": entities }))
}

/// Newest first, then the undated, each in hash order among equals.
fn newest_brief_first(a: &Value, b: &Value) -> Ordering {
    let (x, y) = (a["date"].as_str(), b["date"].as_str());
    let by_date = match (x, y) {
        (Some(x), Some(y)) => y.cmp(x),
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (None, None) => Ordering::Equal,
    };
    by_date.then_with(|| a["hash"].as_str().cmp(&b["hash"].as_str()))
}

fn get_entity(
    library: &Library,
    caller: &Caller,
    languages: &[String],
    arguments: &JsonObject,
) -> Result<CallToolResult, Refused> {
    let value = arguments.get("id");
    let id = value
        .and_then(Value::as_f64)
        .filter(|n| n.fract() == 0.0)
        .ok_or_else(|| {
            invalid_arguments(
                "get_entity",
                &format!(
                    "Invalid input: expected number, received {}",
                    kind_of(value)
                ),
                "id",
            )
        })?;
    let found = (id >= 0.0)
        .then(|| library.entity_detail(id as u64))
        .flatten();
    let Some(found) = found else {
        let error = json!({ "error": format!("no person or organization with id {}", id as i64) });
        return Err(refusal(error.to_string()));
    };
    let me = library.marked_as_me(&caller.user_id);
    let documents: Map<String, Value> = found
        .documents_by_role
        .iter()
        .map(|(role, hashes)| {
            let mut briefs: Vec<Value> = hashes
                .iter()
                .filter_map(|hash| library.document(hash).map(|d| brief(d, languages)))
                .collect();
            briefs.sort_by(newest_brief_first);
            (role.as_str().to_owned(), Value::Array(briefs))
        })
        .collect();
    let listing = &found.listing;
    Ok(answer(&json!({
        "id": listing.id,
        "kind": listing.kind.as_str(),
        "name": listing.display_name,
        "me": Some(listing.id) == me,
        "variants": found.variants,
        "documents": documents,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bearer_token_is_read_only_from_its_one_form() {
        let with = |value: &str| {
            let mut headers = HeaderMap::new();
            headers.insert(header::AUTHORIZATION, HeaderValue::from_str(value).unwrap());
            bearer_token(&headers).map(str::to_owned)
        };
        assert_eq!(with("Bearer abc"), Some("abc".into()));
        assert_eq!(with("bearer   abc"), Some("abc".into()));
        assert_eq!(with("Bearer abc def"), None);
        assert_eq!(with("Basic abc"), None);
        assert_eq!(with("Bearer "), None);
    }
}
