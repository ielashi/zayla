//! `zayla enrich [<hash>] [--base-url U] [--model M] [--api-key K]`: read
//! Documents with a Provider. Reading is blocking HTTP, which is why the CLI
//! has no async runtime outside `serve`.

use zayla_core::enrichment::{Outcome, RunOverrides, provider_for};

use crate::text::reading_languages;
use crate::{Failure, open};

/// The hash named, if any, and the run's departures from the saved Provider.
fn parse(args: &[String]) -> (Option<String>, RunOverrides) {
    let mut run = RunOverrides::default();
    let mut hash = None;
    let mut given = args.iter();
    while let Some(arg) = given.next() {
        let flag = [
            ("--base-url", &mut run.base_url),
            ("--model", &mut run.model),
            ("--api-key", &mut run.api_key),
        ]
        .into_iter()
        .find_map(|(name, slot)| {
            if arg == name {
                Some((slot, None))
            } else {
                arg.strip_prefix(name)
                    .and_then(|r| r.strip_prefix('='))
                    .map(|value| (slot, Some(value.to_owned())))
            }
        });
        match flag {
            Some((slot, Some(value))) => *slot = Some(value),
            Some((slot, None)) => *slot = given.next().cloned(),
            None if !arg.starts_with("--") && hash.is_none() => hash = Some(arg.clone()),
            None => {}
        }
    }
    (hash, run)
}

pub fn run(args: &[String]) -> Result<(), Failure> {
    let (hash, overrides) = parse(args);
    let mut library = open::to_write("enrich")?;
    // The CLI runs as nobody in particular, so it reads with the only user's
    // Provider; with several, none of theirs is presumed.
    let users: Vec<_> = library.users().collect();
    let saved = match users.as_slice() {
        [only] => only.provider(),
        _ => None,
    };
    let several = users.len() > 1;
    let provider = provider_for(saved.as_ref(), &overrides).map_err(|e| {
        let hint = if several {
            "with several users, name one"
        } else {
            "choose one in the web UI, under Settings, or name one"
        };
        Failure(format!(
            "{e}: {hint} for this run with --base-url and --model"
        ))
    })?;
    let targets: Vec<String> = match &hash {
        Some(hash) => {
            let document = library
                .document(hash)
                .ok_or_else(|| Failure(format!("no document with hash: {hash}")))?;
            vec![document.hash.clone()]
        }
        None => library
            .list_documents()
            .into_iter()
            .filter(|d| matches!(d.file.status.as_str(), "imported" | "needs_ocr"))
            .map(|d| d.hash.clone())
            .collect(),
    };
    if targets.is_empty() {
        println!("(nothing to enrich)");
        return Ok(());
    }
    println!("using {} at {}", provider.model, provider.base_url);
    let languages = reading_languages(&library);
    let mut total: Option<f64> = None;
    for hash in targets {
        let short = &hash[..12.min(hash.len())];
        match library.enrich_document(&hash, &provider, &languages) {
            Ok((outcome, cost)) => {
                let shown = cost.map_or(String::new(), |c| format!("  (${c:.4})"));
                match outcome {
                    Outcome::Deleted => {
                        println!("deleted    {short}  deleted while reading; discarded{shown}");
                    }
                    Outcome::Enriched { title } => println!("enriched   {short}  {title}{shown}"),
                }
                if let Some(c) = cost {
                    *total.get_or_insert(0.0) += c;
                }
            }
            Err(e) => eprintln!("failed     {short}  {e}"),
        }
    }
    if let Some(total) = total {
        println!("total cost: ${total:.4}");
    }
    Ok(())
}
