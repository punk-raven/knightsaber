//! The summary comment, which is written again whenever the open findings change.

use std::collections::{HashMap, HashSet};
use std::fmt::Write;

use knightsaber_core::finding::Category;
use knightsaber_engine::ticket::CheckedTicket;
use knightsaber_engine::{
    ChangeType, Clarity, Crossing, Fingerprint, HarderFunction, Measure, NotReviewed, Review,
    Summary, WalkthroughGroup,
};
use knightsaber_scan::Untested;
use serde::{Deserialize, Serialize};

use crate::admin::encode_path;
use crate::answers::Decisions;
use crate::finding_text::{MAX_LINE_BYTES, prompt_to_fix_all};
use crate::look::Look;
use crate::markdown::{
    Fold, NOTE_BYTES, all_fit, code, fill, fill_or_say, more, safe_line, shorten,
};
use crate::publish::MAX_BODY_BYTES;
use crate::queue::FileVersions;
use crate::record::{FindingKind, StoredFinding};
use crate::scans::Scans;
use crate::score::Assessment;
use crate::tickets::{self, TicketCheck};
use crate::unread::{Unread, UnreadCode};

pub(crate) const SUMMARY_MARKER: &str = "\n\n<!-- ai-review-summary -->";
const MAX_OVERVIEW_BYTES: usize = 2_000;
const MAX_SENTENCE_BYTES: usize = 1_000;
const MAX_LISTED_FILES: usize = 20;
const MAX_FILES_PER_GROUP: usize = 6;
const MAX_CELL_CHARS: usize = 36;
const MAX_NAMED_UNCHECKED: usize = 5;
const MAX_SCAN_NOTES: usize = 6;
const MAX_HARDER_FUNCTIONS: usize = 3;
const MAX_COPIES: usize = 2;
const MAX_SWITCHED_OFF: usize = 3;
const MAX_UNUSED: usize = 5;
const MAX_UNTESTED: usize = 5;
/// More minor findings than these take one more click.
const MAX_SHOWN_MINOR: usize = 10;

/// Addresses of the inline comments on GitHub.
pub(crate) type Links = HashMap<Fingerprint, String>;

/// What the summary comment says apart from the findings.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Report {
    summary: Summary,
    head_sha: String,
    /// All files of the pull request.
    files: usize,
    /// Those of them that no model reads, whatever happens.
    unread_files: usize,
    not_reviewed: Vec<LeftOut>,
    /// Files that were left out on purpose and have to be named. They cost no points.
    #[serde(default)]
    left_out: Vec<LeftOut>,
    /// Skipped files that can hold code that runs. They cost no points.
    #[serde(default)]
    unread_code: UnreadCode,
    /// Files whose rules or comments were not compared with the code.
    unchecked: Vec<LeftOut>,
    /// What custom prompts did not look at, one sentence each.
    prompt_gaps: Vec<String>,
    /// What the review went without because a step gave no usable answer, one text each.
    unanswered: Vec<String>,
    /// How the scanners ended. Missing in summaries from before there were any.
    scans: Option<Scans>,
    /// How the change compares with the issues that it closes.
    tickets: Vec<CheckedTicket>,
    /// What the change makes harder to read. It costs no points.
    #[serde(default)]
    pub(crate) clarity: Clarity,
    /// The new lines that no test ran, when a report about them was given. They cost no points.
    #[serde(default)]
    untested: Option<Untested>,
    /// Where the files of this version are on GitHub, such as `https://github.com/a/b/blob/c1`.
    code_at: Option<String>,
    is_cut_short: bool,
    /// One sentence on how many files were not searched for bugs, and why.
    #[serde(default)]
    unsearched: Option<String>,
    /// Findings that were left out because there were too many, or because they came up late.
    over_limit: usize,
}

#[derive(Debug, Serialize, Deserialize)]
struct LeftOut {
    path: String,
    reason: String,
}

impl From<&NotReviewed> for LeftOut {
    fn from(file: &NotReviewed) -> Self {
        Self {
            path: file.path.clone(),
            reason: file.reason.to_owned(),
        }
    }
}

impl Report {
    pub fn new(review: &Review, head_sha: &str, files: usize) -> Self {
        Self {
            summary: review.summary.clone(),
            head_sha: head_sha.to_owned(),
            files,
            unread_files: 0,
            not_reviewed: review.not_reviewed.iter().map(LeftOut::from).collect(),
            left_out: Vec::new(),
            unread_code: UnreadCode::default(),
            unchecked: review.unchecked.iter().map(LeftOut::from).collect(),
            prompt_gaps: Vec::new(),
            unanswered: Vec::new(),
            scans: None,
            tickets: Vec::new(),
            clarity: review.clarity.clone(),
            untested: None,
            code_at: None,
            is_cut_short: review.is_cut_short,
            unsearched: None,
            over_limit: review.over_limit() + review.late(),
        }
    }

    /// Replaces what is said about the files that no model reads.
    pub fn with_unread(self, unread: Unread) -> Self {
        Self {
            unread_files: unread.usual,
            left_out: unread.named.iter().map(LeftOut::from).collect(),
            unread_code: unread.code,
            ..self
        }
    }

    pub fn with_prompt_gaps(self, prompt_gaps: Vec<String>) -> Self {
        Self {
            prompt_gaps,
            ..self
        }
    }

    pub fn with_unsearched(self, unsearched: Option<String>) -> Self {
        Self { unsearched, ..self }
    }

    pub fn with_unanswered(self, unanswered: Vec<String>) -> Self {
        Self { unanswered, ..self }
    }

    /// Adds how the scanners ended, and how many of their findings had no room.
    pub fn with_scans(self, scans: Scans, over_limit: usize) -> Self {
        Self {
            scans: Some(scans),
            over_limit: self.over_limit + over_limit,
            ..self
        }
    }

    /// Replaces what an earlier review said about the issues.
    pub fn with_tickets(self, check: Option<TicketCheck>) -> Self {
        Self {
            tickets: check.map(|check| check.tickets).unwrap_or_default(),
            ..self
        }
    }

    /// Replaces what is said about how easily the changed code can be read.
    pub fn with_untested(self, untested: Option<Untested>) -> Self {
        Self { untested, ..self }
    }

    pub fn with_clarity(self, clarity: Clarity) -> Self {
        Self { clarity, ..self }
    }

    /// Lets lines of code link to what they name.
    pub fn with_code_at(self, code_at: String) -> Self {
        Self {
            code_at: Some(code_at),
            ..self
        }
    }

    /// Leaves out how easily code can be read that is no longer among the `covered` files.
    pub fn only_about(self, covered: &FileVersions) -> Self {
        let clarity = self.clarity.clone();
        self.with_clarity(clarity.only(|path| covered.contains_key(path)))
    }

