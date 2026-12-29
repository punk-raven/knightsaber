//! Reads what one file defines, imports and names. Nothing is run and nothing is looked up elsewhere.

mod go;
mod java;
mod rust;

use std::borrow::Cow;
use std::collections::HashSet;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::ops::{ControlFlow, Range};
use std::time::Instant;

use tree_sitter::{Node, ParseOptions, ParseState, Parser, Tree};

use super::numbers::is_function;

/// A larger file is almost always generated, and its tree would take much memory.
const MAX_PARSED_BYTES: usize = 512 << 10;
/// How many parts of a file are read between two looks at the clock.
pub(super) const PARTS_PER_LOOK: usize = 4_096;

/// Files of one language family can use each other's code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Family {
    Python,
    Script,
    Go,
    Rust,
    Java,
}

impl Family {
    /// Whether the code says what type things have, so that a method can be told from others with
    /// its name.
    pub fn is_typed(self) -> bool {
        matches!(self, Self::Go | Self::Rust | Self::Java)
    }

    pub fn of(path: &str) -> Option<Self> {
        match path.rsplit_once('.')?.1 {
            "py" => Some(Self::Python),
            "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs" => Some(Self::Script),
            "go" => Some(Self::Go),
            "rs" => Some(Self::Rust),
            "java" => Some(Self::Java),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Class,
    /// Also a constant that holds a function.
    Function,
    Value,
}

/// Something that code in other places can name.
#[derive(Debug)]
pub(super) struct Definition<'a> {
    pub name: &'a str,
    /// The class it belongs to.
    pub owner: Option<&'a str>,
    pub kind: Kind,
    /// Counted from 0.
    pub lines: Range<usize>,
    /// What a class extends or implements.
    pub bases: Vec<&'a str>,
    /// Types whose methods it has too, or the trait that a method belongs to. Typed languages only.
    pub parents: Vec<TypeName<'a>>,
    /// The type of what a function returns. Typed languages only.
    pub result: Option<TypeName<'a>>,
    /// The same when that can be an error or nothing.
    pub success: Option<TypeName<'a>>,
    /// Everything before the body, without comments and spaces.
    pub head: u64,
    /// The body. That of a class leaves out its methods.
    pub body: u64,
}

/// A type as the code writes it, without what surrounds it, such as pointers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct TypeName<'a> {
    pub module: Option<&'a str>,
    pub name: &'a str,
}

/// What is known about the type of a variable.
#[derive(Debug, Clone, Copy)]
pub(super) enum Source<'a> {
    Type(TypeName<'a>),
    /// It holds what a function returns.
    Call {
        receiver: Receiver<'a>,
        name: &'a str,
        /// Whether `?` takes the success out of it.
        is_tried: bool,
    },
    Unknown,
}

/// A parameter or a variable inside of a function. Places are bytes.
#[derive(Debug, Clone)]
pub(super) struct Variable<'a> {
    pub name: &'a str,
    pub source: Source<'a>,
    /// Where it is declared.
    pub at: usize,
    /// Where its name means it.
    pub scope: Range<usize>,
}

/// A part of a type that has a name.
#[derive(Debug)]
pub(super) struct Field<'a> {
    pub owner: &'a str,
    pub name: &'a str,
    pub kind: TypeName<'a>,
}

/// What an import or export takes from a module.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Taken<'a> {
    /// What a module exports without a name has the name "default".
    Name(&'a str),
    Module,
    /// Every name, under its own name.
    All,
}

/// A name that a file gets from a module, passes on, or both.
#[derive(Debug, Clone)]
pub(super) struct Link<'a> {
    /// `None` when the file exports something of its own under this name.
    pub module: Option<Cow<'a, str>>,
    pub taken: Taken<'a>,
    pub local: Option<&'a str>,
    pub exported: Option<&'a str>,
    pub line: usize,
}

/// What stands before the dot of a name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Receiver<'a> {
    Nothing,
    /// `self` or `this`.
    Own,
    Named(&'a str),
    /// A field of a variable, such as `cart.store`.
    Member(&'a str, &'a str),
    /// A path in Rust, such as `crate::tax`.
    Path(&'a str),
    Unknown,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Mention<'a> {
    pub name: &'a str,
    pub receiver: Receiver<'a>,
    pub line: usize,
    /// The byte where it starts.
    pub at: usize,
    /// Whether it only says what type something has.
    pub is_type: bool,
}

#[derive(Debug, Default)]
pub(super) struct Outline<'a> {
    pub definitions: Vec<Definition<'a>>,
    pub links: Vec<Link<'a>>,
    pub fields: Vec<Field<'a>>,
}

