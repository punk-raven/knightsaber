//! Comments that a change adds. They say what its author believes, so they prove nothing.

use std::collections::HashSet;
use std::time::Instant;

use super::MAX_LOOK;
use super::nodes::{is_comment, is_docstring, nodes, text};
use super::outline::{Family, parse};
use super::readability::added_lines;
use crate::knowledge::blocking;
use crate::redact::show_line;
use crate::review::ChangedFile;
use crate::vet::squash;

/// A shorter comment can stand in other code by chance.
const MIN_CHARS: usize = 8;

/// The comments that a change adds, as models see them, line by line and without spaces.
#[derive(Debug, Default)]
pub(crate) struct NewComments(HashSet<String>);

impl NewComments {
    /// Files of other languages are left out.
    pub async fn look_up(files: &[&ChangedFile]) -> Self {
        let files = files.iter().filter_map(|file| {
            Family::of(&file.diff.path)?;
            let content = file.content.clone()?;
            Some((file.diff.path.clone(), content, added_lines(&file.diff)))
        });
        let files: Vec<_> = files.collect();
        if files.is_empty() {
            return Self::default();
        }
        blocking(move || {
            let own = files.iter();
            Self(
                own.flat_map(|(path, content, added)| of_file(path, content, added))
                    .collect(),
            )
        })
        .await
    }

    /// Leaves them out of what was shown.
    pub fn take_from(&self, shown: &str) -> String {
        let lines = shown.lines().map(squash);
        lines
            .map(|line| {
                let mut own = self.0.iter();
                match own.find(|own| line.contains(own.as_str())) {
                    Some(own) => line.replace(own.as_str(), ""),
                    None => line,
                }
            })
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

fn of_file(path: &str, content: &str, added: &HashSet<usize>) -> Vec<String> {
    let Some(tree) = parse(path, content, Instant::now() + MAX_LOOK) else {
        return Vec::new();
    };
    let comments = nodes(tree.root_node()).filter(|own| is_comment(*own) || is_docstring(*own));
    let lines =
        comments.flat_map(|own| (own.start_position().row..).zip(text(own, content).lines()));
    let new = lines.filter(|(at, _)| added.contains(at));
    let new = new.map(|(_, line)| squash(&show_line(line)));
    new.filter(|line| line.len() >= MIN_CHARS).collect()
}
