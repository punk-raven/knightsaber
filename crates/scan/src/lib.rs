//! Checks a pull request for leaked secrets and for packages with known security holes, without any
//! model.
//!
//! [`scan`] runs both checks. [`find_secrets`] works on the diff alone and sends nothing anywhere.
//! [`check_packages`] compares the lock files and asks the public database OSV about packages, so
//! the owner has to switch it on. [`Programs`] adds checks by programs from elsewhere, which are
//! optional.
//!
//! Everything in a pull request is hostile input here. The scanners read text and never open a path
//! or follow a link from it, and no text of a finding can hold a secret or form Markdown.

mod coverage;
mod finding;
mod packages;
mod programs;
mod scan;
mod secrets;
mod shortcuts;
mod texts;
mod words;

pub use coverage::{Coverage, Untested, UntestedLines};
pub use finding::{AdvisoryLink, FindingKind, ScanFinding};
pub use packages::{
    BadPattern, NotChecked, Osv, OsvError, PackageReport, PrivateNames, Registries, Unchecked,
    WhyNotChecked, check_names, check_packages,
};
pub use programs::{OWN_RULES_PATH, ProgramReport, Programs, Unseen, WhyUnseen};
pub use scan::{Changes, History, ScanOptions, ScanReport, scan};
pub use secrets::{NotSearched, QuietReason, QuietSecret, SecretReport, find_secrets};
pub use shortcuts::find_shortcuts;
pub use texts::{FileTexts, NoText, Side, with_added_lines};
