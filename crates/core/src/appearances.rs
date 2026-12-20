//! How a Document's Enrichment becomes Appearances: the names it names, each
//! with the part it played and, where the Document says so, the Organization a
//! Person acted for. Nothing here needs a Library: it is the name problem on
//! its own, what the Appearances of a reading are, when two spellings are one
//! name, and when two spellings look like one name.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::LazyLock;

use regex::Regex;
use unicode_normalization::UnicodeNormalization;

use crate::files::document::Party;

/// What kind of thing a name names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum EntityKind {
    Person,
    Organization,
}

impl EntityKind {
    pub fn as_str(self) -> &'static str {
        match self {
            EntityKind::Person => "person",
            EntityKind::Organization => "organization",
        }
    }

    /// The kind as it reads in prose, article and all.
    pub fn with_article(self) -> &'static str {
        match self {
            EntityKind::Person => "a person",
            EntityKind::Organization => "an organization",
        }
    }
}

impl fmt::Display for EntityKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The part a name played in a Document, in order of prominence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Role {
    Sender,
    Receiver,
    Mentioned,
}

impl Role {
    /// The roles in their canonical order: the parties first, then the names merely named.
    pub const ALL: [Role; 3] = [Role::Sender, Role::Receiver, Role::Mentioned];

    pub fn as_str(self) -> &'static str {
        match self {
            Role::Sender => "sender",
            Role::Receiver => "receiver",
            Role::Mentioned => "mentioned",
        }
    }
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One Appearance as read out of an Enrichment, before it is resolved to an
/// entity: a name rather than an id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DerivedAppearance {
    pub kind: EntityKind,
    /// The name as the Document wrote it, whitespace tidied but not rewritten.
    pub name: String,
    pub role: Role,
    /// For a Person, the Organization they acted for here.
    pub affiliation: Option<String>,
}

/// Separators that mean "this field holds more than one name". A comma is not
/// one: it is how a surname comes first, and how a legal suffix is attached.
static SEPARATORS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\n;|/]+").unwrap());

/// Separators that only mean two names when the names are people: an
/// Organization may well be "Schmidt and Partners".
static PERSON_SEPARATORS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\s+(?:and|und|et|&)\s+").unwrap());

static NOT_LETTER_OR_NUMBER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[^\p{L}\p{N}]+").unwrap());

static WHITESPACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").unwrap());

/// What a model writes when a party is absent, matched exactly against the
/// normalized name.
const PLACEHOLDERS: &[&str] = &[
    "unknown",
    "unknown sender",
    "unknown recipient",
    "unbekannt",
    "absender unbekannt",
    "none",
    "null",
    "na",
    "n n",
    "nil",
    "not specified",
    "unspecified",
    "not given",
    "nicht angegeben",
    "keine angabe",
];

/// The form in which two spellings of one name are the same name: casefolded,
/// stripped of diacritics and punctuation, whitespace collapsed.
pub fn normalize_name(name: &str) -> String {
    let stripped: String = name
        .nfkd()
        .filter(|c| !('\u{300}'..='\u{36f}').contains(c))
        .collect();
    NOT_LETTER_OR_NUMBER
        .replace_all(&stripped.to_lowercase(), " ")
        .trim()
        .to_owned()
}

/// A string's length as JavaScript counts it, in UTF-16 code units.
pub(crate) fn js_length(s: &str) -> usize {
    s.encode_utf16().count()
}

/// Does one part of a name stand for another: the same word, or an initial the
/// other begins with?
fn stands_for(one: &str, other: &str) -> bool {
    if one == other {
        return true;
    }
    if js_length(one) == 1 {
        return other.starts_with(one);
    }
    if js_length(other) == 1 {
        return one.starts_with(other);
    }
    false
}