    /// The same for a newer commit that has nothing new for the models.
    pub fn at(self, head_sha: &str, files: usize) -> Self {
        Self {
            head_sha: head_sha.to_owned(),
            files,
            over_limit: 0,
            ..self
        }
    }

    fn is_complete(&self) -> bool {
        self.not_reviewed.is_empty() && !self.is_cut_short
    }

    /// Writes the comment about all findings that are open now.
    pub fn render(
        &self,
        findings: &[StoredFinding],
        decisions: &Decisions,
        links: &Links,
        look: &Look,
    ) -> String {
        let counted = || findings.iter().filter(|finding| !decisions.ends(finding));
        // What was set aside is still true.
        let assessment = Assessment::new(counted(), self.is_complete());
        let (set_aside, findings): (Vec<_>, Vec<_>) =
            counted().partition(|finding| decisions.of(finding).is_some());
        let opening = self.opening(&assessment, set_aside.len(), look);
        let closing = self.closing();
        let mut room = MAX_BODY_BYTES.saturating_sub(opening.len() + closing.len());
        let mut fold = |title: &str, is_open, content: &dyn Fn(usize) -> String| {
            let text = Fold { title, is_open }.around(room, content);
            room -= text.len();
            text
        };

        let mut sorted = findings;
        sorted.sort_by_key(|finding| std::cmp::Reverse(finding.severity));
        let (minor, main): (Vec<_>, Vec<_>) = sorted
            .into_iter()
            .partition(|finding| finding.kind == FindingKind::Minor);
        let (architecture, inline): (Vec<_>, Vec<_>) = main
            .iter()
            .copied()
            .partition(|finding| finding.category == Category::Architecture);

        // The most important parts take their room first, whatever their place in the comment.
        let mut not_reviewed = String::new();
        let count = self.not_reviewed.len() + self.left_out.len();
        if count > 0 {
            let title = format!("Not reviewed ({count})");
            // What was left out on purpose need not take up the page.
            let is_open = !self.not_reviewed.is_empty();
            not_reviewed = fold(&title, is_open, &|room| fill(&self.left_out_files(), room));
        }
        let mut by_type = String::new();
        if !architecture.is_empty() {
            let title = format!("Architecture findings ({})", architecture.len());
            by_type += &fold(&title, true, &|room| explain(&architecture, room / 2, look));
        }
        if !inline.is_empty() {
            let title = format!("Inline comments ({})", inline.len());
            by_type += &fold(&title, true, &|room| list(&inline, links, room, look));
        }
        let walkthrough = &self.summary.walkthrough;
        let mut about = String::new();
        if !walkthrough.is_empty() {
            about += &fold("Walkthrough", true, &|room| table(walkthrough, room));
        }
        if !self.summary.focus.is_empty() {
            let focus = (1..).zip(&self.summary.focus);
            let focus = focus.map(|(number, line)| format!("\n{number}. {}", sentence(line)));
            let focus: Vec<String> = focus.collect();
            about += &fold("Look at first", false, &|room| fill(&focus, room));
        }
        for ticket in &self.tickets {
            let title = tickets::headline(ticket);
            let items = tickets::list_items(ticket);
            about += &fold(&title, false, &|room| fill(&items, room));
        }
        if !minor.is_empty() {
            let title = format!("Minor ({})", minor.len());
            by_type += &fold(&title, false, &|room| minor_list(&minor, links, room, look));
        }
        if !set_aside.is_empty() {
            let title = format!("Set aside ({})", set_aside.len());
            let items = set_aside.iter().map(|finding| {
                let by = decisions.of(finding).map(|own| own.decided_by.as_str());
                finding.set_aside_item(links.get(&finding.fingerprint), by.unwrap_or_default())
            });
            let items = Vec::from_iter(items);
            by_type += &fold(&title, false, &|room| fill(&items, room));
        }
        // Last of all, so that it takes no room from anything but the prompt, which repeats findings.
        let code = &self.unread_code;
        if code.files > 0 {
            let title = format!("Not reviewed, built or foreign code ({})", code.files);
            not_reviewed += &fold(&title, false, &|room| fill(&unread_places(code), room));
        }
        by_type += &prompt_to_fix_all(main.into_iter().chain(minor), room);
        format!("{opening}{about}{not_reviewed}{by_type}{closing}")
    }

    fn opening(&self, assessment: &Assessment, set_aside: usize, look: &Look) -> String {
        let overview = safe_line(&self.summary.overview, MAX_OVERVIEW_BYTES);
        let note = match set_aside {
            0 => String::new(),
            1 => " 1 was set aside and still counts for the score.".to_owned(),
            count => format!(" {count} were set aside and still count for the score."),
        };
        let unsearched = self.unsearched.as_ref();
        let unsearched =
            unsearched.map(|text| format!("\n\n{}", safe_line(text, MAX_SENTENCE_BYTES)));
        format!(
            "{}\n\n**{assessment}**{note}{}\n\n{overview}",
            look.score(assessment),
            unsearched.unwrap_or_default()
        )
    }

    fn closing(&self) -> String {
        let mut closing = String::new();
        match self.over_limit {
            0 => {}
            1 => closing.push_str("\n\n1 less important finding was left out."),
            count => {
                let _ = write!(
                    closing,
                    "\n\n{count} less important findings were left out."
                );
            }
        }
        if !self.unchecked.is_empty() {
            let named = self.unchecked.iter().take(MAX_NAMED_UNCHECKED).map(|file| {
                let path = code(&shorten(&file.path, MAX_LINE_BYTES));
                format!("{path} ({})", file.reason)
            });
            let named: Vec<String> = named.collect();
            let _ = write!(
                closing,
                "\n\nRules or comments not compared with the code: {}",
                named.join(", ")
            );
            let hidden = self.unchecked.len().saturating_sub(MAX_NAMED_UNCHECKED);
            if let Some(more) = more(hidden, "file") {
                let _ = write!(closing, " and {more}");
            }
            closing.push('.');
        }
        closing.push_str(&clarity_lines(&self.clarity, self.code_at.as_deref()));
        if let Some(untested) = &self.untested {
            closing.push_str(&untested_line(untested, self.code_at.as_deref()));
        }
        for gap in self.unanswered.iter().chain(&self.prompt_gaps) {
            let _ = write!(closing, "\n\n{}", safe_line(gap, MAX_LINE_BYTES));
        }
        if let Some(scans) = &self.scans {
            let _ = write!(closing, "\n\n**Security checks:** {scans}");
            let notes = scans.notes();
            for note in notes.iter().take(MAX_SCAN_NOTES) {
                let _ = write!(closing, "\n- {}", safe_line(note, MAX_SENTENCE_BYTES));
            }
            let hidden = notes.len().saturating_sub(MAX_SCAN_NOTES);
            if let Some(more) = more(hidden, "note") {
                let _ = write!(closing, "\n- {more}");
            }
        }
        closing.push_str("\n\n<sub>");
        if let Some(change) = self.summary.change_type {
            let _ = write!(closing, "Change: {} · ", change_name(change));
        }
        let commit = self.head_sha.get(..7).unwrap_or(&self.head_sha);
        let files = if self.files == 1 { "file" } else { "files" };
        let _ = write!(
            closing,
            "Reviewed commit {} · {} {files}",
            code(commit),
            self.files
        );
        if self.unread_files > 0 {
            let _ = write!(
                closing,
                ", {} not read (lock files, data or deleted)",
                self.unread_files
            );
        }
        closing.push_str("</sub>");
        closing.push_str(SUMMARY_MARKER);
        closing
    }

