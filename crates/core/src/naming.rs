//! Persons and Organizations (ADR 0002): the naming `naming.yaml` keeps, the
//! Appearances worked out from each Document's Enrichment and resolved through
//! it, the Merges that say two names are one, and which Person each user has
//! marked as Me. Appearances are kept nowhere: they are worked out again when
//! the Library opens and whenever a Document is read.
//!
//! What the naming means for browsing (the listing, an entity's page) is in
//! [`crate::entities`].

use std::cmp::Ordering;
use std::collections::HashMap;
use std::fmt;
use std::io;
use std::path::Path;

use indexmap::IndexMap;

use crate::appearances::{EntityKind, Role, derive_appearances, normalize_name, split_names};
use crate::files::document::DocumentFile;
use crate::files::naming::{EntityFile, MergeFile, NamingFile};
use crate::files::{self, UnreadableFile};
use crate::js_compat;
use crate::library::{Document, Library};

/// One Person or Organization: how it is shown, and every spelling it answers to.
#[derive(Debug, Clone, PartialEq)]
pub struct EntityRecord {
    pub id: u64,
    pub kind: EntityKind,
    pub display_name: String,
    /// In the order the Library learned them.
    pub variants: Vec<String>,
}

/// One Merge: `absorbed` answers to `survivor`, the entity named at the time.
#[derive(Debug, Clone, PartialEq)]
pub struct MergeRecord {
    pub absorbed: u64,
    pub survivor: u64,
    pub chosen_name: Option<String>,
    pub replaced_name: Option<String>,
    pub adopted_name: Option<String>,
}

/// The Library's naming in memory, every spelling indexed by kind and
/// normalized form.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Naming {
    pub next_id: u64,
    /// By id, in the order the Library met them.
    pub entities: IndexMap<u64, EntityRecord>,
    /// In the order they were made.
    pub merges: Vec<MergeRecord>,
    by_name: HashMap<String, u64>,
}

/// One Appearance once its names are resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Appearance {
    pub entity_id: u64,
    pub role: Role,
    pub affiliation_id: Option<u64>,
}

/// A name as one Document writes it, and the entity answering for it now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NameInDocument {
    pub name: String,
    pub kind: EntityKind,
    pub id: u64,
}

/// An entity as a command or request names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntityRef {
    pub id: u64,
    pub kind: EntityKind,
    pub display_name: String,
    /// The entity it was merged into, or none when it answers for itself.
    pub merged_into: Option<u64>,
}

/// An entity named, and counted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CountedName {
    pub id: u64,
    pub display_name: String,
    pub documents: usize,
}

/// What a Merge did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeOutcome {
    pub survivor: CountedName,
    /// The name it took in, with no count.
    pub absorbed_id: u64,
    pub absorbed_name: String,
}

/// What taking a Merge back did: the two names it leaves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnmergeOutcome {
    pub survivor: CountedName,
    pub restored: CountedName,
}

/// A statement about naming the Library won't make, or couldn't write.
#[derive(Debug)]
pub enum NamingError {
    /// Refused, with the reason the owner reads.
    Refused(String),
    /// The Library failed to keep it.
    Failed(io::Error),
}

