//! Finds functions that are built the same as another one. Names and fixed values can differ, as long
//! as they differ in the same way everywhere.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tree_sitter::{Node, Tree};

use super::nodes::{is_comment, is_docstring, nodes, text};
use super::numbers::{Function, Measured, measure_tree};
use super::outline::{Family, parse};
use super::packages::{is_generated, is_own};
use super::readability::full_name;
use super::{MAX_LOOK, shared_folders};
use crate::related::{SourceFile, is_test};

/// Shorter functions look alike without being copies.
const MIN_TOKENS: usize = 30;
/// A repository that takes longer is only read in part, beginning near the change.
const MAX_TIME: Duration = Duration::from_secs(5);
/// Copies named for one function.
const MAX_NAMED: usize = 3;

/// Where a function stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    pub path: String,
    /// Counted from 1.
    pub line: usize,
}

/// A function that a change writes once more, although at least two others are built the same.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OneMoreCopy {
    pub path: String,
    pub name: String,
    pub line: usize,
    /// The two closest ones.
    pub others: Vec<Place>,
}

/// What a function is made of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Shape {
    /// The same for all functions that are built the same.
    pub form: u64,
    /// The same only when all names and values are the same too.
    pub words: u64,
}

/// The shapes of these functions, or nothing for one that is too short to say something.
pub(super) fn shapes(
    path: &str,
    tree: &Tree,
    content: &str,
    functions: &[Function<'_>],
) -> Vec<Option<Shape>> {
    let family = Family::of(path);
    let tokens = tokens(tree.root_node(), content);
    let shape = |function: &Function<'_>| {
        let start = tokens.partition_point(|own| own.at < function.at.start);
        let end = tokens.partition_point(|own| own.at < function.at.end);
        let own = tokens[start..end].iter();
        let own = own.filter(|own| own.at != function.name_at.start);
        let (mut form, mut words) = (DefaultHasher::new(), DefaultHasher::new());
        family.hash(&mut form);
        let mut names: HashMap<&str, usize> = HashMap::new();
        let mut count = 0;
        for token in own {
            count += 1;
            token.text.hash(&mut words);
            match token.kind {
                Kind::Name => {
                    let next = names.len();
                    names.entry(token.text).or_insert(next).hash(&mut form);
                }
                Kind::Value => "value".hash(&mut form),
                Kind::Sign => token.text.hash(&mut form),
            }
        }
        (count >= MIN_TOKENS && !function.has_errors).then(|| Shape {
            form: form.finish(),
            words: words.finish(),
        })
    };
    functions.iter().map(shape).collect()
}

struct Token<'a> {
    at: usize,
    kind: Kind,
    text: &'a str,
}

enum Kind {
    Name,
    Value,
    /// A word or sign of the language.
    Sign,
}

fn tokens<'a>(root: Node<'_>, content: &'a str) -> Vec<Token<'a>> {
    let mut found: Vec<Token<'a>> = Vec::new();
    let mut end = 0;
    for node in nodes(root) {
        // It belongs to a text that was already taken as a whole.
        if node.start_byte() < end {
            continue;
        }
        if is_comment(node) || is_docstring(node) {
            end = node.end_byte();
            continue;
        }
        let is_text = node.is_named() && is_text(node);
        if !is_text && node.child_count() > 0 {
            continue;
        }
        let own = text(node, content);
        // Python shows with an empty node where a block ends.
        if own.trim().is_empty() {
            continue;
        }
        end = node.end_byte();
        let kind = if !node.is_named() {
            Kind::Sign
        } else if node.kind().ends_with("identifier") {
            Kind::Name
        } else {
            Kind::Value
        };
        found.push(Token {
            at: node.start_byte(),
            kind,
            text: own,
        });
    }
    found
}

fn is_text(node: Node<'_>) -> bool {
    let kind = node.kind();
    kind == "string" || kind.ends_with("string_literal") || kind == "char_literal"
}

/// A function that others are compared with.
#[derive(Debug)]
pub(super) struct Sample {
    pub path: String,
    pub name: String,
    pub line: usize,
    pub shape: Shape,
}

/// A function of the new version that is built like one of the samples.
#[derive(Debug, Clone)]
pub(super) struct Twin {
    pub path: String,
    pub name: String,
    pub line: usize,
    pub form: u64,
}