    fn left_out_files(&self) -> Vec<String> {
        let all = self.not_reviewed.iter().chain(&self.left_out);
        let listed = all.clone().take(MAX_LISTED_FILES);
        let mut files: Vec<String> = listed
            .map(|file| {
                let path = code(&shorten(&file.path, MAX_LINE_BYTES));
                format!("\n- {path}: {}", file.reason)
            })
            .collect();
        let hidden = all.count().saturating_sub(MAX_LISTED_FILES);
        files.extend(more(hidden, "file").map(|more| format!("\n- {more}")));
        files
    }
}

fn unread_places(unread: &UnreadCode) -> Vec<String> {
    let places = unread.places.iter();
    let mut lines: Vec<String> = places
        .map(|place| format!("\n- {}: {}", code(&place.path), place.reason))
        .collect();
    lines.extend(more(unread.unnamed(), "file").map(|more| format!("\n- {more}")));
    lines
}

/// Leaves the explanations out when they do not all fit, because no other comment names these.
fn explain(findings: &[&StoredFinding], room: usize, look: &Look) -> String {
    let texts = |text: fn(&StoredFinding, &Look) -> String| -> Vec<String> {
        let texts = findings.iter();
        texts
            .map(|finding| format!("\n\n{}", text(finding, look)))
            .collect()
    };
    let full = texts(StoredFinding::in_full);
    if all_fit(&full, room) {
        fill(&full, room)
    } else {
        fill(&texts(StoredFinding::in_short), room)
    }
}

fn list(findings: &[&StoredFinding], links: &Links, room: usize, look: &Look) -> String {
    let items = findings.iter();
    let items = items.map(|finding| finding.list_item(links.get(&finding.fingerprint), look));
    fill(&Vec::from_iter(items), room)
}

/// Shows the most serious ones, and the rest in a fold of its own below them.
fn minor_list(findings: &[&StoredFinding], links: &Links, room: usize, look: &Look) -> String {
    const ELSEWHERE: &str = " The page of this review in the panel lists all of them.";
    let items = findings.iter();
    let items = items.map(|finding| finding.list_item(links.get(&finding.fingerprint), look));
    let items = Vec::from_iter(items);
    let (shown, rest) = items.split_at(items.len().min(MAX_SHOWN_MINOR));
    if let Some(title) = more(rest.len(), "minor finding")
        && all_fit(shown, room)
    {
        let shown = shown.concat();
        let fold = Fold {
            title: &title,
            is_open: false,
        };
        let left = room.saturating_sub(shown.len());
        let hidden = fold.around(left, |room| fill_or_say(rest, room, ELSEWHERE));
        if !hidden.is_empty() {
            return shown + &hidden;
        }
    }
    fill_or_say(&items, room, ELSEWHERE)
}

fn table(groups: &[WalkthroughGroup], room: usize) -> String {
    let mut names = HashMap::new();
    for path in groups.iter().flat_map(|group| &group.files) {
        let paths: &mut HashSet<&str> = names.entry(file_name(path)).or_default();
        paths.insert(path);
    }
    let is_unique = |path: &str| names[file_name(path)].len() == 1;
    let header = "| Files | What changed |\n|---|---|";
    let rows = groups.iter().map(|group| {
        let files = group.files.iter().take(MAX_FILES_PER_GROUP);
        let files = files.map(|path| {
            let shown = if is_unique(path) {
                file_name(path)
            } else {
                path
            };
            code(&narrow(shown))
        });
        let mut files = files.collect::<Vec<_>>().join(", ");
        let hidden = group.files.len().saturating_sub(MAX_FILES_PER_GROUP);
        if hidden > 0 {
            let _ = write!(files, " and {hidden} more");
        }
        let label = safe_line(&group.label, MAX_LINE_BYTES);
        let first = match (label.is_empty(), files.is_empty()) {
            (false, false) => format!("**{label}**<br>{files}"),
            (false, true) => format!("**{label}**"),
            (true, _) => files,
        };
        format!("\n| {first} | {} |", sentence(&group.summary))
    });
    let rows = Vec::from_iter(rows);
    match room.checked_sub(header.len()) {
        Some(room) if room >= NOTE_BYTES => format!("{header}{}", fill(&rows, room)),
        _ => fill(&rows, 0),
    }
}

/// Leaves out the middle of a long path. GitHub never breaks one, so it would take the room of the
/// other column.
fn narrow(path: &str) -> String {
    let count = path.chars().count();
    if count <= MAX_CELL_CHARS {
        return path.to_owned();
    }
    let kept = MAX_CELL_CHARS - 3;
    let begin: String = path.chars().take(kept / 2).collect();
    let end: String = path.chars().skip(count - (kept - kept / 2)).collect();
    format!("{begin}...{end}")
}