impl fmt::Display for NamingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NamingError::Refused(why) => f.write_str(why),
            NamingError::Failed(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for NamingError {}

impl From<io::Error> for NamingError {
    fn from(e: io::Error) -> Self {
        NamingError::Failed(e)
    }
}

fn refused(why: String) -> NamingError {
    NamingError::Refused(why)
}

fn name_key(kind: EntityKind, name: &str) -> String {
    format!("{}\0{}", kind.as_str(), normalize_name(name))
}

/// SQLite's NOCASE: ASCII letters folded, everything else compared as is.
pub(crate) fn by_name_no_case(a: &str, b: &str) -> Ordering {
    js_compat::cmp(&a.to_ascii_lowercase(), &b.to_ascii_lowercase())
}

impl Naming {
    fn from_file(file: NamingFile) -> Naming {
        let mut naming = Naming::default();
        for (kind, list) in [
            (EntityKind::Person, file.people),
            (EntityKind::Organization, file.organizations),
        ] {
            for e in list {
                naming.entities.insert(
                    e.id,
                    EntityRecord {
                        id: e.id,
                        kind,
                        display_name: e.name,
                        variants: e.variants,
                    },
                );
            }
        }
        let highest = naming.entities.keys().copied().max().unwrap_or(0);
        // Never below an id already taken, whatever the file says.
        naming.next_id = file.next_id.max(highest + 1);
        naming.merges = file
            .merges
            .into_iter()
            .map(|m| MergeRecord {
                absorbed: m.absorbed,
                survivor: m.survivor,
                chosen_name: m.chosen_name,
                replaced_name: m.replaced_name,
                adopted_name: m.adopted_name,
            })
            .collect();
        for entity in naming.entities.values() {
            for variant in &entity.variants {
                // Two spellings that normalize alike are one: the first learned holds it.
                naming
                    .by_name
                    .entry(name_key(entity.kind, variant))
                    .or_insert(entity.id);
            }
        }
        naming
    }

    pub(crate) fn to_file(&self) -> NamingFile {
        let mut sorted: Vec<&EntityRecord> = self.entities.values().collect();
        sorted.sort_by_key(|e| e.id);
        let of = |kind: EntityKind| -> Vec<EntityFile> {
            sorted
                .iter()
                .filter(|e| e.kind == kind)
                .map(|e| EntityFile {
                    id: e.id,
                    name: e.display_name.clone(),
                    variants: e.variants.clone(),
                })
                .collect()
        };
        NamingFile {
            next_id: self.next_id,
            people: of(EntityKind::Person),
            organizations: of(EntityKind::Organization),
            merges: self
                .merges
                .iter()
                .map(|m| MergeFile {
                    absorbed: m.absorbed,
                    survivor: m.survivor,
                    chosen_name: m.chosen_name.clone(),
                    replaced_name: m.replaced_name.clone(),
                    adopted_name: m.adopted_name.clone(),
                })
                .collect(),
        }
    }

    /// The entity this spelling of a `kind` belongs to, if the Library has seen it.
    pub fn holder_of(&self, kind: EntityKind, name: &str) -> Option<u64> {
        self.by_name.get(&name_key(kind, name)).copied()
    }

    /// The entity a name belongs to, starting one when the spelling is unseen.
    /// Says whether it learned a spelling. A merged spelling resolves to the
    /// entity it was learned for, not the one answering for it now.
    fn resolve(&mut self, kind: EntityKind, name: &str) -> (u64, bool) {
        let key = name_key(kind, name);
        if let Some(&known) = self.by_name.get(&key) {
            return (known, false);
        }
        let id = self.next_id;
        self.next_id += 1;
        self.entities.insert(
            id,
            EntityRecord {
                id,
                kind,
                display_name: name.to_owned(),
                variants: vec![name.to_owned()],
            },
        );
        self.by_name.insert(key, id);
        (id, true)
    }

    /// One Document's Appearances, resolving its names and learning any unseen spelling.
    fn derive_for(&mut self, doc: &DocumentFile) -> (Vec<Appearance>, bool) {
        let mut learned = false;
        let mut appearances: Vec<Appearance> = Vec::new();
        let derived = derive_appearances(
            doc.sender.as_ref(),
            doc.receiver.as_ref(),
            doc.people.as_deref().unwrap_or_default(),
        );
        for a in derived {
            let (entity_id, l) = self.resolve(a.kind, &a.name);
            learned |= l;
            let affiliation_id = a.affiliation.map(|org| {
                let (id, l) = self.resolve(EntityKind::Organization, &org);
                learned |= l;
                id
            });
            // Two spellings of one name in one part are one Appearance; the
            // first one's affiliation stands.
            if appearances
                .iter()
                .any(|seen| seen.entity_id == entity_id && seen.role == a.role)
            {
                continue;
            }
            appearances.push(Appearance {
                entity_id,
                role: a.role,
                affiliation_id,
            });
        }
        (appearances, learned)
    }

    /// Every Document's Appearances, the Documents walked in the order they
    /// were added so a new spelling takes the same id on every handle.
    fn derive_all<'a>(
        &mut self,
        documents: impl Iterator<Item = &'a Document>,
    ) -> (IndexMap<String, Vec<Appearance>>, bool) {
        let mut docs: Vec<&Document> = documents.collect();
        docs.sort_by(|a, b| {
            js_compat::cmp(&a.file.added_at, &b.file.added_at)
                .then_with(|| js_compat::cmp(&a.hash, &b.hash))
        });
        let mut all = IndexMap::new();
        let mut learned = false;
        for doc in docs {
            let (appearances, l) = self.derive_for(&doc.file);
            learned |= l;
            if !appearances.is_empty() {
                all.insert(doc.hash.clone(), appearances);
            }
        }
        (all, learned)
    }

    /// Every entity paired with the one answering for it: itself, or the
    /// surviving name its Merges lead to. A Merge in a circle leaves those
    /// names out.
    pub fn answers_for(&self) -> IndexMap<u64, u64> {
        let mut absorbed_into: HashMap<u64, Vec<u64>> = HashMap::new();
        let mut absorbed = std::collections::HashSet::new();
        for m in &self.merges {
            absorbed.insert(m.absorbed);
            absorbed_into
                .entry(m.survivor)
                .or_default()
                .push(m.absorbed);
        }
        let mut out = IndexMap::new();
        let mut stack: Vec<(u64, u64)> = self
            .entities
            .keys()
            .filter(|id| !absorbed.contains(id))
            .map(|&id| (id, id))
            .collect();
        while let Some((id, survivor)) = stack.pop() {
            if out.contains_key(&id) || !self.entities.contains_key(&id) {
                continue;
            }
            out.insert(id, survivor);
            for &next in absorbed_into.get(&id).into_iter().flatten() {
                stack.push((next, survivor));
            }
        }
        out
    }

    /// Every name `doc` gives a party or a person, as it writes them, with the
    /// entity answering for each by `answers` ([`Naming::answers_for`]). A
    /// name nobody answers for is left out.
    pub fn names_in(
        &self,
        doc: &DocumentFile,
        answers: &IndexMap<u64, u64>,
    ) -> Vec<NameInDocument> {
        let parties = [&doc.sender, &doc.receiver].into_iter().flatten();
        let fields = parties
            .flat_map(|p| {
                [
                    (EntityKind::Organization, &p.organization),
                    (EntityKind::Person, &p.person),
                ]
            })
            .chain(
                doc.people
                    .iter()
                    .flatten()
                    .map(|name| (EntityKind::Person, name)),
            );
        let mut names: Vec<NameInDocument> = Vec::new();
        for (kind, field) in fields {
            for name in split_names(field, kind) {
                if names.iter().any(|n| n.kind == kind && n.name == name) {
                    continue;
                }
                let holder = self.holder_of(kind, &name);
                if let Some(&id) = holder.and_then(|id| answers.get(&id)) {
                    names.push(NameInDocument { name, kind, id });
                }
            }
        }
        names
    }

    fn entity(&self, id: u64) -> &EntityRecord {
        &self.entities[&id]
    }

    /// The entity with this id, as a request names it.
    pub fn entity_ref(&self, id: u64) -> Option<EntityRef> {
        let e = self.entities.get(&id)?;
        Some(EntityRef {
            id: e.id,
            kind: e.kind,
            display_name: e.display_name.clone(),
            merged_into: self
                .merges
                .iter()
                .find(|m| m.absorbed == id)
                .map(|m| m.survivor),
        })
    }

    /// Take the Merge at `at` out. Says whether that forgot the spelling it taught.
    fn take_back(&mut self, at: usize) -> bool {
        let merge = self.merges.remove(at);
        let (Some(chosen), Some(replaced)) = (&merge.chosen_name, &merge.replaced_name) else {
            return false;
        };
        let surviving = self
            .entities
            .get_mut(&merge.survivor)
            .expect("a Merge's survivor is an entity");
        let kind = surviving.kind;
        let mut undone = &surviving.display_name == chosen;
        if undone {
            surviving.display_name = replaced.clone();
        } else {
            // A later Merge renamed it again: that one puts back the name this one replaced.
            let holder =
                self.merges.iter_mut().rev().find(|m| {
                    m.survivor == merge.survivor && m.replaced_name.as_ref() == Some(chosen)
                });
            undone = holder.is_some();
            if let Some(holder) = holder {
                holder.replaced_name = Some(replaced.clone());
            }
        }
        match (&merge.adopted_name, undone) {
            (Some(adopted), true) => {
                self.forget_spelling(kind, adopted);
                true
            }
            _ => false,
        }
    }

    /// Forget one spelling, from whichever entity holds it.
    fn forget_spelling(&mut self, kind: EntityKind, name: &str) {
        let key = name_key(kind, name);
        let Some(holder) = self.by_name.remove(&key) else {
            return;
        };
        if let Some(e) = self.entities.get_mut(&holder) {
            e.variants.retain(|v| name_key(kind, v) != key);
        }
    }
}

