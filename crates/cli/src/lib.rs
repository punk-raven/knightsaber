pub mod budget;
pub mod git;
pub mod mcp;
pub mod models;
pub mod rules;
pub mod setup;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::Args;
use knightsaber_engine::ReviewOptions;
use knightsaber_engine::knowledge::{RuleBook, default_packs};

/// How a change is reviewed.
#[derive(Debug, Clone, Args)]
pub struct ReviewSettings {
    #[arg(long, default_value_t = ReviewOptions::default().batch_chars)]
    pub batch_chars: usize,
    #[arg(long, default_value_t = ReviewOptions::default().max_batches)]
    pub max_batches: usize,
    #[arg(long, default_value_t = ReviewOptions::default().max_findings)]
    pub max_findings: usize,
    /// File with review instructions, such as what to look at hardest.
    #[arg(long)]
    pub instructions: Option<PathBuf>,
}

impl ReviewSettings {
    /// Reads the file with the instructions too. The guides that are on by default are followed.
    pub fn options(&self) -> Result<ReviewOptions> {
        Ok(ReviewOptions {
            instructions: read_instructions(self.instructions.as_deref())?,
            batch_chars: self.batch_chars,
            max_batches: self.max_batches,
            max_findings: self.max_findings,
            rules: RuleBook::of_packs(&default_packs(), &BTreeSet::new()),
            ..ReviewOptions::default()
        })
    }
}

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