/// Do two spellings look like one name? They share at least one whole word,
/// and every other part of the shorter is answered for by a part of the longer
/// one, an initial standing for the part it begins. The shorter must have at
/// least two parts.
pub fn looks_like_same_name(a: &str, b: &str) -> bool {
    let left = normalize_name(a);
    let right = normalize_name(b);
    if left.is_empty() || right.is_empty() {
        return false;
    }
    if left == right {
        return true;
    }
    let one: Vec<&str> = left.split(' ').collect();
    let other: Vec<&str> = right.split(' ').collect();
    let (shorter, longer) = if one.len() <= other.len() {
        (one, other)
    } else {
        (other, one)
    };
    if shorter.len() < 2 {
        return false;
    }

    // Whole words first, so an initial can't take the pair's anchor.
    let mut anchored: HashSet<usize> = HashSet::new();
    let mut leftovers: Vec<&str> = Vec::new();
    for part in &shorter {
        let shared = if js_length(part) > 1 {
            longer
                .iter()
                .enumerate()
                .position(|(index, word)| word == part && !anchored.contains(&index))
        } else {
            None
        };
        match shared {
            Some(index) => {
                anchored.insert(index);
            }
            None => leftovers.push(part),
        }
    }
    if anchored.is_empty() {
        return false;
    }

    // Each leftover must claim a part of the longer one nothing else holds,
    // a claimed part giving way when its holder has another option.
    fn claim(
        leftover: usize,
        tried: &mut HashSet<usize>,
        claims: &mut HashMap<usize, usize>,
        leftovers: &[&str],
        longer: &[&str],
        anchored: &HashSet<usize>,
    ) -> bool {
        for (candidate, word) in longer.iter().enumerate() {
            if anchored.contains(&candidate) || tried.contains(&candidate) {
                continue;
            }
            if !stands_for(leftovers[leftover], word) {
                continue;
            }
            tried.insert(candidate);
            let held = claims.get(&candidate).copied();
            if held.is_none_or(|held| claim(held, tried, claims, leftovers, longer, anchored)) {
                claims.insert(candidate, leftover);
                return true;
            }
        }
        false
    }
    let mut claims = HashMap::new();
    (0..leftovers.len()).all(|leftover| {
        claim(
            leftover,
            &mut HashSet::new(),
            &mut claims,
            &leftovers,
            &longer,
            &anchored,
        )
    })
}

/// Collapse a name's whitespace without touching how it is spelled.
fn tidy(name: &str) -> String {
    WHITESPACE.replace_all(name.trim(), " ").into_owned()
}

/// Is this a name at all? Not a single character, and not a placeholder.
fn is_name(name: &str) -> bool {
    let normalized = normalize_name(name);
    js_length(&normalized) > 1 && !PLACEHOLDERS.contains(&normalized.as_str())
}

/// The names a party field holds: one ordinarily, more when a model crowded
/// several in, none for a placeholder. A Person field also parts on a
/// conjunction.
pub fn split_names(field: &str, kind: EntityKind) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut names = Vec::new();
    for part in SEPARATORS.split(field) {
        let parts: Vec<&str> = match kind {
            EntityKind::Person => PERSON_SEPARATORS.split(part).collect(),
            EntityKind::Organization => vec![part],
        };
        for name in parts.into_iter().map(tidy) {
            if is_name(&name) && seen.insert(normalize_name(&name)) {
                names.push(name);
            }
        }
    }
    names
}