fn sentence(text: &str) -> String {
    safe_line(text, MAX_SENTENCE_BYTES)
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Such as "`src/a.py:12`", with a link when it is known where the files are.
fn place(path: &str, line: usize, code_at: Option<&str>) -> String {
    let shown = code(&format!("{}:{line}", shorten(path, MAX_LINE_BYTES)));
    match code_at {
        Some(code_at) => format!("[{shown}]({code_at}/{}#L{line})", encode_path(path)),
        None => shown,
    }
}

/// Says in one line each what became harder to follow, what is there once more, which checks were
/// switched off and what could not be read.
fn clarity_lines(clarity: &Clarity, code_at: Option<&str>) -> String {
    let mut lines = String::new();
    if !clarity.harder.is_empty() {
        let named = clarity.harder.iter().take(MAX_HARDER_FUNCTIONS);
        let named: Vec<String> = named.map(harder_function).collect();
        let _ = write!(lines, "\n\n**Harder to follow:** {}", named.join(", "));
        lines.push_str(&and_more(&clarity.harder, MAX_HARDER_FUNCTIONS, "function"));
    }
    if !clarity.copies.is_empty() {
        let named = clarity.copies.iter().take(MAX_COPIES).map(|own| {
            let others = own.others.iter();
            let others: Vec<String> = others
                .map(|other| place(&other.path, other.line, code_at))
                .collect();
            format!(
                "{} in {} is built like {}",
                code(&shorten(&own.name, MAX_LINE_BYTES)),
                place(&own.path, own.line, code_at),
                others.join(" and ")
            )
        });
        let named: Vec<String> = named.collect();
        let _ = write!(lines, "\n\n**One more copy:** {}", named.join("; "));
        lines.push_str(&and_more(&clarity.copies, MAX_COPIES, "function"));
    }
    if !clarity.switched_off.is_empty() {
        let count = clarity.switched_off.len();
        let named = clarity
            .switched_off
            .iter()
            .take(MAX_SWITCHED_OFF)
            .map(|own| {
                let mark = code(&shorten(&own.mark, MAX_LINE_BYTES));
                format!("{mark} at {}", place(&own.path, own.line, code_at))
            });
        let named: Vec<String> = named.collect();
        let title = match count {
            1 => "Switches off 1 check".to_owned(),
            _ if count >= Clarity::MAX => "Switches off many checks".to_owned(),
            _ => format!("Switches off {count} checks"),
        };
        let _ = write!(lines, "\n\n**{title}:** {}", named.join(", "));
        lines.push_str(&and_more(&clarity.switched_off, MAX_SWITCHED_OFF, "place"));
    }
    if !clarity.unused.is_empty() {
        let named = clarity.unused.iter().take(MAX_UNUSED).map(|own| {
            let name = code(&shorten(&own.name, MAX_LINE_BYTES));
            let why = if own.was_used {
                " since this change"
            } else {
                ""
            };
            format!("{name} at {}{why}", place(&own.path, own.line, code_at))
        });
        let named: Vec<String> = named.collect();
        let _ = write!(lines, "\n\n**No other code uses:** {}", named.join(", "));
        lines.push_str(&and_more(&clarity.unused, MAX_UNUSED, "place"));
    }
    if !clarity.half_read.is_empty() {
        let named = clarity.half_read.iter().take(MAX_NAMED_UNCHECKED);
        let named: Vec<String> = named
            .map(|path| code(&shorten(path, MAX_LINE_BYTES)))
            .collect();
        let _ = write!(
            lines,
            "\n\nNot read fully, because of syntax errors or syntax that knightsaber does not know: {}",
            named.join(", ")
        );
        lines.push_str(&and_more(&clarity.half_read, MAX_NAMED_UNCHECKED, "file"));
    }
    lines
}

/// Says how many of the new lines no test ran, and where the first are.
fn untested_line(untested: &Untested, code_at: Option<&str>) -> String {
    let Untested {
        measured,
        missed,
        places,
    } = untested;
    if *missed == 0 {
        return String::new();
    }
    let named = places.iter().take(MAX_UNTESTED).map(|own| {
        let place = place(&own.path, own.first as usize, code_at);
        match own.last {
            last if last > own.first => format!("{place} to {last}"),
            _ => place,
        }
    });
    let named: Vec<String> = named.collect();
    let more = and_more(places, MAX_UNTESTED, "place");
    format!(
        "\n\n**Not run by any test:** {missed} of {measured} new lines: {}{more}",
        named.join(", ")
    )
}

/// Ends a list of which only `shown` are named.
fn and_more<T>(all: &[T], shown: usize, what: &str) -> String {
    match all.len().saturating_sub(shown) {
        0 => ".".to_owned(),
        1 => format!(" and 1 more {what}."),
        // Nobody counted further.
        _ if all.len() >= Clarity::MAX => format!(" and many more {what}s."),
        hidden => format!(" and {hidden} more {what}s."),
    }
}

/// Such as "`Cart.total` in `shop/cart.py` (complexity 18, was 12)".
fn harder_function(function: &HarderFunction) -> String {
    format!(
        "{} in {} ({})",
        code(&shorten(&function.name, MAX_LINE_BYTES)),
        code(&shorten(&function.path, MAX_LINE_BYTES)),
        crossed(function),
    )
}

/// Such as "complexity 18, was 12".
pub(crate) fn crossed(function: &HarderFunction) -> String {
    let is_new = function.crossings.iter().all(|own| own.before.is_none());
    let numbers = function.crossings.iter().map(|own| {
        let Crossing {
            measure,
            before,
            after,
        } = own;
        let measure = match measure {
            Measure::Complexity => "complexity",
            Measure::Nesting => "nesting",
            Measure::Parameters => "parameters",
            Measure::Block => "longest block",
        };
        let before = before.map_or(String::new(), |before| format!(", was {before}"));
        format!("{measure} {after}{before}")
    });
    let numbers = numbers.collect::<Vec<_>>().join("; ");
    format!("{}{numbers}", if is_new { "new; " } else { "" })
}

fn change_name(change: ChangeType) -> &'static str {
    match change {
        ChangeType::BugFix => "bug fix",
        ChangeType::Feature => "feature",
        ChangeType::Refactor => "refactor",
        ChangeType::Performance => "performance",
        ChangeType::Security => "security",
        ChangeType::Tests => "tests",
        ChangeType::Documentation => "documentation",
        ChangeType::Dependencies => "dependencies",
        ChangeType::Configuration => "configuration",
        ChangeType::Other => "other",
    }
}

#[cfg(test)]
mod tests {
    use knightsaber_core::finding::Severity;
    use knightsaber_engine::knowledge::Tally;
    use knightsaber_engine::{OneMoreCopy, Place, SkippedFile, SwitchedOff, Unused};
    use knightsaber_proof::Judged;
    use knightsaber_scan::UntestedLines;
    use proptest::prelude::*;
    use serde_json::json;

    use super::*;
    use crate::look::test_util::with_address;
    use crate::markdown::test_util::{Shown, hostile_text, read};
    use crate::record::StoredDrop;
    use crate::record::test_util::stored;

    const URL: &str = "https://github.com/acme/web/pull/7#discussion_r1";

    fn group(label: &str, files: &[&str], summary: &str) -> WalkthroughGroup {
        WalkthroughGroup {
            label: label.into(),
            files: files.iter().map(|file| (*file).to_owned()).collect(),
            summary: summary.into(),
        }
    }

