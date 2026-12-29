//! The changed files as folders that open and close.

use std::collections::BTreeMap;

use knightsaber_core::diff::FileStatus;
use knightsaber_ui::icons;
use proa::shared::text::StaticRaw;
use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

use super::counted;
use super::file_icon::icon_of;
use super::list::weight_value;
use super::words::{self, number};
use crate::runs::Weight;

/// What lies deeper shares one line. Nobody has that many folders, but someone could make them to
/// break the page.
const MAX_DEPTH: usize = 24;
/// Git allows no longer path.
const MAX_PATH_CHARS: usize = 4_096;

/// Folders and files by name. A file is a number, which is its place in the list of paths.
#[derive(Debug, Default)]
pub(super) struct Tree<'a> {
    folders: BTreeMap<&'a str, Tree<'a>>,
    files: Vec<(&'a str, usize)>,
}

impl<'a> Tree<'a> {
    pub fn new(paths: impl IntoIterator<Item = &'a str>) -> Self {
        let mut root = Self::default();
        for (index, path) in paths.into_iter().enumerate() {
            let mut folder = &mut root;
            let mut rest = path;
            for depth in 1..=MAX_DEPTH {
                let cut = if depth == MAX_DEPTH {
                    rest.rsplit_once('/')
                } else {
                    rest.split_once('/')
                };
                let Some((name, after)) = cut else { break };
                rest = after;
                if !name.is_empty() {
                    folder = folder.folders.entry(name).or_default();
                }
            }
            folder.files.push((rest, index));
        }
        root.sort();
        root
    }

    fn sort(&mut self) {
        self.files.sort_unstable();
        self.folders.values_mut().for_each(Self::sort);
    }

    /// All files from top to bottom.
    pub fn order(&self) -> Vec<usize> {
        let mut order = Vec::new();
        self.collect(&mut order);
        order
    }

    fn collect(&self, order: &mut Vec<usize>) {
        for folder in self.folders.values() {
            folder.collect(order);
        }
        order.extend(self.files.iter().map(|(_, index)| index));
    }

    /// Follows folders with nothing but one folder inside, which share a line.
    fn shortened(&self, name: &str) -> (String, &Self) {
        let mut names = words::name(name).into_owned();
        let mut folder = self;
        while folder.files.is_empty()
            && folder.folders.len() == 1
            && let Some((name, only)) = folder.folders.first_key_value()
        {
            names.push('/');
            names.push_str(&words::name(name));
            folder = only;
        }
        (names, folder)
    }
}

/// What the tree tells about a file.
#[derive(Debug, Clone, Copy)]
pub(super) struct TreeFile<'a> {
    pub path: &'a str,
    pub status: FileStatus,
    /// How many findings it has, and how much the worst of them matters.
    pub findings: Option<(usize, Weight)>,
}

/// One folder with everything inside of it.
pub(super) struct Branch<'a> {
    pub tree: &'a Tree<'a>,
    pub files: &'a [TreeFile<'a>],
}

impl<L: DataLoader> WebRenderSync<L> for Branch<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self { tree, files } = self;
        html_sync! {
            <ul>
                {for (name, folder) in &tree.folders {
                    let (names, folder) = folder.shortened(name);
                    html_sync! {
                        <li>
                            <details open={true}>
                                <summary title={names.as_str()}>
                                    {StaticRaw(icons::CHEVRON)}
                                    {StaticRaw(icons::FOLDER)}
                                    <span class="rv-name">{names.as_str()}</span>
                                </summary>
                                {Branch { tree: folder, files }}
                            </details>
                        </li>
                    }.render(cx)?;
                }}
                {for (name, index) in &tree.files {
                    Leaf { name, index: *index, file: files[*index] }.render(cx)?;
                }}
            </ul>
        }
        .render(cx)
    }
}

struct Leaf<'a> {
    name: &'a str,
    index: usize,
    file: TreeFile<'a>,
}