impl Twin {
    pub fn place(&self) -> Place {
        Place {
            path: self.path.clone(),
            line: self.line,
        }
    }
}

/// Looks through the files of the repository that the change does not have.
pub(super) fn twins(
    files: &[Arc<SourceFile>],
    changed: &HashSet<&str>,
    samples: &[Sample],
) -> Vec<Twin> {
    let families: HashSet<Family> = samples
        .iter()
        .filter_map(|own| Family::of(&own.path))
        .collect();
    let forms: HashSet<u64> = samples.iter().map(|own| own.shape.form).collect();
    let mut files: Vec<&Arc<SourceFile>> = files
        .iter()
        .filter(|file| {
            Family::of(&file.path).is_some_and(|own| families.contains(&own))
                && !changed.contains(file.path.as_str())
                && !is_test(&file.path)
                && is_own(&file.path)
        })
        .collect();
    let near = |path: &str| {
        let own = samples.iter();
        own.map(|own| shared_folders(&own.path, path)).max()
    };
    files.sort_by_cached_key(|file| (Reverse(near(&file.path)), file.path.clone()));
    let deadline = Instant::now() + MAX_TIME;
    let mut found = Vec::new();
    for file in files {
        if Instant::now() > deadline {
            tracing::info!("not all files were searched for copies");
            break;
        }
        if is_generated(&file.content) {
            continue;
        }
        let until = deadline.min(Instant::now() + MAX_LOOK);
        let Some(tree) = parse(&file.path, &file.content, until) else {
            continue;
        };
        let Some(measured) = measure_tree(&tree, &file.content, until) else {
            continue;
        };
        let all = in_file(&file.path, &tree, &file.content, &measured);
        found.extend(all.into_iter().filter(|own| forms.contains(&own.form)));
    }
    found
}

fn in_file(path: &str, tree: &Tree, content: &str, measured: &Measured<'_>) -> Vec<Twin> {
    let shapes = shapes(path, tree, content, &measured.functions);
    let own = measured.functions.iter().zip(shapes);
    let own = own.filter_map(|(function, shape)| {
        Some(Twin {
            path: path.to_owned(),
            name: full_name(function),
            line: function.line + 1,
            form: shape?.form,
        })
    });
    own.collect()
}

/// What a change does to functions that can have copies.
#[derive(Debug, Default)]
pub(super) struct Changed {
    /// Functions that the change alters, with the shape they had before.
    altered: Vec<Sample>,
    /// Functions that the change adds.
    added: Vec<Sample>,
    /// All functions in the new versions of the changed files, and whether the change touches them.
    here: Vec<(Twin, bool)>,
    /// What the change takes away. The same code in another place only moved.
    gone: HashSet<u64>,
}

/// One version of a changed file.
#[derive(Clone, Copy)]
pub(super) struct Version<'v, 'a> {
    pub path: &'v str,
    pub tree: &'v Tree,
    pub content: &'a str,
    pub measured: &'v Measured<'a>,
}

impl<'a> Version<'_, 'a> {
    fn shapes(self) -> HashMap<(u64, usize), (&'a str, usize, Shape)> {
        let functions = &self.measured.functions;
        let shapes = shapes(self.path, self.tree, self.content, functions);
        // Functions with one name are told apart by their order.
        let mut counts: HashMap<u64, usize> = HashMap::new();
        let own = functions.iter().zip(shapes).filter_map(|(own, shape)| {
            let count = counts.entry(own.key).or_default();
            *count += 1;
            Some(((own.key, *count), (own.name, own.line, shape?)))
        });
        own.collect()
    }
}