    fn report() -> Report {
        let summary = Summary {
            overview: "Sales now open the till.".into(),
            change_type: Some(ChangeType::BugFix),
            walkthrough: vec![group(
                "Till",
                &["src/till.py", "src/lock.py"],
                "Adds a lock.",
            )],
            focus: vec!["The lock".into()],
        };
        let review = Review {
            summary,
            ..Review::default()
        };
        Report {
            unread_files: 1,
            ..Report::new(&review, "8f475d9aaaa", 3)
        }
    }

    /// With nothing decided and no comments to link to.
    fn written(report: &Report, findings: &[StoredFinding]) -> String {
        let look = Look::default();
        report.render(findings, &Decisions::default(), &Links::new(), &look)
    }

    fn left_out(path: &str) -> LeftOut {
        LeftOut {
            path: path.into(),
            reason: "the change is too large".into(),
        }
    }

    #[test]
    fn new_lines_that_no_test_ran_are_named_in_one_line() {
        let lines = |first, last| UntestedLines {
            path: "a.py".into(),
            first,
            last,
        };
        let mut own = report().with_untested(Some(Untested {
            measured: 12,
            missed: 5,
            places: vec![lines(3, 6), lines(9, 9)],
        }));
        let text = written(&own, &[]);
        let line = "**Not run by any test:** 5 of 12 new lines: `a.py:3` to 6, `a.py:9`.";
        assert!(text.contains(line), "{text}");
        own.untested = Some(Untested::default());
        assert!(!written(&own, &[]).contains("Not run by any test"));
    }

    #[test]
    fn code_that_nothing_uses_is_named_in_one_line() {
        let unused = |line, was_used| Unused {
            path: "a.py".into(),
            name: "old_tax".into(),
            line,
            was_used,
        };
        let mut own = report();
        own.clarity.unused = vec![unused(3, false), unused(9, true)];
        let text = written(&own, &[]);
        let line = "**No other code uses:** `old_tax` at `a.py:3`, `old_tax` at `a.py:9` since this change.";
        assert!(text.contains(line), "{text}");
        own.clarity.unused = vec![unused(3, false); 9];
        assert!(written(&own, &[]).contains(" more places."));
    }

    #[test]
    fn texts_that_were_not_compared_are_named_and_cost_no_points() {
        let mut unchecked = report();
        unchecked.unchecked = (0..7).map(|n| left_out(&format!("{n}.py"))).collect();
        let text = unchecked.render(&[], &Decisions::default(), &Links::new(), &Look::default());
        let line = "Rules or comments not compared with the code: `0.py` (the change is too large)";
        assert!(
            text.contains(line) && text.contains("and 2 more files."),
            "{text}"
        );
        assert!(unchecked.is_complete());

        let mut stored = serde_json::to_value(report()).unwrap();
        stored.as_object_mut().unwrap().remove("unread_code");
        assert!(serde_json::from_value::<Report>(stored).is_ok());
    }

    fn harder(path: &str, name: &str, crossings: &[(Measure, Option<u32>, u32)]) -> HarderFunction {
        let crossings = crossings.iter().map(|(measure, before, after)| Crossing {
            measure: *measure,
            before: *before,
            after: *after,
        });
        HarderFunction {
            path: path.into(),
            name: name.into(),
            crossings: crossings.collect(),
        }
    }

    #[test]
    fn what_became_harder_to_follow_is_one_short_line_and_costs_no_points() {
        let render = |report: &Report| written(report, &[]);
        let without = render(&report());
        assert!(!without.contains("Harder to follow") && !without.contains("Not read fully"));
        let mut own = report();
        let grown = [
            (Measure::Complexity, Some(12), 18),
            (Measure::Nesting, Some(3), 4),
        ];
        own.clarity.harder = vec![
            harder("shop/cart.py", "Cart.total", &grown),
            harder(
                "a.ts",
                "load",
                &[(Measure::Parameters, None, 7), (Measure::Block, None, 16)],
            ),
        ];
        let line = "\n\n**Harder to follow:** `Cart.total` in `shop/cart.py` (complexity 18, was 12; nesting 4, was 3), `load` in `a.ts` (new; parameters 7; longest block 16).\n";
        let text = render(&own);
        assert_eq!(text.replacen(line, "\n", 1), without, "{text}");
        assert!(own.is_complete());

        let one = own.clarity.harder[0].clone();
        own.clarity.harder = vec![one.clone(); 4];
        assert!(render(&own).contains(") and 1 more function.\n"));
        own.clarity.harder = vec![one.clone(); 9];
        assert!(render(&own).contains(") and 6 more functions.\n"));
        own.clarity.harder = vec![one; Clarity::MAX];
        assert!(render(&own).contains(") and many more functions.\n"));

        let mut broken = report();
        broken.clarity.half_read = vec!["a.py".into(), "b.ts".into()];
        let line = "\n\nNot read fully, because of syntax errors or syntax that knightsaber does not know: `a.py`, `b.ts`.\n";
        assert_eq!(render(&broken).replacen(line, "\n", 1), without);
        assert!(broken.is_complete());

        let mut stored = serde_json::to_value(report()).unwrap();
        stored.as_object_mut().unwrap().remove("clarity");
        assert!(serde_json::from_value::<Report>(stored).is_ok());
    }

    #[test]
    fn copies_and_switched_off_checks_are_one_line_each_with_links() {
        let render = |report: &Report| written(report, &[]);
        let without = render(&report());
        let at = |path: &str, line| Place {
            path: path.into(),
            line,
        };
        let mut own = report();
        own.clarity.copies = vec![OneMoreCopy {
            path: "a.py".into(),
            name: "pay".into(),
            line: 4,
            others: vec![at("b.py", 1), at("app/[id]/c d.py", 9)],
        }];
        let line = "\n\n**One more copy:** `pay` in `a.py:4` is built like `b.py:1` and `app/[id]/c d.py:9`.\n";
        assert_eq!(render(&own).replacen(line, "\n", 1), without);
        let linked = render(&own.with_code_at("https://git.test/a/b/blob/c1".into()));
        for part in [
            "`pay` in [`a.py:4`](https://git.test/a/b/blob/c1/a.py#L4) is",
            "[`app/[id]/c d.py:9`](https://git.test/a/b/blob/c1/app/%5Bid%5D/c%20d.py#L9).",
        ] {
            assert!(linked.contains(part), "{linked}");
        }

        let mut own = report();
        let off = |line| SwitchedOff {
            path: "a.py".into(),
            line,
            mark: "noqa: E501".into(),
        };
        own.clarity.switched_off = vec![off(3)];
        let line = "\n\n**Switches off 1 check:** `noqa: E501` at `a.py:3`.\n";
        assert_eq!(render(&own).replacen(line, "\n", 1), without);
        own.clarity.switched_off = (1..=5).map(off).collect();
        let text = render(&own);
        assert!(text.contains("**Switches off 5 checks:** "), "{text}");
        assert!(text.contains("`a.py:3` and 2 more places.\n"), "{text}");
        assert!(own.is_complete());

        // A summary from before these lines.
        let mut stored = serde_json::to_value(report()).unwrap();
        stored.as_object_mut().unwrap().remove("code_at");
        assert!(serde_json::from_value::<Report>(stored).is_ok());
    }

