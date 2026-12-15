//! Per-function change lists: which functions, methods, classes and
//! similar definitions were added, removed, renamed, moved, or had their
//! signature or body changed.
//!
//! This runs its own tree-sitter parse of each side, with the grammar
//! difftastic picks for the file, outside difftastic's algorithm:
//! 1. Collect the definitions on each side. A definition nested inside a
//!    function belongs to that function's body; one inside a class, impl,
//!    module or similar container is a definition of its own.
//! 2. Pair old with new definitions: by name within paired containers,
//!    then renames by identical content, then moves across containers.
//! 3. Flag each pair by comparing structural fingerprints of its
//!    signature and body. Fingerprints ignore whitespace, so a reformat
//!    is not a change; comments count.

use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;

use graftwood_difft::api::{self, tree_sitter as ts};
use serde::Serialize;

/// What a definition is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum DefinitionKind {
    Function,
    Method,
    Constructor,
    Property,
    Class,
    Struct,
    Enum,
    Union,
    Interface,
    Trait,
    Impl,
    Module,
    Type,
    Macro,
    /// A key in a JSON object or YAML mapping. Its value is its body.
    Key,
}

impl DefinitionKind {
    /// Functions, methods and constructors pair with each other, so a
    /// function moved into a class is a move, not a removal and an addition.
    fn family(self) -> Self {
        match self {
            Self::Method | Self::Constructor => Self::Function,
            other => other,
        }
    }

    /// Definitions inside these are part of their body, not separate.
    fn is_callable(self) -> bool {
        matches!(
            self,
            Self::Function | Self::Method | Self::Constructor | Self::Property | Self::Macro
        )
    }

    /// Functions directly inside these are methods.
    fn holds_methods(self) -> bool {
        matches!(
            self,
            Self::Class | Self::Struct | Self::Enum | Self::Interface | Self::Trait | Self::Impl
        )
    }
}

/// One way a definition changed. A definition can change in several ways
/// at once, such as moved and body-changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum FunctionChangeKind {
    Added,
    Removed,
    /// The name changed; `old_name` has the previous one.
    Renamed,
    /// Now in a different container, or reordered among its siblings.
    Moved,
    /// The part before the body changed: parameters, return type,
    /// modifiers, decorators, generics or base classes.
    SignatureChanged,
    /// The body changed, not counting nested definitions that are
    /// reported on their own (a class's methods, for example).
    BodyChanged,
}

/// Lines a definition spans, 1-based and inclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct LineSpan {
    pub start: u32,
    pub end: u32,
}

/// A definition that changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct FunctionChange {
    pub kind: DefinitionKind,
    /// Qualified name, such as `Parser::parse` or `Parser.parse`: in the
    /// new version, or the old one when removed.
    pub name: String,
    /// The qualified name in the old version, when it differs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old_name: Option<String>,
    /// Sorted, never empty.
    pub changes: Vec<FunctionChangeKind>,
    pub old_lines: Option<LineSpan>,
    pub new_lines: Option<LineSpan>,
}

/// Languages with per-function change lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lang {
    Rust,
    Python,
    Go,
    Java,
    CSharp,
    JavaScript,
    TypeScript,
    Json,
    Yaml,
}

impl Lang {
    fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "Rust" => Self::Rust,
            "Python" => Self::Python,
            "Go" => Self::Go,
            "Java" => Self::Java,
            "C#" => Self::CSharp,
            "JavaScript" | "JavaScript JSX" => Self::JavaScript,
            "TypeScript" | "TypeScript TSX" => Self::TypeScript,
            "JSON" => Self::Json,
            "YAML" => Self::Yaml,
            _ => return None,
        })
    }

    fn separator(self) -> &'static str {
        match self {
            Self::Rust => "::",
            _ => ".",
        }
    }
}

/// Compares the definitions in two versions of a file. `None` when the
/// language has no per-function support. A missing side is empty.
///
/// `path` and `detect_src` choose the grammar, as for the structural diff.
pub fn function_changes(
    path: &Path,
    detect_src: &str,
    old: Option<&str>,
    new: Option<&str>,
) -> Option<Vec<FunctionChange>> {
    let (name, language) = api::grammar(path, detect_src)?;
    let lang = Lang::from_name(name)?;
    let old = Side::parse(lang, &language, old.unwrap_or_default())?;
    let new = Side::parse(lang, &language, new.unwrap_or_default())?;
    Some(Matcher::new(&old, &new).changes(lang))
}

/// A definition in one version of a file.
pub(crate) struct Definition {
    /// Qualified, as in [`FunctionChange::name`].
    pub name: String,
    pub lines: LineSpan,
}

/// The definitions in one version of a file, containers before what
/// they contain. `None` when the language has no per-function support.
pub(crate) fn definitions(path: &Path, src: &str) -> Option<Vec<Definition>> {
    let (name, language) = api::grammar(path, src)?;
    let lang = Lang::from_name(name)?;
    let side = Side::parse(lang, &language, src)?;
    let sep = lang.separator();
    Some(
        (0..side.defs.len())
            .map(|i| Definition {
                name: Matcher::qualified(&side.defs, i, sep),
                lines: side.defs[i].lines,
            })
            .collect(),
    )
}

/// The 1-based line of the first syntax error in `src`, if any. `None`
/// too when no grammar knows the language.
pub(crate) fn first_syntax_error(path: &Path, src: &str) -> Option<u32> {
    let (_, language) = api::grammar(path, src)?;
    let mut parser = ts::Parser::new();
    parser.set_language(&language).ok()?;
    let tree = parser.parse(src, None)?;
    let root = tree.root_node();
    if !root.has_error() {
        return None;
    }
    // The first error or missing node, in source order.
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if node.is_error() || node.is_missing() {
            return Some(node.start_position().row as u32 + 1);
        }
        let mut cursor = node.walk();
        let children: Vec<_> = node
            .children(&mut cursor)
            .filter(|c| c.has_error())
            .collect();
        stack.extend(children.into_iter().rev());
    }
    Some(root.start_position().row as u32 + 1)
}

