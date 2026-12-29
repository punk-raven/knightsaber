//! Finds the places that name something, and tells it from other things with the same name.

use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Instant;

use regex::Regex;

use super::altered::{Altered, How, words_of};
use super::modules::{Modules, module_path};
use super::outline::{Definition, Family, Kind, Mention, Outline, Receiver, Taken, read};
use crate::related::{SourceFile, is_test};

/// Re-exports can lead in circles.
const MAX_STEPS: usize = 6;
/// Rounds of looking for the other names that something is exported under.
const MAX_ROUNDS: usize = 3;
/// All files that are parsed for one review, together. A tree is dropped before the next file.
const MAX_PARSED_BYTES: usize = 24 << 20;
/// A method whose name is used in more files than this has a common name, and says little about
/// which one is meant.
const MAX_UNSURE_FILES: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Relation {
    Uses,
    Extends,
    Overrides,
}

/// How well it is known that a place means the target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum Certainty {
    /// The imports show it.
    Sure,
    /// The name fits, and something else in the file points there too.
    Likely,
    /// Only the name fits.
    Unsure,
}

impl Certainty {
    pub(super) fn of(is_sure: bool) -> Self {
        if is_sure { Self::Sure } else { Self::Likely }
    }
}

/// A place that names something the change alters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Use {
    /// Which of the altered things.
    pub target: usize,
    pub file: usize,
    /// Counted from 0.
    pub line: usize,
    pub relation: Relation,
    pub certainty: Certainty,
    /// The function or class it stands in.
    pub inside: Option<String>,
    /// Whether it only says what type something has.
    pub is_type: bool,
    /// How many words of the changed lines stand near it.
    pub shared: usize,
}

/// Where a name leads.
#[derive(Debug, Default)]
struct Origins<'a> {
    found: Vec<(usize, &'a str)>,
    /// Files that were asked for a name and do not have it.
    missing: Vec<(usize, &'a str)>,
}

impl<'a> Origins<'a> {
    /// Whether the name leads to the target, and whether only there.
    fn lead_to(&self, target: &Target<'a>) -> Option<bool> {
        let is_target = |found: &(usize, &str)| *found == (target.file, target.name);
        let is_only = self.found.iter().all(is_target);
        if target.altered.how == How::Gone {
            // What another file offers now is not broken.
            let mut all = self.found.iter().chain(&self.missing);
            return (is_only && all.any(is_target)).then_some(true);
        }
        self.found.iter().any(is_target).then_some(is_only)
    }
}

/// Finds whole words. A plain list of words is much faster to look for than a pattern with borders.
pub(super) struct Words(Regex);

impl Words {
    /// `None` without any words.
    pub fn new<'w>(words: impl IntoIterator<Item = &'w str>) -> Option<Self> {
        let mut words: Vec<&str> = words.into_iter().collect();
        // The longest first, because the first that fits wins.
        words.sort_unstable_by_key(|word| (Reverse(word.len()), *word));
        words.dedup();
        let words: Vec<_> = words.into_iter().map(regex::escape).collect();
        let pattern = (!words.is_empty()).then(|| Regex::new(&words.join("|")).ok());
        pattern.flatten().map(Self)
    }

    /// Each place of a word, with where it starts.
    pub fn find<'t>(&self, text: &'t str) -> impl Iterator<Item = (usize, &'t str)> {
        let is_part = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
        self.0.find_iter(text).filter_map(move |word| {
            let is_whole = !text[..word.start()].ends_with(is_part)
                && !text[word.end()..].starts_with(is_part);
            is_whole.then(|| (word.start(), word.as_str()))
        })
    }
}

struct Target<'a> {
    altered: &'a Altered,
    /// The name outside of any class: its own or that of its class.
    name: &'a str,
    file: usize,
    /// Words that a file must have to be of interest.
    words: HashSet<String>,
}