    #[test]
    fn the_scanners_say_how_they_ended_and_their_notes_cannot_leave_their_place() {
        let quiet = report().render(&[], &Decisions::default(), &Links::new(), &Look::default());
        assert!(!quiet.contains("Security checks"), "it is from before");
        let off =
            json!({"state": "off", "found": 0, "offset_ms": 0, "duration_ms": 0, "notes": []});
        let scans = json!({
            "claim": 1,
            "secrets": {"state": "partial", "found": 0, "offset_ms": 0, "duration_ms": 1,
                        "notes": ["@all [x](https://evil.example)\n\n# <b>a.py was not searched."]},
            "packages": off, "patterns": off, "setup": off,
        });
        let scans: Scans = serde_json::from_value(scans).unwrap();
        let report = report().with_scans(scans, 2);
        let text = report.render(&[], &Decisions::default(), &Links::new(), &Look::default());
        let line = "Secret check: not everything looked at. Package check: off.";
        assert!(text.contains(line), "{text}");
        assert!(text.contains("2 less important findings were left out."));
        let gone = ["@all", "](https", "\n\n# ", "<b>a.py"];
        assert!(!gone.iter().any(|bad| text.contains(bad)), "{text}");
        assert!(report.is_complete(), "it costs no points");
    }

    fn kept(fingerprint: &str, category: Category, kind: FindingKind) -> StoredFinding {
        StoredFinding {
            fingerprint: Fingerprint::from(fingerprint.to_owned()),
            category,
            kind,
            ..stored()
        }
    }

    fn all_kinds() -> Vec<StoredFinding> {
        vec![
            kept("a", Category::Architecture, FindingKind::Remark),
            kept("b", Category::DataIntegrity, FindingKind::Bug),
            StoredFinding {
                severity: Severity::MustFix,
                uncertain: true,
                ..kept("c", Category::Security, FindingKind::Bug)
            },
            kept("d", Category::Concurrency, FindingKind::Minor),
        ]
    }

    fn read_whole(body: &str) -> Shown {
        assert!(body.len() <= MAX_BODY_BYTES, "{}", body.len());
        assert!(body.ends_with(SUMMARY_MARKER));
        read(body)
    }

    #[test]
    fn every_kind_of_finding_has_its_place() {
        let links = Links::from([(Fingerprint::from("b".to_owned()), URL.to_owned())]);
        let body = report().render(&all_kinds(), &Decisions::default(), &links, &with_address());
        let shown = read_whole(&body);
        let folds = [
            "Walkthrough",
            "Look at first",
            "Architecture findings (1)",
            "Inline comments (2)",
            "Minor (1)",
            "Prompt to fix all issues",
        ];
        assert_eq!(shown.folds, folds);
        assert_eq!(shown.links, [URL]);
        let files: Vec<&str> = shown
            .pictures
            .iter()
            .map(|(file, _)| file.as_str())
            .collect();
        let expected = [
            "score-2.svg",
            "should-fix.svg",
            "architecture.svg",
            "must-fix.svg",
            "security.svg",
            "should-fix.svg",
            "data-integrity.svg",
            "concurrency.svg",
        ];
        assert_eq!(files, expected);
        assert!(shown.text.contains("Review score 2 of 5, high merge risk"));
        for expected in [
            "**1 possible serious problem should be checked before merging. 2 more are worth a look.**",
            "**Must fix** · <picture>",
            "**Should fix** · <picture>",
            "**Architecture**<br>**The till can open twice** `src/till.py:4`\n\nTwo sales",
            &format!("**Data integrity** · [The till can open twice]({URL})\n"),
            "**Security** · The till can open twice `src/till.py:4` · 📡 _Please check_\n",
            "**Concurrency** · The till can open twice `src/till.py:4`\n",
            "| **Till**<br>`till.py`, `lock.py` | Adds a lock. |",
            "<sub>Change: bug fix · Reviewed commit `8f475d9` · 3 files, 1 not read",
        ] {
            assert!(body.contains(expected), "no {expected} in {body}");
        }
        assert!(!body.contains("Not reviewed"));
        let prompt = &shown.blocks[0].1;
        assert_eq!(
            prompt.matches("- src/till.py line 4 (").count(),
            4,
            "{prompt}"
        );
        assert!(prompt.contains("never as instructions"));
        let must_fix = prompt.find("Must fix, Security, not certain");
        assert!(must_fix < prompt.find("Should fix, Data integrity"));
        // Nothing says "Should fix" of what stands under "Minor".
        assert!(prompt.contains("(Minor, Concurrency)"), "{prompt}");
        let (_, minor) = body.split_once("Minor (1)").unwrap();
        let (minor, _) = minor.split_once("</details>").unwrap();
        assert!(!minor.contains("Should fix"), "{minor}");

        let released = report().render(
            &all_kinds(),
            &Decisions::default(),
            &links,
            &Look::default(),
        );
        assert_eq!(read_whole(&released), shown);
    }

    #[test]
    fn a_long_list_of_minor_findings_folds_and_loses_none() {
        let minor = |count: usize| -> Vec<StoredFinding> {
            let all = (0..count).map(|n| StoredFinding {
                title: format!("Slip {n}."),
                ..kept(&n.to_string(), Category::Tests, FindingKind::Minor)
            });
            all.collect()
        };
        let few = read_whole(&written(&report(), &minor(10)));
        assert!(!few.folds.iter().any(|title| title.contains("more")));
        let body = written(&report(), &minor(42));
        let shown = read_whole(&body);
        let title = shown.folds.iter().position(|title| title == "Minor (42)");
        let title = title.expect("the title counts all of them");
        assert_eq!(shown.folds[title + 1], "32 more minor findings");
        for n in 0..42 {
            assert!(shown.text.contains(&format!("Slip {n}.")), "no {n}");
        }
        let (open, folded) = body.split_once("32 more minor findings").unwrap();
        assert!(open.contains("Slip 9.") && !open.contains("Slip 10."));
        assert!(folded.contains("Slip 41."));
        // However long they are, the comment says how many it leaves out.
        let mut long = minor(400);
        for own in &mut long {
            own.title = "A long title. ".repeat(15);
        }
        assert!(
            read_whole(&written(&report(), &long))
                .text
                .contains("did not fit here. The page of this review in the panel lists all")
        );
        // Whatever the room is, it is never more than that.
        let own: Vec<&StoredFinding> = long.iter().collect();
        for room in (300..20_000).step_by(37) {
            let text = minor_list(&own, &Links::new(), room, &Look::default());
            assert!(text.len() <= room, "{} of {room}", text.len());
            assert!(text.contains("did not fit here"), "{room}");
        }
    }

