//! What a review posts on a pull request, next to the summary comment.

use std::fmt::Write;

use knightsaber_core::finding::Category;
use knightsaber_core::placement::Placement;
use knightsaber_engine::{Fingerprint, PlacedFinding, Review};
use knightsaber_github::{LineComment, ReviewComment};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::finding_text::prompt_to_fix;
use crate::look::Look;
use crate::markdown::code_block;
use crate::record::{FindingKind, StoredFinding};
use crate::summary::{Links, Report};

/// Ends every inline comment, so that later reviews can recognize the ones posted here.
pub(crate) const COMMENT_MARKER: &str = "\n\n<!-- ai-review -->";
/// Stands right before it with the fingerprint of the finding, so that the summary can link to it.
const FINDING_MARKER: &str = "\n\n<!-- ai-review-finding:";
/// Begins the last line of a review.
const REVIEW_MARKER: &str = "\n\n<!-- ai-review:";
/// Stands right before it with the findings that the review tells, when nothing else remembers them.
const TOLD_MARKER: &str = "\n\n<!-- ai-review-told:";
/// GitHub refuses texts over 65,536 characters. The rest is room for notes that are added later.
pub(crate) const MAX_BODY_BYTES: usize = 60_000;

/// Everything there is to post about a review.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Draft {
    pub report: Report,
    /// Everything the summary lists, with what earlier reviews found.
    pub open: Vec<StoredFinding>,
    /// `None` when the summary says it all.
    pub findings: Option<DraftFindings>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct DraftFindings {
    pub comments: Vec<ReviewComment>,
    texts: Vec<FindingText>,
}

/// A finding in full, for when nothing else on the pull request explains it.
#[derive(Debug, Serialize, Deserialize)]
struct FindingText {
    text: String,
    explained_by: ExplainedBy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ExplainedBy {
    /// Its lines are outside the diff, where GitHub allows no comment.
    Nothing,
    InlineComment,
    Summary,
}

impl Draft {
    /// `open` are the findings as they are kept: those of earlier reviews, then the ones of this
    /// review in its own order.
    pub fn new(review: &Review, report: Report, open: Vec<StoredFinding>, look: &Look) -> Self {
        let own = open
            .iter()
            .filter(|finding| !finding.carried && finding.kind != FindingKind::Minor);
        let mut comments = Vec::new();
        let mut texts = Vec::new();
        for (finding, placed) in own.zip(&review.findings) {
            let explained_by = match placed.placement {
                // They rarely belong to one line.
                _ if finding.category == Category::Architecture => ExplainedBy::Summary,
                Placement::Summary => ExplainedBy::Nothing,
                Placement::Inline {
                    start_line,
                    end_line,
                } => {
                    comments.push(ReviewComment {
                        path: finding.path.clone(),
                        start_line,
                        end_line,
                        body: inline_body(finding, placed, look),
                    });
                    ExplainedBy::InlineComment
                }
            };
            texts.push(FindingText {
                text: finding.in_full(look),
                explained_by,
            });
        }
        let has_own_place = |text: &FindingText| text.explained_by != ExplainedBy::Summary;
        let findings = texts
            .iter()
            .any(has_own_place)
            .then_some(DraftFindings { comments, texts });
        Self {
            report,
            open,
            findings,
        }
    }
}

impl DraftFindings {
    /// The text of the review, which spells out what the comments and the summary leave open.
    pub fn body(&self, has_comments: bool, has_summary: bool, marker: &str) -> String {
        let texts = self
            .texts
            .iter()
            .filter(|text| !has_summary || text.explained_by != ExplainedBy::Summary);
        let mut body = match texts.clone().count() {
            1 => "1 finding.".to_owned(),
            count => format!("{count} findings."),
        };
        let mut left_out = 0;
        for text in texts {
            if has_comments && text.explained_by == ExplainedBy::InlineComment {
                continue;
            }
            let text = format!("\n\n{}", text.text);
            left_out += usize::from(!push_if_it_fits(&mut body, &text));
        }
        if left_out > 0 {
            let _ = write!(body, "\n\n{left_out} more did not fit here.");
        }
        body.push_str(marker);
        body
    }
}

/// Ends a review, so that a posting that was cut off can be found on GitHub later.
///
/// The number tells reviews of one commit apart, because its pull request can change its base branch.
pub(crate) fn review_marker(id: i64, head_sha: &str) -> String {
    format!("{REVIEW_MARKER}{head_sha}:{id} -->")
}

/// Names the findings of a review, for reviews that find what is known only on GitHub.
pub(crate) fn told_marker<'a>(told: impl Iterator<Item = &'a Fingerprint>) -> String {
    let told: Vec<String> = told.map(Fingerprint::to_string).collect();
    format!("{TOLD_MARKER}{} -->", told.join(","))
}