/// Everything that one file says.
pub(super) struct Reading<'a> {
    pub outline: Outline<'a>,
    pub mentions: Vec<Mention<'a>>,
    pub variables: Vec<Variable<'a>>,
}

impl<'a> Outline<'a> {
    /// What stands outside of any class.
    pub fn outer(&self, name: &str) -> Option<&Definition<'a>> {
        let mut own = self.definitions.iter();
        own.find(|own| own.owner.is_none() && own.name == name)
    }

    /// The innermost definition around a line that `is_wanted`.
    pub fn around(
        &self,
        line: usize,
        is_wanted: impl Fn(&Definition<'a>) -> bool,
    ) -> Option<&Definition<'a>> {
        let around = self.definitions.iter();
        let around = around.filter(|own| own.lines.contains(&line) && is_wanted(own));
        around.min_by_key(|own| own.lines.len())
    }
}

/// Like [`read_all`], without the variables.
pub(super) fn read<'a>(
    path: &str,
    content: &'a str,
    deadline: Instant,
) -> Option<(Outline<'a>, Vec<Mention<'a>>)> {
    let reading = read_all(path, content, deadline)?;
    Some((reading.outline, reading.mentions))
}

/// Returns nothing when the file is too large, cannot be parsed, or takes until after `deadline`.
pub(super) fn parse(path: &str, content: &str, deadline: Instant) -> Option<Tree> {
    if content.len() > MAX_PARSED_BYTES {
        return None;
    }
    let language = match Family::of(path)? {
        Family::Python => tree_sitter_python::LANGUAGE,
        // The other one takes `<T>value` for a tag, this one takes every tag for a type.
        Family::Script if path.ends_with("ts") => tree_sitter_typescript::LANGUAGE_TYPESCRIPT,
        Family::Script => tree_sitter_typescript::LANGUAGE_TSX,
        Family::Go => tree_sitter_go::LANGUAGE,
        Family::Rust => tree_sitter_rust::LANGUAGE,
        Family::Java => tree_sitter_java::LANGUAGE,
    };
    let mut parser = Parser::new();
    parser.set_language(&language.into()).ok()?;
    let mut keep_going = |_: &ParseState| {
        if Instant::now() < deadline {
            ControlFlow::Continue(())
        } else {
            ControlFlow::Break(())
        }
    };
    let bytes = content.as_bytes();
    let options = ParseOptions::new().progress_callback(&mut keep_going);
    parser.parse_with_options(
        &mut |at, _| bytes.get(at..).unwrap_or_default(),
        None,
        Some(options),
    )
}

/// Returns nothing when the file is too large, cannot be parsed, or takes until after `deadline`.
/// Code with mistakes still gives what can be read of it.
pub(super) fn read_all<'a>(path: &str, content: &'a str, deadline: Instant) -> Option<Reading<'a>> {
    let family = Family::of(path)?;
    let tree = parse(path, content, deadline)?;
    let mut reader = Reader {
        content,
        family,
        frames: Vec::new(),
        prints: Vec::new(),
        outline: Outline::default(),
        mentions: Vec::new(),
        variables: Vec::new(),
        labels: HashSet::new(),
    };
    reader.walk(tree.root_node(), deadline).then_some(Reading {
        outline: reader.outline,
        mentions: reader.mentions,
        variables: reader.variables,
    })
}

/// What the walk is inside of.
struct Frame<'a> {
    /// The id of the node that opened it.
    node: usize,
    /// `None` for a function without a name, whose content nobody else can name.
    definition: Option<usize>,
    /// The type that functions directly inside belong to, where that is not the definition itself.
    owner: Option<TypeName<'a>>,
    /// Where the body begins, as a byte.
    body: usize,
}

struct Reader<'a> {
    content: &'a str,
    family: Family,
    frames: Vec<Frame<'a>>,
    /// Head and body of each definition.
    prints: Vec<(DefaultHasher, DefaultHasher)>,
    outline: Outline<'a>,
    mentions: Vec<Mention<'a>>,
    variables: Vec<Variable<'a>>,
    /// The bytes where names start that only declare something.
    labels: HashSet<usize>,
}

