//! Fails when a crate's top-level modules depend on each other in a loop.
//!
//! A loop between modules means neither can be read, changed or split into its own crate
//! without the other. Each top-level module of the crate root is a node; a non-test path
//! in module `a` that names something module `b` defines (through `crate::b::…`, through a
//! name the root re-exports from `b`, or through `super::` up to the root) is an edge from
//! `a` to `b`. Test code (`#[cfg(test)]` items and modules) is left out.
//!
//! Usage: `module-cycles <crate dir>...`

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::{env, fs};

use proc_macro2::{Span, TokenStream, TokenTree};
use syn::spanned::Spanned;
use syn::visit::Visit;

fn main() -> ExitCode {
    let dirs: Vec<PathBuf> = env::args().skip(1).map(PathBuf::from).collect();
    if dirs.is_empty() {
        eprintln!("module-cycles: name at least one crate directory");
        return ExitCode::from(2);
    }
    let mut failed = false;
    for dir in dirs {
        match check_crate(&dir) {
            Ok(report) if report.is_empty() => {}
            Ok(report) => {
                failed = true;
                println!("{report}");
            }
            Err(error) => {
                eprintln!("module-cycles: {error}");
                return ExitCode::from(2);
            }
        }
    }
    if failed {
        eprintln!(
            "Top-level modules depend on each other in a loop. Move the item that closes the \
             loop into the module below, or the code that needs both into a module above."
        );
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

/// The loops among `dir`'s top-level modules, written out; empty when there are none.
fn check_crate(dir: &Path) -> Result<String, String> {
    let lib = dir.join("src/lib.rs");
    if !lib.is_file() {
        return Err(format!("{} has no src/lib.rs", dir.display()));
    }
    let mut crate_ = Crate::default();
    crate_.read_file(&lib, &dir.join("src"), None, &[])?;
    let edges = crate_.edges();
    let mut report = String::new();
    for cycle in cycles(&edges) {
        report.push_str(&format!(
            "{}: modules in a loop: {}\n",
            dir.display(),
            cycle.iter().cloned().collect::<Vec<_>>().join(", ")
        ));
        for ((from, to), refs) in &edges {
            if cycle.contains(from) && cycle.contains(to) {
                report.push_str(&format!("  {from} -> {to}\n"));
                for found in refs.iter().take(3) {
                    report.push_str(&format!("    {found}\n"));
                }
                if refs.len() > 3 {
                    report.push_str(&format!("    and {} more\n", refs.len() - 3));
                }
            }
        }
    }
    Ok(report)
}

#[derive(Default)]
struct Crate {
    tops: BTreeSet<String>,
    /// Names each top-level module defines with any `pub` visibility.
    defines: HashMap<String, BTreeSet<String>>,
    globs: Vec<String>,
    named: Vec<(String, String)>,
    refs: Vec<Reference>,
}

struct Reference {
    from: String,
    name: String,
    at: String,
}

impl Crate {
    /// `scope` is the module path of this file below the root; `top` its first segment.
    fn read_file(
        &mut self,
        path: &Path,
        mod_dir: &Path,
        top: Option<&str>,
        scope: &[String],
    ) -> Result<(), String> {
        let source =
            fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))?;
        let file =
            syn::parse_file(&source).map_err(|error| format!("{}: {error}", path.display()))?;
        self.read_items(&file.items, path, mod_dir, top, scope)
    }

    fn read_items(
        &mut self,
        items: &[syn::Item],
        path: &Path,
        mod_dir: &Path,
        top: Option<&str>,
        scope: &[String],
    ) -> Result<(), String> {
        for item in items {
            if is_test(item_attrs(item)) {
                continue;
            }
            if let (Some(top), Some(name)) = (top, defined_name(item)) {
                self.defines
                    .entry(top.to_owned())
                    .or_default()
                    .insert(name);
            }
            if scope.is_empty() {
                self.read_root_item(item);
            }
            if let syn::Item::Mod(module) = item {
                let name = module.ident.to_string();
                let top = top.unwrap_or(&name).to_owned();
                let mut inner = scope.to_vec();
                inner.push(name.clone());
                match &module.content {
                    Some((_, items)) => {
                        let dir = match path_attr(&module.attrs) {
                            Some(attr) => mod_dir.join(attr),
                            None => mod_dir.join(&name),
                        };
                        self.read_items(items, path, &dir, Some(&top), &inner)?;
                    }
                    None => {
                        let file = match path_attr(&module.attrs) {
                            Some(attr) => path.parent().unwrap_or(Path::new("")).join(attr),
                            None if mod_dir.join(format!("{name}.rs")).is_file() => {
                                mod_dir.join(format!("{name}.rs"))
                            }
                            None => mod_dir.join(&name).join("mod.rs"),
                        };
                        let owns_dir = file
                            .file_name()
                            .is_some_and(|file| file == "mod.rs" || file == "lib.rs");
                        let dir = if owns_dir {
                            file.parent().unwrap_or(Path::new("")).to_path_buf()
                        } else {
                            file.with_extension("")
                        };
                        self.read_file(&file, &dir, Some(&top), &inner)?;
                    }
                }
                continue;
            }
            if let Some(top) = top {
                let mut visitor = Paths {
                    crate_: self,
                    path,
                    top,
                    depth: scope.len(),
                };
                visitor.visit_item(item);
            }
        }
        Ok(())
    }

    fn read_root_item(&mut self, item: &syn::Item) {
        match item {
            syn::Item::Mod(module) => {
                self.tops.insert(module.ident.to_string());
            }
            syn::Item::Use(used) if !matches!(used.vis, syn::Visibility::Inherited) => {
                self.read_root_use(&used.tree, None);
            }
            _ => {}
        }
    }

    fn read_root_use(&mut self, tree: &syn::UseTree, module: Option<&str>) {
        match (tree, module) {
            (syn::UseTree::Path(path), None) if path.ident == "self" => {
                self.read_root_use(&path.tree, None);
            }
            (syn::UseTree::Path(path), None) => {
                self.read_root_use(&path.tree, Some(&path.ident.to_string()));
            }
            (syn::UseTree::Glob(_), Some(module)) => self.globs.push(module.to_owned()),
            (syn::UseTree::Name(name), Some(module)) => {
                self.named.push((name.ident.to_string(), module.to_owned()));
            }
            (syn::UseTree::Rename(rename), Some(module)) => {
                self.named
                    .push((rename.rename.to_string(), module.to_owned()));
            }
            (syn::UseTree::Group(group), _) => {
                for tree in &group.items {
                    self.read_root_use(tree, module);
                }
            }
            _ => {}
        }
    }

    /// Which top-level module each name the root re-exports lives in. A name two globs
    /// both offer is left out rather than guessed.
    fn root_names(&self) -> HashMap<String, String> {
        let mut offered: HashMap<String, BTreeSet<String>> = HashMap::new();
        for module in &self.globs {
            for name in self.defines.get(module).into_iter().flatten() {
                offered
                    .entry(name.clone())
                    .or_default()
                    .insert(module.clone());
            }
        }
        let mut names: HashMap<String, String> = offered
            .into_iter()
            .filter(|(_, modules)| modules.len() == 1)
            .filter_map(|(name, modules)| modules.into_iter().next().map(|module| (name, module)))
            .collect();
        for (name, module) in &self.named {
            names.insert(name.clone(), module.clone());
        }
        names
    }

    fn edges(&self) -> BTreeMap<(String, String), Vec<String>> {
        let names = self.root_names();
        let mut edges: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
        for found in &self.refs {
            let target = if self.tops.contains(&found.name) {
                Some(&found.name)
            } else {
                names.get(&found.name)
            };
            if let Some(target) = target.filter(|target| **target != found.from) {
                edges
                    .entry((found.from.clone(), target.clone()))
                    .or_default()
                    .push(found.at.clone());
            }
        }
        edges
    }
}

