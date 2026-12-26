//! `zayla enrich [<hash>] [--base-url U] [--model M] [--api-key K]
//! [--only details|text]`: read Documents with a Provider. Reading is blocking
//! HTTP, which is why the CLI has no async runtime outside `serve`.

use zayla_core::enrichment::{Outcome, RunOverrides, Step, provider_for};
use zayla_core::render::MuPdf;

use crate::text::reading_languages;
use crate::{Failure, open, usage_failure};

/// What a run was asked for.
#[derive(Debug, Default)]
struct Asked {
    hash: Option<String>,
    /// The run's departures from the saved Provider.
    overrides: RunOverrides,
    /// The one step to make, as `--only` names it.
    only: Option<String>,
}

fn parse(args: &[String]) -> Asked {
    let mut asked = Asked::default();
    let mut given = args.iter();
    // `--only` with nothing after it mustn't read as both steps.
    if args.last().is_some_and(|last| last == "--only") {
        asked.only = Some(String::new());
        given.next_back();
    }
    while let Some(arg) = given.next() {
        let flag = [
            ("--base-url", &mut asked.overrides.base_url),
            ("--model", &mut asked.overrides.model),
            ("--api-key", &mut asked.overrides.api_key),
            ("--only", &mut asked.only),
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
            None if !arg.starts_with("--") && asked.hash.is_none() => {
                asked.hash = Some(arg.clone());
            }
            None => {}
        }
    }
    asked
}

pub fn run(args: &[String]) -> Result<(), Failure> {
    let Asked {
        hash,
        overrides,
        only,
    } = parse(args);
    let only = match only.as_deref().map(Step::named) {
        None => None,
        Some(Some(step)) if hash.is_some() => Some(step),
        Some(Some(_)) => return Err(usage_failure("--only needs a hash")),
        Some(None) => return Err(usage_failure("--only is details or text")),
    };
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
    let targets: Vec<(String, Vec<Step>)> = match &hash {
        Some(hash) => {
            let document = library
                .document(hash)
                .ok_or_else(|| Failure(format!("no document with hash: {hash}")))?;
            let steps = only.map_or(Step::ALL.to_vec(), |step| vec![step]);
            vec![(document.hash.clone(), steps)]
        }
        // One whose text was read, but not its details, waits only for those.
        None => library
            .list_documents()
            .into_iter()
            .filter(|d| d.file.status.is_unread())
            .map(|d| {
                let steps = if library.has_transcription(d) {
                    vec![Step::Understand]
                } else {
                    Step::ALL.to_vec()
                };
                (d.hash.clone(), steps)
            })
            .collect(),
    };
    if targets.is_empty() {
        println!("(nothing to enrich)");
        return Ok(());
    }
    println!("using {} at {}", provider.model, provider.base_url);
    let languages = reading_languages(&library);
    let mut total: Option<f64> = None;
    for (hash, steps) in targets {
        let short = &hash[..12.min(hash.len())];
        let (outcome, cost) = library.enrich_document(&hash, &provider, &MuPdf, &languages, &steps);
        let shown = cost.map_or(String::new(), |c| format!("  (${c:.4})"));
        match outcome {
            Ok(Outcome::Deleted) => {
                println!("deleted    {short}  deleted while reading; discarded{shown}");
            }
            Ok(Outcome::Filed {
                title,
                enriched: true,
                problem,
            }) => {
                println!("enriched   {short}  {title}{shown}");
                if let Some(problem) = problem {
                    eprintln!("incomplete {short}  {problem}");
                }
            }
            // Only its text was asked for, and its details are still to be read.
            Ok(Outcome::Filed { problem: None, .. }) => println!("text read  {short}{shown}"),
            Ok(Outcome::Filed {
                problem: Some(problem),
                ..
            }) => eprintln!("failed     {short}  {problem}; its text was saved{shown}"),
            Err(e) => eprintln!("failed     {short}  {e}{shown}"),
        }
        if let Some(c) = cost {
            *total.get_or_insert(0.0) += c;
        }
    }
    if let Some(total) = total {
        println!("total cost: ${total:.4}");
    }
    Ok(())
}