/// The naming of the Library at `root`; empty when it has learned no name
/// yet. A naming.yaml that is there but can't be read stops the Library opening.
pub(crate) fn read_naming(root: &Path) -> Result<Naming, UnreadableFile> {
    let path = files::naming_path(root);
    if !path.exists() {
        return Ok(Naming::from_file(NamingFile::default()));
    }
    Ok(Naming::from_file(files::read_yaml::<NamingFile>(&path)?))
}

impl Library {
    /// The naming: every Person and Organization, and the Merges.
    pub fn naming(&self) -> &Naming {
        &self.naming
    }

    /// Each Document's Appearances, by hash.
    pub fn appearances(&self) -> &IndexMap<String, Vec<Appearance>> {
        &self.appearances
    }

    /// Change the naming on a copy, written to `naming.yaml` when `write`
    /// says so and only then made the Library's, so a failed write changes nothing.
    fn change_naming<T>(
        &mut self,
        change: impl FnOnce(&mut Naming, &Library) -> T,
        write: impl FnOnce(&T) -> bool,
    ) -> io::Result<T> {
        let mut next = self.naming.clone();
        let result = change(&mut next, self);
        if write(&result) {
            files::write_yaml(&files::naming_path(self.root()), &next.to_file())?;
        }
        self.naming = next;
        Ok(result)
    }