struct Paths<'a> {
    crate_: &'a mut Crate,
    path: &'a Path,
    top: &'a str,
    /// How many modules deep the code being visited sits below the root.
    depth: usize,
}

impl Paths<'_> {
    /// Records `segments` when they leave this module through the root.
    fn record(&mut self, segments: &[String], span: Span) {
        let rest = match segments.first().map(String::as_str) {
            Some("crate" | "$crate") => &segments[1..],
            Some("super") => {
                let up = segments.iter().take_while(|s| *s == "super").count();
                if up != self.depth {
                    return;
                }
                &segments[up..]
            }
            _ => return,
        };
        let Some(name) = rest.first() else {
            return;
        };
        self.crate_.refs.push(Reference {
            from: self.top.to_owned(),
            name: name.clone(),
            at: format!(
                "{}:{} {}",
                self.path.display(),
                span.start().line,
                segments.join("::")
            ),
        });
    }

    fn use_tree(&mut self, tree: &syn::UseTree, prefix: &mut Vec<String>) {
        match tree {
            syn::UseTree::Path(path) => {
                prefix.push(path.ident.to_string());
                self.use_tree(&path.tree, prefix);
                prefix.pop();
            }
            syn::UseTree::Name(name) => {
                prefix.push(name.ident.to_string());
                self.record(prefix, name.ident.span());
                prefix.pop();
            }
            syn::UseTree::Rename(rename) => {
                prefix.push(rename.ident.to_string());
                self.record(prefix, rename.ident.span());
                prefix.pop();
            }
            syn::UseTree::Glob(glob) => self.record(prefix, glob.span()),
            syn::UseTree::Group(group) => {
                for tree in &group.items {
                    self.use_tree(tree, prefix);
                }
            }
        }
    }

    /// Paths inside macro calls and attributes, which syn leaves as tokens.
    fn tokens(&mut self, tokens: TokenStream) {
        let tokens: Vec<TokenTree> = tokens.into_iter().collect();
        for (at, token) in tokens.iter().enumerate() {
            match token {
                TokenTree::Group(group) if !is_doc(&group.stream()) => {
                    self.tokens(group.stream());
                }
                TokenTree::Ident(ident) if ident == "crate" => {
                    let mut segments = vec!["crate".to_owned()];
                    let mut next = at + 1;
                    while let (Some(TokenTree::Punct(first)), Some(TokenTree::Punct(second))) =
                        (tokens.get(next), tokens.get(next + 1))
                    {
                        if first.as_char() != ':' || second.as_char() != ':' {
                            break;
                        }
                        let Some(TokenTree::Ident(segment)) = tokens.get(next + 2) else {
                            break;
                        };
                        segments.push(segment.to_string());
                        next += 3;
                    }
                    if segments.len() > 1 {
                        self.record(&segments, ident.span());
                    }
                }
                TokenTree::Literal(literal) => {
                    let text = literal.to_string();
                    for (start, _) in text.match_indices("crate::") {
                        let path: String = text[start..]
                            .chars()
                            .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == ':')
                            .collect();
                        let segments: Vec<String> = path
                            .split("::")
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                            .collect();
                        self.record(&segments, literal.span());
                    }
                }
                _ => {}
            }
        }
    }
}

