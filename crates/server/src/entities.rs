//! Persons and Organizations over HTTP: browsing them (`/api/entities`), one
//! entity's page, Merges (`/api/merges`), Me, and the shell at each entity's
//! address (`/people/{id}`, `/organizations/{id}`).

use axum::Router;
use axum::body::Bytes;
use axum::extract::{FromRequestParts, Path, State};
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{delete, get, post};
use serde_json::{Value, json};
use zayla_core::appearances::EntityKind;
use zayla_core::entities::{EntityListing, browse, suggest_duplicates};
use zayla_core::naming::{CountedName, NamingError};

use crate::frontend::{not_found_page, shell};
use crate::session::SignedIn;
use crate::{AppState, not_found};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/entities", get(list))
        .route("/api/entities/{id}", get(page))
        .route("/api/entities/{id}/me", post(mark_me))
        .route("/api/merges", post(merge))
        .route("/api/merges/{absorbed}", delete(unmerge))
        .route("/people/{id}", get(person_address))
        .route("/organizations/{id}", get(organization_address))
}

/// An entity id as an address writes it: no leading zero and no sign, so one
/// entity has one address.
fn entity_id(segment: &str) -> Option<u64> {
    let mut bytes = segment.bytes();
    let first = bytes.next()?;
    if !(b'1'..=b'9').contains(&first) || !bytes.all(|b| b.is_ascii_digit()) {
        return None;
    }
    segment.parse().ok()
}

fn api_entity(e: &EntityListing) -> Value {
    json!({ "id": e.id, "displayName": e.display_name, "documents": e.documents })
}

fn counted(e: &CountedName) -> Value {
    json!({ "id": e.id, "displayName": e.display_name, "documents": e.documents })
}

fn entity_path(e: &EntityListing) -> String {
    match e.kind {
        EntityKind::Person => format!("/people/{}", e.id),
        EntityKind::Organization => format!("/organizations/{}", e.id),
    }
}

/// A refusal is the request's fault (400, with its reason); anything else is
/// the Library failing to answer (500).
fn refused(e: NamingError) -> Response {
    let status = match e {
        NamingError::Refused(_) => StatusCode::BAD_REQUEST,
        NamingError::Failed(_) => StatusCode::INTERNAL_SERVER_ERROR,
    };
    (status, Json(json!({ "error": e.to_string() }))).into_response()
}