    /// Work out every Document's Appearances, as opening does. Only the writer
    /// writes a spelling learned doing so.
    pub(crate) fn derive_all_appearances(&mut self) -> io::Result<()> {
        let writer = self.is_writer();
        let (appearances, _) = self.change_naming(
            |next, library| next.derive_all(library.documents.values()),
            |(_, learned)| *learned && writer,
        )?;
        self.appearances = appearances;
        Ok(())
    }

    /// Record what a Document's reading says about who it involves, replacing
    /// what it had. The naming is written first when the reading taught it a
    /// spelling. Call it after a Document's Enrichment changes.
    pub fn record_appearances(&mut self, hash: &str) -> io::Result<()> {
        let Some(doc) = self.documents.get(hash).map(|d| d.file.clone()) else {
            return Ok(());
        };
        let (appearances, _) =
            self.change_naming(|next, _| next.derive_for(&doc), |(_, learned)| *learned)?;
        if appearances.is_empty() {
            self.appearances.shift_remove(hash);
        } else {
            self.appearances.insert(hash.to_owned(), appearances);
        }
        Ok(())
    }

    /// Forget a Document's Appearances, as it leaves the Library. Its naming stays.
    pub(crate) fn drop_appearances(&mut self, hash: &str) {
        self.appearances.shift_remove(hash);
    }

    /// The entity with this id, or none when the id is nobody's.
    pub fn entity_by_id(&self, id: u64) -> Option<EntityRef> {
        self.naming.entity_ref(id)
    }