impl<'ast> Visit<'ast> for Paths<'_> {
    fn visit_item(&mut self, item: &'ast syn::Item) {
        if !is_test(item_attrs(item)) {
            syn::visit::visit_item(self, item);
        }
    }

    fn visit_item_mod(&mut self, module: &'ast syn::ItemMod) {
        self.depth += 1;
        syn::visit::visit_item_mod(self, module);
        self.depth -= 1;
    }

    fn visit_impl_item(&mut self, item: &'ast syn::ImplItem) {
        let attrs = match item {
            syn::ImplItem::Const(item) => &item.attrs,
            syn::ImplItem::Fn(item) => &item.attrs,
            syn::ImplItem::Type(item) => &item.attrs,
            syn::ImplItem::Macro(item) => &item.attrs,
            _ => return syn::visit::visit_impl_item(self, item),
        };
        if !is_test(attrs) {
            syn::visit::visit_impl_item(self, item);
        }
    }

    fn visit_item_use(&mut self, used: &'ast syn::ItemUse) {
        self.use_tree(&used.tree, &mut Vec::new());
    }

    fn visit_path(&mut self, path: &'ast syn::Path) {
        let segments: Vec<String> = path
            .segments
            .iter()
            .map(|segment| segment.ident.to_string())
            .collect();
        self.record(&segments, path.span());
        syn::visit::visit_path(self, path);
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        self.tokens(mac.tokens.clone());
        syn::visit::visit_macro(self, mac);
    }

    fn visit_attribute(&mut self, attr: &'ast syn::Attribute) {
        if let syn::Meta::List(list) = &attr.meta {
            self.tokens(list.tokens.clone());
        }
    }
}