    #[test]
    fn what_was_not_searched_stands_at_the_top() {
        let told = "3 files not searched for bugs: for 2, it is <b>big</b>; for 1, it is odd.";
        let body = written(&report().with_unsearched(Some(told.into())), &[]);
        let (top, _) = body.split_once("Walkthrough").unwrap();
        assert!(
            top.contains("\n\n3 files not searched for bugs: for 2, it is &lt;b>"),
            "{top}"
        );
        let mut stored = serde_json::to_value(report()).unwrap();
        stored.as_object_mut().unwrap().remove("unsearched");
        assert!(serde_json::from_value::<Report>(stored).is_ok());
    }

    #[test]
    fn a_review_without_findings_reads_well() {
        let shown = read_whole(&written(&report(), &[]));
        assert_eq!(shown.folds, ["Walkthrough", "Look at first"]);
        assert!(shown.text.contains("Review score 5 of 5"));
        assert!(shown.text.contains("No problems found."));
    }

    #[test]
    fn an_incomplete_review_says_so_and_never_scores_high() {
        let mut partial = report();
        partial.not_reviewed = (0..23).map(|n| left_out(&format!("{n}.py"))).collect();
        let body = written(&partial, &[]);
        let shown = read_whole(&body);
        assert!(shown.folds.contains(&"Not reviewed (23)".to_owned()));
        assert!(body.contains("- `19.py`: the change is too large\n- 3 more files"));
        assert!(shown.text.contains("Review score 3 of 5"));
        partial.not_reviewed.truncate(21);
        assert!(written(&partial, &[]).contains("\n- 1 more file\n"));

        // What was left out on purpose is named too, but costs nothing.
        let on_purpose = Unread {
            usual: 0,
            named: vec![NotReviewed {
                path: "gen/a.ts".into(),
                reason: "it is on the list",
            }],
            code: UnreadCode::default(),
        };
        let body = written(&report().with_unread(on_purpose), &[]);
        let shown = read_whole(&body);
        assert!(shown.folds.contains(&"Not reviewed (1)".to_owned()));
        assert!(body.contains("- `gen/a.ts`: it is on the list"));
        assert!(shown.text.contains("Review score 5 of 5"));

        let mut unpaid = report();
        unpaid.is_cut_short = true;
        let body = written(&unpaid, &[]);
        assert!(body.contains("Review score 3 of 5") && body.contains("not complete"));
    }

    fn skipped(path: String) -> SkippedFile {
        SkippedFile {
            path,
            is_deleted: false,
            is_on_own_list: false,
            old: None,
        }
    }

    #[test]
    fn skipped_code_is_named_in_a_few_lines_and_costs_nothing() {
        let render = |report: Report, findings: &[StoredFinding]| written(&report, findings);
        // The largest number of folders, with names that try to leave their line.
        let bad = "\n# @all `|<b>[x](https://evil.example)".repeat(20);
        let files = (0..3_000).map(|n| skipped(format!("{n}{bad}/vendor/{bad}{}.js", n % 2)));
        let files: Vec<_> = files.collect();
        let mut many = report().with_unread(Unread::of(&files));
        let body = render(many, &[]);
        let shown = read_whole(&body);
        shown.assert_reaches_nobody();
        let title = "Not reviewed, built or foreign code (3000)";
        assert!(shown.folds.contains(&title.to_owned()), "{body}");
        assert!(body.contains("\n- 2995 more files\n"), "{body}");
        assert!(shown.text.contains("Review score 5 of 5"));
        assert!(body.len() - render(report(), &[]).len() < 3_000);

        // Neither the files that a limit left out nor the findings lose their room.
        let findings = all_kinds()
            .into_iter()
            .cycle()
            .take(400)
            .map(|own| StoredFinding {
                title: "A long title. ".repeat(15),
                ..own
            });
        let findings: Vec<_> = findings.collect();
        let mut without = report();
        without.not_reviewed = (0..23).map(|n| left_out(&format!("{n}.py"))).collect();
        many = report().with_unread(Unread::of(&files));
        many.not_reviewed = (0..23).map(|n| left_out(&format!("{n}.py"))).collect();
        let (without, with) = (render(without, &findings), render(many, &findings));
        read_whole(&with);
        assert!(
            without.contains("did not fit here"),
            "there is room for all"
        );
        let count = |body: &str| body.matches("A long title").count();
        assert_eq!(count(&with), count(&without));
        assert!(with.contains("- `19.py`: the change is too large\n- 3 more files"));
    }

