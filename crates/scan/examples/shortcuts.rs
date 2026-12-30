//! Looks for shortcuts in a diff, which it reads from the standard input:
//! `git diff main | cargo run -p knightsaber-scan --example shortcuts`

use std::io::Read;

use knightsaber_core::diff::parse;
use knightsaber_scan::find_shortcuts;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut diff = String::new();
    std::io::stdin().read_to_string(&mut diff)?;
    let report = find_shortcuts(&parse(&diff)?);
    for found in report.findings {
        let line = found.line.unwrap_or_default();
        println!(
            "{}\t{}:{line}\t{}",
            found.identity, found.path, found.explanation
        );
    }
    Ok(())
}