impl Changed {
    /// `added` are the lines that the change adds.
    pub fn add(&mut self, old: Version<'_, '_>, new: Version<'_, '_>, added: &HashSet<usize>) {
        let known: HashSet<u64> = old.measured.functions.iter().map(|own| own.key).collect();
        let kept: HashSet<u64> = new.measured.functions.iter().map(|own| own.key).collect();
        let (before, after) = (old.shapes(), new.shapes());
        for (key, (.., shape)) in &before {
            if !kept.contains(&key.0) {
                self.gone.insert(shape.form);
            }
        }
        for function in &new.measured.functions {
            let count = text_lines(function, new.content);
            let own = function.line..function.line + count;
            let own = own.filter(|line| added.contains(line)).count();
            let shape = after
                .iter()
                .find(|(key, (_, line, _))| key.0 == function.key && *line == function.line);
            let sample = |shape| Sample {
                path: new.path.to_owned(),
                name: full_name(function),
                line: function.line + 1,
                shape,
            };
            let Some((key, (.., shape))) = shape else {
                continue;
            };
            self.here.push((
                Twin {
                    path: new.path.to_owned(),
                    name: full_name(function),
                    line: function.line + 1,
                    form: shape.form,
                },
                own > 0,
            ));
            match before.get(key) {
                Some((.., earlier)) if earlier.words != shape.words => {
                    self.altered.push(sample(*earlier));
                }
                None if !known.contains(&key.0) && !old.measured.has_errors && own * 2 > count => {
                    self.added.push(sample(*shape));
                }
                _ => {}
            }
        }
    }

    /// Adds a file that the change deletes.
    pub fn take_away(&mut self, old: &SourceFile) {
        let until = Instant::now() + MAX_LOOK;
        let Some(tree) = parse(&old.path, &old.content, until) else {
            return;
        };
        if let Some(measured) = measure_tree(&tree, &old.content, until) {
            let own = in_file(&old.path, &tree, &old.content, &measured);
            self.gone.extend(own.into_iter().map(|own| own.form));
        }
    }

    /// Whether the change adds functions that others can be compared with.
    pub fn has_added(&self) -> bool {
        !self.added.is_empty()
    }

    /// Finds functions that were not touched although they are built as an altered one was, when
    /// they are wanted, and functions that are written for at least the third time.
    pub fn search(
        self,
        files: &[Arc<SourceFile>],
        changed: &HashSet<&str>,
        wants_untouched: bool,
    ) -> (Vec<Untouched>, Vec<OneMoreCopy>) {
        let mut added = self.added;
        added.retain(|own| !self.gone.contains(&own.shape.form));
        let altered = if wants_untouched {
            self.altered
        } else {
            Vec::new()
        };
        let count = altered.len();
        let mut samples = altered;
        samples.extend(added);
        if samples.is_empty() {
            return (Vec::new(), Vec::new());
        }
        let elsewhere = twins(files, changed, &samples);
        let is_other = |sample: &Sample, own: &Twin| {
            own.form == sample.shape.form && (&own.path, own.line) != (&sample.path, sample.line)
        };
        let closest = |sample: &Sample, own: &mut Vec<&Twin>| {
            own.sort_by_key(|own| {
                let near = shared_folders(&sample.path, &own.path);
                (Reverse(near), own.path.clone(), own.line)
            });
        };
        let untouched = samples[..count].iter().filter_map(|sample| {
            let here = self.here.iter().filter(|(_, is_touched)| !is_touched);
            let all = here.map(|(own, _)| own).chain(&elsewhere);
            let mut own: Vec<&Twin> = all.filter(|own| is_other(sample, own)).collect();
            closest(sample, &mut own);
            let copies: Vec<Twin> = own.into_iter().take(MAX_NAMED).cloned().collect();
            (!copies.is_empty()).then(|| Untouched {
                path: sample.path.clone(),
                name: sample.name.clone(),
                copies,
            })
        });
        let mut told: HashSet<u64> = HashSet::new();
        let more = samples[count..].iter().filter_map(|sample| {
            let all = self.here.iter().map(|(own, _)| own).chain(&elsewhere);
            let mut own: Vec<&Twin> = all.filter(|own| is_other(sample, own)).collect();
            if own.len() < 2 || !told.insert(sample.shape.form) {
                return None;
            }
            closest(sample, &mut own);
            Some(OneMoreCopy {
                path: sample.path.clone(),
                name: sample.name.clone(),
                line: sample.line,
                others: own.into_iter().take(2).map(Twin::place).collect(),
            })
        });
        (untouched.collect(), more.collect())
    }
}

/// Copies of a function that the change alters, which it leaves as they are.
pub(super) struct Untouched {
    pub path: String,
    pub name: String,
    pub copies: Vec<Twin>,
}

fn text_lines(function: &Function<'_>, content: &str) -> usize {
    let own = content.get(function.at.clone()).unwrap_or_default();
    own.lines().count()
}