/// The Appearances a reading yields: each party's Organizations and Persons in
/// that party's role, then the names merely named, as Mentioned. A Person is
/// affiliated to their party's Organization when it names exactly one; a name
/// already a party is not also Mentioned.
pub fn derive_appearances(
    sender: Option<&Party>,
    receiver: Option<&Party>,
    people: &[String],
) -> Vec<DerivedAppearance> {
    let mut out = Vec::new();
    let mut recorded = HashSet::new();
    let mut parties = HashSet::new();
    let mut add = |a: DerivedAppearance, out: &mut Vec<DerivedAppearance>| {
        if recorded.insert((a.kind, normalize_name(&a.name), a.role)) {
            out.push(a);
        }
    };
    for (role, party) in [(Role::Sender, sender), (Role::Receiver, receiver)] {
        let Some(party) = party else { continue };
        let organizations = split_names(&party.organization, EntityKind::Organization);
        for name in &organizations {
            add(
                DerivedAppearance {
                    kind: EntityKind::Organization,
                    name: name.clone(),
                    role,
                    affiliation: None,
                },
                &mut out,
            );
        }
        let affiliation = match organizations.as_slice() {
            [only] => Some(only.clone()),
            _ => None,
        };
        for name in split_names(&party.person, EntityKind::Person) {
            parties.insert(normalize_name(&name));
            add(
                DerivedAppearance {
                    kind: EntityKind::Person,
                    name,
                    role,
                    affiliation: affiliation.clone(),
                },
                &mut out,
            );
        }
    }
    for entry in people {
        for name in split_names(entry, EntityKind::Person) {
            if parties.contains(&normalize_name(&name)) {
                continue;
            }
            add(
                DerivedAppearance {
                    kind: EntityKind::Person,
                    name,
                    role: Role::Mentioned,
                    affiliation: None,
                },
                &mut out,
            );
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn party(organization: &str, person: &str) -> Party {
        Party {
            organization: organization.into(),
            person: person.into(),
        }
    }

    #[test]
    fn spellings_differing_in_case_punctuation_or_accents_normalize_alike() {
        assert_eq!(normalize_name("Jürgen  Müller."), "jurgen muller");
        assert_eq!(normalize_name("JURGEN MULLER"), "jurgen muller");
        assert_eq!(normalize_name("Okafor, Jordan"), "okafor jordan");
    }

    #[test]
    fn a_person_field_parts_on_conjunctions_and_drops_placeholders() {
        assert_eq!(
            split_names("Anna Berg and Carl Dahl", EntityKind::Person),
            ["Anna Berg", "Carl Dahl"]
        );
        assert_eq!(
            split_names("Schmidt & Partner", EntityKind::Organization),
            ["Schmidt & Partner"]
        );
        assert!(split_names("N/A", EntityKind::Person).is_empty());
        assert!(split_names("unknown", EntityKind::Person).is_empty());
        assert_eq!(
            split_names("Jo Lee; jo  lee", EntityKind::Person),
            ["Jo Lee"]
        );
    }

    #[test]
    fn a_reading_yields_parties_then_mentions_with_one_organization_as_affiliation() {
        let derived = derive_appearances(
            Some(&party("Stadt Porto", "M. Schmidt")),
            Some(&party("Acme; B Corp", "Jordan Okafor")),
            &["M. Schmidt".into(), "Jana Okafor".into()],
        );
        let summary: Vec<(&str, &str, Role, Option<&str>)> = derived
            .iter()
            .map(|a| {
                (
                    a.kind.as_str(),
                    a.name.as_str(),
                    a.role,
                    a.affiliation.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            summary,
            [
                ("organization", "Stadt Porto", Role::Sender, None),
                ("person", "M. Schmidt", Role::Sender, Some("Stadt Porto")),
                ("organization", "Acme", Role::Receiver, None),
                ("organization", "B Corp", Role::Receiver, None),
                ("person", "Jordan Okafor", Role::Receiver, None),
                ("person", "Jana Okafor", Role::Mentioned, None),
            ]
        );
    }

    #[test]
    fn look_alikes_share_a_word_and_answer_for_every_other_part() {
        assert!(looks_like_same_name("Jordan Okafor", "J. Okafor"));
        assert!(looks_like_same_name("Okafor, Jordan", "Jordan Okafor"));
        assert!(looks_like_same_name("A. M. Meier", "Anna Maria Meier"));
        assert!(!looks_like_same_name("Jordan Okafor", "Jana Okafor"));
        assert!(!looks_like_same_name("Okafor", "Jordan Okafor"));
        assert!(!looks_like_same_name("J. O.", "Jordan Okafor"));
        assert!(!looks_like_same_name("Jordan Okafor", "Ada Okafor"));
    }
}