/// A definition found in one version.
struct Def {
    kind: DefinitionKind,
    name: String,
    /// Go only: the receiver's type, which qualifies a method's name.
    receiver: Option<String>,
    parent: Option<usize>,
    lines: LineSpan,
    /// Size in bytes, used to decide which of two swapped definitions moved.
    size: usize,
    /// The definition without its name and body.
    header_fp: u64,
    /// The body without nested definitions, if it has a body.
    body_fp: Option<u64>,
    /// Everything except the name, nested definitions included.
    full_fp: u64,
}

impl Def {
    fn key(&self) -> (&str, Option<&str>, DefinitionKind) {
        (&self.name, self.receiver.as_deref(), self.kind.family())
    }
}

/// The definitions in one version, in source order.
struct Side {
    defs: Vec<Def>,
}

/// A definition as recognised in the tree, before fingerprinting.
struct Found<'t> {
    kind: DefinitionKind,
    name: String,
    receiver: Option<String>,
    /// Nodes left out of the header and full fingerprints.
    name_nodes: Vec<ts::Node<'t>>,
    body: Option<ts::Node<'t>>,
    /// The node whose range the definition covers, including wrappers
    /// such as decorators and `export`.
    outer: ts::Node<'t>,
    /// Comments directly above, such as doc comments: part of the body.
    comments: Vec<ts::Node<'t>>,
    /// Rust attributes directly above: part of the signature.
    attributes: Vec<ts::Node<'t>>,
}

impl<'t> Found<'t> {
    /// Attaches the comments and attributes directly above the
    /// definition: on their own lines, with no blank line in between.
    fn take_leading(&mut self, lang: Lang) {
        let mut top = self.outer;
        while let Some(prev) = top.prev_named_sibling() {
            let is_comment = is_comment(prev);
            let is_attribute = lang == Lang::Rust && prev.kind() == "attribute_item";
            let adjacent = prev.end_position().row + 1 >= top.start_position().row;
            let own_line = prev
                .prev_sibling()
                .is_none_or(|before| before.end_position().row < prev.start_position().row);
            if !((is_comment || is_attribute) && adjacent && own_line) {
                break;
            }
            if is_comment {
                self.comments.insert(0, prev);
            } else {
                self.attributes.insert(0, prev);
            }
            top = prev;
        }
    }

    /// Every node the definition covers.
    fn all_nodes(&self) -> impl Iterator<Item = ts::Node<'t>> + '_ {
        self.attributes
            .iter()
            .chain(&self.comments)
            .copied()
            .chain([self.outer])
    }
}

impl Side {
    fn parse(lang: Lang, language: &ts::Language, src: &str) -> Option<Self> {
        let mut parser = ts::Parser::new();
        parser.set_language(language).ok()?;
        let tree = parser.parse(src, None)?;
        let bytes = src.as_bytes();

        let found = collect(lang, tree.root_node(), bytes);

        let mut child_nodes: Vec<HashSet<usize>> = vec![HashSet::new(); found.len()];
        for (f, parent) in &found {
            if let Some(p) = parent {
                child_nodes[*p].extend(f.all_nodes().map(|n| n.id()));
            }
        }

        let defs = found
            .iter()
            .zip(&child_nodes)
            .map(|((f, parent), children)| {
                let names: HashSet<usize> = f.name_nodes.iter().map(|n| n.id()).collect();
                let mut header_skip = names.clone();
                header_skip.extend(f.body.map(|b| b.id()));
                let mut header = f.attributes.clone();
                header.push(f.outer);
                // Comments are documentation, not signature: those in the
                // header (some grammars put doc comments there) count
                // towards the body, like the comments directly above.
                let header_comments = find_comments(&header, &header_skip);
                header_skip.extend(header_comments.iter().map(|n| n.id()));
                let mut body = f.comments.clone();
                body.extend(header_comments);
                body.extend(f.body);
                let all: Vec<_> = f.all_nodes().collect();
                let first = all[0];
                Def {
                    kind: f.kind,
                    name: f.name.clone(),
                    receiver: f.receiver.clone(),
                    parent: *parent,
                    lines: LineSpan {
                        start: line_span(first).start,
                        end: line_span(f.outer).end,
                    },
                    size: f.outer.end_byte() - first.start_byte(),
                    header_fp: fingerprint(&header, &header_skip, None, bytes),
                    body_fp: (!body.is_empty())
                        .then(|| fingerprint(&body, children, f.body.map(|b| b.id()), bytes)),
                    full_fp: fingerprint(&all, &names, None, bytes),
                }
            })
            .collect();
        Some(Self { defs })
    }
}

