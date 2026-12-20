//! Browsing Persons and Organizations: the listing of every name a Document
//! still involves, one entity's page, the look-alikes put to the owner, and
//! who one Document involves. Read off the naming and the Appearances
//! [`crate::naming`] keeps.

use indexmap::{IndexMap, IndexSet};

use crate::appearances::{EntityKind, Role, looks_like_same_name};
use crate::library::Library;
use crate::naming::{Appearance, by_name_no_case, js_cmp};

/// An entity named and identified.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedEntity {
    pub id: u64,
    pub display_name: String,
}

/// A Person or Organization with what the Library has seen it do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntityListing {
    pub id: u64,
    pub kind: EntityKind,
    pub display_name: String,
    /// Distinct Documents, each counted once whatever the part, the names
    /// merged into it included.
    pub documents: usize,
    /// The parts it played, in sender/receiver/mentioned order.
    pub roles: Vec<Role>,
    /// For a Person, the Organizations they appeared for, alphabetically.
    pub affiliations: Vec<NamedEntity>,
    /// The names merged into it, alphabetically.
    pub merged_names: Vec<NamedEntity>,
}

/// Everything one entity's page shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntityDetail {
    pub listing: EntityListing,
    /// Every spelling, those of the names merged in included: each name's
    /// first spelling, then those its Merges taught it.
    pub variants: Vec<String>,
    /// Its Documents by the most prominent part it played in each; a part
    /// never played is absent.
    pub documents_by_role: Vec<(Role, Vec<String>)>,
    /// The listed entities of its kind whose names look like its own.
    pub suspected: Vec<EntityListing>,
}

/// Two listed entities of one kind whose names look like one name, the one
/// listed first first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DuplicateSuggestion {
    pub kind: EntityKind,
    pub entities: [EntityListing; 2],
}

/// A Person or Organization one Document involves, and how.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Involvement {
    pub id: u64,
    pub kind: EntityKind,
    pub display_name: String,
    pub roles: Vec<Role>,
    pub affiliations: Vec<NamedEntity>,
}

/// What one entity was seen doing, under the name answering for it now.
#[derive(Default)]
struct Seen {
    documents: IndexSet<String>,
    roles: IndexSet<Role>,
    orgs: IndexSet<u64>,
}

impl Seen {
    fn roles(&self) -> Vec<Role> {
        Role::ALL
            .into_iter()
            .filter(|r| self.roles.contains(r))
            .collect()
    }
}

fn group_by_survivor<'a>(
    answers: &IndexMap<u64, u64>,
    appearances: impl Iterator<Item = (&'a String, &'a Vec<Appearance>)>,
) -> IndexMap<u64, Seen> {
    let mut groups: IndexMap<u64, Seen> = IndexMap::new();
    for (hash, list) in appearances {
        for a in list {
            let Some(&survivor) = answers.get(&a.entity_id) else {
                continue;
            };
            let group = groups.entry(survivor).or_default();
            group.documents.insert(hash.clone());
            group.roles.insert(a.role);
            if let Some(&org) = a.affiliation_id.and_then(|id| answers.get(&id)) {
                group.orgs.insert(org);
            }
        }
    }
    groups
}

impl Library {
    fn named(&self, id: u64) -> NamedEntity {
        NamedEntity {
            id,
            display_name: self.naming.entities[&id].display_name.clone(),
        }
    }

    fn affiliations_of(&self, orgs: &IndexSet<u64>) -> Vec<NamedEntity> {
        let mut named: Vec<NamedEntity> = orgs.iter().map(|&org| self.named(org)).collect();
        named.sort_by(|a, b| by_name_no_case(&a.display_name, &b.display_name));
        named
    }

    /// Every Person and Organization appearing in at least one Document, most
    /// Documents first, then by name. A merged name is listed only as one
    /// its survivor answers to.
    pub fn list_entities(&self) -> Vec<EntityListing> {
        let answers = self.naming.answers_for();
        let groups = group_by_survivor(&answers, self.appearances.iter());
        let mut merged: IndexMap<u64, Vec<NamedEntity>> = IndexMap::new();
        for (&id, &survivor) in &answers {
            if id != survivor {
                merged.entry(survivor).or_default().push(self.named(id));
            }
        }
        for names in merged.values_mut() {
            names.sort_by(|a, b| by_name_no_case(&a.display_name, &b.display_name));
        }
        let mut listed: Vec<EntityListing> = groups
            .iter()
            .map(|(&id, group)| {
                let e = &self.naming.entities[&id];
                EntityListing {
                    id,
                    kind: e.kind,
                    display_name: e.display_name.clone(),
                    documents: group.documents.len(),
                    roles: group.roles(),
                    affiliations: self.affiliations_of(&group.orgs),
                    merged_names: merged.get(&id).cloned().unwrap_or_default(),
                }
            })
            .collect();
        listed.sort_by(|a, b| {
            b.documents
                .cmp(&a.documents)
                .then_with(|| by_name_no_case(&a.display_name, &b.display_name))
        });
        listed
    }