fn item_attrs(item: &syn::Item) -> &[syn::Attribute] {
    match item {
        syn::Item::Const(item) => &item.attrs,
        syn::Item::Enum(item) => &item.attrs,
        syn::Item::ExternCrate(item) => &item.attrs,
        syn::Item::Fn(item) => &item.attrs,
        syn::Item::ForeignMod(item) => &item.attrs,
        syn::Item::Impl(item) => &item.attrs,
        syn::Item::Macro(item) => &item.attrs,
        syn::Item::Mod(item) => &item.attrs,
        syn::Item::Static(item) => &item.attrs,
        syn::Item::Struct(item) => &item.attrs,
        syn::Item::Trait(item) => &item.attrs,
        syn::Item::TraitAlias(item) => &item.attrs,
        syn::Item::Type(item) => &item.attrs,
        syn::Item::Union(item) => &item.attrs,
        syn::Item::Use(item) => &item.attrs,
        _ => &[],
    }
}

fn defined_name(item: &syn::Item) -> Option<String> {
    let (vis, ident) = match item {
        syn::Item::Const(item) => (&item.vis, &item.ident),
        syn::Item::Enum(item) => (&item.vis, &item.ident),
        syn::Item::Fn(item) => (&item.vis, &item.sig.ident),
        syn::Item::Mod(item) => (&item.vis, &item.ident),
        syn::Item::Static(item) => (&item.vis, &item.ident),
        syn::Item::Struct(item) => (&item.vis, &item.ident),
        syn::Item::Trait(item) => (&item.vis, &item.ident),
        syn::Item::Type(item) => (&item.vis, &item.ident),
        syn::Item::Union(item) => (&item.vis, &item.ident),
        _ => return None,
    };
    (!matches!(vis, syn::Visibility::Inherited)).then(|| ident.to_string())
}

/// Whether `attrs` compile the item only for tests: `#[cfg(test)]` or a `cfg` that
/// requires `test` without negating it.
fn is_test(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|attr| {
        let syn::Meta::List(list) = &attr.meta else {
            return false;
        };
        if !list.path.is_ident("cfg") {
            return false;
        }
        let idents = idents(list.tokens.clone());
        idents.iter().any(|ident| ident == "test") && !idents.iter().any(|ident| ident == "not")
    })
}

/// Whether `tokens` are a doc comment's `doc = "…"`, whose links are not dependencies.
fn is_doc(tokens: &TokenStream) -> bool {
    let mut tokens = tokens.clone().into_iter();
    matches!(
        (tokens.next(), tokens.next()),
        (Some(TokenTree::Ident(ident)), Some(TokenTree::Punct(punct)))
            if ident == "doc" && punct.as_char() == '='
    )
}

