//! `/api/setup`: claiming a Library with no user. Every route refuses once
//! the Library has a user, and refuses anything that doesn't carry the Setup
//! code this process printed at start, before it looks at anything else.

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::post;
use chrono::Utc;
use serde_json::{Value, json};
use zayla_core::auth::iso;
use zayla_core::auth::password::{self, PASSWORD_RULE};
use zayla_core::files::user::ProviderFile;
use zayla_core::setup::{self, SetupChoices, SetupError};

use crate::AppState;
use crate::session::session_cookie;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/setup/code", post(check_code))
        .route("/api/setup/models", post(models))
        .route("/api/setup", post(finish))
}

fn error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "error": message }))).into_response()
}

fn setup_closed() -> Response {
    error(StatusCode::FORBIDDEN, &SetupError::Closed.to_string())
}

/// A request body as Setup reads it: JSON, or nothing.
fn body_of(body: &Bytes) -> Value {
    serde_json::from_slice(body)
        .ok()
        .filter(|v: &Value| !v.is_null())
        .unwrap_or_else(|| json!({}))
}

/// Why this request may not go on with Setup, or None when it may: Setup is
/// over once anyone exists, and closed without the code.
fn refuse(state: &AppState, body: &Value) -> Option<Response> {
    if state.library().has_users() {
        return Some(setup_closed());
    }
    // Everyone was removed (`auth-reset`) after this process started with a
    // user, so it printed no code: only a restart prints one.
    let Some(code) = state.setup_code() else {
        return Some(error(
            StatusCode::FORBIDDEN,
            "restart the server, and it will print a Setup code",
        ));
    };
    let typed = body.get("code").and_then(Value::as_str);
    if !typed.is_some_and(|typed| setup::is_code(typed, code)) {
        return Some(error(
            StatusCode::FORBIDDEN,
            "that isn't the Setup code in the server's logs",
        ));
    }
    None
}

/// Check the code alone, so a wrong one is refused before anything else is asked.
async fn check_code(State(state): State<AppState>, body: Bytes) -> Response {
    if let Some(refused) = refuse(&state, &body_of(&body)) {
        return refused;
    }
    Json(json!({ "ok": true })).into_response()
}

/// "List models" for Setup's Provider step, which has no session yet: the
/// code stands in for one.
async fn models(State(state): State<AppState>, body: Bytes) -> Response {
    if let Some(refused) = refuse(&state, &body_of(&body)) {
        return refused;
    }
    // Listing a Provider's models comes with the Provider settings (#47).
    error(
        StatusCode::NOT_IMPLEMENTED,
        "listing models isn't in this backend yet",
    )
}