    /// One entity's page, or none when the id has no page (nobody's, or a
    /// name with no Document left). A merged-away id answers with its survivor's page.
    pub fn entity_detail(&self, id: u64) -> Option<EntityDetail> {
        let listed = self.list_entities();
        let listing = listed
            .iter()
            .find(|e| e.id == id || e.merged_names.iter().any(|m| m.id == id))?
            .clone();
        let answers = self.naming.answers_for();
        let mut group: Vec<u64> = answers
            .iter()
            .filter(|&(_, &s)| s == listing.id)
            .map(|(&member, _)| member)
            .collect();
        group.sort_unstable();
        let spellings: Vec<&Vec<String>> = group
            .iter()
            .map(|member| &self.naming.entities[member].variants)
            .collect();
        let variants = spellings
            .iter()
            .flat_map(|own| own.iter().take(1))
            .chain(spellings.iter().flat_map(|own| own.iter().skip(1)))
            .cloned()
            .collect();

        let mut hashes: Vec<&String> = self.appearances.keys().collect();
        hashes.sort_by(|a, b| js_cmp(a, b));
        let mut filed_under: IndexMap<&String, Role> = IndexMap::new();
        for hash in hashes {
            for a in &self.appearances[hash] {
                if !group.contains(&a.entity_id) {
                    continue;
                }
                let role = filed_under.entry(hash).or_insert(a.role);
                if a.role < *role {
                    *role = a.role;
                }
            }
        }
        let documents_by_role = Role::ALL
            .into_iter()
            .map(|role| {
                let hashes: Vec<String> = filed_under
                    .iter()
                    .filter(|&(_, &played)| played == role)
                    .map(|(hash, _)| (*hash).clone())
                    .collect();
                (role, hashes)
            })
            .filter(|(_, hashes)| !hashes.is_empty())
            .collect();

        let suspected = listed
            .iter()
            .filter(|e| {
                e.id != listing.id
                    && e.kind == listing.kind
                    && looks_like_same_name(&e.display_name, &listing.display_name)
            })
            .cloned()
            .collect();
        Some(EntityDetail {
            listing,
            variants,
            documents_by_role,
            suspected,
        })
    }

    /// Everyone one Document involves, each under the name answering for them now.
    pub fn involved_in(&self, hash: &str) -> Vec<Involvement> {
        let answers = self.naming.answers_for();
        let Some((key, list)) = self.appearances.get_key_value(hash) else {
            return Vec::new();
        };
        group_by_survivor(&answers, std::iter::once((key, list)))
            .iter()
            .map(|(&id, group)| {
                let e = &self.naming.entities[&id];
                Involvement {
                    id,
                    kind: e.kind,
                    display_name: e.display_name.clone(),
                    roles: group.roles(),
                    affiliations: self.affiliations_of(&group.orgs),
                }
            })
            .collect()
    }
}

/// The most shortcuts browsing offers.
pub const SHORTCUT_LIMIT: usize = 5;

/// The Library's entities arranged for browsing: the Organizations with the
/// People who appeared for them, the People who appeared for none (headed by
/// the reader's Me), and shortcuts to the names with the most Documents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Browse {
    pub organizations: Vec<(EntityListing, Vec<EntityListing>)>,
    pub people: Vec<EntityListing>,
    pub shortcuts: Vec<EntityListing>,
}

/// JavaScript's `localeCompare` with `sensitivity: "base"`, near enough:
/// case and accents ignored.
pub fn locale_base_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    use unicode_normalization::UnicodeNormalization;
    use unicode_normalization::char::is_combining_mark;
    let fold = |s: &str| -> String {
        s.nfd()
            .filter(|c| !is_combining_mark(*c))
            .collect::<String>()
            .to_lowercase()
    };
    fold(a).cmp(&fold(b))
}

/// Arrange `listed` for browsing by a reader whose Me is `me`.
pub fn browse(listed: &[EntityListing], me: Option<u64>) -> Browse {
    let mut sorted = listed.to_vec();
    sorted.sort_by(|a, b| {
        b.documents
            .cmp(&a.documents)
            .then_with(|| locale_base_cmp(&a.display_name, &b.display_name))
    });
    let organizations: Vec<&EntityListing> = sorted
        .iter()
        .filter(|e| e.kind == EntityKind::Organization)
        .collect();
    let listable: Vec<u64> = organizations.iter().map(|o| o.id).collect();
    let people: Vec<&EntityListing> = sorted
        .iter()
        .filter(|e| e.kind == EntityKind::Person)
        .collect();
    let shown_under = |p: &EntityListing| -> Vec<u64> {
        p.affiliations
            .iter()
            .map(|a| a.id)
            .filter(|id| listable.contains(id))
            .collect()
    };
    let reader = people.iter().find(|p| Some(p.id) == me);
    Browse {
        organizations: organizations
            .iter()
            .map(|o| {
                let members = people
                    .iter()
                    .filter(|p| shown_under(p).contains(&o.id))
                    .map(|p| (*p).clone())
                    .collect();
                ((*o).clone(), members)
            })
            .collect(),
        people: reader
            .into_iter()
            .chain(
                people
                    .iter()
                    .filter(|p| Some(p.id) != me && shown_under(p).is_empty()),
            )
            .map(|p| (*p).clone())
            .collect(),
        shortcuts: sorted
            .iter()
            .filter(|e| e.documents > 0)
            .take(SHORTCUT_LIMIT)
            .cloned()
            .collect(),
    }
}

/// The pairs of listed entities whose names look like one name, in listing
/// order, within one kind. Put to the owner, never acted on.
pub fn suggest_duplicates(listed: &[EntityListing]) -> Vec<DuplicateSuggestion> {
    let mut out = Vec::new();
    for (index, one) in listed.iter().enumerate() {
        for other in &listed[index + 1..] {
            if one.kind == other.kind
                && looks_like_same_name(&one.display_name, &other.display_name)
            {
                out.push(DuplicateSuggestion {
                    kind: one.kind,
                    entities: [one.clone(), other.clone()],
                });
            }
        }
    }
    out
}