fn idents(tokens: TokenStream) -> Vec<String> {
    tokens
        .into_iter()
        .flat_map(|token| match token {
            TokenTree::Ident(ident) => vec![ident.to_string()],
            TokenTree::Group(group) => idents(group.stream()),
            _ => Vec::new(),
        })
        .collect()
}

fn path_attr(attrs: &[syn::Attribute]) -> Option<String> {
    attrs.iter().find_map(|attr| match &attr.meta {
        syn::Meta::NameValue(pair) if pair.path.is_ident("path") => match &pair.value {
            syn::Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Str(path),
                ..
            }) => Some(path.value()),
            _ => None,
        },
        _ => None,
    })
}

/// The strongly connected groups of more than one module, each sorted.
fn cycles(edges: &BTreeMap<(String, String), Vec<String>>) -> Vec<BTreeSet<String>> {
    let mut out: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (from, to) in edges.keys() {
        out.entry(from).or_default().push(to);
        out.entry(to).or_default();
    }
    let mut tarjan = Tarjan {
        out: &out,
        index: HashMap::new(),
        low: HashMap::new(),
        stack: Vec::new(),
        next: 0,
        groups: Vec::new(),
    };
    for node in out.keys() {
        if !tarjan.index.contains_key(node) {
            tarjan.visit(node);
        }
    }
    tarjan.groups.retain(|group| group.len() > 1);
    tarjan.groups.sort();
    tarjan.groups
}

struct Tarjan<'a> {
    out: &'a BTreeMap<&'a str, Vec<&'a str>>,
    index: HashMap<&'a str, usize>,
    low: HashMap<&'a str, usize>,
    stack: Vec<&'a str>,
    next: usize,
    groups: Vec<BTreeSet<String>>,
}

impl<'a> Tarjan<'a> {
    fn visit(&mut self, node: &'a str) {
        self.index.insert(node, self.next);
        self.low.insert(node, self.next);
        self.next += 1;
        self.stack.push(node);
        for &next in self.out.get(node).into_iter().flatten() {
            if !self.index.contains_key(next) {
                self.visit(next);
                let low = self.low[node].min(self.low[next]);
                self.low.insert(node, low);
            } else if self.stack.contains(&next) {
                let low = self.low[node].min(self.index[next]);
                self.low.insert(node, low);
            }
        }
        if self.low[node] == self.index[node] {
            let mut group = BTreeSet::new();
            while let Some(member) = self.stack.pop() {
                group.insert(member.to_owned());
                if member == node {
                    break;
                }
            }
            self.groups.push(group);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn crate_with(files: &[(&str, &str)]) -> PathBuf {
        let dir = env::temp_dir().join(format!(
            "module-cycles-{}-{}",
            std::process::id(),
            files.iter().map(|(_, text)| text.len()).sum::<usize>()
        ));
        let _ = fs::remove_dir_all(&dir);
        for (path, text) in files {
            let path = dir.join("src").join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        dir
    }

    #[test]
    fn a_loop_through_a_root_glob_and_super_is_found() {
        let dir = crate_with(&[
            ("lib.rs", "mod a;\nmod b;\npub use a::*;\npub use b::*;\n"),
            ("a.rs", "pub struct A(pub crate::B);\n"),
            ("b.rs", "mod inner;\npub struct B;\n"),
            ("b/inner.rs", "fn f(_: super::super::A) {}\n"),
        ]);
        let report = check_crate(&dir).unwrap();
        assert!(report.contains("modules in a loop: a, b"), "{report}");
    }

    #[test]
    fn test_code_and_one_way_edges_are_no_loop() {
        let dir = crate_with(&[
            ("lib.rs", "pub mod a;\npub mod b;\n"),
            ("a.rs", "pub struct A;\n#[cfg(test)]\nmod tests { use crate::b::B; }\n"),
            (
                "b.rs",
                "#[derive(Debug)]\n#[serde(with = \"crate::a::A\")]\npub struct B(crate::a::A);\n",
            ),
        ]);
        assert_eq!(check_crate(&dir).unwrap(), "");
    }
}
