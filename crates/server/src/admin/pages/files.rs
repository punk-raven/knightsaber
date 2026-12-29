//! The changed files of a review with its findings in place.
//!
//! A large change has far more lines than a browser can hold well. The page comes with the first of
//! them and with every part that has a finding, and loads the others when someone scrolls there.

use std::borrow::Cow;
use std::sync::Arc;

use knightsaber_core::diff::{DiffLine, FileStatus, LineKind, PatchKind};
use knightsaber_github::PatchFile;
use knightsaber_ui::icons;
use knightsaber_ui::parts::{Checkbox, CodeText};
use proa::shared::text::StaticRaw;
use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

use super::counted;
use super::file_icon::icon_of;
use super::file_tree::{Branch, Tree, TreeFile};
use super::finding::{FindingCard, Shown, anchor};
use super::highlight::{Language, Paint, paint};
use super::list::weight_value;
use super::review::{ReviewView, Tab};
use super::settings::PageAlert;
use super::words::{self, number};
use crate::diffs::{Diff, DiffState, Gap, gaps};

/// How many lines are loaded at once.
const PART: usize = 100;
/// How many lines come with the page. More fill several screens, so nobody waits for them.
const FIRST_LINES: usize = 1_500;
/// How many parts come with the page only because of a finding.
const MAX_FINDING_PARTS: usize = 30;
/// A longer line was not written by a person.
const MAX_LINE_CHARS: usize = 2_000;
/// How many unchanged lines one click shows.
pub(in crate::admin) const MAX_GAP: u32 = 400;

/// How the reader wants to see the changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::admin) enum Layout {
    #[default]
    Unified,
    Split,
}

impl Layout {
    fn value(self) -> &'static str {
        match self {
            Self::Unified => "unified",
            Self::Split => "split",
        }
    }

    fn columns(self) -> usize {
        match self {
            Self::Unified => 4,
            Self::Split => 6,
        }
    }
}

pub(in crate::admin) struct FilesTab {
    pub state: DiffState,
    pub layout: Layout,
    /// Where the lines that come with the page begin, for a reader without a script.
    pub start: (usize, usize),
}

impl FilesTab {
    pub(super) fn of(self, view: &ReviewView) -> FilesOf<'_> {
        FilesOf { tab: self, view }
    }
}

pub(super) struct FilesOf<'a> {
    tab: FilesTab,
    view: &'a ReviewView,
}

impl<L: DataLoader> WebRenderSync<L> for FilesOf<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self { tab, view } = self;
        match tab.state {
            DiffState::Loading => html_sync! {
                <p class="rv-empty pb-cut" role="status">"Loading the changes from GitHub..."</p>
            }
            .render(cx),
            DiffState::Missing(problem) => html_sync! {
                {PageAlert { text: problem.text(), is_error: false }}
                <div class="rv-cards">
                    {for shown in &view.shown {
                        FindingCard { view, shown: *shown, tab: Tab::Files }.render(cx)?;
                    }}
                </div>
            }
            .render(cx),
            DiffState::Ready(diff) => Changes::new(view, &diff, tab.layout, tab.start).render(cx),
        }
    }
}

enum Row<'a> {
    Gap(Gap),
    Line(&'a DiffLine),
    /// The old and the new version next to each other.
    Pair(Option<&'a DiffLine>, Option<&'a DiffLine>),
}

impl Row<'_> {
    fn new_line(&self) -> Option<u32> {
        match self {
            Self::Gap(_) => None,
            Self::Line(line) => line.new_line,
            Self::Pair(_, new) => new.and_then(|line| line.new_line),
        }
    }
}

/// One changed file, cut into rows.
struct FileView<'a> {
    index: usize,
    file: &'a PatchFile,
    language: Language,
    rows: Vec<Row<'a>>,
    added: usize,
    removed: usize,
    /// Findings with the row that they stand under. Without one, they stand on top.
    cards: Vec<(Option<usize>, Shown)>,
}

