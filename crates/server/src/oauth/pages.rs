//! The pages a person sees while an agent connects: the approval page, where
//! they say whether it may read their Library, and the page that says the
//! request itself was wrong. Server-rendered, because the agent sends them
//! here with nothing but an address.
//!
//! What the agent calls itself is the agent's to choose, so it is escaped
//! like anything else from outside, and the page names the domain it will be
//! sent back to beside it: a name can claim to be anyone, the domain can't.

use axum::http::{HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};

use crate::page::{escape, page};

/// A page that grants something, answered with `status`: never framed, so it
/// can't be clicked through from under another site, and never kept or
/// referred from.
fn locked_down(status: StatusCode, markup: String) -> Response {
    let headers: [(HeaderName, HeaderValue); 5] = [
        (
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/html; charset=utf-8"),
        ),
        (
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(
                "default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'",
            ),
        ),
        (header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY")),
        (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        (
            header::REFERRER_POLICY,
            HeaderValue::from_static("no-referrer"),
        ),
    ];
    (status, headers, markup).into_response()
}

/// Ask the signed-in user whether the agent `name`, which will be sent back
/// to `domain`, may read their Library. The form carries only the id of the
/// request held on the server, which is good for this one answer.
pub fn approval(name: &str, domain: &str, request_id: &str) -> Response {
    let (name_text, domain, request_id) = (escape(name), escape(domain), escape(request_id));
    let body = format!(
        r#"<h1>Allow {name_text} to read your library?</h1>
<p>{name_text} will be sent back to <strong>{domain}</strong>.</p>
<p>It will be able to search your documents and open them, including their full text and original files. Documents it opens are sent to its AI model; Zayla doesn't control what happens to them there. It can't add, change or delete anything.</p>
<form method="post" action="/oauth/authorize">
  <input type="hidden" name="request" value="{request_id}">
  <div class="actions">
    <button class="button" type="submit" name="decision" value="cancel">Cancel</button>
    <button class="button main" type="submit" name="decision" value="allow">Allow</button>
  </div>
</form>"#
    );
    locked_down(StatusCode::OK, page(&format!("Connect {name}"), &body))
}

/// The answer to a request to connect that can't be sent back to the agent,
/// because it isn't known where to send it.
pub fn cannot_connect(why: &str) -> Response {
    let body = format!(
        "<h1>This app can't connect</h1>\n<p>{}</p>\n<div class=\"actions\"><a class=\"button main\" href=\"/\">Back to your documents</a></div>",
        escape(why)
    );
    locked_down(StatusCode::BAD_REQUEST, page("Can't connect", &body))
}