/// The lists, the shortcuts and the look-alikes, all off one listing, with
/// the asking user's Me.
async fn list(State(state): State<AppState>, SignedIn(user): SignedIn) -> Response {
    let library = state.library();
    let listed = library.list_entities();
    let me = library.marked_as_me(&user.id);
    drop(library);
    let view = browse(&listed, me);
    Json(json!({
        "organizations": view.organizations.iter().map(|(o, people)| {
            let mut entity = api_entity(o);
            entity["people"] = people.iter().map(api_entity).collect();
            entity
        }).collect::<Vec<_>>(),
        "people": view.people.iter().map(api_entity).collect::<Vec<_>>(),
        "shortcuts": view.shortcuts.iter().map(|e| {
            let mut entity = api_entity(e);
            entity["path"] = entity_path(e).into();
            entity
        }).collect::<Vec<_>>(),
        "duplicates": suggest_duplicates(&listed).iter().map(|d| json!({
            "kind": d.kind.as_str(),
            "entities": d.entities.iter().map(api_entity).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
        "me": me,
    }))
    .into_response()
}

/// One entity as its page shows it; a merged-away id answers with its survivor's.
async fn page(State(state): State<AppState>, _: SignedIn, Path(id): Path<String>) -> Response {
    let Some(id) = entity_id(&id) else {
        return not_found();
    };
    let Some(d) = state.library().entity_detail(id) else {
        return not_found();
    };
    let named = |list: &[zayla_core::entities::NamedEntity]| -> Vec<Value> {
        list.iter()
            .map(|n| json!({ "id": n.id, "displayName": n.display_name }))
            .collect()
    };
    let l = &d.listing;
    Json(json!({
        "id": l.id,
        "kind": l.kind.as_str(),
        "displayName": l.display_name,
        "documents": l.documents,
        "variants": d.variants,
        "affiliations": named(&l.affiliations),
        "mergedNames": named(&l.merged_names),
        "suspected": d.suspected.iter().map(api_entity).collect::<Vec<_>>(),
        "roles": d.documents_by_role.iter()
            .map(|(role, hashes)| json!({ "role": role.as_str(), "hashes": hashes }))
            .collect::<Vec<_>>(),
    }))
    .into_response()
}

/// An entity id a request body names: a whole number above zero.
fn body_entity_id(value: Option<&Value>) -> Option<u64> {
    let value = value?;
    // JSON's 2.0 is the integer 2, as JavaScript reads it.
    let id = value.as_u64().or_else(|| {
        value
            .as_f64()
            .filter(|n| n.fract() == 0.0 && *n >= 1.0 && *n < u64::MAX as f64)
            .map(|n| n as u64)
    })?;
    (id > 0).then_some(id)
}

/// Merge two names: `{ a, b, displayName? }`.
async fn merge(State(state): State<AppState>, _: SignedIn, body: Bytes) -> Response {
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let (Some(a), Some(b)) = (body_entity_id(body.get("a")), body_entity_id(body.get("b"))) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "a merge needs two persons or organizations, by id" })),
        )
            .into_response();
    };
    let display_name = body
        .get("displayName")
        .and_then(Value::as_str)
        .filter(|name| !name.trim().is_empty());
    let merged = state.library().merge_entities(a, b, display_name);
    match merged {
        Ok(m) => Json(json!({
            "survivor": counted(&m.survivor),
            "absorbed": { "id": m.absorbed_id, "displayName": m.absorbed_name },
        }))
        .into_response(),
        Err(e) => refused(e),
    }
}

/// Take one Merge back, named by the name it took in.
async fn unmerge(
    State(state): State<AppState>,
    _: SignedIn,
    Path(absorbed): Path<String>,
) -> Response {
    let Some(absorbed) = entity_id(&absorbed) else {
        return not_found();
    };
    let unmerged = state.library().unmerge_entity(absorbed);
    match unmerged {
        Ok(u) => Json(json!({
            "survivor": counted(&u.survivor),
            "restored": counted(&u.restored),
        }))
        .into_response(),
        Err(e) => refused(e),
    }
}

/// Mark this Person as the asking user's Me.
async fn mark_me(
    State(state): State<AppState>,
    SignedIn(user): SignedIn,
    Path(id): Path<String>,
) -> Response {
    let mut library = state.library();
    let Some(named) = entity_id(&id).and_then(|id| library.entity_by_id(id)) else {
        return not_found();
    };
    match library.mark_me(&user.id, named.id) {
        Ok(me) => Json(json!({ "me": me })).into_response(),
        Err(e) => refused(e),
    }
}

async fn person_address(state: State<AppState>, parts: Parts, id: Path<String>) -> Response {
    entity_address(state, parts, id, EntityKind::Person).await
}

async fn organization_address(state: State<AppState>, parts: Parts, id: Path<String>) -> Response {
    entity_address(state, parts, id, EntityKind::Organization).await
}

/// The shell at an entity's address, when it is one. Without a session every
/// well-formed address gets the shell, so no id can be probed.
async fn entity_address(
    State(state): State<AppState>,
    mut parts: Parts,
    Path(id): Path<String>,
    kind: EntityKind,
) -> Response {
    let Some(id) = entity_id(&id) else {
        return not_found_page();
    };
    let held = match SignedIn::from_request_parts(&mut parts, &state).await {
        Err(_) => true,
        Ok(_) => state
            .library()
            .entity_detail(id)
            .is_some_and(|d| d.listing.kind == kind),
    };
    if held { shell() } else { not_found_page() }
}