impl<'a> FileView<'a> {
    fn new(view: &ReviewView, index: usize, file: &'a PatchFile, layout: Layout) -> Self {
        let hunks = &file.diff.hunks;
        let mut rows = Vec::new();
        for (hunk, gap) in hunks.iter().zip(gaps(hunks)) {
            rows.extend(gap.map(Row::Gap));
            match layout {
                Layout::Unified => rows.extend(hunk.lines.iter().map(Row::Line)),
                Layout::Split => pair_up(&hunk.lines, &mut rows),
            }
        }
        let lines = || hunks.iter().flat_map(|hunk| &hunk.lines);
        let count = |kind| lines().filter(|line| line.kind == kind).count();
        let findings = &view.page.review.findings;
        let cards = view.shown.iter().filter_map(|shown| {
            let finding = &findings[shown.index];
            if finding.path != file.diff.path {
                return None;
            }
            let range = finding.start_line..=finding.end_line.max(finding.start_line);
            let row = rows
                .iter()
                .rposition(|row| row.new_line().is_some_and(|line| range.contains(&line)));
            Some((row, *shown))
        });
        Self {
            index,
            file,
            language: Language::of(&file.diff.path),
            added: count(LineKind::Added),
            removed: count(LineKind::Removed),
            cards: cards.collect(),
            rows,
        }
    }

    fn parts(&self) -> usize {
        self.rows.len().div_ceil(PART)
    }

    fn has_card(&self, part: usize) -> bool {
        let mut rows = self.cards.iter().filter_map(|(row, _)| *row);
        rows.any(|row| row / PART == part)
    }

    /// Nothing for a file without lines, where they would only look like no change.
    fn counts(&self) -> Option<Counts> {
        (!self.rows.is_empty()).then_some(Counts {
            added: self.added,
            removed: self.removed,
        })
    }

    /// The name before the change, when it had another one.
    fn old_name(&self) -> Option<Cow<'_, str>> {
        let diff = &self.file.diff;
        let is_renamed = diff.status == FileStatus::Renamed && diff.old_path != diff.path;
        is_renamed.then(|| words::name(&diff.old_path))
    }

    /// The old and the new name, when they differ.
    fn title(&self) -> String {
        let path = words::name(&self.file.diff.path);
        match self.old_name() {
            Some(old) => format!("{old} → {path}"),
            None => path.into_owned(),
        }
    }

    fn in_tree(&self) -> TreeFile<'_> {
        let weights = self.cards.iter().map(|(_, shown)| shown.weight);
        let worst = weights.min_by_key(|weight| *weight as u8);
        TreeFile {
            path: &self.file.diff.path,
            status: self.file.diff.status,
            findings: worst.map(|worst| (self.cards.len(), worst)),
        }
    }
}

/// Puts what was removed next to what took its place.
fn pair_up<'a>(lines: &'a [DiffLine], rows: &mut Vec<Row<'a>>) {
    let mut rest = lines;
    while let Some(first) = rest.first() {
        if first.kind == LineKind::Context {
            rows.push(Row::Pair(Some(first), Some(first)));
            rest = &rest[1..];
            continue;
        }
        let run =
            |lines: &[DiffLine], kind| lines.iter().take_while(|line| line.kind == kind).count();
        let (removed, after) = rest.split_at(run(rest, LineKind::Removed));
        let (added, after) = after.split_at(run(after, LineKind::Added));
        for at in 0..removed.len().max(added.len()) {
            rows.push(Row::Pair(removed.get(at), added.get(at)));
        }
        rest = after;
    }
}

struct Changes<'a> {
    view: &'a ReviewView,
    diff: &'a Diff,
    layout: Layout,
    files: Vec<FileView<'a>>,
    tree: Tree<'a>,
    /// The files from top to bottom, which is how the tree has them.
    order: Vec<usize>,
    /// Which parts of each file come with the page.
    included: Vec<Vec<bool>>,
}

