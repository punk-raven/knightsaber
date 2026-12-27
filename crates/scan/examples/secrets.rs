//! Looks for secrets in a diff, to measure false alarms:
//!
//! `git log -p --format= | cargo run --release -p knightsaber-scan --example secrets`
//!
//! It prints where something was found and never the secret.

use std::io::Read;
use std::time::Instant;

use knightsaber_core::diff::parse;
use knightsaber_scan::find_secrets;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut diff = Vec::new();
    std::io::stdin().read_to_end(&mut diff)?;
    let files = parse(&String::from_utf8_lossy(&diff))?;
    let start = Instant::now();
    // Without the limit for one review.
    for (list, file) in files.iter().map(|file| (find_secrets([file], []), file)) {
        for finding in &list.findings {
            let line = finding.line.unwrap_or_default();
            println!("{}:{line}\t{}", file.path, finding.title);
        }
        for quiet in &list.quiet {
            let line = quiet.finding.line.unwrap_or_default();
            println!(
                "{}:{line}\t{}\t{:?}",
                file.path, quiet.finding.title, quiet.why
            );
        }
    }
    let added: usize = files.iter().map(|file| file.changed_lines()).sum();
    eprintln!(
        "{} files, {added} changed lines, {:?}",
        files.len(),
        start.elapsed()
    );
    Ok(())
}