impl<L: DataLoader> WebRenderSync<L> for Leaf<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self { name, index, file } = self;
        let path = words::plain(file.path, MAX_PATH_CHARS);
        let name = words::name(name);
        // The type of a file is still clear when its name is not.
        let name = if name.is_empty() { &path } else { &name };
        let (letter, status) = status_letter(file.status);
        let href = format!("#file-{index}");
        html_sync! {
            <li>
                <a href={href} title={&*path}>
                    {icon_of(file.path)}
                    <span class="rv-name">{&**name}</span>
                    " "
                    <i class="rv-seen" hidden={true}><span class="pb-sr">"viewed, "</span></i>
                    {if let Some((findings, worst)) = file.findings {
                        let all = counted(findings, "finding", "findings");
                        html_sync! {
                            <b class="rv-mark" data-weight={weight_value(worst)} title={all.as_str()}>
                                <span aria-hidden="true">{number(findings as i64)}</span>
                                <span class="pb-sr">{all.as_str()} ", "</span>
                            </b>
                        }.render(cx)?;
                    }}
                    <b class="rv-mark" data-status={status} title={status}>
                        <span aria-hidden="true">{letter}</span>
                        <span class="pb-sr">{status}</span>
                    </b>
                </a>
            </li>
        }
        .render(cx)
    }
}

fn status_letter(status: FileStatus) -> (&'static str, &'static str) {
    match status {
        FileStatus::Added => ("A", "added"),
        FileStatus::Modified => ("M", "modified"),
        FileStatus::Deleted => ("D", "deleted"),
        FileStatus::Renamed => ("R", "renamed"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes a tree with one line for each row, moved in by its depth.
    fn lines(tree: &Tree<'_>, depth: usize, out: &mut Vec<String>) {
        let indent = " ".repeat(depth);
        for (name, folder) in &tree.folders {
            let (names, folder) = folder.shortened(name);
            out.push(format!("{indent}{names}/"));
            lines(folder, depth + 1, out);
        }
        for (name, index) in &tree.files {
            out.push(format!("{indent}{name} {index}"));
        }
    }

    fn shown(paths: &[&str]) -> Vec<String> {
        let mut out = Vec::new();
        lines(&Tree::new(paths.iter().copied()), 0, &mut out);
        out
    }

    #[test]
    fn folders_come_first_and_lone_ones_share_a_line() {
        let paths = [
            "package-lock.json",
            "web/src/total.ts",
            "shop/templates/mail/invoice.html",
            "shop/invoices.py",
            "shop/export.py",
            "a.txt",
        ];
        let expected = [
            "shop/",
            " templates/mail/",
            "  invoice.html 2",
            " export.py 4",
            " invoices.py 3",
            "web/src/",
            " total.ts 1",
            "a.txt 5",
            "package-lock.json 0",
        ];
        assert_eq!(shown(&paths), expected);
        let tree = Tree::new(paths);
        assert_eq!(tree.order(), [2, 4, 3, 1, 5, 0]);
    }

    #[test]
    fn odd_paths_are_all_there_once() {
        let deep = format!("{}end.rs", "a/b/".repeat(1_000));
        let paths = [
            "",
            "/",
            "//x",
            "x/",
            "a/b",
            "a",
            "a/b/c",
            "a/b",
            deep.as_str(),
        ];
        let tree = Tree::new(paths);
        let mut order = tree.order();
        order.sort_unstable();
        assert_eq!(order, (0..paths.len()).collect::<Vec<_>>());
    }

    #[test]
    fn the_depth_has_a_limit() {
        fn depth(tree: &Tree<'_>) -> usize {
            1 + tree.folders.values().map(depth).max().unwrap_or(0)
        }
        // A file in every folder keeps them from sharing a line.
        let paths: Vec<_> = (0..500).map(|at| format!("{}f", "d/".repeat(at))).collect();
        let tree = Tree::new(paths.iter().map(String::as_str));
        assert_eq!(depth(&tree), MAX_DEPTH + 1);
        assert_eq!(tree.order().len(), 500);
    }
}