    /// The entities a command-line reference names: an id (`#` allowed), or a
    /// spelling the Library has seen, which may name an Organization and a Person.
    pub fn find_entities(&self, reference: &str) -> Vec<EntityRef> {
        let asked = reference.strip_prefix('#').unwrap_or(reference);
        if !asked.is_empty() && asked.bytes().all(|b| b.is_ascii_digit()) {
            return asked
                .parse()
                .ok()
                .and_then(|id| self.entity_by_id(id))
                .into_iter()
                .collect();
        }
        [EntityKind::Organization, EntityKind::Person]
            .into_iter()
            .filter_map(|kind| self.naming.holder_of(kind, asked))
            .filter_map(|id| self.entity_by_id(id))
            .collect()
    }

    fn require_entity(&self, id: u64) -> Result<EntityRef, NamingError> {
        self.entity_by_id(id)
            .ok_or_else(|| refused(format!("no person or organization with id: {id}")))
    }

    fn survivor_of(&self, id: u64) -> Result<EntityRef, NamingError> {
        self.naming
            .answers_for()
            .get(&id)
            .and_then(|&s| self.entity_by_id(s))
            .ok_or_else(|| {
                NamingError::Failed(io::Error::other(format!(
                    "no surviving name answers for #{id}"
                )))
            })
    }

    /// The distinct Documents with an Appearance by one of these entities.
    fn documents_naming(&self, ids: &[u64]) -> usize {
        self.appearances
            .values()
            .filter(|list| list.iter().any(|a| ids.contains(&a.entity_id)))
            .count()
    }

    /// The distinct Documents an entity appears in, the names merged into it included.
    pub fn count_documents(&self, id: u64) -> usize {
        let answers = self.naming.answers_for();
        let Some(&survivor) = answers.get(&id) else {
            return 0;
        };
        let group: Vec<u64> = answers
            .iter()
            .filter(|&(_, &s)| s == survivor)
            .map(|(&member, _)| member)
            .collect();
        self.documents_naming(&group)
    }

    /// Say two names are one Person or one Organization. The name with the
    /// more Documents of its own survives (the one known longest when level),
    /// shown under `display_name` when the owner chose one.
    pub fn merge_entities(
        &mut self,
        a: u64,
        b: u64,
        display_name: Option<&str>,
    ) -> Result<MergeOutcome, NamingError> {
        let a = self.require_entity(a)?;
        let b = self.require_entity(b)?;
        if a.kind != b.kind {
            return Err(refused(format!(
                "cannot merge {} with {}: #{} {} is {}, #{} {} is {}",
                a.kind.with_article(),
                b.kind.with_article(),
                a.id,
                a.display_name,
                a.kind.with_article(),
                b.id,
                b.display_name,
                b.kind.with_article()
            )));
        }
        let (one, other) = (self.survivor_of(a.id)?, self.survivor_of(b.id)?);
        let (survivor, absorbed) = if one.id == other.id {
            (one, other)
        } else {
            let (own_one, own_other) = (
                self.documents_naming(&[one.id]),
                self.documents_naming(&[other.id]),
            );
            if own_one > own_other || (own_one == own_other && one.id < other.id) {
                (one, other)
            } else {
                (other, one)
            }
        };
        if survivor.id == absorbed.id {
            return Err(refused(format!(
                "#{} {} and #{} {} are already the same {}",
                a.id, a.display_name, b.id, b.display_name, a.kind
            )));
        }

        let chosen = display_name.map(str::trim).filter(|c| !c.is_empty());
        let adopted = match chosen {
            Some(name) => self.name_to_adopt(&survivor, &absorbed, name)?,
            None => None,
        };
        let merge = MergeRecord {
            absorbed: absorbed.id,
            survivor: survivor.id,
            chosen_name: chosen.map(str::to_owned),
            replaced_name: chosen.map(|_| survivor.display_name.clone()),
            adopted_name: adopted.clone(),
        };
        self.change_naming(
            |next, _| {
                next.merges.push(merge);
                let surviving = next
                    .entities
                    .get_mut(&survivor.id)
                    .expect("the survivor is an entity");
                if let Some(chosen) = chosen {
                    surviving.display_name = chosen.to_owned();
                }
                if let Some(adopted) = &adopted {
                    surviving.variants.push(adopted.clone());
                    next.by_name
                        .insert(name_key(survivor.kind, adopted), survivor.id);
                }
            },
            |_| true,
        )?;
        Ok(MergeOutcome {
            survivor: CountedName {
                id: survivor.id,
                display_name: chosen.map_or(survivor.display_name.clone(), str::to_owned),
                documents: self.count_documents(survivor.id),
            },
            absorbed_id: absorbed.id,
            absorbed_name: absorbed.display_name,
        })
    }