impl<'a> Reader<'a> {
    /// Goes through all nodes without recursion, because the nesting can be as deep as the file is
    /// long. Returns whether there was enough time.
    fn walk(&mut self, root: Node<'_>, deadline: Instant) -> bool {
        let mut cursor = root.walk();
        // Asking a node for its parent searches from the root each time.
        let mut above: Vec<Node<'_>> = Vec::new();
        for count in 1_usize.. {
            if count.is_multiple_of(PARTS_PER_LOOK) && Instant::now() > deadline {
                return false;
            }
            let node = cursor.node();
            let goes_deeper = self.enter(node, &above) && cursor.goto_first_child();
            if goes_deeper {
                above.push(node);
                continue;
            }
            loop {
                self.leave(cursor.node());
                if cursor.goto_next_sibling() {
                    break;
                }
                if !cursor.goto_parent() {
                    self.finish();
                    return true;
                }
                above.pop();
            }
        }
        true
    }

    /// Returns whether to look inside.
    fn enter(&mut self, node: Node<'_>, above: &[Node<'_>]) -> bool {
        let is_comment = matches!(node.kind(), "comment" | "line_comment" | "block_comment");
        // The text that describes a Python definition.
        let is_description = node.kind() == "expression_statement"
            && node.named_child_count() == 1
            && node
                .named_child(0)
                .is_some_and(|only| only.kind() == "string");
        if is_comment || is_description {
            return false;
        }
        // What the parser makes of a mistake can look like other code.
        if self.family.is_typed() && node.is_error() && !above.is_empty() {
            return false;
        }
        let goes_on = match self.family {
            Family::Python => {
                self.enter_python(node);
                true
            }
            Family::Script => {
                self.enter_script(node);
                true
            }
            Family::Go => self.enter_go(node, above),
            Family::Rust => self.enter_rust(node, above),
            Family::Java => self.enter_java(node, above),
        };
        if !goes_on {
            return false;
        }
        if node.child_count() == 0 {
            self.print(node);
        }
        true
    }

    fn enter_python(&mut self, node: Node<'_>) {
        match node.kind() {
            "import_statement" | "import_from_statement" => self.python_import(node),
            "class_definition" => {
                let bases = node.child_by_field_name("superclasses");
                let bases = bases.map_or_else(Vec::new, |bases| self.last_names(bases));
                self.open(node, node, Kind::Class, bases);
            }
            "function_definition" => self.open(node, node, Kind::Function, Vec::new()),
            "lambda" => self.open_unnamed(node),
            "assignment" => {
                let name = node.child_by_field_name("left");
                if let Some(name) = name.filter(|name| name.kind() == "identifier") {
                    self.open_named(node, node, self.text(name), Kind::Value, Vec::new());
                }
            }
            "identifier" => self.mention(node, "attribute", "object"),
            _ => {}
        }
    }

    fn enter_script(&mut self, node: Node<'_>) {
        match node.kind() {
            "import_statement" | "export_statement" => self.script_links(node),
            "class_declaration"
            | "abstract_class_declaration"
            | "class"
            | "interface_declaration"
                if node.is_named() =>
            {
                let mut cursor = node.walk();
                let bases = node.children(&mut cursor).filter(|child| {
                    matches!(
                        child.kind(),
                        "class_heritage" | "extends_type_clause" | "extends_clause"
                    )
                });
                let bases = bases.flat_map(|bases| self.last_names(bases)).collect();
                self.open(node, node, Kind::Class, bases);
            }
            "function_declaration" | "generator_function_declaration" | "function_signature" => {
                self.open(node, node, Kind::Function, Vec::new());
            }
            "method_definition" | "abstract_method_signature" | "method_signature" => {
                self.open(node, node, Kind::Function, Vec::new());
            }
            "public_field_definition" => {
                let value = node.child_by_field_name("value").filter(is_function);
                if let Some(value) = value {
                    self.open(node, value, Kind::Function, Vec::new());
                }
            }
            "type_alias_declaration" | "enum_declaration" => {
                self.open(node, node, Kind::Value, Vec::new());
            }
            "variable_declarator" => self.script_variable(node),
            "arrow_function" | "function_expression" | "generator_function" => {
                self.open_unnamed(node);
            }
            "identifier"
            | "type_identifier"
            | "property_identifier"
            | "shorthand_property_identifier" => {
                self.mention(node, "member_expression", "object");
            }
            _ => {}
        }
    }

    fn text(&self, node: Node<'_>) -> &'a str {
        self.content.get(node.byte_range()).unwrap_or_default()
    }

    /// The text of a string without its quotes.
    fn unquoted(&self, node: Node<'_>) -> &'a str {
        self.text(node).trim_matches(['"', '\'', '`'])
    }

    fn open(&mut self, node: Node<'_>, holder: Node<'_>, kind: Kind, bases: Vec<&'a str>) {
        match node.child_by_field_name("name") {
            Some(name) => self.open_named(node, holder, self.text(name), kind, bases),
            None => self.open_unnamed(node),
        }
    }

    /// Notes a definition whose body belongs to `holder`, unless it is inside of a function.
    fn open_named(
        &mut self,
        node: Node<'_>,
        holder: Node<'_>,
        name: &'a str,
        kind: Kind,
        bases: Vec<&'a str>,
    ) {
        let owner = match self.frames.last() {
            None => None,
            Some(Frame {
                owner: Some(owner), ..
            }) => {
                if kind != Kind::Function {
                    return self.open_unnamed(node);
                }
                Some(owner.name)
            }
            Some(frame) => {
                let own = frame.definition.map(|at| &self.outline.definitions[at]);
                match own {
                    // A field is part of its class.
                    Some(own) if own.kind == Kind::Class && kind == Kind::Value => return,
                    Some(own) if own.kind == Kind::Class => Some(own.name),
                    _ => return self.open_unnamed(node),
                }
            }
        };
        let body = holder.child_by_field_name("body");
        self.frames.push(Frame {
            node: node.id(),
            definition: Some(self.outline.definitions.len()),
            owner: None,
            body: body.map_or(node.end_byte(), |body| body.start_byte()),
        });
        self.prints.push(Default::default());
        self.outline.definitions.push(Definition {
            name,
            owner,
            kind,
            lines: node.start_position().row..node.end_position().row + 1,
            bases,
            parents: Vec::new(),
            result: None,
            success: None,
            head: 0,
            body: 0,
        });
    }

    fn open_unnamed(&mut self, node: Node<'_>) {
        self.frames.push(Frame {
            node: node.id(),
            definition: None,
            owner: None,
            body: 0,
        });
    }

    /// Functions directly inside of this node belong to `owner`.
    fn open_owned(&mut self, node: Node<'_>, owner: TypeName<'a>) {
        self.frames.push(Frame {
            node: node.id(),
            definition: None,
            owner: Some(owner),
            body: 0,
        });
    }

    /// The definition that this node has just opened.
    fn opened(&mut self, node: Node<'_>) -> Option<&mut Definition<'a>> {
        let frame = self.frames.last().filter(|own| own.node == node.id())?;
        self.outline.definitions.get_mut(frame.definition?)
    }

    /// Notes a name that means something of its own from the end of `declaration` to the end of
    /// the closest node above it that is one of `scopes`.
    fn declare(
        &mut self,
        name: Node<'_>,
        source: Source<'a>,
        declaration: Node<'_>,
        above: &[Node<'_>],
        scopes: &[&str],
    ) {
        self.labels.insert(name.start_byte());
        let mut around = above.iter().rev();
        if let Some(around) = around.find(|own| scopes.contains(&own.kind())) {
            self.variables.push(Variable {
                name: self.text(name),
                source,
                at: declaration.start_byte(),
                scope: declaration.end_byte()..around.end_byte(),
            });
        }
    }

    /// Notes a name with what stands before it.
    fn note(&mut self, node: Node<'_>, receiver: Receiver<'a>, is_type: bool) {
        if !self.labels.contains(&node.start_byte()) {
            self.mentions.push(Mention {
                name: self.text(node),
                receiver,
                line: node.start_position().row,
                at: node.start_byte(),
                is_type,
            });
        }
    }

    fn leave(&mut self, node: Node<'_>) {
        while (self.frames)
            .pop_if(|frame| frame.node == node.id())
            .is_some()
        {}
    }

    fn finish(&mut self) {
        for (own, (head, body)) in self.outline.definitions.iter_mut().zip(&self.prints) {
            (own.head, own.body) = (head.finish(), body.finish());
        }
    }

    /// Adds a word or sign to what surrounds it.
    fn print(&mut self, node: Node<'_>) {
        let around = self.frames.iter().rev();
        let Some((at, body)) = around
            .filter_map(|frame| Some((frame.definition?, frame.body)))
            .next()
        else {
            return;
        };
        let text = self.text(node);
        // Formatters add and remove these.
        if matches!(text, "," | ";" | "(" | ")") {
            return;
        }
        let (head, rest) = &mut self.prints[at];
        let print = if node.start_byte() < body { head } else { rest };
        text.hash(print);
    }

    fn mention(&mut self, node: Node<'_>, member: &str, object: &str) {
        let Some(parent) = node.parent() else { return };
        let is_label = match parent.kind() {
            "keyword_argument" => parent.child_by_field_name("name") == Some(node),
            "pair" => parent.child_by_field_name("key") == Some(node),
            "import_specifier" | "export_specifier" | "namespace_import" | "import_clause"
            | "dotted_name" | "aliased_import" => true,
            // The name of a definition is no use of it.
            "class_definition"
            | "function_definition"
            | "class_declaration"
            | "abstract_class_declaration"
            | "interface_declaration"
            | "function_declaration"
            | "generator_function_declaration"
            | "function_signature"
            | "method_definition"
            | "method_signature"
            | "abstract_method_signature"
            | "public_field_definition"
            | "type_alias_declaration"
            | "enum_declaration"
            | "variable_declarator" => parent.child_by_field_name("name") == Some(node),
            _ => false,
        };
        if is_label {
            return;
        }
        let owner = (parent.kind() == member)
            .then(|| parent.child_by_field_name(object))
            .flatten()
            .filter(|owner| *owner != node);
        let receiver = owner.map_or(Receiver::Nothing, |owner| self.receiver(owner));
        let is_type = node.kind() == "type_identifier" || parent.kind() == "type";
        self.note(node, receiver, is_type);
    }

    /// A field of something with a name, in Go, Java and Rust.
    fn member(&self, owner: Node<'_>, first: &str) -> Receiver<'a> {
        let first = owner.child_by_field_name(first);
        let first = first.filter(|own| matches!(own.kind(), "self" | "this" | "identifier"));
        match (first, owner.child_by_field_name("field")) {
            (Some(first), Some(field)) => Receiver::Member(self.text(first), self.text(field)),
            _ => Receiver::Unknown,
        }
    }

    fn receiver(&self, owner: Node<'_>) -> Receiver<'a> {
        match owner.kind() {
            "this" | "super" => Receiver::Own,
            "identifier" if matches!(self.text(owner), "self" | "cls") => Receiver::Own,
            "identifier" => Receiver::Named(self.text(owner)),
            "attribute" | "member_expression" => {
                let last = owner.child_by_field_name("attribute");
                let last = last.or_else(|| owner.child_by_field_name("property"));
                last.map_or(Receiver::Unknown, |last| Receiver::Named(self.text(last)))
            }
            // Python writes `super().name`.
            "call" if self.text(owner).starts_with("super(") => Receiver::Own,
            _ => Receiver::Unknown,
        }
    }

    /// The last part of each name in a list, such as `Base` of `models.Base`.
    fn last_names(&self, list: Node<'_>) -> Vec<&'a str> {
        let mut names = Vec::new();
        let mut waiting = vec![list];
        while let Some(node) = waiting.pop() {
            match node.kind() {
                "identifier" | "type_identifier" | "property_identifier" => {
                    names.push(self.text(node));
                }
                "attribute" => waiting.extend(node.child_by_field_name("attribute")),
                "member_expression" => waiting.extend(node.child_by_field_name("property")),
                "keyword_argument" | "type_arguments" => {}
                _ => {
                    let mut cursor = node.walk();
                    waiting.extend(node.named_children(&mut cursor));
                }
            }
        }
        names
    }

    fn python_import(&mut self, node: Node<'_>) {
        let line = node.start_position().row;
        let module = node.child_by_field_name("module_name");
        let module = module.map(|module| self.text(module));
        let mut cursor = node.walk();
        for name in node.children_by_field_name("name", &mut cursor) {
            let alias = name.child_by_field_name("alias");
            let name = name.child_by_field_name("name").unwrap_or(name);
            let name = self.text(name);
            // `import a.b` is used as `a.b.name`, where `b` stands before the name.
            let last = name.rsplit('.').next();
            let local = alias.map(|alias| self.text(alias)).or(last);
            self.outline.links.push(Link {
                module: module.or(Some(name)).map(Cow::Borrowed),
                taken: module.map_or(Taken::Module, |_| Taken::Name(name)),
                local,
                // Python passes on everything that a file imports.
                exported: local,
                line,
            });
        }
        let mut cursor = node.walk();
        let mut children = node.children(&mut cursor);
        if children.any(|child| child.kind() == "wildcard_import") {
            self.outline.links.push(Link {
                module: module.map(Cow::Borrowed),
                taken: Taken::All,
                local: None,
                exported: None,
                line,
            });
        }
    }

    /// Reads the forms of `import` and `export` that name another module or give a new name.
    fn script_links(&mut self, node: Node<'_>) {
        let source = node.child_by_field_name("source");
        let module = source.map(|source| self.unquoted(source));
        let is_export = node.kind() == "export_statement";
        let line = node.start_position().row;
        let link = |taken, name| Link {
            module: module.map(Cow::Borrowed),
            taken,
            local: (!is_export).then_some(name),
            exported: is_export.then_some(name),
            line,
        };
        let mut links = Vec::new();
        let mut waiting: Vec<Node<'_>> = Vec::new();
        let mut cursor = node.walk();
        waiting.extend(node.children(&mut cursor));
        while let Some(part) = waiting.pop() {
            match part.kind() {
                "import_clause" | "named_imports" | "export_clause" => {
                    let mut cursor = part.walk();
                    waiting.extend(part.named_children(&mut cursor));
                }
                "identifier" if !is_export => {
                    links.push(link(Taken::Name("default"), self.text(part)));
                }
                "import_specifier" | "export_specifier" => {
                    let Some(name) = part.child_by_field_name("name") else {
                        continue;
                    };
                    let alias = part.child_by_field_name("alias").unwrap_or(name);
                    links.push(Link {
                        line: part.start_position().row,
                        ..link(Taken::Name(self.text(name)), self.text(alias))
                    });
                }
                "namespace_import" | "namespace_export" => {
                    if let Some(name) = part.named_child(0) {
                        links.push(link(Taken::Module, self.text(name)));
                    }
                }
                "*" => links.push(Link {
                    exported: None,
                    ..link(Taken::All, "")
                }),
                "default" => links.extend(self.default_export(node).map(|name| Link {
                    module: None,
                    ..link(Taken::Name(name), "default")
                })),
                _ => {}
            }
        }
        self.outline.links.extend(links);
    }

    /// The name of what a file exports as its default, when it has one.
    fn default_export(&self, node: Node<'_>) -> Option<&'a str> {
        let value = node.child_by_field_name("value");
        if let Some(value) = value.filter(|value| value.kind() == "identifier") {
            return Some(self.text(value));
        }
        let declaration = node.child_by_field_name("declaration");
        let declared = declaration.or(value)?.child_by_field_name("name")?;
        Some(self.text(declared))
    }

    /// Reads `const a = ...`, and `require` and `import()`, which bring in another module.
    fn script_variable(&mut self, node: Node<'_>) {
        let Some(name) = node.child_by_field_name("name") else {
            return;
        };
        let value = node.child_by_field_name("value");
        let line = node.start_position().row;
        let module = value.and_then(|value| self.required(value));
        if module.is_some() {
            let link = |taken, local| Link {
                module: module.map(Cow::Borrowed),
                taken,
                local: Some(local),
                exported: None,
                line,
            };
            if name.kind() == "identifier" {
                self.outline
                    .links
                    .push(link(Taken::Module, self.text(name)));
                return;
            }
            let mut cursor = name.walk();
            for part in name.named_children(&mut cursor) {
                let key = part.child_by_field_name("key").unwrap_or(part);
                let local = part.child_by_field_name("value").unwrap_or(part);
                let taken = Taken::Name(self.text(key));
                self.outline.links.push(link(taken, self.text(local)));
            }
            return;
        }
        if name.kind() == "identifier" {
            let function = value.filter(is_function);
            let kind = function.map_or(Kind::Value, |_| Kind::Function);
            let holder = function.unwrap_or(node);
            self.open_named(node, holder, self.text(name), kind, Vec::new());
        }
    }

    /// The module of `require("module")` or `await import("module")`.
    fn required(&self, value: Node<'_>) -> Option<&'a str> {
        let call = if value.kind() == "await_expression" {
            value.named_child(0)?
        } else {
            value
        };
        let function = call.child_by_field_name("function")?;
        let is_import = matches!(self.text(function), "require" | "import");
        let module = call.child_by_field_name("arguments")?.named_child(0)?;
        (is_import && module.kind() == "string").then(|| self.unquoted(module))
    }
}