/// Walks the tree in source order (pre-order, with an explicit stack so
/// deep nesting can't overflow the call stack), collecting definitions
/// with the index of their enclosing definition. Indices follow the file,
/// and a parent always comes before its children.
fn collect<'t>(lang: Lang, root: ts::Node<'t>, src: &[u8]) -> Vec<(Found<'t>, Option<usize>)> {
    let mut found: Vec<(Found<'t>, Option<usize>)> = vec![];
    // (node, enclosing definition, whether the node itself may be one)
    let mut stack = vec![(root, None::<usize>, false)];
    while let Some((node, parent, check_self)) = stack.pop() {
        if check_self {
            if let Some(mut f) = recognise(lang, node, src) {
                if f.kind == DefinitionKind::Function
                    && parent.is_some_and(|p| found[p].0.kind.holds_methods())
                {
                    f.kind = DefinitionKind::Method;
                }
                f.take_leading(lang);
                let index = found.len();
                // A callable's nested definitions are part of its body.
                if let (false, Some(body)) = (f.kind.is_callable(), f.body) {
                    stack.push((body, Some(index), false));
                }
                found.push((f, parent));
                continue;
            }
        }
        let mut cursor = node.walk();
        let children: Vec<_> = node.named_children(&mut cursor).collect();
        stack.extend(children.into_iter().rev().map(|c| (c, parent, true)));
    }
    found
}

fn is_comment(node: ts::Node<'_>) -> bool {
    node.kind().contains("comment")
}

/// The outermost comment nodes in some subtrees, skipping the given nodes.
fn find_comments<'t>(roots: &[ts::Node<'t>], skip: &HashSet<usize>) -> Vec<ts::Node<'t>> {
    let mut comments = vec![];
    let mut stack: Vec<_> = roots.iter().rev().copied().collect();
    while let Some(node) = stack.pop() {
        if skip.contains(&node.id()) {
            continue;
        }
        if is_comment(node) {
            comments.push(node);
            continue;
        }
        let mut cursor = node.walk();
        let children: Vec<_> = node.children(&mut cursor).collect();
        stack.extend(children.into_iter().rev());
    }
    comments
}

fn line_span(node: ts::Node<'_>) -> LineSpan {
    let start = node.start_position().row as u32 + 1;
    let end_pos = node.end_position();
    let end = if end_pos.column == 0 && end_pos.row as u32 + 1 > start {
        end_pos.row as u32
    } else {
        end_pos.row as u32 + 1
    };
    LineSpan { start, end }
}

/// Hashes the shape and token text of some subtrees, skipping the given
/// nodes. Whitespace between tokens is not part of any node, so it is
/// ignored.
///
/// `;` and `,` directly inside the `body` node are skipped too: they
/// separate nested definitions, which are skipped and reported on their
/// own, so adding one must not change its container's body.
fn fingerprint(
    roots: &[ts::Node<'_>],
    skip: &HashSet<usize>,
    body: Option<usize>,
    src: &[u8],
) -> u64 {
    enum Step<'t> {
        Enter(ts::Node<'t>),
        /// Text between child nodes: some grammars leave tokens, such
        /// as a comment's text, uncovered by any child.
        Gap(usize, usize),
        Exit,
    }
    let mut hasher = DefaultHasher::new();
    let mut stack: Vec<_> = roots.iter().rev().copied().map(Step::Enter).collect();
    while let Some(step) = stack.pop() {
        match step {
            Step::Enter(node) => {
                if skip.contains(&node.id()) {
                    continue;
                }
                node.kind_id().hash(&mut hasher);
                if node.child_count() == 0 {
                    src[node.byte_range()].hash(&mut hasher);
                } else {
                    let mut cursor = node.walk();
                    let children: Vec<_> = node.children(&mut cursor).collect();
                    let mut steps = vec![];
                    let mut at = node.start_byte();
                    for c in children {
                        steps.push(Step::Gap(at, c.start_byte()));
                        at = c.end_byte();
                        let separator = Some(node.id()) == body
                            && !c.is_named()
                            && matches!(c.kind(), ";" | ",");
                        if !separator {
                            steps.push(Step::Enter(c));
                        }
                    }
                    steps.push(Step::Gap(at, node.end_byte()));
                    steps.push(Step::Exit);
                    stack.extend(steps.into_iter().rev());
                }
            }
            Step::Gap(start, end) => {
                let gap = String::from_utf8_lossy(&src[start..end.max(start)]);
                for word in gap.split_whitespace() {
                    word.hash(&mut hasher);
                }
            }
            Step::Exit => u16::MAX.hash(&mut hasher),
        }
    }
    hasher.finish()
}

fn text<'s>(node: ts::Node<'_>, src: &'s [u8]) -> &'s str {
    std::str::from_utf8(&src[node.byte_range()]).unwrap_or_default()
}

/// A definition named by its `name` field, with an optional `body` field.
fn named<'t>(kind: DefinitionKind, node: ts::Node<'t>, src: &[u8]) -> Option<Found<'t>> {
    let name = node.child_by_field_name("name")?;
    Some(Found {
        kind,
        name: text(name, src).to_owned(),
        receiver: None,
        name_nodes: vec![name],
        body: node.child_by_field_name("body"),
        outer: node,
        comments: vec![],
        attributes: vec![],
    })
}

/// Climbs to a wrapper whose kind is one of `kinds`, if it is the parent.
fn wrapped_by<'t>(node: ts::Node<'t>, kinds: &[&str]) -> ts::Node<'t> {
    match node.parent() {
        Some(parent) if kinds.contains(&parent.kind()) => parent,
        _ => node,
    }
}

const JS_FUNCTION_VALUES: &[&str] = &[
    "arrow_function",
    "function_expression",
    "function",
    "generator_function",
];