    /// The owner's chosen name as a spelling for the survivor to take in, or
    /// none when one of the two already answers to it. Refused when a third
    /// entity holds it.
    fn name_to_adopt(
        &self,
        survivor: &EntityRef,
        absorbed: &EntityRef,
        name: &str,
    ) -> Result<Option<String>, NamingError> {
        let held = self
            .naming
            .holder_of(survivor.kind, name)
            .and_then(|holder| self.naming.answers_for().get(&holder).copied());
        match held {
            None => Ok(Some(name.to_owned())),
            Some(held) if held == survivor.id || held == absorbed.id => Ok(None),
            Some(held) => Err(refused(format!(
                "the name \"{name}\" is already #{held} {}",
                self.naming.entity(held).display_name
            ))),
        }
    }

    /// Take one Merge back: the named entity answers for itself again, and the
    /// survivor is left as it stood before.
    pub fn unmerge_entity(&mut self, absorbed: u64) -> Result<UnmergeOutcome, NamingError> {
        let absorbed = self.require_entity(absorbed)?;
        let Some(at) = self
            .naming
            .merges
            .iter()
            .position(|m| m.absorbed == absorbed.id)
        else {
            return Err(refused(format!(
                "#{} {} is not merged into another {}",
                absorbed.id, absorbed.display_name, absorbed.kind
            )));
        };
        let survivor_id = self.naming.merges[at].survivor;
        let rederived = self.change_naming(
            |next, library| {
                // A Document that named the spelling the Merge taught resolves
                // again without it, as it would on the next open.
                next.take_back(at)
                    .then(|| next.derive_all(library.documents.values()).0)
            },
            |_| true,
        )?;
        if let Some(appearances) = rederived {
            self.appearances = appearances;
        }
        let survivor = self.require_entity(survivor_id)?;
        Ok(UnmergeOutcome {
            survivor: CountedName {
                id: survivor.id,
                display_name: survivor.display_name,
                documents: self.count_documents(survivor.id),
            },
            restored: CountedName {
                id: absorbed.id,
                display_name: absorbed.display_name,
                documents: self.count_documents(absorbed.id),
            },
        })
    }

    /// Mark a Person as Me, for one user, replacing their mark. Returns who
    /// answers for Me afterwards.
    pub fn mark_me(&mut self, user_id: &str, entity_id: u64) -> Result<u64, NamingError> {
        let marked = self.require_entity(entity_id)?;
        if marked.kind != EntityKind::Person {
            return Err(refused(format!(
                "#{} {} is {}, and only a person can be me",
                marked.id,
                marked.display_name,
                marked.kind.with_article()
            )));
        }
        let marked_at = js_compat::iso(chrono::Utc::now());
        self.change_user(user_id, |file| {
            file.me = Some(crate::files::user::Me {
                person: marked.id,
                marked_at,
            });
        })?;
        Ok(self.marked_as_me(user_id).unwrap_or(marked.id))
    }