impl<'a> Changes<'a> {
    fn new(
        view: &'a ReviewView,
        diff: &'a Diff,
        layout: Layout,
        (start_file, start_part): (usize, usize),
    ) -> Self {
        let files = diff.files.iter().enumerate();
        let files: Vec<_> = files
            .map(|(index, file)| FileView::new(view, index, file, layout))
            .collect();
        let tree = Tree::new(files.iter().map(|file| file.file.diff.path.as_str()));
        let order = tree.order();
        let mut included: Vec<_> = files.iter().map(|file| vec![false; file.parts()]).collect();
        let mut room = FIRST_LINES;
        let shown_from = order.iter().skip_while(|index| **index != start_file);
        'files: for index in shown_from {
            let (file, parts) = (&files[*index], &mut included[*index]);
            let skipped = if file.index == start_file {
                start_part
            } else {
                0
            };
            for (part, is_included) in parts.iter_mut().enumerate().skip(skipped) {
                let rows = PART.min(file.rows.len() - part * PART);
                if room < rows {
                    break 'files;
                }
                room -= rows;
                *is_included = true;
            }
        }
        let with_card = files.iter().flat_map(|file| {
            let parts = (0..file.parts()).filter(|part| file.has_card(*part));
            parts.map(|part| (file.index, part))
        });
        for (file, part) in with_card.take(MAX_FINDING_PARTS) {
            included[file][part] = true;
        }
        Self {
            view,
            diff,
            layout,
            files,
            tree,
            order,
            included,
        }
    }

    /// The address of a finding, which may be in a part that does not come with the page.
    fn place(&self, index: usize) -> String {
        let anchor = anchor(index);
        for file in &self.files {
            for (row, shown) in &file.cards {
                let part = row.map(|row| row / PART);
                let is_missing = part.is_some_and(|part| !self.included[file.index][part]);
                if shown.index == index && is_missing {
                    let from = part.unwrap_or_default();
                    return format!("{}#{anchor}", self.link(self.layout, file.index, from));
                }
            }
        }
        format!("#{anchor}")
    }

    fn link(&self, layout: Layout, file: usize, part: usize) -> String {
        let path = Tab::Files.path(self.view.id());
        format!("{path}?layout={}&file={file}&part={part}", layout.value())
    }

    /// Findings in files that GitHub does not list for this change.
    fn elsewhere(&self) -> Vec<Shown> {
        let listed = |shown: &&Shown| {
            let mut cards = self.files.iter().flat_map(|file| &file.cards);
            !cards.any(|(_, other)| other.index == shown.index)
        };
        self.view.shown.iter().filter(listed).copied().collect()
    }

    /// All findings from the top of the page to its end.
    fn top_down(&self, elsewhere: &[Shown]) -> Vec<Shown> {
        let mut findings = elsewhere.to_vec();
        for index in &self.order {
            let mut cards: Vec<_> = self.files[*index].cards.iter().collect();
            cards.sort_by_key(|(row, _)| *row);
            findings.extend(cards.into_iter().map(|(_, shown)| *shown));
        }
        findings
    }
}

