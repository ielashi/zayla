//! The frontend, built by `bun build` (see `build.rs`) and embedded in the
//! binary: the application shell at each destination's path, the bundle's
//! assets at theirs, and the not-found answers for everything else.

use axum::Router;
use axum::http::{StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use include_dir::{Dir, include_dir};

use crate::AppState;

static BUNDLE: Dir<'static> = include_dir!("$OUT_DIR/frontend");

/// The paths the application shell is served at, one per destination in
/// `src/routes.ts`.
const DESTINATION_PATHS: &[&str] = &["/", "/organizations", "/people"];

const HTML: &str = "text/html; charset=utf-8";

/// The application shell, as served at every destination.
pub fn shell() -> Response {
    let html = BUNDLE
        .get_file("index.html")
        .expect("the bundle has an index.html")
        .contents();
    ([(header::CONTENT_TYPE, HTML)], html).into_response()
}

pub fn routes() -> Router<AppState> {
    let mut router = Router::new();
    for path in DESTINATION_PATHS {
        router = router.route(path, get(|| async { shell() }));
    }
    for file in BUNDLE.files() {
        let Some(name) = file.path().to_str() else {
            continue;
        };
        if name == "index.html" {
            continue;
        }
        let mime = mime_guess::from_path(name)
            .first_or_octet_stream()
            .to_string();
        let contents = file.contents();
        router = router.route(
            &format!("/{name}"),
            get(move || async move { ([(header::CONTENT_TYPE, mime)], contents) }),
        );
    }
    router
}

/// The page a mistyped address gets. The application itself never renders a
/// not-found view, because it is only ever served at a registered path.
const NOT_FOUND_PAGE: &str = r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="color-scheme" content="light dark">
<title>Not found · Zayla</title>
<style>
  body { margin: 0; min-height: 100vh; display: grid; place-items: center;
         font-family: system-ui, sans-serif; line-height: 1.5; text-align: center; }
  h1 { font-weight: 600; font-size: 22px; margin: 0 0 8px; }
  p { font-size: 14px; margin: 0 0 20px; }
</style>
</head>
<body>
<main>
  <h1>There's nothing at this address</h1>
  <p>The address you asked for isn't part of your library.</p>
  <a href="/">Back to your documents</a>
</main>
</body>
</html>
"#;

/// Every address the app answers on is registered, so anything reaching here
/// is a genuine miss: `not found` under `/api/`, the not-found page elsewhere.
pub async fn not_found(uri: Uri) -> Response {
    if uri.path().starts_with("/api/") {
        return crate::not_found();
    }
    not_found_page()
}

/// The page a mistyped address gets.
pub fn not_found_page() -> Response {
    (
        StatusCode::NOT_FOUND,
        [(header::CONTENT_TYPE, HTML)],
        NOT_FOUND_PAGE,
    )
        .into_response()
}
