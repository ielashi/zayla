//! The pages the server draws itself, because whoever needs them has only an
//! address: the not-found page, and those a person sees while an agent
//! connects (`oauth/pages.rs`). They stand alone, with no script and nothing
//! to fetch, so what they look like travels inside them.

/// The application's own palette and type, so the two can't drift apart.
const TOKENS: &str = include_str!("../../../styles/tokens.css");

/// A card on the page's ground, as the sign-in page is.
const STYLES: &str = include_str!("page.css");

/// Text made safe to put in HTML, in text or in a quoted attribute.
pub fn escape(text: &str) -> String {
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

/// A whole page. `title` is escaped here; `body` is markup.
pub fn page(title: &str, body: &str) -> String {
    format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="color-scheme" content="light dark">
<title>{title} · Zayla</title>
<style>
{TOKENS}
{STYLES}
</style>
</head>
<body>
<main>
<p class="brand">Zayla</p>
{body}
</main>
</body>
</html>
"#,
        title = escape(title),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_only_ever_text() {
        assert_eq!(
            escape(r#"<img src=x onerror="alert('hi')"> & co"#),
            "&lt;img src=x onerror=&quot;alert(&#39;hi&#39;)&quot;&gt; &amp; co"
        );
    }

    #[test]
    fn a_page_carries_the_palette_of_both_schemes_and_fetches_nothing() {
        let page = page("Not found", "<h1>Nothing here</h1>");
        assert!(page.contains("--accent:"));
        assert!(page.contains("@media (prefers-color-scheme: dark)"));
        for fetched in ["<script", "<link", "@import", "src="] {
            assert!(!page.contains(fetched), "{fetched}");
        }
    }

    #[test]
    fn the_styles_name_no_colour_of_their_own() {
        assert!(!STYLES.contains('#') && !STYLES.contains("rgb"));
    }
}