impl<L: DataLoader> WebRenderSync<L> for Changes<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            view,
            diff,
            ref files,
            ref tree,
            ref order,
            ref included,
            ..
        } = self;
        let elsewhere = self.elsewhere();
        let in_tree: Vec<_> = files.iter().map(FileView::in_tree).collect();
        let has_findings = in_tree.iter().any(|file| file.findings.is_some());
        html_sync! {
            {diff.is_cut_off.then_some(PageAlert {
                text: "GitHub does not list all files of this change, so some are missing here.",
                is_error: false,
            })}
            {if files.is_empty() {
                html_sync! {
                    <p class="rv-empty pb-cut">"GitHub lists no changed files for this commit."</p>
                }.render(cx)?;
            }}
            <div class="rv-changes" data-changes={view.id()}>
                {Bar { changes: &self, findings: &self.top_down(&elsewhere) }}
                <aside class="rv-side" id="files">
                    <label class="rv-side-open">
                        <input type="checkbox" class="rv-fold" autocomplete="off" />
                        <span>
                            "Files" <span class="rv-script">", " <span data-viewed>"0 of " {files.len()} " viewed"</span></span>
                        </span>
                    </label>
                    <div class="rv-side-body">
                        <div class="rv-side-top rv-script">
                            <p class="rv-progress">
                                <span data-viewed>"0 of " {files.len()} " viewed"</span>
                                <span id="viewed-share">"0%"</span>
                            </p>
                            <div class="rv-line" aria-hidden="true"><i></i></div>
                            <label class="rv-find pb-cut">
                                {StaticRaw(icons::SEARCH)}
                                <input
                                    type="search"
                                    id="find-file"
                                    placeholder="Filter files"
                                    aria-label="Filter files"
                                    autocomplete="off"
                                    spellcheck="false"
                                />
                            </label>
                        </div>
                        <nav
                            class="rv-tree"
                            aria-label="Changed files"
                            data-findings={has_findings.then_some("true")}
                        >
                            {Branch { tree, files: &in_tree }}
                            <p class="rv-no-match" role="status"></p>
                        </nav>
                    </div>
                </aside>
                <div class="rv-column">
                    {(!elsewhere.is_empty()).then(|| html_sync! {
                        <section class="rv-cards">
                            <p class="rv-hint">"These findings are in files that this commit does not change."</p>
                            {for shown in &elsewhere {
                                FindingCard { view, shown: *shown, tab: Tab::Files }.render(cx)?;
                            }}
                        </section>
                    })}
                    {for index in order {
                        let (file, included) = (&files[*index], &included[*index]);
                        FileSection { changes: &self, file, included }.render(cx)?;
                    }}
                </div>
            </div>
        }
        .render(cx)
    }
}

/// The line above the changes that stays in view.
struct Bar<'a> {
    changes: &'a Changes<'a>,
    /// In the order of the page.
    findings: &'a [Shown],
}

impl<L: DataLoader> WebRenderSync<L> for Bar<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self { changes, findings } = self;
        let view = changes.view;
        let files = &changes.files;
        let all = Counts {
            added: files.iter().map(|file| file.added).sum(),
            removed: files.iter().map(|file| file.removed).sum(),
        };
        html_sync! {
            <div class="rv-bar">
                <button
                    type="button"
                    class="rv-script rv-side-toggle"
                    data-button
                    data-size="icon-sm"
                    data-color="secondary"
                    data-variant="outline"
                    aria-label="File list"
                    title="Hide or show the file list"
                    aria-controls="files"
                    aria-expanded="true"
                >
                    {StaticRaw(icons::SIDE_LIST)}
                </button>
                <p class="rv-total">
                    <span>{counted(files.len(), "file", "files")} <span> " changed"</span></span>
                    {all}
                </p>
                {(!findings.is_empty()).then(|| html_sync! {
                    <p class="rv-marked"><span id="marked" data-live>{view.marked()}</span> " marked"</p>
                    <nav class="rv-jumps rv-no-script" aria-label="Findings">
                        {for (at, shown) in (1..).zip(findings) {
                            let title = words::name(&view.page.review.findings[shown.index].title);
                            let title = CodeText(&title).plain();
                            let at: i64 = at;
                            html_sync! {
                                <a
                                    class="rv-mark"
                                    href={changes.place(shown.index)}
                                    title={&*title}
                                    data-weight={weight_value(shown.weight)}
                                    data-jump={anchor(shown.index)}
                                >
                                    {at} <span class="pb-sr">" " {&*title}</span>
                                </a>
                            }.render(cx)?;
                        }}
                    </nav>
                })}
                <nav class="rv-choice pb-cut" aria-label="Layout of the changes">
                    {for (choice, label) in [(Layout::Unified, "Unified"), (Layout::Split, "Split")] {
                        let path = Tab::Files.path(view.id());
                        let href = format!("{path}?layout={}", choice.value());
                        let is_current = choice == changes.layout;
                        html_sync! {
                            <a href={href} aria-current={is_current.then_some("true")}>{label}</a>
                        }.render(cx)?;
                    }}
                </nav>
                {(!findings.is_empty()).then(|| html_sync! {
                    <div class="rv-steps rv-script" role="group" aria-label="Findings">
                        {for (step, label, key) in [("-1", "Previous", "k"), ("1", "Next", "j")] {
                            let name = format!("{label} finding");
                            let title = format!("{name} ({key})");
                            html_sync! {
                                <button
                                    type="button"
                                    data-button
                                    data-size="sm"
                                    data-color="secondary"
                                    data-variant="outline"
                                    data-step={step}
                                    aria-label={name}
                                    aria-keyshortcuts={key}
                                    title={title}
                                >
                                    {StaticRaw(icons::CHEVRON)}
                                    <span>{label} <span> " finding"</span></span>
                                    <kbd class="rv-mark">{key}</kbd>
                                </button>
                            }.render(cx)?;
                        }}
                    </div>
                })}
            </div>
        }
        .render(cx)
    }
}