fn recognise<'t>(lang: Lang, node: ts::Node<'t>, src: &[u8]) -> Option<Found<'t>> {
    use DefinitionKind as K;
    match lang {
        Lang::Json | Lang::Yaml => {
            if !matches!(node.kind(), "pair" | "block_mapping_pair" | "flow_pair") {
                return None;
            }
            let key = node.child_by_field_name("key")?;
            Some(Found {
                kind: K::Key,
                name: unquote(text(key, src)).to_owned(),
                receiver: None,
                name_nodes: vec![key],
                body: node.child_by_field_name("value"),
                outer: node,
                comments: vec![],
                attributes: vec![],
            })
        }
        Lang::Rust => match node.kind() {
            "function_item" | "function_signature_item" => named(K::Function, node, src),
            "struct_item" => named(K::Struct, node, src),
            "enum_item" => named(K::Enum, node, src),
            "union_item" => named(K::Union, node, src),
            "trait_item" => named(K::Trait, node, src),
            "mod_item" => named(K::Module, node, src),
            "macro_definition" => named(K::Macro, node, src),
            "impl_item" => {
                let ty = node.child_by_field_name("type")?;
                let mut name_nodes = vec![ty];
                let name = match node.child_by_field_name("trait") {
                    Some(tr) => {
                        name_nodes.push(tr);
                        format!("<{} as {}>", text(ty, src), text(tr, src))
                    }
                    None => text(ty, src).to_owned(),
                };
                Some(Found {
                    kind: K::Impl,
                    name,
                    receiver: None,
                    name_nodes,
                    body: node.child_by_field_name("body"),
                    outer: node,
                    comments: vec![],
                    attributes: vec![],
                })
            }
            _ => None,
        },
        Lang::Python => {
            let kind = match node.kind() {
                "function_definition" => K::Function,
                "class_definition" => K::Class,
                _ => return None,
            };
            let mut f = named(kind, node, src)?;
            f.outer = wrapped_by(node, &["decorated_definition"]);
            Some(f)
        }
        Lang::Go => match node.kind() {
            "function_declaration" => named(K::Function, node, src),
            "method_elem" => named(K::Method, node, src),
            "method_declaration" => {
                let mut f = named(K::Method, node, src)?;
                f.receiver = node
                    .child_by_field_name("receiver")
                    .and_then(|r| first_descendant(r, "type_identifier"))
                    .map(|t| text(t, src).to_owned());
                Some(f)
            }
            "type_spec" => {
                let ty = node.child_by_field_name("type")?;
                let kind = match ty.kind() {
                    "struct_type" => K::Struct,
                    "interface_type" => K::Interface,
                    _ => K::Type,
                };
                let mut f = named(kind, node, src)?;
                f.body = Some(ty);
                Some(f)
            }
            _ => None,
        },
        Lang::Java => match node.kind() {
            "class_declaration" | "record_declaration" => named(K::Class, node, src),
            "interface_declaration" | "annotation_type_declaration" => {
                named(K::Interface, node, src)
            }
            "enum_declaration" => named(K::Enum, node, src),
            "method_declaration" => named(K::Method, node, src),
            "constructor_declaration" | "compact_constructor_declaration" => {
                named(K::Constructor, node, src)
            }
            _ => None,
        },
        Lang::CSharp => match node.kind() {
            "namespace_declaration" => named(K::Module, node, src),
            "class_declaration" | "record_declaration" => named(K::Class, node, src),
            "struct_declaration" => named(K::Struct, node, src),
            "interface_declaration" => named(K::Interface, node, src),
            "enum_declaration" => named(K::Enum, node, src),
            "method_declaration" => named(K::Method, node, src),
            "constructor_declaration" => named(K::Constructor, node, src),
            "destructor_declaration" => {
                let mut f = named(K::Method, node, src)?;
                f.name = format!("~{}", f.name);
                Some(f)
            }
            "property_declaration" => {
                let mut f = named(K::Property, node, src)?;
                f.body = node
                    .child_by_field_name("accessors")
                    .or_else(|| node.child_by_field_name("value"));
                Some(f)
            }
            _ => None,
        },
        Lang::JavaScript | Lang::TypeScript => {
            let mut f = match node.kind() {
                "function_declaration"
                | "generator_function_declaration"
                | "function_signature" => named(K::Function, node, src)?,
                "class_declaration" | "abstract_class_declaration" => named(K::Class, node, src)?,
                "interface_declaration" => named(K::Interface, node, src)?,
                "enum_declaration" => named(K::Enum, node, src)?,
                "internal_module" | "module" => named(K::Module, node, src)?,
                "type_alias_declaration" => {
                    let mut f = named(K::Type, node, src)?;
                    f.body = node.child_by_field_name("value");
                    f
                }
                "method_definition" | "method_signature" | "abstract_method_signature" => {
                    let mut f = named(K::Method, node, src)?;
                    if f.name == "constructor" {
                        f.kind = K::Constructor;
                    }
                    f
                }
                // `const f = () => {}` and class fields holding functions.
                "variable_declarator" | "field_definition" | "public_field_definition" => {
                    let name_field = if node.kind() == "field_definition" {
                        "property"
                    } else {
                        "name"
                    };
                    let name = node.child_by_field_name(name_field)?;
                    let value = node.child_by_field_name("value")?;
                    if !JS_FUNCTION_VALUES.contains(&value.kind()) {
                        return None;
                    }
                    let (kind, outer) = if node.kind() == "variable_declarator" {
                        (
                            K::Function,
                            wrapped_by(node, &["lexical_declaration", "variable_declaration"]),
                        )
                    } else {
                        (K::Method, node)
                    };
                    Found {
                        kind,
                        name: text(name, src).to_owned(),
                        receiver: None,
                        name_nodes: vec![name],
                        body: value.child_by_field_name("body"),
                        outer,
                        comments: vec![],
                        attributes: vec![],
                    }
                }
                _ => return None,
            };
            f.outer = wrapped_by(f.outer, &["export_statement"]);
            Some(f)
        }
    }
}

/// A key's text without surrounding quotes.
fn unquote(key: &str) -> &str {
    let key = key.trim();
    for quote in ['"', '\''] {
        if let Some(inner) = key.strip_prefix(quote).and_then(|k| k.strip_suffix(quote)) {
            return inner;
        }
    }
    key
}

fn first_descendant<'t>(node: ts::Node<'t>, kind: &str) -> Option<ts::Node<'t>> {
    let mut stack = vec![node];
    while let Some(n) = stack.pop() {
        if n.kind() == kind {
            return Some(n);
        }
        let mut cursor = n.walk();
        let children: Vec<_> = n.named_children(&mut cursor).collect();
        stack.extend(children.into_iter().rev());
    }
    None
}