pub(super) struct Search<'a> {
    files: &'a [&'a SourceFile],
    /// The first of the files that the change takes away.
    first_gone: usize,
    modules: Modules,
    outlines: RefCell<HashMap<usize, Option<Rc<Outline<'a>>>>>,
    parsed_bytes: RefCell<usize>,
    deadline: Instant,
}

impl<'a> Search<'a> {
    /// The files from `first_gone` on are no longer there. Only their definitions count.
    pub fn new(files: &'a [&'a SourceFile], first_gone: usize, deadline: Instant) -> Self {
        Self {
            files,
            first_gone,
            modules: Modules::new(files.iter().map(|file| file.path.as_str())),
            outlines: RefCell::default(),
            parsed_bytes: RefCell::default(),
            deadline,
        }
    }

    /// Finds who uses the altered things, in the order of the files.
    pub fn uses(&self, altered: &'a [Altered]) -> Vec<Use> {
        let by_path: HashMap<&str, usize> = (0..)
            .zip(self.files)
            .map(|(index, file)| (file.path.as_str(), index))
            .collect();
        let mut targets: Vec<Option<Target<'a>>> = altered
            .iter()
            .map(|altered| self.target(altered, *by_path.get(altered.path.as_str())?))
            .collect();
        let mut uses: Vec<Use> = Vec::new();
        let mut done: HashSet<(usize, usize, &str)> = HashSet::new();
        for _ in 0..MAX_ROUNDS {
            let mut other_names: Vec<(usize, String)> = Vec::new();
            for (file, words) in self.mentioned(&targets) {
                let mut mentions = None;
                for (index, target) in (0..).zip(&targets) {
                    let Some(target) = target else { continue };
                    let is_same_language =
                        Family::of(&self.files[file].path) == Family::of(&target.altered.path);
                    if !is_same_language {
                        continue;
                    }
                    // A file is read again for each further name that it has.
                    let own = words.iter().filter(|word| target.words.contains(**word));
                    let new = own.filter(|word| done.insert((index, file, **word)));
                    if new.count() == 0 {
                        continue;
                    }
                    if mentions.is_none() {
                        mentions = self.parse(file);
                    }
                    let Some((outline, mentions)) = &mentions else {
                        break;
                    };
                    let place = Place {
                        search: self,
                        file,
                        outline,
                        mentions,
                    };
                    // With more names known, it finds the earlier uses too.
                    uses.retain(|own| (own.target, own.file) != (index, file));
                    uses.extend(place.uses(index, target));
                    let names = place.other_names(target);
                    other_names.extend(names.map(|name| (index, name)));
                }
            }
            let mut has_more = false;
            for (index, name) in other_names {
                if let Some(target) = &mut targets[index] {
                    has_more |= target.words.insert(name);
                }
            }
            if !has_more {
                break;
            }
        }
        self.judge_unsure(&mut uses, &targets);
        uses
    }

    fn target(&self, altered: &'a Altered, file: usize) -> Option<Target<'a>> {
        // Those have a search of their own.
        if Family::of(&altered.path).is_some_and(Family::is_typed) {
            return None;
        }
        let name = altered.owner.as_deref().unwrap_or(&altered.name);
        let mut target = Target {
            altered,
            name,
            file,
            words: HashSet::from([altered.name.clone()]),
        };
        let mut origins = Origins::default();
        if altered.how == How::Gone && altered.owner.is_none() {
            // It can have moved, with its old place passing it on.
            self.origins(file, name, 0, &mut origins);
            if !origins.found.is_empty() && origins.found != [(file, name)] {
                return None;
            }
        }
        if altered.owner.is_none() {
            let outline = self.outline(file)?;
            let exported = outline.links.iter().filter(|link| {
                link.module.is_none() && link.taken == Taken::Name(name) && link.exported.is_some()
            });
            let words = exported.filter_map(|link| self.word_for(file, link.exported?));
            target.words.extend(words);
            if altered.name == "default" {
                target.words.extend(self.word_for(file, "default"));
            }
        }
        Some(target)
    }

    /// The word that a file must have to import `name` from here. The default can get any name
    /// there, but the path stays.
    fn word_for(&self, file: usize, name: &str) -> Option<String> {
        if name == "default" {
            let module = module_path(&self.files[file].path);
            return module.rsplit('/').next().map(str::to_owned);
        }
        Some(name.to_owned())
    }

    /// The files that have a word of any target, code before tests.
    fn mentioned(&self, targets: &[Option<Target<'a>>]) -> Vec<(usize, HashSet<&'a str>)> {
        let words: HashSet<&str> = targets
            .iter()
            .flatten()
            .flat_map(|target| target.words.iter().map(String::as_str))
            .collect();
        let Some(pattern) = Words::new(words) else {
            return Vec::new();
        };
        let mut found = Vec::new();
        for (index, file) in (0..).zip(&self.files[..self.first_gone]) {
            if !self.is_in_time() {
                break;
            }
            let words: HashSet<&str> = pattern.find(&file.content).map(|(_, word)| word).collect();
            if !words.is_empty() {
                found.push((index, words));
            }
        }
        found.sort_by_key(|(index, _)| is_test(&self.files[*index].path));
        found
    }

    fn parse(&self, file: usize) -> Option<(Rc<Outline<'a>>, Vec<Mention<'a>>)> {
        let source: &'a SourceFile = self.files[file];
        let known = self.outlines.borrow().get(&file).cloned();
        let bytes = source.content.len();
        let mut parsed_bytes = self.parsed_bytes.borrow_mut();
        if matches!(known, Some(None)) || *parsed_bytes + bytes > MAX_PARSED_BYTES {
            return None;
        }
        *parsed_bytes += bytes;
        let parsed = read(&source.path, &source.content, self.deadline);
        let parsed = parsed.map(|(outline, mentions)| (Rc::new(outline), mentions));
        let outline = parsed.as_ref().map(|(outline, _)| Rc::clone(outline));
        self.outlines.borrow_mut().insert(file, outline);
        parsed
    }

    fn is_in_time(&self) -> bool {
        Instant::now() < self.deadline
    }

    /// How many bytes it may still parse.
    pub fn bytes_left(&self) -> usize {
        MAX_PARSED_BYTES - *self.parsed_bytes.borrow()
    }

    fn outline(&self, file: usize) -> Option<Rc<Outline<'a>>> {
        if let Some(known) = self.outlines.borrow().get(&file) {
            return known.clone();
        }
        self.parse(file).map(|(outline, _)| outline)
    }

    /// Follows a name that a file offers to where it is defined.
    fn origins(&self, file: usize, name: &'a str, step: usize, origins: &mut Origins<'a>) {
        let Some(outline) = self.outline(file).filter(|_| step < MAX_STEPS) else {
            return;
        };
        if outline.outer(name).is_some() {
            origins.found.push((file, name));
            return;
        }
        let mut links = outline.links.iter();
        if let Some(link) = links.find(|link| link.exported == Some(name)) {
            match (link.module.as_deref(), link.taken) {
                (Some(module), Taken::Name(taken)) => {
                    self.taken(file, module, taken, step, origins);
                }
                (None, Taken::Name(own)) => self.local(file, own, step + 1, origins),
                _ => {}
            }
            return;
        }
        let passes_all = outline.links.iter().filter(|link| link.taken == Taken::All);
        for module in passes_all.filter_map(|link| link.module.as_deref()) {
            for file in self.modules.find(&self.files[file].path, module) {
                self.origins(file, name, step + 1, origins);
            }
        }
        origins.missing.push((file, name));
    }

    /// Follows a name as the code of a file uses it.
    fn local(&self, file: usize, name: &'a str, step: usize, origins: &mut Origins<'a>) {
        let Some(outline) = self.outline(file).filter(|_| step < MAX_STEPS) else {
            return;
        };
        if outline.outer(name).is_some() {
            origins.found.push((file, name));
            return;
        }
        let mut links = outline.links.iter();
        let link = links.find(|link| link.local == Some(name));
        if let Some(link) = link
            && let (Some(module), Taken::Name(taken)) = (link.module.as_deref(), link.taken)
        {
            self.taken(file, module, taken, step, origins);
        }
    }

    fn taken(
        &self,
        from: usize,
        module: &str,
        name: &'a str,
        step: usize,
        origins: &mut Origins<'a>,
    ) {
        for file in self.modules.find(&self.files[from].path, module) {
            self.origins(file, name, step + 1, origins);
        }
    }

    /// Nothing says what most objects are, so what else has the same name decides.
    fn judge_unsure(&self, uses: &mut Vec<Use>, targets: &[Option<Target<'a>>]) {
        for (index, target) in (0..).zip(targets) {
            let Some(target) = target else { continue };
            let is_only = self.is_only_one(target);
            let own = |found: &Use| found.target == index;
            let unsure = uses.iter().filter(|found| own(found));
            let unsure = unsure.filter(|found| found.certainty == Certainty::Unsure);
            let files: HashSet<usize> = unsure.map(|found| found.file).collect();
            let is_common = !is_only || files.len() > MAX_UNSURE_FILES;
            uses.retain(|found| !own(found) || found.certainty != Certainty::Unsure || !is_common);
            if is_only && target.altered.owner.is_some() {
                let likely = uses.iter_mut().filter(|found| own(found));
                for found in likely.filter(|found| found.certainty == Certainty::Likely) {
                    found.certainty = Certainty::Sure;
                }
            }
        }
    }

    /// Whether nothing else could be meant by the name after a dot. All files with the name were read
    /// before.
    fn is_only_one(&self, target: &Target<'_>) -> bool {
        let outlines = self.outlines.borrow();
        !outlines.iter().any(|(file, outline)| {
            let Some(outline) = outline else { return false };
            !is_test(&self.files[*file].path)
                && outline.definitions.iter().any(|own| {
                    let owner = target.altered.owner.as_deref();
                    let is_target = *file == target.file && own.owner == owner;
                    // A method does not come from a module.
                    let is_like = own.owner.is_some() || owner.is_none();
                    is_like && own.name == target.altered.name && !is_target
                })
        })
    }
}

/// A sure use of a target, given with its index, at a line of a file. It reads the lines around,
/// so it is only for one use of each line.
pub(super) fn use_at(
    outline: &Outline<'_>,
    lines: &[&str],
    (index, altered): (usize, &Altered),
    file: usize,
    line: usize,
) -> Use {
    let inside = outline.around(line, |own| own.kind != Kind::Class);
    let inside = inside.or_else(|| outline.around(line, |_| true));
    let near = lines.iter().skip(line.saturating_sub(1)).take(6);
    let near: HashSet<&str> = near.flat_map(|line| words_of(line)).collect();
    let words = altered.words.iter().map(String::as_str);
    let shared = words.filter(|word| *word != altered.name && near.contains(word));
    Use {
        target: index,
        file,
        line,
        relation: Relation::Uses,
        certainty: Certainty::Sure,
        inside: inside.map(|own| match own.owner {
            Some(class) => format!("{class}.{}", own.name),
            None => own.name.to_owned(),
        }),
        is_type: false,
        shared: shared.count(),
    }
}

/// A use before the lines around it are read. A line can have thousands of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Hit {
    line: usize,
    certainty: Certainty,
    relation: Relation,
    is_type: bool,
}