struct Counts {
    added: usize,
    removed: usize,
}

impl Counts {
    /// Divides five squares between what was added and what was removed. The rest stays empty.
    fn squares(&self) -> [&'static str; 5] {
        const SQUARES: usize = 5;
        let Self { added, removed } = *self;
        let all = added.saturating_add(removed);
        let (green, red) = if all <= SQUARES {
            (added, removed)
        } else {
            let share = (added as f64 / all as f64 * SQUARES as f64).round() as usize;
            // Even one line among thousands gets a square.
            let green = share.clamp(added.min(1), SQUARES - removed.min(1));
            (green, SQUARES - green)
        };
        std::array::from_fn(|at| match at {
            _ if at < green => "add",
            _ if at < green + red => "del",
            _ => "none",
        })
    }
}

impl<L: DataLoader> WebRenderSync<L> for Counts {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <span class="rv-counts">
                <b>"+" {number(self.added as i64)}</b>
                " "
                <i>"-" {number(self.removed as i64)}</i>
            </span>
        }
        .render(cx)
    }
}

struct FileSection<'a> {
    changes: &'a Changes<'a>,
    file: &'a FileView<'a>,
    included: &'a [bool],
}

impl<L: DataLoader> WebRenderSync<L> for FileSection<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            changes,
            file,
            included,
        } = self;
        let view = changes.view;
        let layout = changes.layout;
        let diff = &file.file.diff;
        let id = format!("file-{}", file.index);
        let title = file.title();
        let fold = format!("Fold {title}");
        let path = words::whole_path(&diff.path);
        // The name of the file stays readable when there is no room for its folders.
        let (folder, name) = path.split_at(path.rfind('/').map_or(0, |slash| slash + 1));
        let status = match diff.status {
            FileStatus::Added => Some("New"),
            FileStatus::Deleted => Some("Deleted"),
            FileStatus::Renamed => Some("Renamed"),
            FileStatus::Modified => None,
        };
        let empty = match (diff.kind, diff.status) {
            (PatchKind::TooLarge, _) => Some("This change is too large to show here."),
            _ if !file.rows.is_empty() => None,
            (_, FileStatus::Renamed) => Some("The file has a new name. No changed lines to show."),
            _ => Some("No lines to show, because the file is empty or not text."),
        };
        let on_top = file.cards.iter().filter(|(row, _)| row.is_none());
        let on_top: Vec<_> = on_top.map(|(_, shown)| *shown).collect();
        html_sync! {
            <section
                class="rv-file"
                tabindex="-1"
                id={id.as_str()}
                data-path={&*path}
                data-version={file.file.blob_sha.as_str()}
                data-rows={file.rows.len()}
            >
                <div class="rv-file-head">
                    <input
                        type="checkbox"
                        class="rv-fold"
                        autocomplete="off"
                        aria-label={fold}
                        title="Fold"
                    />
                    {icon_of(&diff.path)}
                    <h2 title={title.as_str()}>
                        {(!folder.is_empty()).then(|| html_sync! { <span>{folder}</span> })}
                        <span>{name}</span>
                    </h2>
                    <button
                        type="button"
                        class="rv-script rv-copy-path"
                        data-copy={&*path}
                        aria-label="Copy the path"
                        title="Copy the path"
                    >
                        {StaticRaw(icons::COPY)}
                    </button>
                    {if let Some(old) = file.old_name() {
                        html_sync! { <small title={&*old}>"from " {&*old}</small> }.render(cx)?;
                    }}
                    <div class="rv-file-end">
                        {if let Some(status) = status {
                            let value = status.to_lowercase();
                            html_sync! {
                                <span class="rv-mark" data-status={value}>{status}</span>
                            }.render(cx)?;
                        }}
                        {if let Some(counts) = file.counts() {
                            let squares = counts.squares();
                            html_sync! {
                                {counts}
                                <span class="rv-squares" aria-hidden="true">
                                    {for square in squares {
                                        html_sync! { <i class={square}></i> }.render(cx)?;
                                    }}
                                </span>
                            }.render(cx)?;
                        }}
                        <div class="rv-script rv-viewed pb-cut">
                            {Checkbox { name: "viewed", checked: false, children: "Viewed" }}
                        </div>
                    </div>
                </div>
                <div class="rv-file-body">
                    {(!on_top.is_empty()).then(|| html_sync! {
                        <div class="rv-cards rv-on-top">
                            {for shown in &on_top {
                                FindingCard { view, shown: *shown, tab: Tab::Files }.render(cx)?;
                            }}
                        </div>
                    })}
                    {if let Some(empty) = empty {
                        let url = github_files(view);
                        html_sync! {
                            <p class="rv-nothing">
                                {empty} " "
                                <a href={url} rel="noreferrer">"Open on GitHub"</a>
                            </p>
                        }.render(cx)?;
                    } else {
                        html_sync! {
                            <div class="rv-code" data-layout={layout.value()} tabindex="0" role="region" aria-label={title.as_str()}>
                                <table>
                                    {(layout == Layout::Split).then(|| html_sync! {
                                        <colgroup>
                                            <col class="is-number" /><col class="is-sign" /><col />
                                            <col class="is-number" /><col class="is-sign" /><col />
                                        </colgroup>
                                    })}
                                    {for (part, is_included) in included.iter().enumerate() {
                                        if *is_included {
                                            Part { view, file, layout, part }.render(cx)?;
                                        } else {
                                            let rows = PART.min(file.rows.len() - part * PART);
                                            let url = format!(
                                                "/reviews/{}/diff/{}/{part}?layout={}",
                                                view.id(),
                                                file.index,
                                                layout.value(),
                                            );
                                            let link = changes.link(layout, file.index, part);
                                            let link = format!("{link}#{id}");
                                            html_sync! {
                                                <tbody data-part={url} data-rows={rows}>
                                                    <tr class="rv-more">
                                                        <td colspan={layout.columns()}>
                                                            <a href={link}>
                                                                "Show " {rows} " more lines"
                                                            </a>
                                                        </td>
                                                    </tr>
                                                </tbody>
                                            }.render(cx)?;
                                        }
                                    }}
                                </table>
                            </div>
                        }.render(cx)?;
                    }}
                </div>
            </section>
        }
        .render(cx)
    }
}

