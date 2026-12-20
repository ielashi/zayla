//! `zayla reformat`: rewrite every Library file the way this version writes
//! it, once, at the upgrade to the Rust backend.

use crate::{Failure, open};

pub fn run() -> Result<(), Failure> {
    let mut library = open::to_write("reformat")?;
    let done = library.reformat().map_err(|e| Failure(e.to_string()))?;
    println!("reformatted {} of {} files", done.rewritten, done.files);
    Ok(())
}