impl Hit {
    fn new(line: usize, certainty: Certainty) -> Self {
        Self {
            line,
            certainty,
            relation: Relation::Uses,
            is_type: false,
        }
    }
}

/// Keeps the first of those that are the same.
fn without_doubles(hits: impl IntoIterator<Item = Hit>) -> Vec<Hit> {
    let mut seen = HashSet::new();
    let hits = hits.into_iter();
    hits.filter(|hit| seen.insert(*hit)).collect()
}

/// A file that may use a target.
struct Place<'s, 'a> {
    search: &'s Search<'a>,
    file: usize,
    outline: &'s Outline<'a>,
    mentions: &'s [Mention<'a>],
}

impl<'a> Place<'_, 'a> {
    fn uses(&self, index: usize, target: &Target<'a>) -> Vec<Use> {
        let mut hits = if target.altered.owner.is_some() {
            self.uses_of_method(target)
        } else {
            self.uses_of_outer(target)
        };
        hits.sort_by_key(|own| (own.line, own.certainty));
        hits.dedup_by_key(|own| own.line);
        if hits.is_empty() {
            return Vec::new();
        }
        let content = &self.search.files[self.file].content;
        let lines: Vec<&str> = content.lines().collect();
        let target = (index, target.altered);
        let hits = hits.into_iter().take_while(|_| self.search.is_in_time());
        let uses = hits.map(|hit| Use {
            relation: hit.relation,
            certainty: hit.certainty,
            is_type: hit.is_type,
            ..use_at(self.outline, &lines, target, self.file, hit.line)
        });
        uses.collect()
    }

    /// Finds uses of what stands outside of any class.
    fn uses_of_outer(&self, target: &Target<'a>) -> Vec<Hit> {
        let locals = self.local_names(target);
        let modules = self.modules_with(target);
        let own_lines = (self.file == target.file)
            .then(|| self.outline.outer(target.name))
            .flatten()
            .map(|own| own.lines.clone())
            .unwrap_or_default();
        let mentions = self.mentions.iter();
        let hits = mentions.take_while(|_| self.search.is_in_time());
        let hits = hits.filter_map(|mention| {
            if own_lines.contains(&mention.line) {
                return None;
            }
            let is_sure = match mention.receiver {
                Receiver::Nothing => locals.get(mention.name),
                Receiver::Named(module) if mention.name == target.name => modules.get(module),
                _ => None,
            };
            let certainty = match (is_sure, mention.receiver) {
                (Some(is_sure), _) => Certainty::of(*is_sure),
                // A module can be loaded while the program runs.
                (None, Receiver::Named(object))
                    if mention.name == target.name && !self.is_other(object) =>
                {
                    Certainty::Unsure
                }
                _ => return None,
            };
            let mut hit = Hit::new(mention.line, certainty);
            hit.is_type = mention.is_type;
            if self.extends_at(mention).is_some() {
                hit.relation = Relation::Extends;
            }
            Some(hit)
        });
        let mut uses = without_doubles(hits);
        self.follow_constants(&mut uses);
        if uses.is_empty() && target.altered.how == How::Gone {
            // The import alone fails already.
            let links = self.outline.links.iter();
            let link = links.filter(|link| link.module.is_some()).find(|link| {
                let module = link.module.as_deref();
                self.leads_to(link.taken, module, target).is_some()
            });
            uses.extend(link.map(|link| Hit::new(link.line, Certainty::Sure)));
        }
        uses
    }

    /// Puts the uses of a constant that is made of the target, such as `styled(Target)`, in the place
    /// of the line that makes it.
    fn follow_constants(&self, uses: &mut Vec<Hit>) {
        let constants = self.outline.definitions.iter();
        for constant in constants.take_while(|_| self.search.is_in_time()) {
            if constant.kind != Kind::Value || constant.owner.is_some() {
                continue;
            }
            let is_made_here = |own: &Hit| constant.lines.contains(&own.line) && !own.is_type;
            if !uses.iter().any(is_made_here) {
                continue;
            }
            let followed = self.mentions.iter().filter(|mention| {
                mention.name == constant.name
                    && mention.receiver == Receiver::Nothing
                    && !mention.is_type
                    && !constant.lines.contains(&mention.line)
            });
            let followed = followed.map(|own| Hit::new(own.line, Certainty::Sure));
            let followed = without_doubles(followed);
            if !followed.is_empty() {
                let others = uses.iter().copied().filter(|own| !is_made_here(own));
                *uses = without_doubles(others.chain(followed));
            }
        }
    }

    /// The class whose list of bases has this name.
    fn extends_at(&self, mention: &Mention<'_>) -> Option<&Definition<'a>> {
        self.outline.definitions.iter().find(|own| {
            let head = own.lines.start..own.lines.start + 4;
            head.contains(&mention.line) && own.bases.contains(&mention.name)
        })
    }

    /// Names in this file that mean the target, and whether they can mean nothing else.
    fn local_names(&self, target: &Target<'a>) -> HashMap<&'a str, bool> {
        let mut names = HashMap::new();
        if self.file == target.file {
            names.insert(target.name, true);
        }
        for link in &self.outline.links {
            let Some(local) = link.local else { continue };
            if let Some(is_sure) = self.leads_to(link.taken, link.module.as_deref(), target) {
                names.insert(local, is_sure);
            }
        }
        if !names.contains_key(target.name)
            && self.outline.outer(target.name).is_none()
            && self
                .outline
                .links
                .iter()
                .all(|link| link.local != Some(target.name))
        {
            let all = self.outline.links.iter();
            let all = all.filter(|link| link.taken == Taken::All && link.exported.is_none());
            for link in all {
                let module = link.module.as_deref();
                let is_sure = self.leads_to(Taken::Name(target.name), module, target);
                names.extend(is_sure.map(|is_sure| (target.name, is_sure)));
            }
        }
        names
    }

    /// Whether what is taken from a module is the target, and whether it can be nothing else.
    fn leads_to(
        &self,
        taken: Taken<'a>,
        module: Option<&str>,
        target: &Target<'a>,
    ) -> Option<bool> {
        let (Taken::Name(name), Some(module)) = (taken, module) else {
            return None;
        };
        let last = module_path(module).rsplit(['/', '.']).next()?;
        let is_wanted = |word: &str| word == target.name || target.words.contains(word);
        if !is_wanted(name) && !(name == "default" && is_wanted(last)) {
            return None;
        }
        let mut origins = Origins::default();
        self.search.taken(self.file, module, name, 0, &mut origins);
        origins.lead_to(target)
    }

    /// Names in this file for a module that has the target.
    fn modules_with(&self, target: &Target<'a>) -> HashMap<&'a str, bool> {
        let path = &self.search.files[self.file].path;
        let mut names = HashMap::new();
        for link in &self.outline.links {
            let (Some(local), Some(module)) = (link.local, link.module.as_deref()) else {
                continue;
            };
            let files = match link.taken {
                Taken::Module => self.search.modules.find(path, module),
                // `from shop import tax` can bring in the file `shop/tax.py`.
                Taken::Name(name) if Family::of(path) == Some(Family::Python) => {
                    let dot = if module.ends_with('.') { "" } else { "." };
                    let module = format!("{module}{dot}{name}");
                    self.search.modules.find(path, &module)
                }
                _ => continue,
            };
            let mut origins = Origins::default();
            let has_target = files.contains(&target.file);
            for file in files {
                // Reading each module that is imported would take long.
                if has_target || self.search.files[file].content.contains(target.name) {
                    self.search.origins(file, target.name, 0, &mut origins);
                }
            }
            names.extend(origins.lead_to(target).map(|is_sure| (local, is_sure)));
        }
        names
    }

    fn uses_of_method(&self, target: &Target<'a>) -> Vec<Hit> {
        let name = target.altered.name.as_str();
        let classes = self.local_names(target);
        let content = &self.search.files[self.file].content;
        // Nothing says what most objects are. Code that uses one often names its class or file.
        let is_near = !classes.is_empty() || words_of(content).any(|word| word == target.name);
        let mut uses = Vec::new();
        let named = self.mentions.iter().filter(|mention| mention.name == name);
        for mention in named.take_while(|_| self.search.is_in_time()) {
            let certainty = match mention.receiver {
                Receiver::Nothing => continue,
                Receiver::Own => {
                    let class = self.class_at(mention.line);
                    if !class.is_some_and(|class| self.is_kind_of(class, target)) {
                        continue;
                    }
                    Certainty::Sure
                }
                Receiver::Named(object) if classes.contains_key(object) => Certainty::Sure,
                Receiver::Named(object) if self.is_other(object) => continue,
                _ if is_near => Certainty::Likely,
                _ => Certainty::Unsure,
            };
            uses.push(Hit::new(mention.line, certainty));
        }
        let definitions = self.outline.definitions.iter();
        for own in definitions.take_while(|_| self.search.is_in_time()) {
            let is_override = own.name == name
                && !(self.file == target.file && own.owner == Some(target.name))
                && own
                    .owner
                    .and_then(|class| self.outline.outer(class))
                    .is_some_and(|class| self.is_kind_of(class, target));
            if is_override {
                uses.push(Hit {
                    relation: Relation::Overrides,
                    ..Hit::new(own.lines.start, Certainty::Sure)
                });
            }
        }
        uses
    }

    fn class_at(&self, line: usize) -> Option<&Definition<'a>> {
        self.outline.around(line, |own| own.kind == Kind::Class)
    }

    /// Whether the class is the one of the target or extends it, also over other classes.
    fn is_kind_of(&self, class: &Definition<'a>, target: &Target<'a>) -> bool {
        let mut waiting = vec![(self.file, class.name)];
        let mut seen = HashSet::new();
        while let Some((file, name)) = waiting.pop() {
            if (file, name) == (target.file, target.name) {
                return true;
            }
            if !seen.insert((file, name)) || seen.len() > MAX_STEPS {
                continue;
            }
            let Some(outline) = self.search.outline(file) else {
                continue;
            };
            for base in outline.outer(name).map_or(&[][..], |own| &own.bases) {
                let mut origins = Origins::default();
                self.search.local(file, base, 0, &mut origins);
                waiting.extend(origins.found);
            }
        }
        false
    }

    /// Whether the name is known to be something else, such as another module.
    fn is_other(&self, object: &str) -> bool {
        let mut links = self.outline.links.iter();
        links.any(|link| link.local == Some(object))
    }

    /// Other names that this file passes the target on with.
    fn other_names<'s>(&'s self, target: &'s Target<'a>) -> impl Iterator<Item = String> + 's {
        let is_outer = target.altered.owner.is_none();
        let links = self.outline.links.iter().filter(move |_| is_outer);
        links.filter_map(move |link| {
            let exported = link.exported?;
            let word = self.search.word_for(self.file, exported)?;
            let module = link.module.as_deref();
            let is_target = match (module, link.taken) {
                (Some(_), taken) => self.leads_to(taken, module, target).is_some(),
                (None, Taken::Name(own)) => self.local_names(target).contains_key(own),
                _ => false,
            };
            (is_target && !target.words.contains(&word)).then_some(word)
        })
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::fixtures::source;

    #[test]
    fn uses_are_no_longer_looked_for_when_the_time_is_over() {
        let cart = source("cart.py", "def total(price):\n    return price\n");
        let user = source("user.py", "from cart import total\ntotal(1)\n");
        let files = [&cart, &user];
        let altered = Altered {
            path: cart.path.clone(),
            owner: None,
            name: "total".to_owned(),
            how: How::Head,
            is_class: false,
            words: HashSet::new(),
        };
        let count = |is_over: bool| {
            let later = Instant::now() + Duration::from_secs(60);
            let mut search = Search::new(&files, 2, later);
            let target = search.target(&altered, 0).unwrap();
            let (outline, mentions) = search.parse(1).unwrap();
            if is_over {
                search.deadline = Instant::now();
            }
            let place = Place {
                search: &search,
                file: 1,
                outline: &outline,
                mentions: &mentions,
            };
            place.uses(0, &target).len()
        };
        assert_eq!((count(false), count(true)), (1, 0));
    }
}