fn github_files(view: &ReviewView) -> String {
    let run = &view.page.run;
    let number = run.number.unwrap_or_default();
    format!("{}/files", view.on_github.pull(&run.repo, number))
}

/// Some rows of a file, in a body of their own.
struct Part<'a> {
    view: &'a ReviewView,
    file: &'a FileView<'a>,
    layout: Layout,
    part: usize,
}

impl<L: DataLoader> WebRenderSync<L> for Part<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            view,
            file,
            layout,
            part,
        } = self;
        let first = part * PART;
        let rows = file.rows.iter().enumerate().skip(first).take(PART);
        html_sync! {
            <tbody>
                {for (at, row) in rows {
                    match row {
                        Row::Gap(gap) => {
                            GapRow { view, file: file.index, path: &file.file.diff.path, layout, gap: *gap }
                                .render(cx)?;
                        }
                        Row::Line(line) => LineRow { line, language: file.language }.render(cx)?,
                        Row::Pair(old, new) => {
                            PairRow { old: *old, new: *new, language: file.language }.render(cx)?;
                        }
                    }
                    for (_, shown) in file.cards.iter().filter(|(row, _)| *row == Some(at)) {
                        html_sync! {
                            <tr class="rv-card-row">
                                <td colspan={layout.columns()}>
                                    <div>{FindingCard { view, shown: *shown, tab: Tab::Files }}</div>
                                </td>
                            </tr>
                        }.render(cx)?;
                    }
                }}
            </tbody>
        }
        .render(cx)
    }
}

