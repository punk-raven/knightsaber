//! Finds what a name means in Go, Rust and Java, where the code says what type things have. What
//! stays unclear is left out, because a wrong definition is worse than none.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;
use std::time::Instant;

use super::altered::{Altered, How};
use super::outline::{
    Definition, Family, Kind, Link, Mention, Outline, Reading, Receiver, Source, Taken, TypeName,
    Variable, read_all,
};
use super::packages::{Packages, is_manifest};
use super::search::{Certainty, Relation, Use, Words, use_at};
use crate::related::{SourceFile, is_test};

/// Imports, types and calls can lead in circles.
const MAX_STEPS: usize = 8;
/// Uses of one thing in one file. Only two of them are shown.
const MAX_USES: usize = 200;

/// The full name of something, whether it is still there or not.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Address {
    package: Rc<str>,
    /// The type that a method belongs to.
    owner: Option<String>,
    name: String,
}

impl Address {
    fn outer(package: Rc<str>, name: &str) -> Self {
        Self {
            package,
            owner: None,
            name: name.to_owned(),
        }
    }
}

/// A definition by its file and its position among those of the file.
type Found = (usize, usize);

/// A file with all that it says. Only one is kept at a time, because this takes much memory.
struct Open<'a> {
    file: usize,
    outline: Rc<Outline<'a>>,
    mentions: Vec<Mention<'a>>,
    variables: HashMap<&'a str, Vec<Variable<'a>>>,
}

impl<'a> Open<'a> {
    /// The variable that a name means at a byte.
    fn variable(&self, name: &str, at: usize) -> Option<&Variable<'a>> {
        let all = self.variables.get(name)?.iter();
        let all = all.filter(|own| own.scope.contains(&at));
        all.max_by_key(|own| own.scope.start)
    }
}

pub(crate) struct Typed<'a> {
    files: Vec<&'a SourceFile>,
    /// The first of the files that the change takes away.
    first_gone: usize,
    packages: Packages,
    outlines: RefCell<HashMap<usize, Option<Rc<Outline<'a>>>>>,
    definitions: RefCell<HashMap<Address, Rc<Vec<Found>>>>,
    bytes_left: Cell<usize>,
    deadline: Instant,
}

impl<'a> Typed<'a> {
    /// The files from `first_gone` on are no longer there. It reads at most `max_bytes` of code.
    pub fn new(
        files: Vec<&'a SourceFile>,
        first_gone: usize,
        others: impl Iterator<Item = &'a SourceFile>,
        max_bytes: usize,
        deadline: Instant,
    ) -> Self {
        let manifests = others.filter(|file| is_manifest(&file.path));
        Self {
            packages: Packages::new(&files, manifests),
            files,
            first_gone,
            outlines: RefCell::default(),
            definitions: RefCell::default(),
            bytes_left: Cell::new(max_bytes),
            deadline,
        }
    }

    fn family(&self, file: usize) -> Option<Family> {
        Family::of(&self.files[file].path)
    }

