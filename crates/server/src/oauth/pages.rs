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

/// Text made safe to put in HTML, in text or in a quoted attribute.
fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            c => escaped.push(c),
        }
    }
    escaped
}

/// A page of its own, laid out like the not-found page: no palette, since the
/// tokens live in styles/tokens.css. `title` is escaped here; `body` is markup.
fn page(title: &str, body: &str) -> String {
    format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="color-scheme" content="light dark">
<title>{title} · Zayla</title>
<style>
  body {{ margin: 0; min-height: 100vh; display: grid; place-items: center;
         font-family: system-ui, sans-serif; line-height: 1.5; padding: 0 16px; }}
  main {{ max-width: 28rem; }}
  h1 {{ font-weight: 600; font-size: 22px; margin: 0 0 8px; }}
  p {{ font-size: 14px; margin: 0 0 16px; }}
  form {{ display: flex; gap: 8px; margin-top: 24px; }}
  button {{ font: inherit; font-size: 14px; padding: 6px 16px; }}
</style>
</head>
<body>
<main>
{body}
</main>
</body>
</html>
"#,
        title = escape(title),
    )
}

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
  <button type="submit" name="decision" value="allow">Allow</button>
  <button type="submit" name="decision" value="cancel">Cancel</button>
</form>"#
    );
    locked_down(StatusCode::OK, page(&format!("Connect {name}"), &body))
}

/// The answer to a request to connect that can't be sent back to the agent,
/// because it isn't known where to send it.
pub fn cannot_connect(why: &str) -> Response {
    let body = format!(
        "<h1>This app can't connect</h1>\n<p>{}</p>\n<p><a href=\"/\">Back to your documents</a></p>",
        escape(why)
    );
    locked_down(StatusCode::BAD_REQUEST, page("Can't connect", &body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_apps_name_is_only_ever_text() {
        assert_eq!(
            escape(r#"<img src=x onerror="alert('hi')"> & co"#),
            "&lt;img src=x onerror=&quot;alert(&#39;hi&#39;)&quot;&gt; &amp; co"
        );
    }
}