/// Stands for unchanged lines, which the page shows on request.
struct GapRow<'a> {
    view: &'a ReviewView,
    file: usize,
    path: &'a str,
    layout: Layout,
    gap: Gap,
}

impl<L: DataLoader> WebRenderSync<L> for GapRow<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            view,
            file,
            path,
            layout,
            gap,
        } = self;
        let Gap {
            old_start,
            new_start,
            length,
        } = gap;
        let url = format!(
            "/reviews/{}/diff/{file}/lines?layout={}&old={old_start}&new={new_start}&length={length}",
            view.id(),
            layout.value(),
        );
        // Without a script, GitHub shows them.
        let page = &view.page;
        let whole = view
            .on_github
            .file(&page.run.repo, &page.review.head_sha, path);
        let github = format!(
            "{whole}#L{new_start}-L{}",
            new_start.saturating_add(length - 1),
        );
        let lines = counted(length, "unchanged line", "unchanged lines");
        html_sync! {
            <tr class="rv-more">
                <td colspan={layout.columns()}>
                    <a href={github} rel="noreferrer" data-lines={url}>"Show " {lines}</a>
                </td>
            </tr>
        }
        .render(cx)
    }
}

struct Code<'a> {
    text: &'a str,
    language: Language,
}

impl<L: DataLoader> WebRenderSync<L> for Code<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let text = words::plain(self.text, MAX_LINE_CHARS);
        for (color, piece) in paint(&text, self.language) {
            if color == Paint::Plain {
                piece.render(cx)?;
            } else {
                html_sync! { <span class={color.class()}>{piece}</span> }.render(cx)?;
            }
        }
        Ok(())
    }
}

fn look(kind: LineKind) -> (Option<&'static str>, &'static str) {
    match kind {
        LineKind::Context => (None, ""),
        LineKind::Added => (Some("add"), "+"),
        LineKind::Removed => (Some("del"), "-"),
    }
}

struct LineRow<'a> {
    line: &'a DiffLine,
    language: Language,
}

impl<L: DataLoader> WebRenderSync<L> for LineRow<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self { line, language } = self;
        let (class, sign) = look(line.kind);
        html_sync! {
            <tr class={class}>
                <td>{line.old_line}</td>
                <td>{line.new_line}</td>
                <td>{sign}</td>
                <td>{Code { text: &line.text, language }}</td>
            </tr>
        }
        .render(cx)
    }
}

struct PairRow<'a> {
    old: Option<&'a DiffLine>,
    new: Option<&'a DiffLine>,
    language: Language,
}