    fn open(&self, file: usize) -> Option<Open<'a>> {
        let known = self.outlines.borrow().get(&file).cloned();
        self.packages.of(file)?;
        let source: &'a SourceFile = self.files[file];
        let left = self.bytes_left.get().checked_sub(source.content.len());
        let left = left.filter(|_| !matches!(known, Some(None)))?;
        self.bytes_left.set(left);
        let reading = read_all(&source.path, &source.content, self.deadline);
        let Some(Reading {
            outline,
            mentions,
            variables,
        }) = reading
        else {
            self.outlines.borrow_mut().insert(file, None);
            return None;
        };
        let outline = Rc::new(outline);
        let mut outlines = self.outlines.borrow_mut();
        outlines.insert(file, Some(Rc::clone(&outline)));
        let mut by_name: HashMap<&str, Vec<Variable<'a>>> = HashMap::new();
        for own in variables {
            by_name.entry(own.name).or_default().push(own);
        }
        Some(Open {
            file,
            outline,
            mentions,
            variables: by_name,
        })
    }

    fn outline(&self, file: usize) -> Option<Rc<Outline<'a>>> {
        if let Some(known) = self.outlines.borrow().get(&file) {
            return known.clone();
        }
        self.open(file).map(|open| open.outline)
    }

    /// What a name in a file means.
    fn meaning(&self, open: &Open<'a>, mention: &Mention<'a>) -> Option<Address> {
        let line = mention.line;
        self.named(open, mention.receiver, mention.name, (mention.at, line), 0)
    }

    fn named(
        &self,
        open: &Open<'a>,
        receiver: Receiver<'a>,
        name: &'a str,
        place: (usize, usize),
        step: usize,
    ) -> Option<Address> {
        if step > MAX_STEPS {
            return None;
        }
        let (at, line) = place;
        let owner = match receiver {
            Receiver::Unknown => return None,
            Receiver::Nothing if open.variable(name, at).is_some() => return None,
            Receiver::Nothing => return self.outer(open.file, name, step),
            Receiver::Path("Self") | Receiver::Own => {
                let owner = self.owner_at(open, line, step)?;
                let found = self.method(&owner, name, step)?;
                if self.family(open.file) == Some(Family::Java)
                    && self.defined(&found, step).is_empty()
                {
                    return self.static_import(open, name, step);
                }
                return Some(found);
            }
            Receiver::Path(path) => match self.module(open.file, path, step) {
                Some(module) => return self.follow(&module, name, step),
                None => match path.rsplit_once("::") {
                    Some((path, class)) => {
                        self.follow(&self.module(open.file, path, step)?, class, step)?
                    }
                    None => self.outer(open.file, path, step)?,
                },
            },
            Receiver::Named(object) => match open.variable(object, at) {
                Some(variable) => self.type_of(open, variable, line, step)?,
                None => match self.family(open.file)? {
                    Family::Go => {
                        let mut links = open.outline.links.iter();
                        let link = links.find(|link| link.local == Some(object))?;
                        let package = self.packages.find(Family::Go, link.module.as_deref()?)?;
                        return Some(Address::outer(package, name));
                    }
                    Family::Java => {
                        let class = self.owner_at(open, line, step);
                        let field = class.and_then(|class| self.field(&class, object, step));
                        let is_class = object.starts_with(char::is_uppercase);
                        match field {
                            Some(field) => field,
                            None if is_class => self.outer(open.file, object, step)?,
                            None => return None,
                        }
                    }
                    _ => return None,
                },
            },
            Receiver::Member(object, field) => {
                let owner = if matches!(object, "self" | "this") {
                    self.owner_at(open, line, step)?
                } else {
                    let variable = open.variable(object, at)?;
                    self.type_of(open, variable, line, step)?
                };
                self.field(&owner, field, step)?
            }
        };
        self.method(&owner, name, step)
    }

    /// The type that the code at a line belongs to.
    fn owner_at(&self, open: &Open<'a>, line: usize, step: usize) -> Option<Address> {
        let own = if self.family(open.file) == Some(Family::Java) {
            let class = open.outline.around(line, |own| own.kind == Kind::Class)?;
            return self.address_in(open.file, class.name);
        } else {
            open.outline.around(line, |own| own.owner.is_some())?
        };
        self.outer(open.file, own.owner?, step)
    }

    fn address_in(&self, file: usize, name: &str) -> Option<Address> {
        Some(Address::outer(Rc::clone(self.packages.of(file)?), name))
    }

    fn type_of(
        &self,
        open: &Open<'a>,
        variable: &Variable<'a>,
        line: usize,
        step: usize,
    ) -> Option<Address> {
        match variable.source {
            Source::Unknown => None,
            Source::Type(kind) => {
                // It can stand for any type.
                let is_open = open.variable(kind.name, variable.at).is_some();
                let is_open = is_open && kind.module.is_none();
                (!is_open).then(|| self.type_named(open.file, kind, step + 1))?
            }
            Source::Call {
                receiver,
                name,
                is_tried,
            } => {
                let place = (variable.at, line);
                let function = self.named(open, receiver, name, place, step + 1)?;
                let found = self.defined(&function, step + 1);
                let mut kinds = found.iter().map(|(file, at)| {
                    let outline = self.outline(*file)?;
                    let own = &outline.definitions[*at];
                    let kind = if is_tried { own.success } else { own.result };
                    self.type_named(*file, kind?, step + 1)
                });
                let first = kinds.next()??;
                // Methods with one name can return different things.
                kinds
                    .all(|kind| kind.as_ref() == Some(&first))
                    .then_some(first)
            }
        }
    }

    fn type_named(&self, file: usize, kind: TypeName<'a>, step: usize) -> Option<Address> {
        let Some(module) = kind.module else {
            return self.outer(file, kind.name, step);
        };
        if self.family(file) == Some(Family::Go) {
            let outline = self.outline(file)?;
            let mut links = outline.links.iter();
            let link = links.find(|link| link.local == Some(module))?;
            let package = self.packages.find(Family::Go, link.module.as_deref()?)?;
            return Some(Address::outer(package, kind.name));
        }
        self.follow(&self.module(file, module, step)?, kind.name, step)
    }

    /// The type of a field, also one that a parent has.
    fn field(&self, owner: &Address, name: &str, step: usize) -> Option<Address> {
        self.in_parents(owner, step, |owner| {
            let found = self.only(owner, step)?;
            let (file, _) = found.first()?;
            let outline = self.outline(*file)?;
            let mut fields = outline.fields.iter();
            let field = fields.find(|own| own.owner == owner.name && own.name == name)?;
            self.type_named(*file, field.kind, step + 1)
        })
    }

    /// The method that a type has under this name, by itself or from a parent.
    fn method(&self, owner: &Address, name: &str, step: usize) -> Option<Address> {
        let own = |owner: &Address| Address {
            package: Rc::clone(&owner.package),
            owner: Some(owner.name.clone()),
            name: name.to_owned(),
        };
        let found = self.in_parents(owner, step, |owner| {
            let own = own(owner);
            (!self.defined(&own, step).is_empty()).then_some(own)
        });
        Some(found.unwrap_or_else(|| own(owner)))
    }

    /// Asks a type, then those that it takes methods and fields from.
    fn in_parents<T>(
        &self,
        owner: &Address,
        step: usize,
        ask: impl Fn(&Address) -> Option<T>,
    ) -> Option<T> {
        self.family_tree(owner, step).iter().find_map(ask)
    }

    /// The type itself and all types that it takes methods from, the closest first.
    fn family_tree(&self, owner: &Address, step: usize) -> Vec<Address> {
        let mut all = vec![owner.clone()];
        let mut next = 0;
        while next < all.len() && all.len() <= MAX_STEPS && step < MAX_STEPS {
            let found = self.defined(&all[next], step + 1);
            next += 1;
            let [(file, at)] = found[..] else { continue };
            let Some(outline) = self.outline(file) else {
                continue;
            };
            for parent in &outline.definitions[at].parents {
                let parent = self.type_named(file, *parent, step + 1);
                all.extend(parent.filter(|parent| !all.contains(parent)));
            }
        }
        all
    }

    fn static_import(&self, open: &Open<'a>, name: &str, step: usize) -> Option<Address> {
        let is_wanted = |link: &&Link<'_>| link.taken == Taken::Name(name);
        let link = open.outline.links.iter().find(is_wanted)?;
        let (package, class) = link.module.as_deref()?.rsplit_once('.')?;
        let package = self.packages.find(Family::Java, package)?;
        self.method(&Address::outer(package, class), name, step)
    }

    /// What a name without anything before it means, unless it is a variable.
    fn outer(&self, file: usize, name: &str, step: usize) -> Option<Address> {
        if step > MAX_STEPS {
            return None;
        }
        let outline = self.outline(file)?;
        let own = self.address_in(file, name)?;
        if outline.outer(name).is_some() {
            return Some(own);
        }
        let family = self.family(file)?;
        let mut links = outline.links.iter();
        let link =
            links.find(|link| link.local == Some(name) && matches!(link.taken, Taken::Name(_)));
        if let (Some(module), Some(Taken::Name(taken))) = (
            link.and_then(|link| link.module.as_deref()),
            link.map(|link| link.taken),
        ) {
            let package = match family {
                Family::Rust => self.module(file, module, step + 1)?,
                _ => self.packages.find(family, module)?,
            };
            return self.follow(&package, taken, step + 1);
        }
        let all = outline.links.iter().filter(|link| link.taken == Taken::All);
        let all: Vec<&str> = all.filter_map(|link| link.module.as_deref()).collect();
        if all.is_empty() || !self.defined(&own, step + 1).is_empty() {
            return Some(own);
        }
        let mut found: Vec<Address> = Vec::new();
        for module in all {
            let package = match family {
                Family::Rust => self.module(file, module, step + 1),
                _ => self.packages.find(family, module),
            };
            let address = package.and_then(|own| self.follow(&own, name, step + 1));
            let address = address.filter(|own| !self.defined(own, step + 1).is_empty());
            found.extend(address.filter(|own| !found.contains(own)));
        }
        match found.len() {
            0 => Some(own),
            1 => found.pop(),
            _ => None,
        }
    }

    /// Follows a name that a package offers to where it is defined.
    fn follow(&self, package: &Rc<str>, name: &str, step: usize) -> Option<Address> {
        let own = Address::outer(Rc::clone(package), name);
        if !package.starts_with("rust:") {
            return Some(own);
        }
        if step > MAX_STEPS {
            return None;
        }
        for file in self.packages.files(package) {
            let Some(outline) = self.outline(*file) else {
                continue;
            };
            if outline.outer(name).is_some() {
                return Some(own);
            }
            for link in outline.links.iter().filter(|link| link.exported.is_some()) {
                let taken = match link.taken {
                    Taken::Name(taken) if link.exported == Some(name) => taken,
                    Taken::All => name,
                    _ => continue,
                };
                let module = link.module.as_deref();
                let module = module.and_then(|own| self.module(*file, own, step + 1));
                let found = module.and_then(|own| self.follow(&own, taken, step + 1));
                if link.taken != Taken::All {
                    return found;
                }
                if let Some(found) = found
                    && !self.defined(&found, step + 1).is_empty()
                {
                    return Some(found);
                }
            }
        }
        Some(own)
    }

    /// The Rust module that a path means in a file.
    fn module(&self, file: usize, path: &str, step: usize) -> Option<Rc<str>> {
        if step > MAX_STEPS || self.family(file) != Some(Family::Rust) {
            return None;
        }
        let own = self.packages.of(file)?;
        let mut parts = path.split("::").filter(|part| !part.is_empty());
        let first = parts.next()?;
        let mut module = match first {
            "self" => Rc::clone(own),
            "super" => self.packages.parent(own)?,
            "crate" => self.packages.root(own)?.into(),
            name => {
                let outline = self.outline(file)?;
                let mut links = outline.links.iter();
                let link = links.find(|link| link.local == Some(name));
                let linked = link.and_then(|link| {
                    let module = link.module.as_deref().filter(|own| *own != name)?;
                    let path = match link.taken {
                        Taken::Name(taken) => format!("{module}::{taken}"),
                        _ => module.to_owned(),
                    };
                    self.module(file, &path, step + 1)
                });
                let is_other = link.is_some_and(|link| link.module.as_deref() != Some(name));
                if is_other {
                    linked?
                } else {
                    let child = self.packages.child(own, name);
                    child.or_else(|| self.packages.crate_named(name))?
                }
            }
        };
        for part in parts {
            module = match part {
                "self" => module,
                "super" => self.packages.parent(&module)?,
                name => match self.packages.child(&module, name) {
                    Some(child) => child,
                    None => self.passed_on(&module, name, step + 1)?,
                },
            };
        }
        Some(module)
    }

    /// A module that another one offers under a name of its own.
    fn passed_on(&self, module: &str, name: &str, step: usize) -> Option<Rc<str>> {
        self.packages.files(module).iter().find_map(|file| {
            let outline = self.outline(*file)?;
            let mut links = outline.links.iter();
            let link = links.find(|link| link.exported == Some(name))?;
            let path = link.module.as_deref()?;
            match link.taken {
                Taken::Name(taken) => self.module(*file, &format!("{path}::{taken}"), step),
                _ => self.module(*file, path, step),
            }
        })
    }

    /// Everything that is defined at an address, except in tests.
    fn defined(&self, address: &Address, step: usize) -> Rc<Vec<Found>> {
        if let Some(known) = self.definitions.borrow().get(address) {
            return Rc::clone(known);
        }
        if step > MAX_STEPS {
            return Rc::default();
        }
        let is_rust = address.package.starts_with("rust:");
        let owner = address.owner.as_deref();
        // Most types are from elsewhere, and a whole crate would be searched for their methods.
        if is_rust && let Some(owner) = owner {
            let class = Address::outer(Rc::clone(&address.package), owner);
            if self.defined(&class, step + 1).is_empty() {
                return Rc::default();
            }
        }
        let files = match owner {
            Some(_) => self.packages.files_around(&address.package),
            None => self.packages.files(&address.package).to_vec(),
        };
        // A constructor has the name of its class in the code.
        let is_hidden = address.name == "constructor";
        let mark = match owner {
            Some(_) if is_rust => format!("fn {}", address.name),
            _ => address.name.clone(),
        };
        let mut found = Vec::new();
        for file in files {
            let source = self.files[file];
            let has = |word: &str| source.content.contains(word);
            if file >= self.first_gone
                || is_test(&source.path)
                || !(is_hidden || has(&mark))
                || owner.is_some_and(|owner| !has(owner))
            {
                continue;
            }
            let Some(outline) = self.outline(file) else {
                continue;
            };
            let own = (0..).zip(&outline.definitions);
            let own = own.filter(|(_, own)| own.name == address.name && own.owner == owner);
            let own: Vec<Found> = own.map(|(at, _)| (file, at)).collect();
            // Another module can have a type with the same name.
            let is_meant = |owner: &str| {
                let class = self.outer(file, owner, step + 1);
                class.is_some_and(|class| class.package == address.package)
            };
            if !own.is_empty() && (!is_rust || owner.is_none_or(is_meant)) {
                found.extend(own);
            }
        }
        let found = Rc::new(found);
        if self.is_in_time() {
            let mut known = self.definitions.borrow_mut();
            known.insert(address.clone(), Rc::clone(&found));
        }
        found
    }

    /// The definitions at an address, when they belong together. Only Java has several methods with
    /// one name in a type.
    fn only(&self, address: &Address, step: usize) -> Option<Rc<Vec<Found>>> {
        let found = self.defined(address, step);
        let class = |(file, at): &Found| -> Option<(usize, Range<usize>)> {
            let outline = self.outline(*file)?;
            let own = &outline.definitions[*at];
            let line = own.lines.start;
            let is_around = |around: &Definition<'_>| {
                around.kind == Kind::Class && Some(around.name) == own.owner
            };
            let class = outline.around(line, is_around)?;
            Some((*file, class.lines.clone()))
        };
        let is_clear = match &found[..] {
            [] => false,
            [_] => true,
            [first, others @ ..] => {
                let is_java = address.package.starts_with("java:");
                let own = class(first);
                is_java && own.is_some() && others.iter().all(|other| class(other) == own)
            }
        };
        is_clear.then_some(found)
    }

    fn is_in_time(&self) -> bool {
        Instant::now() < self.deadline
    }

    fn file_at(&self, path: &str) -> Option<usize> {
        self.files.iter().position(|file| file.path == path)
    }

    /// Where the things are defined that a file names on some lines, counted from 0: the files and
    /// lines, in the order in which they are named.
    pub fn definitions_on(
        &self,
        path: &str,
        lines: impl Fn(usize) -> bool,
    ) -> Vec<(usize, Range<usize>)> {
        let open = self.file_at(path).and_then(|file| self.open(file));
        let Some(open) = open else { return Vec::new() };
        let mentions = open.mentions.iter().filter(|own| lines(own.line));
        let mentions = mentions.take_while(|_| self.is_in_time());
        let meant = mentions.filter_map(|own| self.meaning(&open, own));
        self.places(meant)
    }

    /// The same for some names. What each means on the `lines` counts, or else what it means
    /// everywhere in the file.
    pub fn definitions_of(
        &self,
        path: &str,
        names: &HashSet<&str>,
        lines: impl Fn(usize) -> bool,
    ) -> Vec<(usize, Range<usize>)> {
        let open = self.file_at(path).and_then(|file| self.open(file));
        let Some(open) = open else { return Vec::new() };
        let named = open.mentions.iter().filter(|own| names.contains(own.name));
        let named = named.take_while(|_| self.is_in_time());
        let (here, elsewhere): (Vec<&Mention<'_>>, Vec<_>) = named.partition(|own| lines(own.line));
        let found_here: HashSet<&str> = here.iter().map(|own| own.name).collect();
        let mut meant: Vec<Address> = Vec::new();
        meant.extend(here.iter().filter_map(|own| self.meaning(&open, own)));
        let mut order: Vec<&str> = Vec::new();
        let mut meanings: HashMap<&str, HashSet<Option<Address>>> = HashMap::new();
        for own in elsewhere {
            if !found_here.contains(own.name) {
                let known = meanings.entry(own.name).or_insert_with(|| {
                    order.push(own.name);
                    HashSet::new()
                });
                // Two are enough to know that it is not clear.
                if known.len() < 2 {
                    known.insert(self.meaning(&open, own));
                }
            }
        }
        for name in order {
            let known = meanings.remove(name).filter(|known| known.len() == 1);
            meant.extend(known.into_iter().flatten().flatten());
        }
        self.places(meant)
    }

    fn places(&self, meant: impl IntoIterator<Item = Address>) -> Vec<(usize, Range<usize>)> {
        let mut asked = HashSet::new();
        let mut places = Vec::new();
        for address in meant {
            if !asked.insert(address.clone()) {
                continue;
            }
            for (file, at) in self.only(&address, 0).iter().flat_map(|own| own.iter()) {
                let outline = self.outline(*file);
                let lines = outline.map(|own| own.definitions[*at].lines.clone());
                places.extend(lines.map(|lines| (*file, lines)));
            }
        }
        places
    }

    /// The files and lines that use the function or type around a line, all counted from 0.
    pub fn callers_of(&self, path: &str, line: usize) -> Vec<(usize, usize)> {
        let file = self.file_at(path);
        let outline = file.and_then(|file| self.outline(file));
        let Some(outline) = outline else {
            return Vec::new();
        };
        let Some(own) = outline.around(line, |own| own.kind != Kind::Value) else {
            return Vec::new();
        };
        let altered = [Altered {
            path: path.to_owned(),
            name: own.name.to_owned(),
            owner: own.owner.map(str::to_owned),
            how: How::Body,
            is_class: own.kind == Kind::Class,
            words: HashSet::new(),
        }];
        let mut uses = self.uses(&altered);
        uses.retain(|own| own.certainty == Certainty::Sure && own.relation == Relation::Uses);
        uses.into_iter().map(|own| (own.file, own.line)).collect()
    }

    /// Finds who uses the altered things, code before tests.
    pub(super) fn uses(&self, altered: &[Altered]) -> Vec<Use> {
        let targets: Vec<(usize, &Altered, Address)> = (0..)
            .zip(altered)
            .filter_map(|(index, own)| Some((index, own, self.target(own)?)))
            .collect();
        let names = targets.iter().map(|(_, own, _)| own.name.as_str());
        let Some(words) = Words::new(names) else {
            return Vec::new();
        };
        let mut files: Vec<usize> = (0..self.first_gone)
            .filter(|file| self.packages.of(*file).is_some())
            .filter(|file| words.find(&self.files[*file].content).next().is_some())
            .collect();
        // Those close to the change come first, in case there is no time for all.
        files.sort_by_key(|file| {
            let own = self.packages.of(*file);
            let is_near = targets.iter().any(|(_, _, to)| own == Some(&to.package));
            (is_test(&self.files[*file].path), !is_near)
        });
        let mut uses = Vec::new();
        for file in files {
            if !self.is_in_time() {
                break;
            }
            if let Some(open) = self.open(file) {
                self.uses_in(&open, &targets, &mut uses);
            }
        }
        uses
    }

    fn target(&self, altered: &Altered) -> Option<Address> {
        let file = self.file_at(&altered.path)?;
        self.packages.of(file)?;
        let address = match &altered.owner {
            None => self.address_in(file, &altered.name)?,
            Some(owner) => Address {
                owner: Some(owner.clone()),
                name: altered.name.clone(),
                ..self.outer(file, owner, 0)?
            },
        };
        // It is not gone when another file of the package has it now.
        let is_there = altered.how == How::Gone && !self.defined(&address, 0).is_empty();
        (!is_there).then_some(address)
    }

    fn uses_in(&self, open: &Open<'a>, targets: &[(usize, &Altered, Address)], all: &mut Vec<Use>) {
        let file = open.file;
        let lines: Vec<&str> = self.files[file].content.lines().collect();
        let start = all.len();
        let mut meanings: HashMap<(&str, usize), Option<Address>> = HashMap::new();
        for (index, altered, address) in targets {
            let found = |line| use_at(&open.outline, &lines, (*index, *altered), file, line);
            // Several files for several systems can define the same.
            let is_clear = altered.how == How::Gone || self.only(address, 0).is_some();
            let certainty = if is_clear {
                Certainty::Sure
            } else {
                Certainty::Likely
            };
            let is_own = |own: &&Definition<'_>| {
                own.name == address.name && own.owner == address.owner.as_deref()
            };
            let is_home = self.packages.of(file) == Some(&address.package);
            let own_lines: Vec<Range<usize>> = open
                .outline
                .definitions
                .iter()
                .filter(|_| is_home)
                .filter(is_own)
                .map(|own| own.lines.clone())
                .collect();
            let aliases: HashSet<&str> = open
                .outline
                .links
                .iter()
                .filter(|link| link.taken == Taken::Name(&address.name))
                .filter_map(|link| link.local)
                .collect();
            let mut meant: Vec<&Mention<'_>> = Vec::new();
            for own in &open.mentions {
                let is_named = own.name == address.name || aliases.contains(own.name);
                let is_known = |last: &&Mention<'_>| last.line == own.line && !last.is_type;
                if !is_named
                    || meant.last().is_some_and(is_known)
                    || own_lines.iter().any(|lines| lines.contains(&own.line))
                {
                    continue;
                }
                if meant.len() > MAX_USES || !self.is_in_time() {
                    break;
                }
                let meaning = meanings.entry((own.name, own.at));
                let meaning = meaning.or_insert_with(|| self.meaning(open, own));
                if meaning.as_ref() == Some(address) {
                    meant.push(own);
                }
            }
            meant.sort_by_key(|own| (own.line, own.is_type));
            meant.dedup_by_key(|own| own.line);
            let mut uses: Vec<Use> = Vec::new();
            for own in meant {
                let is_parent = open.outline.definitions.iter().any(|class| {
                    let head = class.lines.start..class.lines.start + 4;
                    class.kind == Kind::Class
                        && address.package.starts_with("java:")
                        && head.contains(&own.line)
                        && class.parents.iter().any(|parent| parent.name == own.name)
                });
                uses.push(Use {
                    relation: if is_parent {
                        Relation::Extends
                    } else {
                        Relation::Uses
                    },
                    certainty,
                    is_type: own.is_type,
                    ..found(own.line)
                });
            }
            uses.extend(self.overrides(open, address).map(|line| Use {
                relation: Relation::Overrides,
                ..found(line)
            }));
            if uses.is_empty() && altered.how == How::Gone && address.owner.is_none() {
                // The import alone fails already.
                let mut links = open.outline.links.iter();
                let link = links.find(|link| {
                    link.taken == Taken::Name(&address.name)
                        && link.local.is_some_and(|local| {
                            self.outer(file, local, 0).as_ref() == Some(address)
                        })
                });
                uses.extend(link.map(|link| found(link.line)));
            }
            all.extend(uses);
        }
        all[start..].sort_by_key(|own| own.target);
    }

    /// The lines of methods that take the place of the one at an address.
    fn overrides<'s>(
        &'s self,
        open: &'s Open<'a>,
        address: &'s Address,
    ) -> impl Iterator<Item = usize> + 's {
        let methods = open.outline.definitions.iter();
        let methods = methods.filter(|own| own.name == address.name && own.name != "constructor");
        let methods = methods.filter(move |own| {
            let (Some(target), Some(owner)) = (&address.owner, own.owner) else {
                return false;
            };
            let is_target =
                |class: &Address| class.package == address.package && class.name == *target;
            match self.family(open.file) {
                // A Rust method belongs to the trait that its block is for.
                Some(Family::Rust) => own.parents.iter().any(|of| {
                    let of = self.type_named(open.file, *of, 0);
                    of.is_some_and(|of| is_target(&of))
                }),
                Some(Family::Java) => self.address_in(open.file, owner).is_some_and(|class| {
                    let tree = self.family_tree(&class, 0);
                    tree.iter().skip(1).any(is_target)
                }),
                _ => false,
            }
        });
        methods.map(|own| own.lines.start)
    }
}