/// Finish: create the owner with a password, Reading languages and maybe a
/// Provider, all at once, and sign them in.
async fn finish(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let body = body_of(&body);
    if let Some(refused) = refuse(&state, &body) {
        return refused;
    }
    let Some(typed) = body
        .get("password")
        .and_then(Value::as_str)
        .filter(|p| password::is_acceptable(p))
        .map(str::to_owned)
    else {
        return error(StatusCode::BAD_REQUEST, PASSWORD_RULE);
    };
    let reading_languages = match reading_languages_from(body.get("languages")) {
        Ok(languages) => languages,
        Err(e) => return error(StatusCode::BAD_REQUEST, &e),
    };
    let provider = match provider_from(body.get("provider")) {
        Ok(provider) => provider,
        Err(e) => return error(StatusCode::BAD_REQUEST, &e),
    };
    let Ok(password_hash) = tokio::task::spawn_blocking(move || password::hash(&typed)).await
    else {
        return error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "hashing the password failed",
        );
    };
    let choices = SetupChoices {
        password_hash,
        reading_languages,
        provider,
    };
    let now = Utc::now();
    let mut library = state.library();
    // Checked again here, after hashing: two Setups racing are told apart.
    let owner = match library.complete_setup(choices, now) {
        Ok(owner) => owner,
        Err(SetupError::Closed) => return setup_closed(),
        Err(SetupError::Io(e)) => return error(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    };
    let token = match library.create_session(&owner.id, now) {
        Ok(token) => token,
        Err(e) => return error(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    };
    drop(library);
    (
        [(
            axum::http::header::SET_COOKIE,
            session_cookie(&headers, &token),
        )],
        Json(json!({
            "authenticated": true,
            "user": { "id": owner.id, "username": owner.file.username },
        })),
    )
        .into_response()
}

/// How many Reading languages one user keeps.
const MAX_READING_LANGUAGES: usize = 4;

/// Every ISO 639-1 language, by its code, as `src/languages.ts` lists them.
const LANGUAGE_CODES: &str = "AA AB AE AF AK AM AN AR AS AV AY AZ BA BE BG BI BM BN BO BR BS CA CE \
    CH CO CR CS CU CV CY DA DE DV DZ EE EL EN EO ES ET EU FA FF FI FJ FO FR FY GA GD GL GN GU GV HA \
    HE HI HO HR HT HU HY HZ IA ID IE IG II IK IO IS IT IU JA JV KA KG KI KJ KK KL KM KN KO KR KS KU \
    KV KW KY LA LB LG LI LN LO LT LU LV MG MH MI MK ML MN MR MS MT MY NA NB ND NE NG NL NN NO NR NV \
    NY OC OJ OM OR OS PA PI PL PS PT QU RM RN RO RU RW SA SC SD SE SG SI SK SL SM SN SO SQ SR SS ST \
    SU SV SW TA TE TG TH TI TK TL TN TO TR TS TT TW TY UG UK UR UZ VE VI VO WA WO XH YI YO ZA ZH ZU";

/// A list of Reading languages as asked for, or why it is not one: 1 to 4
/// ISO 639-1 codes, in order of preference, none twice.
fn reading_languages_from(value: Option<&Value>) -> Result<Vec<String>, String> {
    let Some(values) = value.and_then(Value::as_array).filter(|v| !v.is_empty()) else {
        return Err("choose at least one language".into());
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
        if code.len() != 2 || !LANGUAGE_CODES.split_whitespace().any(|c| c == code) {
            let shown = v.as_str().map_or_else(|| v.to_string(), str::to_owned);
            return Err(format!("not an ISO 639-1 language: {shown}"));
        }
        if languages.contains(&code) {
            return Err(format!("{code} is chosen twice"));
        }
        languages.push(code);
    }
    Ok(languages)
}

/// Where Zayla reaches OpenRouter: `OPENROUTER_BASE_URL`, or OpenRouter itself.
fn openrouter_address() -> String {
    std::env::var("OPENROUTER_BASE_URL")
        .ok()
        .filter(|a| !a.is_empty())
        .unwrap_or_else(|| "https://openrouter.ai/api/v1".into())
}

/// Whether an address is OpenRouter's, whatever its path or letter case.
fn is_openrouter_address(address: &str) -> bool {
    url::Url::parse(address)
        .ok()
        .and_then(|u| u.host_str().map(str::to_lowercase))
        .is_some_and(|host| host == "openrouter.ai" || host.ends_with(".openrouter.ai"))
}

/// The Provider a Setup body chose, None for none, or why it chose badly.
fn provider_from(value: Option<&Value>) -> Result<Option<ProviderFile>, String> {
    let Some(value) = value.filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let text = |name: &str| value.get(name).and_then(Value::as_str).map(str::trim);
    let kind = value.get("kind");
    let (kind, base_url, zero_retention) = if text("kind") == Some("openrouter") {
        let zero_retention = value.get("zeroRetention") != Some(&Value::Bool(false));
        ("openrouter", openrouter_address(), Some(zero_retention))
    } else if kind.is_some() && text("kind") != Some("custom") {
        return Err("a provider is either OpenRouter or Custom".into());
    } else {
        let base_url = text("baseUrl")
            .filter(|a| {
                url::Url::parse(a).is_ok_and(|u| u.scheme() == "http" || u.scheme() == "https")
            })
            .ok_or("a Custom provider needs an http(s) address")?;
        if is_openrouter_address(base_url) {
            return Err("that is OpenRouter's address: choose OpenRouter instead".into());
        }
        ("custom", base_url.to_owned(), None)
    };
    let model = text("model")
        .filter(|m| !m.is_empty())
        .ok_or("a provider needs a model")?;
    let api_key = text("apiKey").filter(|k| !k.is_empty()).map(str::to_owned);
    Ok(Some(ProviderFile {
        kind: Some(kind.into()),
        base_url,
        model: model.to_owned(),
        api_key,
        zero_retention,
        chosen_at: iso(Utc::now()),
    }))
}