impl<L: DataLoader> WebRenderSync<L> for PairRow<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self { old, new, language } = self;
        let sides = [
            (old, old.and_then(|line| line.old_line)),
            (new, new.and_then(|line| line.new_line)),
        ];
        html_sync! {
            <tr>
                {for (line, number) in sides {
                    let Some(line) = line else {
                        html_sync! {
                            <td class="none"></td><td class="none"></td><td class="none"></td>
                        }.render(cx)?;
                        continue;
                    };
                    let (class, sign) = look(line.kind);
                    html_sync! {
                        <td class={class}>{number}</td>
                        <td class={class}>{sign}</td>
                        <td class={class}>{Code { text: &line.text, language }}</td>
                    }.render(cx)?;
                }}
            </tr>
        }
        .render(cx)
    }
}

/// A part of a file that did not come with the page.
pub(in crate::admin) struct PartFragment {
    pub view: ReviewView,
    pub diff: Arc<Diff>,
    pub layout: Layout,
    pub file: usize,
    pub part: usize,
}

impl<L: DataLoader> WebRenderSync<L> for PartFragment {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            view,
            diff,
            layout,
            file,
            part,
        } = self;
        let file = diff
            .files
            .get(file)
            .map(|found| FileView::new(&view, file, found, layout));
        html_sync! {
            <!DOCTYPE html>
            <table>
                {file.as_ref().map(|file| Part { view: &view, file, layout, part })}
            </table>
        }
        .render(cx)
    }
}

/// Unchanged lines that someone asked to see.
pub(in crate::admin) struct LinesFragment {
    pub view: ReviewView,
    pub diff: Arc<Diff>,
    pub layout: Layout,
    pub file: usize,
    pub gap: Gap,
    /// The whole file. Missing when GitHub does not hand it out.
    pub text: Option<Arc<str>>,
}

impl<L: DataLoader> WebRenderSync<L> for LinesFragment {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            view,
            diff,
            layout,
            file,
            gap,
            text,
        } = self;
        let path = diff.files.get(file).map_or("", |file| &file.diff.path);
        let language = Language::of(path);
        let shown = gap.length.min(MAX_GAP);
        let first = usize::try_from(gap.new_start.saturating_sub(1)).unwrap_or(usize::MAX);
        let lines = text.as_deref().unwrap_or_default().lines();
        let lines = lines.skip(first).take(shown as usize);
        let lines: Vec<_> = (0..)
            .zip(lines)
            .map(|(at, text)| DiffLine {
                kind: LineKind::Context,
                old_line: gap.old_start.checked_add(at),
                new_line: gap.new_start.checked_add(at),
                text: text.to_owned(),
            })
            .collect();
        let rest = Gap {
            old_start: gap.old_start.saturating_add(shown),
            new_start: gap.new_start.saturating_add(shown),
            length: gap.length - shown,
        };
        html_sync! {
            <!DOCTYPE html>
            <table>
                <tbody>
                    {if lines.is_empty() {
                        html_sync! {
                            <tr class="rv-more">
                                <td colspan={layout.columns()}>"GitHub did not hand out these lines."</td>
                            </tr>
                        }.render(cx)?;
                    }}
                    {for line in &lines {
                        match layout {
                            Layout::Unified => LineRow { line, language }.render(cx)?,
                            Layout::Split => {
                                PairRow { old: Some(line), new: Some(line), language }.render(cx)?;
                            }
                        }
                    }}
                    {(rest.length > 0 && !lines.is_empty()).then_some(GapRow {
                        view: &view,
                        file,
                        path,
                        layout,
                        gap: rest,
                    })}
                </tbody>
            </table>
        }
        .render(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn five_squares_show_how_much_was_added_and_removed() {
        for (added, removed, expected) in [
            (0, 0, "....."),
            (3, 1, "+++-."),
            (4, 3, "+++--"),
            (10, 0, "+++++"),
            (0, 10, "-----"),
            (9_000, 1, "++++-"),
            (1, 9_000, "+----"),
        ] {
            let squares = Counts { added, removed }.squares();
            let drawn = squares.map(|square| match square {
                "add" => '+',
                "del" => '-',
                _ => '.',
            });
            assert_eq!(String::from_iter(drawn), expected, "+{added} -{removed}");
        }
    }
}