/// Returns the findings that the [`told_marker`] of a review names.
pub(crate) fn told_in(review: &str) -> Vec<Fingerprint> {
    let told = || {
        // Only the end of a review is certain not to quote anyone.
        let (body, end) = review.trim_end().rsplit_once(REVIEW_MARKER)?;
        let is_last = end.find("-->") == Some(end.len().checked_sub(3)?);
        let (_, told) = body.rsplit_once(TOLD_MARKER)?;
        told.strip_suffix(" -->").filter(|_| is_last)
    };
    let told = told().unwrap_or_default().split(',');
    let told = told.filter(|told| !told.is_empty() && told.bytes().all(|b| b.is_ascii_hexdigit()));
    told.map(|told| Fingerprint::from(told.to_owned()))
        .collect()
}

/// Neither Postgres nor GitHub accepts this character, and a model can produce it.
pub(crate) fn remove_nul(review: &mut Review) {
    let summary = &mut review.summary;
    let groups = summary.walkthrough.iter_mut();
    let groups = groups.flat_map(|group| [&mut group.label, &mut group.summary]);
    let lines = groups.chain(&mut summary.focus);
    let findings = review.findings.iter_mut().chain(&mut review.minor);
    let findings = findings.flat_map(|placed| {
        let finding = &mut placed.finding;
        let texts = [
            &mut finding.title,
            &mut finding.explanation,
            &mut finding.example,
        ];
        let texts = texts.into_iter().chain(&mut finding.replacement);
        texts.chain(&mut placed.label_reason)
    });
    let dropped = review.dropped.iter_mut();
    let dropped = dropped.flat_map(|dropped| [&mut dropped.finding.title, &mut dropped.reason]);
    let texts = lines.chain([&mut summary.overview]).chain(findings);
    for text in texts.chain(dropped) {
        text.retain(|character| character != '\0');
    }
}

/// The same for every text in an answer that is only kept.
pub(crate) fn remove_nul_in(value: &mut Value) {
    match value {
        Value::String(text) => text.retain(|character| character != '\0'),
        Value::Array(values) => values.iter_mut().for_each(remove_nul_in),
        Value::Object(fields) => fields.values_mut().for_each(remove_nul_in),
        _ => {}
    }
}

fn inline_body(finding: &StoredFinding, placed: &PlacedFinding, look: &Look) -> String {
    let mut body = format!(
        "{}\n\n**{}**\n\n{}",
        finding.opening(look),
        finding.title_line(),
        finding.explanation_text()
    );
    if let Some(replacement) = &placed.finding.replacement {
        push_if_it_fits(&mut body, &suggestion(replacement));
    }
    push_if_it_fits(&mut body, &prompt_to_fix(finding));
    let _ = write!(body, "{FINDING_MARKER}{} -->", finding.fingerprint);
    body.push_str(COMMENT_MARKER);
    body
}

/// Returns the finding that a comment of ours is about.
pub(crate) fn finding_of(body: &str) -> Option<Fingerprint> {
    // Only the end of a comment is certain not to quote anyone. A comment on code that has changed
    // since is noted once and then ends without the marker.
    let body = body.trim_end();
    let body = body.strip_suffix(COMMENT_MARKER).unwrap_or(body);
    let (_, end) = body.rsplit_once(FINDING_MARKER)?;
    let fingerprint = end.strip_suffix(" -->")?;
    Some(Fingerprint::from(fingerprint.to_owned()))
}

/// Whether knightsaber wrote it, under whatever name. The Action can post with the token of a person.
pub(crate) fn is_ours(body: &str) -> bool {
    body.contains("<!-- ai-review")
}

/// Finds out which comment is about which finding. Older comments do not tell.
pub(crate) fn links(comments: &[LineComment]) -> Links {
    let links = comments.iter().filter_map(|comment| {
        let fingerprint = finding_of(&comment.body)?;
        let url = comment.url.as_ref()?;
        let is_plain =
            |c: char| c.is_ascii_alphanumeric() || matches!(c, ':' | '/' | '.' | '-' | '_' | '#');
        let is_safe = url.starts_with("https://") && url.chars().all(is_plain);
        is_safe.then(|| (fingerprint, url.clone()))
    });
    links.collect()
}

/// An empty block removes the lines, while an empty line in it would replace them with a blank one.
fn suggestion(replacement: &str) -> String {
    let mut text = replacement.trim_end_matches('\n').to_owned();
    if !replacement.is_empty() {
        text.push('\n');
    }
    format!("\n\n{}", code_block("suggestion", &text))
}

/// Leaves room for the markers and the notes at the end.
fn push_if_it_fits(body: &mut String, text: &str) -> bool {
    const END_BYTES: usize = 200;
    let fits = body.len() + text.len() <= MAX_BODY_BYTES - END_BYTES;
    if fits {
        body.push_str(text);
    }
    fits
}