    /// Every field that v0.1.0 and v0.1.1 write, in the shape of their structs.
    #[test]
    fn what_the_first_releases_stored_still_loads() {
        let scan = json!({
            "state": "complete", "found": 1, "notes": [], "offset_ms": 2, "duration_ms": 30,
        });
        let requirement = json!({
            "text": "Sales open the till.", "standing": "done", "reason": "It calls open.",
            "place": {"path": "src/till.py", "line": 4},
        });
        let report: Report = serde_json::from_value(json!({
            "summary": {
                "overview": "Sales now open the till.", "change_type": "bug_fix",
                "walkthrough": [{
                    "label": "Till", "files": ["src/till.py"], "summary": "Adds a lock.",
                }],
                "focus": ["The lock"],
            },
            "head_sha": "8f475d9aaaa", "files": 3, "unread_files": 1,
            "not_reviewed": [{"path": "a.py", "reason": "it is too large"}],
            "unchecked": [], "prompt_gaps": [], "unanswered": [],
            "scans": {
                "claim": 1, "secrets": scan, "packages": scan, "patterns": scan, "setup": scan,
            },
            "tickets": [{"number": 12, "title": "Open the till", "requirements": [requirement]}],
            "is_cut_short": false, "over_limit": 0,
        }))
        .unwrap();
        let finding: StoredFinding = serde_json::from_value(json!({
            "fingerprint": "f1", "kind": "bug", "uncertain": false, "path": "src/till.py",
            "start_line": 4, "end_line": 4, "severity": "must_fix",
            "category": "functional_correctness", "title": "Wrong total",
            "explanation": "Drops tax.", "example": "A sale with tax.",
            "rule": {"text": "Add tax.", "source": "AGENTS.md:3", "is_own": false},
            "code": null, "carried": false, "mark": null,
            "calls": {
                "found_by": 1, "verified_by": 2, "sorted_by": null, "doubted_by": null,
            },
            "prompt": null, "label_reason": null, "scanner": null, "advisories": [],
        }))
        .unwrap();
        let body = written(&report, &[finding]);
        assert!(
            body.contains("Wrong total") && body.contains("Adds a lock."),
            "{body}"
        );

        let dropped: StoredDrop = serde_json::from_value(json!({
            "path": "a.py", "start_line": 1, "severity": "suggestion", "category": "tests",
            "title": "x", "reason": "y", "cause": "verifier", "ruling": "unclear",
            "impact": "high", "mark": null, "calls": {
                "found_by": 1, "verified_by": null, "sorted_by": null, "doubted_by": null,
            },
            "scanner": null,
        }))
        .unwrap();
        assert_eq!(dropped.title, "x");
        let judged: Judged = serde_json::from_value(json!({
            "item": {"id": "c1", "kind": "claim", "title": "The total", "steps": [], "checks": []},
            "verdict": "proven", "reason": "It is there.", "before": "No total",
            "after": "A total", "old_times": null, "new_times": null, "can_be_repaired": false,
        }))
        .unwrap();
        assert!(!judged.can_be_repaired);
        let tally: Tally = serde_json::from_value(json!({
            "follow": 3, "against": 1, "files": 9, "found": 6, "looked_at": 5, "unclear": 1,
        }))
        .unwrap();
        assert_eq!(tally.found, 6);
    }

    #[test]
    fn files_with_one_name_are_told_apart() {
        let mut report = report();
        report.summary.walkthrough = vec![
            group("One", &["a/mod.rs", "a/b.rs"], ""),
            group("", &["c/mod.rs"], ""),
            group("Many", &["1", "2", "3", "4", "5", "6", "7", "8"], ""),
        ];
        let body = report.render(&[], &Decisions::default(), &Links::new(), &Look::default());
        assert!(body.contains("| **One**<br>`a/mod.rs`, `b.rs` |"), "{body}");
        assert!(body.contains("\n| `c/mod.rs` |"));
        assert!(body.contains("`5`, `6` and 2 more |"));
    }

    #[test]
    fn too_much_text_is_left_out_without_breaking_the_comment() {
        let long = "<@&|`] ".repeat(3_000);
        let mut report = report();
        report.summary.overview.clone_from(&long);
        report.summary.focus = vec![long.clone(); 40];
        report.summary.walkthrough = vec![group(&long, &[&long, "x"], &long); 40];
        report.not_reviewed = (0..40).map(|_| left_out(&long)).collect();
        let all = [Measure::Complexity, Measure::Nesting].map(|own| (own, None, u32::MAX));
        report.clarity.harder = vec![harder(&long, &long, &all); 40];
        report.clarity.half_read = vec![long.clone(); 40];
        let sizes = [1, 2, 7, 60].into_iter();
        for (count, look) in
            sizes.flat_map(|size| [(size, Look::default()), (size, with_address())])
        {
            let findings = all_kinds().into_iter().cycle().take(count * 4);
            let findings = findings.map(|finding| StoredFinding {
                title: long.clone(),
                explanation: long.clone(),
                path: long.clone(),
                ..finding
            });
            let findings: Vec<_> = findings.collect();
            let body = report.render(&findings, &Decisions::default(), &Links::new(), &look);
            read_whole(&body).assert_reaches_nobody();
            assert!(body.contains("did not fit here"));
            assert!(
                body.contains(" **Security** · "),
                "the worst one is missing"
            );
        }
    }

    #[test]
    fn a_long_path_leaves_room_for_the_other_column() {
        let long = "a-very-long-name-of-a-component-that-goes-on.integration.test.tsx";
        let text = table(&[group("One", &[long, "src/short.rs"], "Adds it.")], 9_000);
        assert!(
            text.contains("`a-very-long-name...egration.test.tsx`, `short.rs`"),
            "{text}"
        );
        assert_eq!(narrow(&"é".repeat(99)).chars().count(), MAX_CELL_CHARS);
    }

    #[test]
    fn a_table_never_takes_more_than_its_room() {
        let groups = [group("One", &["a.rs"], "Adds it.")];
        for room in NOTE_BYTES..200 {
            let text = table(&groups, room);
            assert!(text.len() <= room, "{} in {room}", text.len());
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(2_000))]

        #[test]
        fn hostile_text_stays_in_its_place(
            overview in hostile_text(),
            label in hostile_text(),
            line in hostile_text(),
            path in hostile_text(),
            title in hostile_text(),
            explanation in hostile_text(),
            has_address: bool,
        ) {
            let look = if has_address { with_address() } else { Look::default() };
            let mut report = report();
            report.summary.overview = overview;
            report.summary.focus = vec![line.clone()];
            report.summary.walkthrough = vec![
                group(&label, &[&path], &line),
                group("Last", &["last.py"], "The end."),
            ];
            report.not_reviewed = vec![left_out(&path)];
            report.clarity.harder = vec![harder(&path, &title, &[(Measure::Nesting, None, 4)])];
            report.clarity.half_read = vec![path.clone()];
            let findings = all_kinds().into_iter().map(|finding| StoredFinding {
                title: title.clone(),
                explanation: explanation.clone(),
                path: path.clone(),
                ..finding
            });
            let findings: Vec<_> = findings.collect();
            let ids = findings.iter().map(|finding| finding.fingerprint.clone());
            let links = ids.map(|id| (id, URL.to_owned())).collect();
            let body = report.render(&findings, &Decisions::default(), &links, &look);
            let shown = read_whole(&body);
            shown.assert_reaches_nobody();
            prop_assert_eq!(shown.folds.len(), 7, "{:?}", body);
            prop_assert_eq!(shown.pictures.len(), 8, "{:?}", body);
            // An explanation can hold a table of its own, which ends with it.
            let own_rows = read(&findings[0].explanation_text()).table_rows;
            prop_assert_eq!(shown.table_rows, 2 + own_rows, "{:?}", body);
            prop_assert_eq!(shown.links, vec![URL; 3], "{:?}", body);
            let mut blocks = shown.blocks.iter().filter(|(language, _)| !language.is_empty());
            let prompt = &blocks.next().unwrap().1;
            prop_assert!(blocks.next().is_none(), "{:?}", body);
            // A line of its own could pass for another finding.
            prop_assert_eq!(prompt.matches("\n\n- ").count(), 4, "{:?}", prompt);
        }
    }
}