/// Positions in `pairs` (old index, new index; in old order) of the
/// heaviest subsequence whose new indices increase. O(n log n), with a
/// Fenwick tree of best totals over new-index ranks.
fn heaviest_increasing(pairs: &[(usize, usize)], weight: impl Fn(usize) -> u64) -> HashSet<usize> {
    let len = pairs.len();
    let mut ranks: Vec<usize> = pairs.iter().map(|&(_, n)| n).collect();
    ranks.sort_unstable();
    let rank = |n: usize| ranks.binary_search(&n).expect("present") + 1;

    // tree[i]: best (total, position) over a range of ranks.
    let mut tree = vec![(0u64, usize::MAX); len + 1];
    let mut prev = vec![None; len];
    let mut best = vec![0u64; len];
    for (i, &(_, n)) in pairs.iter().enumerate() {
        let r = rank(n);
        let mut below = (0u64, usize::MAX);
        let mut at = r - 1;
        while at > 0 {
            below = below.max(tree[at]);
            at -= at & at.wrapping_neg();
        }
        best[i] = below.0 + weight(n);
        prev[i] = (below.0 > 0).then_some(below.1);
        let mut at = r;
        while at <= len {
            tree[at] = tree[at].max((best[i], i));
            at += at & at.wrapping_neg();
        }
    }
    let mut kept = HashSet::new();
    let mut at = (0..len).max_by_key(|&i| (best[i], std::cmp::Reverse(i)));
    while let Some(i) = at {
        kept.insert(i);
        at = prev[i];
    }
    kept
}

/// Pairs the definitions of two versions. Every pass is linear or
/// O(n log n) in the number of definitions, so large data files with
/// thousands of keys stay fast.
struct Matcher<'a> {
    old: &'a [Def],
    new: &'a [Def],
    old_pair: Vec<Option<usize>>,
    new_pair: Vec<Option<usize>>,
    old_children: HashMap<Option<usize>, Vec<usize>>,
    new_children: HashMap<Option<usize>, Vec<usize>>,
}

type FullKey = (DefinitionKind, u64);

fn children_of(defs: &[Def]) -> HashMap<Option<usize>, Vec<usize>> {
    let mut children: HashMap<Option<usize>, Vec<usize>> = HashMap::new();
    for (i, d) in defs.iter().enumerate() {
        children.entry(d.parent).or_default().push(i);
    }
    children
}

impl<'a> Matcher<'a> {
    fn new(old: &'a Side, new: &'a Side) -> Self {
        let mut m = Self {
            old: &old.defs,
            new: &new.defs,
            old_pair: vec![None; old.defs.len()],
            new_pair: vec![None; new.defs.len()],
            old_children: children_of(&old.defs),
            new_children: children_of(&new.defs),
        };
        m.match_children(None, None);
        while m.match_moves() {}
        m
    }

    fn pair(&mut self, o: usize, n: usize) {
        debug_assert!(self.old_pair[o].is_none() && self.new_pair[n].is_none());
        self.old_pair[o] = Some(n);
        self.new_pair[n] = Some(o);
    }