    /// The Person this user marked as Me, under the name answering for them
    /// now; none when they marked nobody.
    pub fn marked_as_me(&self, user_id: &str) -> Option<u64> {
        let me = self.users.get(user_id)?.file.me.as_ref()?;
        self.naming.answers_for().get(&me.person).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::document::Party;

    fn library_with(readings: &[(&str, &str)]) -> (tempfile::TempDir, Library) {
        let dir = tempfile::tempdir().unwrap();
        for (n, (organization, person)) in readings.iter().enumerate() {
            let hash = format!("{n:064}");
            let file = DocumentFile {
                filename: format!("{n}.pdf"),
                added_at: format!("2026-01-0{}T00:00:00.000Z", n + 1),
                sender: Some(Party {
                    organization: (*organization).into(),
                    person: (*person).into(),
                }),
                ..DocumentFile::default()
            };
            files::write_yaml(&files::document_path(dir.path(), &hash), &file).unwrap();
        }
        let library = Library::open(dir.path(), Some("test")).unwrap();
        (dir, library)
    }

    fn id_of(library: &Library, kind: EntityKind, name: &str) -> u64 {
        library.naming().holder_of(kind, name).unwrap()
    }

    #[test]
    fn a_writer_learns_spellings_in_the_order_documents_were_added_and_keeps_them() {
        let (dir, library) = library_with(&[("Stadt Porto", "M. Schmidt"), ("Region Osaka", "")]);
        assert_eq!(id_of(&library, EntityKind::Organization, "Stadt Porto"), 1);
        assert_eq!(id_of(&library, EntityKind::Person, "m schmidt"), 2);
        assert_eq!(id_of(&library, EntityKind::Organization, "Region Osaka"), 3);
        drop(library);
        let written = std::fs::read_to_string(files::naming_path(dir.path())).unwrap();
        let reopened = Library::open(dir.path(), Some("test")).unwrap();
        assert_eq!(reopened.naming().next_id, 4);
        drop(reopened);
        assert_eq!(
            std::fs::read_to_string(files::naming_path(dir.path())).unwrap(),
            written
        );
    }

    #[test]
    fn a_merge_with_a_chosen_name_is_taken_back_to_both_names_as_they_stood() {
        let (_dir, mut library) = library_with(&[
            ("Acme Foundation", ""),
            ("Acme Foundation", ""),
            ("Acme Stiftung", ""),
        ]);
        let foundation = id_of(&library, EntityKind::Organization, "Acme Foundation");
        let stiftung = id_of(&library, EntityKind::Organization, "Acme Stiftung");

        let merged = library
            .merge_entities(stiftung, foundation, Some("  Acme "))
            .unwrap();
        assert_eq!(merged.survivor.id, foundation);
        assert_eq!(merged.survivor.display_name, "Acme");
        assert_eq!(merged.survivor.documents, 3);
        assert_eq!(
            library.find_entities("ACME")[0].id,
            foundation,
            "the chosen name is a spelling the survivor answers to"
        );

        let back = library.unmerge_entity(stiftung).unwrap();
        assert_eq!(back.survivor.display_name, "Acme Foundation");
        assert_eq!(back.survivor.documents, 2);
        assert_eq!(back.restored.documents, 1);
        assert!(library.find_entities("Acme").is_empty());
        assert!(library.naming().merges.is_empty());
    }

    #[test]
    fn merges_are_refused_with_the_reason() {
        let (_dir, mut library) = library_with(&[("Stadt Porto", "M. Schmidt"), ("Globex", "")]);
        let stadt = id_of(&library, EntityKind::Organization, "Stadt Porto");
        let schmidt = id_of(&library, EntityKind::Person, "M. Schmidt");
        let globex = id_of(&library, EntityKind::Organization, "Globex");
        let refusal = |r: Result<MergeOutcome, NamingError>| match r {
            Err(NamingError::Refused(why)) => why,
            other => panic!("not refused: {other:?}"),
        };
        assert_eq!(
            refusal(library.merge_entities(stadt, schmidt, None)),
            format!(
                "cannot merge an organization with a person: #{stadt} Stadt Porto is an organization, #{schmidt} M. Schmidt is a person"
            )
        );
        assert_eq!(
            refusal(library.merge_entities(stadt, 99, None)),
            "no person or organization with id: 99"
        );
        library.merge_entities(stadt, globex, None).unwrap();
        assert_eq!(
            refusal(library.merge_entities(globex, stadt, None)),
            format!("#{globex} Globex and #{stadt} Stadt Porto are already the same organization")
        );
    }
}
