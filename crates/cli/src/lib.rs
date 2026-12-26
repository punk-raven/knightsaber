pub mod git;
pub mod models;
pub mod rules;

use std::path::Path;

use anyhow::{Context, Result};

/// Reads the owner's review instructions, or none when there is no file.
pub fn read_instructions(file: Option<&Path>) -> Result<String> {
    file.map_or_else(
        || Ok(String::new()),
        |path| {
            std::fs::read_to_string(path)
                .with_context(|| format!("could not read {}", path.display()))
        },
    )
}