    fn unmatched_old(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.old.len()).filter(|&i| self.old_pair[i].is_none())
    }

    fn unmatched_new(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.new.len()).filter(|&i| self.new_pair[i].is_none())
    }

    fn full_key(d: &Def) -> FullKey {
        (d.kind.family(), d.full_fp)
    }

    /// Pairs the children of two paired containers (or the top levels),
    /// then recurses into each new pair. Iterative, so deeply nested data
    /// can't overflow the call stack.
    fn match_children(&mut self, old_parent: Option<usize>, new_parent: Option<usize>) {
        let mut work = vec![(old_parent, new_parent)];
        while let Some((op, np)) = work.pop() {
            let unmatched =
                |children: &HashMap<Option<usize>, Vec<usize>>, parent, pairs: &[Option<usize>]| {
                    children
                        .get(&parent)
                        .map(|c| c.iter().copied().filter(|&i| pairs[i].is_none()).collect())
                        .unwrap_or_default()
                };
            let olds: Vec<usize> = unmatched(&self.old_children, op, &self.old_pair);
            let news: Vec<usize> = unmatched(&self.new_children, np, &self.new_pair);
            let mut made = vec![];

            // Same name. Several with one name (overloads, repeated keys):
            // identical ones first, then the same signature, then in order.
            made.extend(self.pair_in_order(&olds, &news, |d| (d.key(), d.full_fp)));
            made.extend(self.pair_in_order(&olds, &news, |d| (d.key(), d.header_fp)));
            made.extend(self.pair_in_order(&olds, &news, |d| d.key()));

            // Renamed: identical content apart from the name, unambiguous.
            made.extend(self.pair_unique(&olds, &news, Self::full_key));

            work.extend(made.into_iter().rev().map(|(o, n)| (Some(o), Some(n))));
        }
    }

    /// Pairs each unmatched old definition, in order, with the first
    /// unmatched new one that has the same key.
    fn pair_in_order<K: Hash + Eq>(
        &mut self,
        olds: &[usize],
        news: &[usize],
        key: impl Fn(&'a Def) -> K,
    ) -> Vec<(usize, usize)> {
        let mut queues: HashMap<K, std::collections::VecDeque<usize>> = HashMap::new();
        for &n in news {
            if self.new_pair[n].is_none() {
                queues.entry(key(&self.new[n])).or_default().push_back(n);
            }
        }
        let mut made = vec![];
        for &o in olds {
            if self.old_pair[o].is_some() {
                continue;
            }
            if let Some(n) = queues
                .get_mut(&key(&self.old[o]))
                .and_then(|q| q.pop_front())
            {
                self.pair(o, n);
                made.push((o, n));
            }
        }
        made
    }

    /// Pairs unmatched definitions whose key occurs exactly once on each
    /// side.
    fn pair_unique<K: Hash + Eq>(
        &mut self,
        olds: &[usize],
        news: &[usize],
        key: impl Fn(&'a Def) -> K,
    ) -> Vec<(usize, usize)> {
        // key -> (count, last index) per side
        let mut old_keys: HashMap<K, (usize, usize)> = HashMap::new();
        for &o in olds.iter().filter(|&&o| self.old_pair[o].is_none()) {
            let e = old_keys.entry(key(&self.old[o])).or_insert((0, o));
            *e = (e.0 + 1, o);
        }
        let mut new_keys: HashMap<K, (usize, usize)> = HashMap::new();
        for &n in news.iter().filter(|&&n| self.new_pair[n].is_none()) {
            let e = new_keys.entry(key(&self.new[n])).or_insert((0, n));
            *e = (e.0 + 1, n);
        }
        let mut made: Vec<(usize, usize)> = old_keys
            .iter()
            .filter_map(|(k, &(count, o))| match new_keys.get(k) {
                Some(&(1, n)) if count == 1 => Some((o, n)),
                _ => None,
            })
            .collect();
        made.sort_unstable();
        for &(o, n) in &made {
            self.pair(o, n);
        }
        made
    }

    /// Pairs definitions that moved between containers: same name first,
    /// then identical content. Returns whether anything was paired.
    fn match_moves(&mut self) -> bool {
        let olds: Vec<usize> = self.unmatched_old().collect();
        let news: Vec<usize> = self.unmatched_new().collect();
        let mut made = self.pair_unique(&olds, &news, Def::key);
        made.extend(self.pair_unique(&olds, &news, Self::full_key));
        for &(o, n) in &made {
            self.match_children(Some(o), Some(n));
        }
        !made.is_empty()
    }

    /// Whether a pair sits in the same container on both sides.
    fn same_place(&self, o: usize, n: usize) -> bool {
        let same_parent = match (self.old[o].parent, self.new[n].parent) {
            (None, None) => true,
            (Some(op), Some(np)) => self.old_pair[op] == Some(np),
            _ => false,
        };
        same_parent && self.old[o].receiver == self.new[n].receiver
    }

    /// Pairs in the same place whose order among their siblings changed.
    /// Keeps the heaviest (by size) subsequence that stayed in order and
    /// reports the rest as moved, so a small function moved past a large
    /// one is the one that moved.
    fn reordered(&self) -> HashSet<usize> {
        let mut by_parent: HashMap<Option<usize>, Vec<(usize, usize)>> = HashMap::new();
        for o in 0..self.old.len() {
            if let Some(n) = self.old_pair[o] {
                if self.same_place(o, n) {
                    by_parent
                        .entry(self.new[n].parent)
                        .or_default()
                        .push((o, n));
                }
            }
        }
        let mut moved = HashSet::new();
        for pairs in by_parent.values() {
            let kept = heaviest_increasing(pairs, |n| self.new[n].size as u64 + 1);
            moved.extend(
                pairs
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| !kept.contains(i))
                    .map(|(_, &(_, n))| n),
            );
        }
        moved
    }

    /// The name with its containers' names, such as `Parser::parse`.
    /// A key containing the separator is quoted: `"a.b".c`.
    fn qualified(defs: &[Def], i: usize, sep: &str) -> String {
        let part = |d: &Def| match d.kind {
            DefinitionKind::Key if d.name.contains(sep) => format!("{:?}", d.name),
            _ => d.name.clone(),
        };
        let mut parts = vec![part(&defs[i])];
        if let Some(receiver) = &defs[i].receiver {
            parts.push(receiver.clone());
        }
        let mut at = defs[i].parent;
        while let Some(p) = at {
            parts.push(part(&defs[p]));
            at = defs[p].parent;
        }
        parts.reverse();
        parts.join(sep)
    }

    fn changes(&self, lang: Lang) -> Vec<FunctionChange> {
        use FunctionChangeKind as C;
        let sep = lang.separator();
        let reordered = self.reordered();
        let mut out = vec![];

        for n in 0..self.new.len() {
            let new = &self.new[n];
            let name = Self::qualified(self.new, n, sep);
            let Some(o) = self.new_pair[n] else {
                out.push(FunctionChange {
                    kind: new.kind,
                    name,
                    old_name: None,
                    changes: vec![C::Added],
                    old_lines: None,
                    new_lines: Some(new.lines),
                });
                continue;
            };
            let old = &self.old[o];
            let mut changes = vec![];
            if old.name != new.name {
                changes.push(C::Renamed);
            }
            if !self.same_place(o, n) || reordered.contains(&n) {
                changes.push(C::Moved);
            }
            if old.header_fp != new.header_fp {
                changes.push(C::SignatureChanged);
            }
            if old.body_fp != new.body_fp {
                changes.push(C::BodyChanged);
            }
            if changes.is_empty() {
                continue;
            }
            let old_name = Self::qualified(self.old, o, sep);
            out.push(FunctionChange {
                kind: new.kind,
                old_name: (old_name != name).then_some(old_name),
                name,
                changes,
                old_lines: Some(old.lines),
                new_lines: Some(new.lines),
            });
        }

        let mut removed = vec![];
        for o in self.unmatched_old() {
            removed.push(FunctionChange {
                kind: self.old[o].kind,
                name: Self::qualified(self.old, o, sep),
                old_name: None,
                changes: vec![C::Removed],
                old_lines: Some(self.old[o].lines),
                new_lines: None,
            });
        }
        // New-side definitions in file order, then removed ones in their
        // old order.
        out.extend(removed);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One line per change: `kind name [old_name] changes`.
    fn summary(path: &str, old: &str, new: &str) -> Vec<String> {
        function_changes(Path::new(path), new, Some(old), Some(new))
            .expect("language is supported")
            .iter()
            .map(|c| {
                let kind = serde_json::to_value(c.kind).unwrap();
                let changes: Vec<_> = c
                    .changes
                    .iter()
                    .map(|k| {
                        serde_json::to_value(k)
                            .unwrap()
                            .as_str()
                            .unwrap()
                            .to_owned()
                    })
                    .collect();
                let old_name = c
                    .old_name
                    .as_ref()
                    .map(|n| format!(" (was {n})"))
                    .unwrap_or_default();
                format!(
                    "{} {}{} {}",
                    kind.as_str().unwrap(),
                    c.name,
                    old_name,
                    changes.join(",")
                )
            })
            .collect()
    }

    #[test]
    fn rust_body_signature_and_additions() {
        let old = "\
struct Parser { pos: usize }

impl Parser {
    fn parse(&self) -> u32 { 1 }
    fn peek(&self) -> u32 { 2 }
}

fn helper(x: u32) -> u32 { x }
";
        let new = "\
struct Parser { pos: usize }

impl Parser {
    fn parse(&self) -> u32 { 10 }
    fn peek(&self, n: usize) -> u32 { 2 }
    fn advance(&mut self) {}
}

fn helper(x: u32) -> u32 {
    x
}
";
        assert_eq!(
            summary("a.rs", old, new),
            [
                "method Parser::parse body_changed",
                "method Parser::peek signature_changed",
                "method Parser::advance added",
            ]
        );
    }

    #[test]
    fn identical_and_reformatted_files_have_no_changes() {
        let src = "fn a() { 1 }\nfn b() { 2 }\n";
        assert!(summary("a.rs", src, src).is_empty());
        assert!(summary("a.rs", src, "fn a() {\n    1\n}\n\nfn b() { 2 }\n").is_empty());
    }

    #[test]
    fn comments_count_as_body_changes() {
        assert_eq!(
            summary("a.rs", "fn a() { 1 }\n", "fn a() { /* one */ 1 }\n"),
            ["function a body_changed"]
        );
    }

    #[test]
    fn doc_comments_and_attributes_belong_to_the_definition() {
        let old = "\
struct S;

impl S {
    /// Returns one.
    fn one() -> u32 { 1 }

    // Unrelated note.

    fn two() -> u32 { 2 }
}
";
        let new = "\
struct S;

impl S {
    /// Returns the number one.
    fn one() -> u32 { 1 }

    // Unrelated note, edited.

    #[inline]
    fn two() -> u32 { 2 }
}
";
        let changes = function_changes(Path::new("a.rs"), new, Some(old), Some(new)).unwrap();
        assert_eq!(
            summary("a.rs", old, new),
            [
                "impl S body_changed",
                "method S::one body_changed",
                "method S::two signature_changed",
            ]
        );
        assert_eq!(changes[1].new_lines, Some(LineSpan { start: 4, end: 5 }));
        assert_eq!(changes[2].new_lines, Some(LineSpan { start: 9, end: 10 }));
    }

    #[test]
    fn rename_is_paired_by_content() {
        assert_eq!(
            summary(
                "a.py",
                "def load(path):\n    return open(path).read()\n",
                "def read_file(path):\n    return open(path).read()\n",
            ),
            ["function read_file (was load) renamed"]
        );
    }

    #[test]
    fn added_and_removed_without_a_unique_match() {
        assert_eq!(
            summary(
                "a.py",
                "def a():\n    return 1\n",
                "def b():\n    return 2\n"
            ),
            ["function b added", "function a removed"]
        );
    }

    #[test]
    fn python_methods_decorators_and_nested_functions() {
        let old = "\
class Cache:
    def get(self, key):
        def inner():
            return 1
        return inner()

    @property
    def size(self):
        return 0
";
        let new = "\
class Cache:
    def get(self, key):
        def inner():
            return 2
        return inner()

    @cached
    def size(self):
        return 0
";
        assert_eq!(
            summary("a.py", old, new),
            [
                "method Cache.get body_changed",
                "method Cache.size signature_changed",
            ]
        );
    }

    #[test]
    fn method_moved_between_classes() {
        let old = "\
class A:
    def run(self):
        return 1

class B:
    pass
";
        let new = "\
class A:
    pass

class B:
    def run(self):
        return 1
";
        assert_eq!(
            summary("a.py", old, new),
            [
                "class A body_changed",
                "class B body_changed",
                "method B.run (was A.run) moved"
            ]
        );
    }

    #[test]
    fn reordering_reports_the_smaller_definition_as_moved() {
        let old = "\
fn big() {
    let a = 1;
    let b = 2;
    let c = 3;
}

fn small() {}
";
        let new = "\
fn small() {}

fn big() {
    let a = 1;
    let b = 2;
    let c = 3;
}
";
        assert_eq!(summary("a.rs", old, new), ["function small moved"]);
    }

    #[test]
    fn overloads_pair_by_signature() {
        let old = "\
class A {
    void f(int x) { a(); }
    void f(String s) { b(); }
}
";
        let new = "\
class A {
    void f(String s) { b(); }
    void f(long y) { c(); }
    void f(int x) { a(); }
}
";
        assert_eq!(
            summary("A.java", old, new),
            ["method A.f added", "method A.f moved"]
        );
    }

    #[test]
    fn go_methods_are_qualified_by_receiver() {
        let old = "\
package p

type Store struct {
\tn int
}

func (s *Store) Get() int { return s.n }

func New() *Store { return &Store{} }
";
        let new = "\
package p

type Store struct {
\tn int
\tm int
}

func (s *Store) Get() int { return s.m }

func New() *Store { return &Store{} }
";
        assert_eq!(
            summary("a.go", old, new),
            ["struct Store body_changed", "method Store.Get body_changed"]
        );
    }

    #[test]
    fn csharp_namespaces_properties_and_constructors() {
        let old = "\
namespace App {
    class User {
        public User() { }
        public string Name { get { return n; } }
    }
}
";
        let new = "\
namespace App {
    class User {
        public User(string n) { }
        public string Name { get { return n.Trim(); } }
    }
}
";
        assert_eq!(
            summary("a.cs", old, new),
            [
                "constructor App.User.User signature_changed",
                "property App.User.Name body_changed",
            ]
        );
    }

    #[test]
    fn javascript_arrow_functions_classes_and_exports() {
        let old = "\
export const add = (a, b) => {
  return a + b;
};