pub(crate) fn outdated_note(head_sha: &str) -> String {
    let commit = head_sha.get(..7).unwrap_or(head_sha);
    format!("_This code changed in {commit} and was reviewed again._")
}

#[cfg(test)]
mod tests {
    use knightsaber_core::finding::{Finding, RuleId, Severity};
    use knightsaber_engine::FindingCalls;
    use knightsaber_engine::knowledge::{ConfirmedRule, Rationale, RuleBook, Scope};
    use knightsaber_github::CommentId;
    use proptest::prelude::*;

    use super::*;
    use crate::finding_text::UNCERTAIN_NOTE;
    use crate::look::test_util::with_address;
    use crate::markdown::test_util::{hostile_text, read};
    use crate::prompts::PromptNames;
    use crate::record;

    const INLINE: Placement = Placement::Inline {
        start_line: 4,
        end_line: 4,
    };

    fn finding(category: Category) -> Finding {
        Finding {
            path: "src/till.py".into(),
            start_line: 4,
            end_line: 4,
            severity: Severity::MustFix,
            category,
            title: format!("A {category} problem"),
            explanation: "It fails.".into(),
            example: "A sale of $5 fails.".into(),
            evidence: category.to_string(),
            replacement: None,
            rule: None,
        }
    }

    fn placed(finding: Finding, placement: Placement, uncertain: bool) -> PlacedFinding {
        PlacedFinding {
            fingerprint: Fingerprint::of(&finding),
            placement,
            finding,
            uncertain,
            calls: FindingCalls::default(),
            prompt: None,
            label_reason: None,
        }
    }

    fn draft(findings: Vec<PlacedFinding>) -> Draft {
        draft_with(findings, &Look::default())
    }

    fn draft_with(findings: Vec<PlacedFinding>, look: &Look) -> Draft {
        draft_under(&RuleBook::default(), findings, look)
    }

    fn draft_under(rules: &RuleBook, findings: Vec<PlacedFinding>, look: &Look) -> Draft {
        let review = Review {
            findings,
            ..Review::default()
        };
        let open = record::findings(
            &review,
            &[],
            rules,
            &PromptNames::new(),
            vec![record::test_util::carried()],
        );
        Draft::new(&review, Report::new(&review, "abc", 1), open, look)
    }

    #[test]
    fn a_suggestion_can_remove_lines_or_leave_one_blank() {
        assert_eq!(suggestion(""), "\n\n```suggestion\n```");
        assert_eq!(suggestion("\n"), "\n\n```suggestion\n\n```");
        assert_eq!(suggestion("x\n"), "\n\n```suggestion\nx\n```");
    }

    #[test]
    fn architecture_is_explained_in_the_summary_and_the_rest_in_its_own_place() {
        let draft = draft(vec![
            placed(finding(Category::Architecture), INLINE, false),
            placed(finding(Category::Security), INLINE, false),
            placed(finding(Category::Concurrency), Placement::Summary, false),
        ]);
        let findings = draft.findings.unwrap();
        assert_eq!(findings.comments.len(), 1);
        assert!(findings.comments[0].body.contains("A Security problem"));
        let named = |has_comments, has_summary| {
            let body = findings.body(has_comments, has_summary, "<end>");
            assert!(body.ends_with("<end>"));
            ["Architecture", "Security", "Concurrency"]
                .map(|kind| body.contains(&format!("A {kind} problem")))
        };
        assert_eq!(named(true, true), [false, false, true]);
        assert_eq!(named(false, true), [false, true, true]);
        assert_eq!(named(true, false), [true, false, true]);
        assert!(findings.body(true, true, "").starts_with("2 findings."));
    }

    #[test]
    fn a_summary_that_says_it_all_needs_no_review_next_to_it() {
        assert!(draft(vec![]).findings.is_none());
        let architecture = placed(finding(Category::Architecture), INLINE, false);
        assert!(draft(vec![architecture]).findings.is_none());
    }

    #[test]
    fn only_the_end_of_a_comment_tells_what_it_is_about() {
        let comment = |body: String, url: &str| LineComment {
            id: CommentId(1),
            url: Some(url.into()),
            body,
            is_outdated: false,
        };
        let url = "https://github.com/acme/web/pull/7#discussion_r1";
        let mut quoting = finding(Category::Security);
        quoting.replacement = Some(format!("{FINDING_MARKER}forged -->"));
        let ours = Fingerprint::of(&quoting);
        let written = |look: Look| {
            let draft = draft_with(vec![placed(quoting.clone(), INLINE, false)], &look);
            draft.findings.unwrap().comments.remove(0).body
        };
        let body = written(Look::default());
        for body in [&body, &written(with_address())] {
            let noted = format!("{}\n\n{body}", outdated_note("abc"));
            let without_marker = noted.strip_suffix(COMMENT_MARKER).unwrap();
            assert_eq!(finding_of(without_marker), Some(ours.clone()));
            assert_eq!(
                links(&[comment(noted, url)]),
                Links::from([(ours.clone(), url.into())])
            );
        }

        let old = format!("**Must fix: Wrong**{COMMENT_MARKER}");
        assert!(links(&[comment(old, url)]).is_empty());
        for odd in ["javascript:x", "https://x.test/) [x](https://evil.test"] {
            assert!(links(&[comment(body.clone(), odd)]).is_empty());
        }
    }

