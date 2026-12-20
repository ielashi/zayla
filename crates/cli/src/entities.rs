//! Persons and Organizations: `entities`, `merge` and `unmerge`.

use zayla_core::Library;
use zayla_core::appearances::EntityKind;
use zayla_core::entities::{DuplicateSuggestion, EntityListing, suggest_duplicates};
use zayla_core::naming::EntityRef;

use crate::text::{pad_end, pad_start, widest};
use crate::{Failure, open, usage_failure};

/// `zayla entities`: the Persons and Organizations, and the names that look alike.
pub fn list() -> Result<(), Failure> {
    let library = open::to_read()?;
    let listed = library.list_entities();
    if listed.is_empty() {
        println!("(no persons or organizations yet — enrich some documents first)");
        return Ok(());
    }
    let of = |kind: EntityKind| -> Vec<&EntityListing> {
        listed.iter().filter(|e| e.kind == kind).collect()
    };
    print_entities("ORGANIZATIONS", &of(EntityKind::Organization));
    print_entities("PEOPLE", &of(EntityKind::Person));
    print_duplicates(&suggest_duplicates(&listed));
    Ok(())
}

/// One section of the listing: the id `merge` and `unmerge` take, how many
/// Documents each appears in, its roles, the Organizations a Person appeared
/// for and the names merged into it, padded so the columns line up.
fn print_entities(heading: &str, entities: &[&EntityListing]) {
    println!("\n{heading}");
    if entities.is_empty() {
        println!("  (none)");
        return;
    }
    let ids = entities
        .iter()
        .map(|e| e.id.to_string().len())
        .max()
        .unwrap_or(0);
    let width = widest(entities.iter().map(|e| e.display_name.as_str()));
    for e in entities {
        let roles: Vec<&str> = e.roles.iter().map(|r| r.as_str()).collect();
        let affiliations = if e.affiliations.is_empty() {
            String::new()
        } else {
            let names: Vec<&str> = e
                .affiliations
                .iter()
                .map(|a| a.display_name.as_str())
                .collect();
            format!("  (for {})", names.join(", "))
        };
        let merged = if e.merged_names.is_empty() {
            String::new()
        } else {
            let names: Vec<String> = e
                .merged_names
                .iter()
                .map(|m| label(m.id, &m.display_name))
                .collect();
            format!("  (merged {})", names.join(", "))
        };
        println!(
            "{}  {}  {}  {}{affiliations}{merged}",
            pad_start(&e.documents.to_string(), 4),
            pad_end(&format!("#{}", e.id), ids + 1),
            pad_end(&e.display_name, width),
            roles.join(", ")
        );
    }
}

/// The pairs that look like one name, each with its count of Documents.
/// Nothing is merged: the closing note says so, and names the command that
/// answers one.
fn print_duplicates(suggestions: &[DuplicateSuggestion]) {
    println!("\nSUSPECTED DUPLICATES");
    if suggestions.is_empty() {
        println!("  (none)");
        return;
    }
    let counted = |e: &EntityListing| format!("{} ({})", e.display_name, e.documents);
    let firsts: Vec<String> = suggestions
        .iter()
        .map(|s| counted(&s.entities[0]))
        .collect();
    let width = widest(firsts.iter().map(String::as_str));
    for (s, first) in suggestions.iter().zip(&firsts) {
        println!(
            "  {}  {}  ↔  {}",
            pad_end(s.kind.as_str(), 12),
            pad_end(first, width),
            counted(&s.entities[1])
        );
    }
    println!("\n  Nothing has been merged: these are questions, not changes.");
    println!("  Answer one with: zayla merge <a> <b>");
}

/// A Person or Organization as the merge commands report it.
fn label(id: u64, name: &str) -> String {
    format!("#{id} {name}")
}

/// "appears in 22 documents", counted once per Document.
fn appears(documents: usize) -> String {
    let plural = if documents == 1 { "" } else { "s" };
    format!("appears in {documents} document{plural}")
}

/// The one Person or Organization a reference names. A spelling two kinds of
/// name answer to, or an id that is nobody's, is reported rather than guessed at.
fn entity_named(library: &Library, reference: &str) -> Result<EntityRef, Failure> {
    let mut matches = library.find_entities(reference);
    match matches.len() {
        0 => Err(Failure(format!(
            "no person or organization matching: {reference}"
        ))),
        1 => Ok(matches.remove(0)),
        n => {
            let mut message = format!("'{reference}' names {n} of them — say which by its id:");
            for m in &matches {
                message.push_str(&format!(
                    "\n  #{}  {}  {}",
                    m.id,
                    pad_end(m.kind.as_str(), 12),
                    m.display_name
                ));
            }
            Err(Failure(message))
        }
    }
}

/// `zayla merge <a> <b> [--name N]`: say two names are one.
pub fn merge(args: &[String]) -> Result<(), Failure> {
    let mut refs: Vec<&str> = Vec::new();
    let mut display_name: Option<&str> = None;
    let mut given = args.iter();
    while let Some(arg) = given.next() {
        if arg == "--name" {
            display_name = given.next().map(String::as_str);
        } else if let Some(name) = arg.strip_prefix("--name=") {
            display_name = Some(name);
        } else if !arg.starts_with("--") {
            refs.push(arg);
        }
    }
    let [a, b, ..] = refs[..] else {
        return Err(usage_failure("merge needs two persons or organizations"));
    };
    let mut library = open::to_write("merge")?;
    let a = entity_named(&library, a)?.id;
    let b = entity_named(&library, b)?.id;
    let merged = library
        .merge_entities(a, b, display_name)
        .map_err(|e| Failure(e.to_string()))?;
    let survivor = &merged.survivor;
    println!(
        "merged    {}  into  {}",
        label(merged.absorbed_id, &merged.absorbed_name),
        label(survivor.id, &survivor.display_name)
    );
    println!(
        "  → {} {}",
        survivor.display_name,
        appears(survivor.documents)
    );
    Ok(())
}

/// `zayla unmerge <a>`: take a Merge back.
pub fn unmerge(args: &[String]) -> Result<(), Failure> {
    let reference = args
        .first()
        .ok_or_else(|| usage_failure("unmerge needs a person or organization"))?;
    let mut library = open::to_write("unmerge")?;
    let id = entity_named(&library, reference)?.id;
    let unmerged = library
        .unmerge_entity(id)
        .map_err(|e| Failure(e.to_string()))?;
    let (restored, survivor) = (&unmerged.restored, &unmerged.survivor);
    println!(
        "unmerged  {}  from  {}",
        label(restored.id, &restored.display_name),
        label(survivor.id, &survivor.display_name)
    );
    println!(
        "  → {} {}",
        restored.display_name,
        appears(restored.documents)
    );
    println!(
        "  → {} {}",
        survivor.display_name,
        appears(survivor.documents)
    );
    Ok(())
}