class Counter {
  constructor() { this.n = 0; }
  inc = () => { this.n++; };
}
";
        let new = "\
export const add = (a, b, c) => {
  return a + b;
};

class Counter {
  constructor() { this.n = 1; }
  inc = () => { this.n += 1; };
}
";
        assert_eq!(
            summary("a.js", old, new),
            [
                "function add signature_changed",
                "constructor Counter.constructor body_changed",
                "method Counter.inc body_changed",
            ]
        );
    }

    #[test]
    fn typescript_interfaces_and_type_aliases() {
        let old = "\
interface Shape {
  area(): number;
}
type Id = string;
function f(s: Shape): number { return s.area(); }
";
        let new = "\
interface Shape {
  area(): number;
  name(): string;
}
type Id = number;
function f(s: Shape): number { return s.area(); }
";
        assert_eq!(
            summary("a.ts", old, new),
            ["method Shape.name added", "type Id body_changed"]
        );
        assert_eq!(
            summary(
                "a.tsx",
                "const A = () => <div/>;\n",
                "const A = () => <span/>;\n"
            ),
            ["function A body_changed"]
        );
    }

    #[test]
    fn json_keys_by_path() {
        let old = r#"{
  "name": "app",
  "scripts": { "build": "tsc", "test": "jest" },
  "dependencies": { "react": "^18.0.0", "lodash": "^4.0.0" }
}
"#;
        let new = r#"{
  "name": "app",
  "scripts": { "build": "tsc -p .", "lint": "eslint ." },
  "dependencies": { "react": "^19.0.0", "lodash": "^4.0.0" },
  "private": true
}
"#;
        assert_eq!(
            summary("package.json", old, new),
            [
                "key scripts.build body_changed",
                "key scripts.lint added",
                "key dependencies.react body_changed",
                "key private added",
                "key scripts.test removed",
            ]
        );
        assert_eq!(
            summary(
                "a.json",
                "{\"a.b\": {\"c\": 1}}\n",
                "{\"a.b\": {\"c\": 2}}\n"
            ),
            ["key \"a.b\".c body_changed"]
        );
    }

    #[test]
    fn json_formatting_is_not_a_change() {
        assert!(
            summary(
                "a.json",
                "{\"a\": [1, 2]}\n",
                "{\n  \"a\": [\n    1,\n    2\n  ]\n}\n"
            )
            .is_empty()
        );
    }

    #[test]
    fn yaml_keys_lists_and_renames() {
        let old = "\
name: ci
on:
  push:
    branches: [main]
jobs:
  test:
    runs-on: ubuntu-22.04
    steps:
      - uses: actions/checkout@v4
      - run: cargo test
";
        let new = "\
name: ci
on:
  push:
    branches: [main, release]
jobs:
  check:
    runs-on: ubuntu-22.04
    steps:
      - uses: actions/checkout@v4
      - run: cargo test
";
        assert_eq!(
            summary("ci.yml", old, new),
            [
                "key on.push.branches body_changed",
                "key jobs.check (was jobs.test) renamed",
            ]
        );
    }

    #[test]
    fn large_data_files_stay_fast() {
        let old: String = (0..20_000).map(|i| format!("k{i}: {i}\n")).collect();
        // Reverse the order and change one value.
        let new: String = (0..20_000)
            .rev()
            .map(|i| format!("k{i}: {}\n", if i == 7 { 8 } else { i }))
            .collect();
        let start = std::time::Instant::now();
        let changes = function_changes(Path::new("a.yaml"), &new, Some(&old), Some(&new)).unwrap();
        assert!(
            changes
                .iter()
                .any(|c| c.name == "k7" && c.changes.contains(&FunctionChangeKind::BodyChanged))
        );
        // Reversed: one key stays in place and every other one moved, so
        // 19,999 changes, or 20,000 if the one left in place is k7.
        assert!(
            (19_999..=20_000).contains(&changes.len()),
            "{}",
            changes.len()
        );
        assert!(start.elapsed().as_secs() < 30, "took {:?}", start.elapsed());
    }

    #[test]
    fn added_and_removed_files() {
        let src = "fn a() {}\nmod m { fn b() {} }\n";
        let added = function_changes(Path::new("a.rs"), src, None, Some(src)).unwrap();
        let names: Vec<_> = added.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["a", "m", "m::b"]);
        assert!(
            added
                .iter()
                .all(|c| c.changes == [FunctionChangeKind::Added])
        );
        assert_eq!(added[0].new_lines, Some(LineSpan { start: 1, end: 1 }));

        let removed = function_changes(Path::new("a.rs"), src, Some(src), None).unwrap();
        assert!(
            removed
                .iter()
                .all(|c| c.changes == [FunctionChangeKind::Removed])
        );
    }

    #[test]
    fn unsupported_languages_return_none() {
        assert!(function_changes(Path::new("a.txt"), "x\n", Some("x\n"), Some("y\n")).is_none());
        assert!(function_changes(Path::new("a.rb"), "x\n", Some("x\n"), Some("y\n")).is_none());
    }

    #[test]
    fn deep_nesting_does_not_overflow_the_stack() {
        let deep = format!("{}1{}", "(".repeat(20_000), ")".repeat(20_000));
        let src = format!("fn f() {{ {deep} }}\n");
        assert_eq!(
            summary("a.rs", "fn f() { 1 }\n", &src),
            ["function f body_changed"]
        );
    }
}