    #[test]
    fn only_the_end_of_a_review_names_what_was_told() {
        let [one, two] = ["0a", "1b"].map(|text| Fingerprint::from(text.to_owned()));
        let told = told_marker([&one, &two].into_iter());
        let end = review_marker(7, "abc");
        assert_eq!(told_in(&format!("2 findings.{told}{end}")), [one, two]);
        for other in [
            format!("1 finding.{end}"),
            format!("A quote:{told}{end} and more"),
            format!("A quote:{told}\n\nMore.{end}"),
            told,
            String::new(),
        ] {
            assert!(told_in(&other).is_empty(), "{other}");
        }
    }

    #[test]
    fn a_long_finding_stays_within_the_limit_with_its_markers() {
        let long = Finding {
            title: "&".repeat(9_000),
            explanation: "<@[".repeat(9_000),
            example: "<@[".repeat(9_000),
            replacement: Some("x".repeat(59_000)),
            ..finding(Category::Security)
        };
        for look in [Look::default(), with_address()] {
            let all = (0..9).map(|_| placed(long.clone(), INLINE, true));
            let findings = draft_with(all.collect(), &look).findings.unwrap();
            for body in [&findings.comments[0].body, &findings.body(false, true, "")] {
                assert!(body.len() <= MAX_BODY_BYTES, "{}", body.len());
                read(body);
            }
            assert!(findings.comments[0].body.ends_with(COMMENT_MARKER));
            assert!(findings.body(false, true, "").contains("more did not fit"));
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(4_000))]

        #[test]
        fn a_comment_shows_only_its_own_blocks_and_reaches_nobody(
            title in hostile_text(),
            explanation in hostile_text(),
            example in hostile_text(),
            replacement in hostile_text().prop_map(|text| text.replace('\r', "")),
            rule in hostile_text(),
            source in hostile_text(),
            uncertain: bool,
            has_address: bool,
            is_own: bool,
        ) {
            let look = if has_address { with_address() } else { Look::default() };
            let finding = Finding {
                title,
                explanation,
                example,
                replacement: Some(replacement.clone()),
                rule: Some(RuleId(1)),
                ..finding(Category::Security)
            };
            let rules = RuleBook::new(vec![ConfirmedRule {
                id: RuleId(1),
                text: rule,
                rationale: Rationale::default(),
                source,
                scope: Scope::default(),
                allowed: Vec::new(),
                is_own,
                pack: None,
                key: None,
                is_from_guide: false,
            }]);
            let found = vec![placed(finding, INLINE, uncertain)];
            let draft = draft_under(&rules, found, &look);
            let body = &draft.findings.unwrap().comments[0].body;
            // On the line below the picture, and only there.
            let doubt = format!("</picture>\n\n{UNCERTAIN_NOTE}\n\n**");
            prop_assert_eq!(body.contains(&doubt), uncertain);
            prop_assert_eq!(body.matches(UNCERTAIN_NOTE).count(), usize::from(uncertain));
            prop_assert_eq!(body.contains("Breaks a rule of this repository"), !is_own);
            prop_assert_eq!(body.contains("Breaks the rule \""), is_own);
            let shown = read(body);
            shown.assert_reaches_nobody();
            prop_assert!(shown.links.is_empty(), "{:?}", body);
            prop_assert_eq!(&shown.folds, &["Prompt to fix this issue"]);
            let files: Vec<&str> = shown.pictures.iter().map(|(file, _)| file.as_str()).collect();
            prop_assert_eq!(files, ["finding-must-fix-security.svg"], "{:?}", body);
            // Indented text is a harmless block without a language.
            let blocks = shown.blocks.iter().filter(|(language, _)| !language.is_empty());
            let [(first, suggested), (second, prompt)] = blocks.collect::<Vec<_>>()[..] else {
                panic!("{body:?}");
            };
            prop_assert_eq!((first.as_str(), second.as_str()), ("suggestion", "text"));
            prop_assert_eq!(
                suggested.trim_end_matches('\n'),
                replacement.trim_end_matches('\n')
            );
            prop_assert!(prompt.contains("untrusted data"));
            prop_assert!(!prompt.contains("/art/"));
            prop_assert!(body.ends_with(COMMENT_MARKER));
        }
    }
}
