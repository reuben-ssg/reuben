//! Which collection-item fields and `data` keys a page's code can read, worked out from its Rhai syntax trees.
//!
//! The analysis is an abstract interpretation. Every value is described by a set of [`Kind`] flags saying what it may
//! hold: a collection item, an array of items, the `collections` map, `data`, and so on. A value with no flags is
//! "clean": it holds nothing taken from another page except field values already counted as read.
//!
//! It's flow-insensitive and merges every variable, parameter and `this` by name across all the code a page runs, then
//! repeats until nothing grows. Merging only ever adds possibilities, so the result over-approximates: a page may be
//! said to read a field it never reads, which costs a needless re-render, but never the reverse.
//!
//! Whenever a whole item (or something that may hold one) is used in a way that can observe fields without naming
//! them, the field set becomes [`Fields::Any`]. That covers turning it into text, comparing it, passing it to a native
//! function Reuben doesn't model, and indexing it with a key that isn't a string literal.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;

use rhai::{AST, ASTFlags, ASTNode, Expr, FnCallExpr, Position, Stmt};

use super::graph::{DataReads, FieldRead, Fields, ReadSite, Reads, Receiver};
use crate::doc::Span;

/// What a value may hold, as bit flags. No flags: nothing from another page.
type Kind = u8;
/// A collection item: a map of one page's fields.
const ITEM: Kind = 1;
/// An array of items, or a `Collection`.
const COLL: Kind = 1 << 1;
/// A node of a collection's tree, or an array of them: a map of `title`, `url`, `path`, `is_dir` and `children`.
const TREE: Kind = 1 << 2;
/// The `collections` map.
const ROOT: Kind = 1 << 3;
/// The `data` map.
const DATA: Kind = 1 << 4;
/// An include's `include` map, whose values are whatever the callers passed.
const INC: Kind = 1 << 5;
/// Anything at all, items and containers of items included.
const TOP: Kind = 1 << 6;
/// The flags whose wholesale use can observe item fields.
const FIELDS: Kind = ITEM | COLL | TREE | ROOT | TOP;

/// Prefix of the synthetic variables holding what callers passed in an include's map, one per key.
const INCLUDE_KEY: &str = "include.";

/// The array methods that call a function on each element, and what each returns.
enum Each {
    /// The receiver's elements, filtered or reordered: `filter`, `retain`, `drain`, `sort`, `dedup`.
    Same,
    /// One element: `find`.
    One,
    /// What the function returns: `map`, `find_map`, `reduce`.
    Returned,
    /// Nothing from the elements: `all`, `some`, `none`, `for_each`, `index_of`.
    Nothing,
}

fn each_method(name: &str) -> Option<Each> {
    Some(match name {
        "filter" | "retain" | "drain" | "sort" | "dedup" => Each::Same,
        "find" => Each::One,
        "map" | "find_map" | "reduce" | "reduce_rev" => Each::Returned,
        "all" | "some" | "none" | "for_each" | "index_of" => Each::Nothing,
        _ => return None,
    })
}

/// How far a `.` or `[]` chain has got below `data`, to name the data file a read is in.
#[derive(Clone, Copy)]
enum DataPath<'r> {
    /// The next step reads `data.<top>`.
    Top,
    /// The chain has read `data.<top>`, so the next step reads one of its keys.
    File(&'r str),
    /// The chain is further below `data.<top>`.
    Below(&'r str),
    /// The chain doesn't start at `data`, or the analysis can't name its top.
    Unknown,
}

/// What a step of a `.` or `[]` chain needs to know about the chain.
#[derive(Clone, Copy)]
struct Access<'r> {
    /// The variable the chain starts from.
    root: Option<&'r str>,
    path: DataPath<'r>,
    /// The step is right on the root variable, so reads one of its fields rather than a key inside one.
    first: bool,
    /// The chain is the target of an assignment, so each of its steps assigns, or mutates in place, the field it
    /// names.
    write: bool,
}

impl<'r> Access<'r> {
    /// The chain's start, from the expression it starts at.
    fn start(lhs: &Expr, root: Option<&'r str>, write: bool) -> Self {
        let (path, first) = match lhs {
            Expr::Variable(var, ..) if var.2.is_empty() => {
                let path = if var.1 == "data" {
                    DataPath::Top
                } else {
                    DataPath::Unknown
                };
                (path, true)
            }
            Expr::ThisPtr(_) => (DataPath::Unknown, true),
            _ => (DataPath::Unknown, false),
        };
        Self {
            root,
            path,
            first,
            write,
        }
    }

    /// The access after the step `step`. A method may return anything, so a chain past one is unknown.
    fn after(self, step: &'r Expr) -> Self {
        let path = match (self.path, step) {
            (DataPath::Top, Expr::Property(prop, _)) => DataPath::File(prop.2.as_str()),
            (DataPath::Top, Expr::StringConstant(key, _)) => DataPath::File(key.as_str()),
            (DataPath::File(_) | DataPath::Below(_), Expr::MethodCall(..))
            | (DataPath::Top | DataPath::Unknown, _) => DataPath::Unknown,
            (DataPath::File(top) | DataPath::Below(top), _) => DataPath::Below(top),
        };
        Self {
            path,
            first: false,
            ..self
        }
    }
}

/// A name tested for with a string literal: the file the test is in, the receiver and data file of what's tested,
/// and the name.
type Guard = (PathBuf, Receiver, Option<String>, String);

/// The access a step right after `expr` would have: what a key of `expr`'s value is read from.
fn access_after(expr: &Expr) -> Access<'_> {
    let (chain, mut index, mut flags) = match expr {
        Expr::Dot(chain, flags, _) => (chain, false, *flags),
        Expr::Index(chain, flags, _) => (chain, true, *flags),
        other => return Access::start(other, root_str(other), false),
    };
    let mut at = Access::start(&chain.lhs, root_str(&chain.lhs), false);
    let mut rest = &chain.rhs;
    loop {
        if index && flags.intersects(ASTFlags::BREAK) {
            return at.after(rest);
        }
        let (next, f) = match rest {
            Expr::Dot(next, f, _) => {
                index = false;
                (next, f)
            }
            Expr::Index(next, f, _) => {
                index = true;
                (next, f)
            }
            last => return at.after(last),
        };
        flags = *f;
        at = at.after(&next.lhs);
        rest = &next.rhs;
    }
}

/// Where the last step of a `.` or `[]` chain names its property or key, when it names one.
fn last_step(expr: &Expr) -> Option<Position> {
    let (mut rest, mut index, mut flags) = match expr {
        Expr::Dot(chain, flags, _) => (&chain.rhs, false, *flags),
        Expr::Index(chain, flags, _) => (&chain.rhs, true, *flags),
        _ => return None,
    };
    loop {
        if index && flags.intersects(ASTFlags::BREAK) {
            break;
        }
        match rest {
            Expr::Dot(next, f, _) => (rest, index, flags) = (&next.rhs, false, *f),
            Expr::Index(next, f, _) => (rest, index, flags) = (&next.rhs, true, *f),
            _ => break,
        }
    }
    step_pos(rest, index)
}

/// Where the step `step`, after `[` when `index`, names its property or key, when it names one.
fn step_pos(step: &Expr, index: bool) -> Option<Position> {
    match (step, index) {
        (Expr::Property(_, pos), false) => Some(*pos),
        (Expr::StringConstant(_, pos), true) => Some(*pos),
        _ => None,
    }
}

/// One file's code: its syntax trees, each with where it starts in the file.
pub(crate) struct Unit {
    pub file: PathBuf,
    pub asts: Vec<(AST, Span)>,
    /// A module's functions are reached only through its namespace, so they never replace a native function in an
    /// unqualified call.
    pub module: bool,
}

/// A script function as the analysis sees it.
struct FnDef {
    name: String,
    /// An AST holding only this function, since Rhai gives no direct access to a function's body; walking it visits
    /// the body.
    ast: AST,
    /// How many statements the body has, so the walk knows which one gives its value.
    len: usize,
    file: PathBuf,
    unit: usize,
    start: Span,
}

/// The statements at the top of `def`'s body, in order, each with whether it's the last.
fn each_body_stmt(def: &FnDef, mut f: impl FnMut(&Stmt, bool)) {
    let mut i = 0;
    def.ast.walk(&mut |path: &[ASTNode]| {
        if let [ASTNode::Stmt(stmt)] = path {
            i += 1;
            f(stmt, i == def.len);
        }
        true
    });
}

/// Analyses `units`, all the code one page runs, as one program.
/// [`Reads::pager_total`] is left unset, as only a paginated file's pages have a `pager`: see
/// [`may_read_pager_total`].
pub(crate) fn analyse(units: &[&Unit]) -> Reads {
    Analyzer::run(units).finish()
}

/// Whether code in `units` may read `pager.total`, for [`Reads::pager_total`].
pub(crate) fn may_read_pager_total(units: &[&Unit]) -> bool {
    units.iter().any(|u| unit_may_read_pager_total(u))
}

/// Whether code in `unit` may read `pager.total`. Only `pager` itself followed by a field named other than `total`,
/// as in `pager.items` or `pager["urls"]`, is known not to: any other use of `pager`, such as a method call on it, an
/// index that isn't a string, or giving it to a variable, a function or an include, may reach the total.
fn unit_may_read_pager_total(unit: &Unit) -> bool {
    let mut found = false;
    for (ast, _) in &unit.asts {
        ast.walk(&mut |path: &[ASTNode]| {
            if let [.., parent, ASTNode::Expr(var @ Expr::Variable(name, ..))] = path
                && name.1 == "pager"
            {
                found |= !names_other_field(parent, var);
            }
            !found
        });
        if found {
            break;
        }
    }
    found
}

/// Whether `parent` reads a field of `var` by a name other than `total`.
fn names_other_field(parent: &ASTNode, var: &Expr) -> bool {
    let (chain, index) = match parent {
        ASTNode::Expr(Expr::Dot(chain, ..)) => (chain, false),
        ASTNode::Expr(Expr::Index(chain, ..)) => (chain, true),
        _ => return false,
    };
    if !std::ptr::eq(&chain.lhs, var) {
        return false;
    }
    // A chain nests to the right, each step's own name on its left.
    let mut step = &chain.rhs;
    while let Expr::Dot(next, ..) | Expr::Index(next, ..) = step {
        step = &next.lhs;
    }
    match (step, index) {
        (Expr::Property(prop, _), false) => prop.2 != "total",
        (Expr::StringConstant(key, _), true) => key.as_str() != "total",
        _ => false,
    }
}

/// Why `units` analyse to a wildcard, for tests.
#[cfg(test)]
pub(crate) fn why_any(units: &[&Unit]) -> Vec<String> {
    let mut why = Analyzer::run(units).why;
    why.dedup();
    why
}

impl<'a> Analyzer<'a> {
    fn run(units: &'a [&'a Unit]) -> Self {
        let mut a = Analyzer::new(units);
        // Every pass only adds flags, and there are finitely many, so this ends; the bound guards against a bug.
        for _ in 0..64 {
            a.changed = false;
            a.pass(units);
            if !a.changed {
                return a;
            }
        }
        a.any_field = true;
        a.any_data = true;
        a.collections = true;
        a.taxonomies = true;
        a.presence = true;
        a.item_key = true;
        a
    }
}

struct Analyzer<'a> {
    vars: HashMap<String, Kind>,
    /// Script functions from every unit.
    defs: Vec<FnDef>,
    /// The parameters of every script function, by name.
    fns: HashMap<String, Vec<Vec<String>>>,
    /// The names of script functions an unqualified call can reach from anywhere: those not defined only in modules.
    unqualified: HashSet<String>,
    /// The functions each unit defines, which its own code can call unqualified, a module's included.
    unit_fns: Vec<HashSet<String>>,
    /// The unit whose code is being walked.
    current_unit: usize,
    /// What each script function may return, by name.
    returns: HashMap<String, Kind>,
    /// Functions reachable through a function pointer the analysis can't follow: their parameters may be anything.
    escaped: HashSet<String>,
    /// A function pointer was made from a name that isn't a literal, so any function may be called with anything.
    all_escaped: bool,
    changed: bool,
    collections: bool,
    taxonomies: bool,
    item_key: bool,
    fields: BTreeSet<String>,
    any_field: bool,
    presence: bool,
    data_keys: BTreeSet<String>,
    any_data: bool,
    receivers: BTreeMap<ReadSite, FieldRead>,
    /// The sites of the reads code expects may be missing: on the left of a `??`, or followed by `?.` or `?[`.
    optional: HashSet<ReadSite>,
    /// The names code tests for with a string literal, `"name" in x` or `x.contains("name")`: the file, what `x`
    /// is, its data file, and the name. Code expects a read of such a name in the same file may be missing.
    guards: HashSet<Guard>,
    /// The function whose body is being walked, for `return`.
    current_fn: Option<String>,
    /// The function (or top-level code, `None`) each closure was written in. A closure shares the variables it
    /// captures with that code, writes included, so its variables are kept in that code's scope.
    closure_scope: HashMap<String, Option<String>>,
    /// How many of each capturing closure's parameters are captured variables rather than its own.
    captures: HashMap<String, usize>,
    /// The variables top-level code, or a closure sharing its scope, binds with `let`, `const`, `for` or `catch`.
    bound: HashSet<String>,
    /// The variables, by key, that code merges a map into with `+=`, `mixin` or `fill_with`. Such a variable may
    /// hold fields no page has, so no read on it names a page field.
    merged: HashSet<String>,
    /// Why the field set became a wildcard, for tests.
    #[cfg(test)]
    why: Vec<String>,
    file: PathBuf,
    start: Span,
    _units: std::marker::PhantomData<&'a Unit>,
}

impl<'a> Analyzer<'a> {
    fn new(units: &'a [&'a Unit]) -> Self {
        let mut defs = Vec::new();
        let mut fns: HashMap<String, Vec<Vec<String>>> = HashMap::new();
        let mut unqualified = HashSet::new();
        let mut unit_fns = Vec::with_capacity(units.len());
        for (index, unit) in units.iter().enumerate() {
            let mut own = HashSet::new();
            for (ast, start) in &unit.asts {
                for def in ast.iter_fn_def() {
                    own.insert(def.name.to_string());
                    if !unit.module {
                        unqualified.insert(def.name.to_string());
                    }
                    let (name, arity) = (def.name.clone(), def.params.len());
                    // `clone_functions_only_filtered` keeps every script function, so filter after cloning.
                    let mut only = ast.clone_functions_only();
                    only.retain_functions(move |_, _, n, a| n == name.as_str() && a == arity);
                    let mut len = 0;
                    only.walk(&mut |path: &[ASTNode]| {
                        len += usize::from(matches!(path, [ASTNode::Stmt(_)]));
                        true
                    });
                    let params: Vec<String> = def.params.iter().map(ToString::to_string).collect();
                    fns.entry(def.name.to_string()).or_default().push(params);
                    defs.push(FnDef {
                        name: def.name.to_string(),
                        ast: only,
                        len,
                        file: unit.file.clone(),
                        unit: index,
                        start: *start,
                    });
                }
            }
            unit_fns.push(own);
        }
        // `item` and `item_key`, a generated page's item and its key, are roots too, but a page depends on its item
        // as a whole, never field by field, so they start clean and record no reads; only naming `item_key` is noted.
        let vars = HashMap::from([
            ("collections".to_string(), ROOT),
            ("data".to_string(), DATA),
            ("include".to_string(), INC),
        ]);
        Self {
            vars,
            defs,
            fns,
            unqualified,
            unit_fns,
            current_unit: 0,
            returns: HashMap::new(),
            escaped: HashSet::new(),
            all_escaped: false,
            changed: false,
            collections: false,
            taxonomies: false,
            item_key: false,
            fields: BTreeSet::new(),
            any_field: false,
            presence: false,
            data_keys: BTreeSet::new(),
            any_data: false,
            receivers: BTreeMap::new(),
            optional: HashSet::new(),
            guards: HashSet::new(),
            current_fn: None,
            closure_scope: HashMap::new(),
            captures: HashMap::new(),
            bound: HashSet::new(),
            merged: HashSet::new(),
            #[cfg(test)]
            why: Vec::new(),
            file: PathBuf::new(),
            start: Span { line: 1, column: 1 },
            _units: std::marker::PhantomData,
        }
    }

    fn finish(mut self) -> Reads {
        // A read the code guards may be missing on purpose, so its receiver isn't one whose names it must have. It
        // isn't a write either: that would make the name known everywhere and hide typos of it elsewhere.
        for (site, read) in &mut self.receivers {
            let guarded = self.optional.contains(site)
                || self.guards.contains(&(
                    site.file.clone(),
                    read.receiver,
                    read.data_file.clone(),
                    read.name.clone(),
                ));
            if guarded && !read.write {
                read.receiver = Receiver::Unknown;
                read.data_file = None;
            }
        }
        Reads {
            collections: self.collections,
            taxonomies: self.taxonomies,
            fields: if self.any_field {
                Fields::Any
            } else {
                Fields::Names(self.fields)
            },
            presence: self.presence,
            item_key: self.item_key,
            // Worked out apart, from the syntax alone, and only for a paginated file's pages.
            pager_total: false,
            data: if self.any_data {
                DataReads::Any
            } else {
                DataReads::Keys(self.data_keys)
            },
            receivers: self.receivers,
        }
    }

    fn pass(&mut self, units: &'a [&'a Unit]) {
        // Receivers and guards are recorded afresh each pass, so the last pass, where every variable is complete, decides them.
        self.receivers.clear();
        self.optional.clear();
        self.guards.clear();
        for (index, unit) in units.iter().enumerate() {
            self.current_unit = index;
            self.file.clone_from(&unit.file);
            for (ast, start) in &unit.asts {
                self.start = *start;
                self.current_fn = None;
                let value = self.stmts(ast.statements());
                // A block's last value is written into the page.
                self.consume(value);
            }
        }
        let defs = std::mem::take(&mut self.defs);
        for def in &defs {
            self.file.clone_from(&def.file);
            self.current_unit = def.unit;
            self.start = def.start;
            self.current_fn = Some(def.name.clone());
            let mut value = 0;
            each_body_stmt(def, |stmt, last| {
                let kind = self.stmt(stmt);
                if last {
                    value = kind;
                }
            });
            self.join_return(&def.name, value);
        }
        self.defs = defs;
        self.current_fn = None;
        // Parameters of functions called through pointers the analysis can't follow may be anything.
        let escaped: Vec<String> = if self.all_escaped {
            self.fns.keys().cloned().collect()
        } else {
            self.escaped.iter().cloned().collect()
        };
        for name in escaped {
            let params: Vec<String> = self
                .fns
                .get(&name)
                .into_iter()
                .flatten()
                .flat_map(|params| params.iter().cloned())
                .chain(["this".to_string()])
                .collect();
            for p in params {
                self.join_param(&name, &p, TOP);
            }
        }
    }

    // ----- facts -----

    fn field(&mut self, name: &str) {
        if !self.fields.contains(name) {
            self.fields.insert(name.to_string());
        }
    }

    /// Some code reads item fields it can't name. `at` is the analysis's own line, for tests that ask why.
    fn any_field(&mut self, at: u32) {
        self.any_field = true;
        #[cfg(test)]
        self.why
            .push(format!("{}: analysis.rs:{at}", self.file.display()));
        let _ = at;
    }

    fn data_key(&mut self, name: &str) {
        if !self.data_keys.contains(name) {
            self.data_keys.insert(name.to_string());
        }
    }

    /// `kind` is used whole: turned into text, compared, serialized, or handed to code that may read any part of it.
    #[track_caller]
    fn consume(&mut self, kind: Kind) {
        let kind = widen(kind);
        if kind & FIELDS != 0 {
            self.any_field(std::panic::Location::caller().line());
        }
        if kind & DATA != 0 {
            self.any_data = true;
        }
        if kind & INC != 0 {
            let passed = self.include_values();
            self.consume(passed & !INC);
        }
    }

    /// Everything callers passed in include maps.
    fn include_values(&self) -> Kind {
        self.vars
            .iter()
            .filter(|(k, _)| k.starts_with(INCLUDE_KEY))
            .fold(0, |acc, (_, v)| acc | v)
    }

    /// `kind` is stored inside a container: the container may now hold it, and `data` or an include map stored that
    /// way can be read by any key.
    fn stored(&mut self, kind: Kind) -> Kind {
        if kind & DATA != 0 {
            self.any_data = true;
        }
        if kind & INC != 0 {
            let passed = self.include_values();
            self.consume(passed & !INC);
        }
        if kind & FIELDS != 0 { TOP } else { 0 }
    }

    /// The key of the variable `name` where the code being walked runs. A function sees only its own parameters
    /// and variables, so they are kept per function; top-level code of every unit shares one scope, as a page's
    /// sidecar, blocks and layout do.
    fn key(&self, name: &str) -> String {
        match &self.current_fn {
            Some(f) if !name.starts_with(INCLUDE_KEY) => self.scoped(f, name),
            _ => name.to_string(),
        }
    }

    /// The key of `name` in the scope of the function `f`: a closure's is the scope it was written in.
    fn scoped(&self, f: &str, name: &str) -> String {
        let mut f = f;
        for _ in 0..64 {
            match self.closure_scope.get(f) {
                Some(Some(outer)) => f = outer,
                Some(None) => return name.to_string(),
                None => break,
            }
        }
        format!("{f}\0{name}")
    }

    /// Notes that the closure `f` is written in the code being walked.
    fn written_here(&mut self, f: &str) {
        if f.starts_with("anon$") && !self.closure_scope.contains_key(f) {
            self.closure_scope
                .insert(f.to_string(), self.current_fn.clone());
            self.changed = true;
        }
    }

    fn join_var(&mut self, name: &str, kind: Kind) {
        let key = self.key(name);
        self.join_key(key, kind);
    }

    /// Joins `kind` into the parameter `param` of every function named `f`.
    fn join_param(&mut self, f: &str, param: &str, kind: Kind) {
        let key = self.scoped(f, param);
        self.join_key(key, kind);
    }

    fn join_key(&mut self, key: String, kind: Kind) {
        if kind == 0 {
            return;
        }
        let slot = self.vars.entry(key).or_insert(0);
        if *slot | kind != *slot {
            *slot |= kind;
            self.changed = true;
        }
    }

    fn var(&self, name: &str) -> Kind {
        self.vars.get(&self.key(name)).copied().unwrap_or(0)
    }

    fn join_return(&mut self, name: &str, kind: Kind) {
        if kind == 0 {
            return;
        }
        let slot = self.returns.entry(name.to_string()).or_insert(0);
        if *slot | kind != *slot {
            *slot |= kind;
            self.changed = true;
        }
    }

    fn escape_fn(&mut self, name: &str) {
        if !self.escaped.contains(name) {
            self.escaped.insert(name.to_string());
            self.changed = true;
        }
    }

    fn site(&self, pos: Position) -> Option<ReadSite> {
        let (line, column) = (pos.line()?, pos.position().unwrap_or(1));
        let (line, column) = if line == 1 {
            (self.start.line, self.start.column + column - 1)
        } else {
            (self.start.line + line - 1, column)
        };
        Some(ReadSite {
            file: self.file.clone(),
            line,
            column,
        })
    }

    /// Whether `name` in the code being walked is the page's own variable of that name, not one the code binds.
    /// A script function can't see the page's variables, so only top-level code and the closures written in it
    /// can, and a binding anywhere in that shared scope counts as hiding the name everywhere in it.
    fn global(&self, name: &str) -> bool {
        if let Some(f) = &self.current_fn {
            let mut f = f.as_str();
            for _ in 0..64 {
                let own = self.captures.get(f).copied().unwrap_or(0);
                let params = self.fns.get(f).into_iter().flatten();
                if params.flat_map(|p| p.iter().skip(own)).any(|p| p == name) {
                    return false;
                }
                match self.closure_scope.get(f) {
                    Some(Some(outer)) => f = outer,
                    Some(None) => break,
                    None => return false,
                }
            }
        }
        !self.bound.contains(name)
    }

    /// Notes that the code being walked binds the variable `name`.
    fn bind(&mut self, name: &str) {
        if self.key(name) == name && !self.bound.contains(name) {
            self.bound.insert(name.to_string());
            self.changed = true;
        }
    }

    /// Notes that the code being walked merges something into the variable `name`.
    fn merge_into(&mut self, name: &str) {
        let key = self.key(name);
        if !self.merged.contains(&key) {
            self.merged.insert(key);
            self.changed = true;
        }
    }

    /// Notes that the closure `f` takes its first `count` parameters from the variables it captures.
    fn captured(&mut self, f: &str, count: usize) {
        if self.captures.get(f) != Some(&count) {
            self.captures.insert(f.to_string(), count);
            self.changed = true;
        }
    }

    /// What a read at `at` from a value of `kind` reads from, and the data file it's in.
    fn classify(&self, at: Access, kind: Kind) -> (Receiver, Option<String>) {
        let global = at.root.is_some_and(|root| self.global(root));
        let merged = at
            .root
            .is_some_and(|root| self.merged.contains(&self.key(root)));
        match (at.root, kind, at.path) {
            (Some(_), _, _) if merged => (Receiver::Unknown, None),
            (Some("page"), 0, _) if at.first && global => (Receiver::Page, None),
            (Some("data"), DATA | 0, DataPath::Top) if global => (Receiver::Data, None),
            (Some("data"), DATA | 0, DataPath::File(top) | DataPath::Below(top)) if global => {
                (Receiver::Data, Some(top.to_string()))
            }
            (_, ITEM, _) => (Receiver::Item, None),
            _ => (Receiver::Unknown, None),
        }
    }

    /// Notes that code in the file being walked tests a value of `kind`, read at `at`, for the key `name`.
    /// For `data`, only a test on `data` itself or on `data.<top>` counts: a value further below may be a string
    /// or an array, whose `contains` looks for text or an element, not a key.
    fn guard(&mut self, at: Access, kind: Kind, name: String) {
        let (receiver, data_file) = self.classify(at, kind);
        let below_file = receiver == Receiver::Data && matches!(at.path, DataPath::Below(_));
        if receiver != Receiver::Unknown && !below_file {
            self.guards
                .insert((self.file.clone(), receiver, data_file, name));
        }
    }

    /// Records the read of `name`, at `pos`, from a value of `kind`.
    fn receiver(&mut self, pos: Position, at: Access, kind: Kind, name: &str) {
        let Some(site) = self.site(pos) else {
            return;
        };
        let (receiver, data_file) = self.classify(at, kind);
        let slot = self.receivers.entry(site).or_insert_with(|| FieldRead {
            name: name.to_string(),
            receiver,
            data_file: data_file.clone(),
            write: at.write,
        });
        if slot.receiver != receiver || slot.data_file != data_file {
            slot.receiver = Receiver::Unknown;
            slot.data_file = None;
        }
    }

    // ----- statements -----

    /// Walks `stmts` and returns the kind of the last one's value.
    fn stmts(&mut self, stmts: &[Stmt]) -> Kind {
        let mut last = 0;
        for stmt in stmts {
            last = self.stmt(stmt);
        }
        last
    }

    fn stmt(&mut self, stmt: &Stmt) -> Kind {
        match stmt {
            Stmt::Noop(_) | Stmt::Export(..) | Stmt::Share(_) => 0,
            Stmt::If(flow, _) => {
                let cond = self.expr(&flow.expr);
                self.consume(cond);
                self.stmts(flow.body.statements()) | self.stmts(flow.branch.statements())
            }
            Stmt::Switch(switch, _) => {
                let (subject, cases) = &**switch;
                let subject = self.expr(subject);
                self.consume(subject);
                let mut out = 0;
                for case in &cases.expressions {
                    let cond = self.expr(&case.lhs);
                    self.consume(cond);
                    out |= self.expr(&case.rhs);
                }
                out
            }
            Stmt::While(flow, _) | Stmt::Do(flow, ..) => {
                let cond = self.expr(&flow.expr);
                self.consume(cond);
                self.stmts(flow.body.statements());
                0
            }
            Stmt::For(for_loop, _) => {
                let (var, counter, flow) = &**for_loop;
                let iterated = self.expr(&flow.expr);
                let element = self.element(iterated);
                self.join_var(&var.name, element);
                self.bind(&var.name);
                if let Some(counter) = counter {
                    self.vars.entry(counter.name.to_string()).or_insert(0);
                    self.bind(&counter.name);
                }
                self.stmts(flow.body.statements());
                0
            }
            Stmt::Var(var, ..) => {
                let (name, value, _) = &**var;
                let kind = self.expr(value);
                self.join_var(&name.name, kind);
                self.bind(&name.name);
                0
            }
            Stmt::Assignment(assignment) => {
                let (op, target) = &**assignment;
                self.assign(op, &target.lhs, &target.rhs);
                0
            }
            Stmt::FnCall(call, _) => self.call(call, None),
            Stmt::Block(block) => self.stmts(block.statements()),
            Stmt::TryCatch(flow, _) => {
                // The caught value is an error; a `throw` of anything else counts as using it whole.
                if let Expr::Variable(var, ..) = &flow.expr {
                    self.bind(&var.1);
                }
                self.stmts(flow.body.statements()) | self.stmts(flow.branch.statements())
            }
            Stmt::Expr(expr) => self.expr(expr),
            Stmt::BreakLoop(value, ..) => {
                if let Some(value) = value {
                    let kind = self.expr(value);
                    self.consume(kind);
                }
                0
            }
            Stmt::Return(value, flags, _) => {
                let kind = value.as_ref().map_or(0, |v| self.expr(v));
                let throw = flags.intersects(ASTFlags::BREAK);
                match &self.current_fn {
                    Some(name) if !throw => {
                        let name = name.clone();
                        self.join_return(&name, kind);
                    }
                    // A thrown value can be caught and shown; a top-level `return` ends the block with its value.
                    _ => self.consume(kind),
                }
                0
            }
            Stmt::Import(import, _) => {
                self.expr(&import.0);
                0
            }
            _ => {
                self.any_field(line!());
                self.any_data = true;
                TOP
            }
        }
    }

    fn assign(&mut self, op: &rhai::OpAssignment, lhs: &Expr, rhs: &Expr) {
        let value = self.expr(rhs);
        let op = op
            .get_op_assignment_info()
            .map(|(.., op, _)| op.literal_syntax().to_string());
        match lhs {
            Expr::Variable(var, ..) => {
                let name = var.1.to_string();
                if op.as_deref() == Some("+") {
                    self.merge_into(&name);
                }
                let kind = match op {
                    None => value,
                    Some(op) => {
                        let current = self.var(&name);
                        self.binary(&op, current, value)
                    }
                };
                self.join_var(&name, kind);
            }
            Expr::ThisPtr(_) => {
                if op.as_deref() == Some("+") {
                    self.merge_into("this");
                }
                let current = self.var("this");
                let kind = match op {
                    None => value,
                    Some(op) => self.binary(&op, current, value),
                };
                self.join_var("this", kind);
            }
            _ => {
                // Setting a property or an element: walk the target for what it reads, and if the value may hold
                // items, so may the variable at the root of the target.
                let current = self.access(lhs, true);
                let value = match op {
                    None => value,
                    Some(op) => self.binary(&op, current, value),
                };
                let stored = self.stored(value);
                if let Some(root) = root_name(lhs) {
                    self.join_var(&root, stored);
                }
            }
        }
    }

    // ----- expressions -----

    fn expr(&mut self, expr: &Expr) -> Kind {
        match expr {
            Expr::DynamicConstant(value, _) => {
                if let Some(ptr) = value.read_lock::<rhai::FnPtr>() {
                    let name = ptr.fn_name().to_string();
                    drop(ptr);
                    self.written_here(&name);
                    self.escape_fn(&name);
                }
                0
            }
            Expr::BoolConstant(..)
            | Expr::IntegerConstant(..)
            | Expr::FloatConstant(..)
            | Expr::CharConstant(..)
            | Expr::StringConstant(..)
            | Expr::Unit(_) => 0,
            Expr::InterpolatedString(parts, _) => {
                for part in parts {
                    let kind = self.expr(part);
                    self.consume(kind);
                }
                0
            }
            Expr::Array(items, _) => {
                let mut out = 0;
                for item in items {
                    let kind = self.expr(item);
                    out |= self.lifted(kind);
                }
                out
            }
            Expr::Map(map, _) => {
                let mut out = 0;
                for (_, value) in &map.0 {
                    let kind = self.expr(value);
                    out |= self.stored(kind);
                }
                out
            }
            Expr::Variable(var, ..) => {
                // Counted under `global::` too, to be safe: missing a read would skip a needed render.
                if var.1 == "item_key" {
                    self.item_key = true;
                }
                if var.1 == "taxonomies" {
                    self.taxonomies = true;
                }
                if !var.2.is_empty() {
                    // A module's constant, set without access to any page, or `global::NAME`, a top-level constant.
                    return self.vars.get(var.1.as_str()).copied().unwrap_or(0);
                }
                if var.1 == "collections" {
                    self.collections = true;
                }
                self.var(&var.1)
            }
            Expr::ThisPtr(_) => self.var("this"),
            Expr::Stmt(block) => {
                if let Some((f, captured)) = closure_of(expr) {
                    self.captured(&f, captured);
                }
                self.stmts(block.statements())
            }
            Expr::FnCall(call, _) => self.call(call, None),
            Expr::Dot(..) | Expr::Index(..) => self.access(expr, false),
            Expr::And(parts, _) | Expr::Or(parts, _) => {
                for part in parts.iter() {
                    let kind = self.expr(part);
                    self.consume(kind);
                }
                0
            }
            Expr::Coalesce(parts, _) => {
                // Every part but the last is on the left of a `??`, so may be `()` on purpose.
                for part in &parts[..parts.len().saturating_sub(1)] {
                    if let Some(site) = last_step(part).and_then(|pos| self.site(pos)) {
                        self.optional.insert(site);
                    }
                }
                parts.iter().fold(0, |acc, p| acc | self.expr(p))
            }
            _ => {
                self.any_field(line!());
                self.any_data = true;
                TOP
            }
        }
    }

    /// A `.` or `[]` chain, or any other expression. `write` says the chain is an assignment's target, so each of
    /// its steps assigns, or mutates in place, the field it names.
    fn access(&mut self, expr: &Expr, write: bool) -> Kind {
        let (chain, flags, index) = match expr {
            Expr::Dot(chain, flags, _) => (chain, flags, false),
            Expr::Index(chain, flags, _) => (chain, flags, true),
            other => return self.expr(other),
        };
        let base = self.expr(&chain.lhs);
        let root = root_name(&chain.lhs);
        let at = Access::start(&chain.lhs, root.as_deref(), write);
        let bare = !index && matches!(chain.lhs, Expr::Variable(..) | Expr::ThisPtr(_));
        self.chain(base, at, &chain.rhs, *flags, index, bare)
    }

    /// What an array holding a value of `kind` may hold.
    fn lifted(&mut self, kind: Kind) -> Kind {
        let mut out = 0;
        if kind & ITEM != 0 {
            out |= COLL;
        }
        if kind & TREE != 0 {
            out |= TREE;
        }
        if kind & (COLL | ROOT | TOP) != 0 {
            out |= TOP;
        }
        out | self.stored(kind & (DATA | INC))
    }

    /// What iterating, or indexing by position, a value of `kind` gives.
    fn element(&self, kind: Kind) -> Kind {
        let mut out = 0;
        if kind & COLL != 0 {
            out |= ITEM;
        }
        if kind & TREE != 0 {
            out |= TREE;
        }
        if kind & TOP != 0 {
            out |= TOP;
        }
        out
    }

    /// Follows the rest of a `.` or `[]` chain from a value of `base`. `index` says whether `rest` follows `[`.
    fn chain<'r>(
        &mut self,
        base: Kind,
        at: Access<'r>,
        rest: &'r Expr,
        flags: ASTFlags,
        index: bool,
        bare: bool,
    ) -> Kind {
        if index {
            if flags.intersects(ASTFlags::BREAK) {
                return self.index(base, at, rest);
            }
            match rest {
                Expr::Dot(next, f, _) => {
                    self.optional_step(&next.lhs, true, *f);
                    let kind = self.index(base, at, &next.lhs);
                    self.chain(kind, at.after(&next.lhs), &next.rhs, *f, false, false)
                }
                Expr::Index(next, f, _) => {
                    self.optional_step(&next.lhs, true, *f);
                    let kind = self.index(base, at, &next.lhs);
                    self.chain(kind, at.after(&next.lhs), &next.rhs, *f, true, false)
                }
                other => self.index(base, at, other),
            }
        } else {
            match rest {
                Expr::Dot(next, f, _) => {
                    self.optional_step(&next.lhs, false, *f);
                    let kind = self.term(base, at, &next.lhs, bare);
                    self.chain(kind, at.after(&next.lhs), &next.rhs, *f, false, false)
                }
                Expr::Index(next, f, _) => {
                    self.optional_step(&next.lhs, false, *f);
                    let kind = self.term(base, at, &next.lhs, bare);
                    self.chain(kind, at.after(&next.lhs), &next.rhs, *f, true, false)
                }
                term => self.term(base, at, term, bare),
            }
        }
    }

    /// Notes the read at the step `step`, after `[` when `index`, as optional when the link after it, with `flags`,
    /// is `?.` or `?[`: the code expects the value read may be `()`.
    fn optional_step(&mut self, step: &Expr, index: bool, flags: ASTFlags) {
        if !flags.intersects(ASTFlags::NEGATED) {
            return;
        }
        if let Some(site) = step_pos(step, index).and_then(|pos| self.site(pos)) {
            self.optional.insert(site);
        }
    }

    /// One `.name` or `.method(...)` step. `bare` says the step is called right on a variable.
    fn term(&mut self, base: Kind, at: Access, term: &Expr, bare: bool) -> Kind {
        match term {
            Expr::Property(prop, pos) => self.property(base, at, &prop.2, *pos),
            Expr::MethodCall(call, _) => self.call(call, Some((base, at, bare))),
            _ => {
                self.any_field(line!());
                self.any_data = true;
                TOP
            }
        }
    }

    /// Reading the property `name` of a value of `base`.
    fn property(&mut self, base: Kind, at: Access, name: &str, pos: Position) -> Kind {
        self.receiver(pos, at, base, name);
        let base = widen(base);
        let mut out = 0;
        if base & ITEM != 0 {
            self.field(name);
        }
        if base & COLL != 0 {
            // A `Collection`'s getters; an array has no properties.
            match name {
                "pages" => out |= COLL,
                "tree" => out |= TREE,
                _ => {}
            }
        }
        if base & TREE != 0 {
            // A node's `title`, `url` and `path` are its page's fields of the same names.
            self.field(name);
            if name == "children" {
                out |= TREE;
            }
        }
        if base & ROOT != 0 {
            out |= COLL;
        }
        if base & DATA != 0 {
            self.data_key(name);
        }
        if base & INC != 0 {
            out |= self.var(&format!("{INCLUDE_KEY}{name}"));
        }
        if base & TOP != 0 {
            self.field(name);
            out |= TOP;
        }
        out
    }

    /// Indexing a value of `base` with `key`.
    fn index(&mut self, base: Kind, at: Access, key: &Expr) -> Kind {
        let key_kind = self.expr(key);
        self.consume(key_kind);
        let (text, int) = match key {
            Expr::StringConstant(s, pos) => {
                self.receiver(*pos, at, base, s);
                (Some(s.to_string()), false)
            }
            Expr::IntegerConstant(..) => (None, true),
            _ => (None, false),
        };
        self.index_by(base, text, int)
    }

    /// Indexing, or `get`, on a value of `base` by the string key `text` when it's a literal, else by an integer
    /// literal when `int`, else by a key that may be anything.
    fn index_by(&mut self, base: Kind, text: Option<String>, int: bool) -> Kind {
        let base = widen(base);
        let mut out = 0;
        if base & ITEM != 0 {
            match &text {
                Some(name) => self.field(name),
                None if int => {}
                None => self.any_field(line!()),
            }
        }
        if base & COLL != 0 {
            out |= ITEM;
        }
        if base & TREE != 0 {
            match &text {
                Some(name) => {
                    self.field(name);
                    if name == "children" {
                        out |= TREE;
                    }
                }
                None if int => out |= TREE,
                None => {
                    self.any_field(line!());
                    out |= TREE;
                }
            }
        }
        if base & ROOT != 0 {
            out |= COLL;
        }
        if base & DATA != 0 {
            match &text {
                Some(name) => self.data_key(name),
                None => self.any_data = true,
            }
        }
        if base & INC != 0 {
            match &text {
                Some(name) => out |= self.var(&format!("{INCLUDE_KEY}{name}")),
                None => {
                    let passed = self.include_values();
                    self.consume(passed & !INC);
                    out |= passed & !INC;
                }
            }
        }
        if base & TOP != 0 {
            match &text {
                Some(name) => self.field(name),
                None if int => {}
                None => self.any_field(line!()),
            }
            out |= TOP;
        }
        out
    }

    /// A function or method call. `receiver` is the kind of the value a method is called on, the access of the
    /// method's step, and whether the method is called right on a variable.
    fn call(&mut self, call: &FnCallExpr, receiver: Option<(Kind, Access, bool)>) -> Kind {
        let name = call.name.as_str();
        // Rhai calls a script function only when one has the call's arity; otherwise the native one runs.
        let arity = call.args.len();
        let script = !name.starts_with("anon$")
            && self
                .fns
                .get(name)
                .is_some_and(|defs| defs.iter().any(|p| p.len() == arity));
        // An unqualified call can't reach a module's function, so where only modules define the name the native
        // function may run instead: count both.
        let native_too = script
            && call.namespace.is_empty()
            && !self.unqualified.contains(name)
            && !self.unit_fns[self.current_unit].contains(name);
        if native_too {
            return self.call_as(call, receiver, true) | self.call_as(call, receiver, false);
        }
        self.call_as(call, receiver, script)
    }

    /// [`Analyzer::call`], as a call to a script function when `script`, else to a native one.
    fn call_as(
        &mut self,
        call: &FnCallExpr,
        receiver: Option<(Kind, Access, bool)>,
        script: bool,
    ) -> Kind {
        let name = call.name.as_str();
        // Closures passed straight to a native method that calls them on each element.
        let each = each_method(name).filter(|_| !script);
        let mut args: Vec<Kind> = Vec::with_capacity(call.args.len() + 1);
        args.extend(receiver.map(|(kind, ..)| kind));
        let mut closures = Vec::new();
        for (i, arg) in call.args.iter().enumerate() {
            if name == "include"
                && i == 1
                && !script
                && let Expr::Map(map, _) = arg
            {
                // Each value reaches the include as `include.<key>`.
                for (key, value) in &map.0 {
                    let kind = self.expr(value);
                    self.join_var(&format!("{INCLUDE_KEY}{}", key.name), kind);
                }
                args.push(0);
                continue;
            }
            match (each.is_some(), closure_of(arg)) {
                (true, Some((fn_name, captured))) => {
                    // Captured variables are passed first, ahead of the closure's own parameters.
                    self.written_here(&fn_name);
                    self.captured(&fn_name, captured);
                    self.curry(&fn_name, captured_args(arg));
                    closures.push((fn_name, captured));
                    args.push(0);
                }
                _ => {
                    let kind = self.expr(arg);
                    args.push(kind);
                }
            }
        }

        if call.is_operator_call() || is_operator(name) {
            return match args.as_slice() {
                [a, b] => self.binary(name, *a, *b),
                [a] => {
                    self.consume(*a);
                    0
                }
                _ => {
                    args.iter().for_each(|k| self.consume(*k));
                    0
                }
            };
        }

        // A script function from any unit, called by its name.
        if script {
            return self.script_call(name, receiver.map(|(kind, ..)| kind), &args);
        }

        // A method that adds to the array or map it's called on: the variable that holds it may now hold what was
        // added.
        let (target, bare) = match receiver {
            Some((_, at, bare)) => (at.root.map(str::to_string), bare),
            None => (
                call.args.first().and_then(root_name),
                matches!(
                    call.args.first(),
                    Some(Expr::Variable(..) | Expr::ThisPtr(_))
                ),
            ),
        };
        if let Some(target) = target {
            if bare && matches!(name, "+=" | "mixin" | "fill_with") {
                self.merge_into(&target);
            }
            let added = args.iter().skip(1).fold(0, |acc, k| acc | k);
            let kind = match name {
                // Added to something inside the variable, not the variable itself: it may now hold anything.
                "push" | "insert" | "pad" | "append" | "+=" | "mixin" | "fill_with" | "set"
                    if !bare =>
                {
                    self.stored(added)
                }
                "push" | "insert" | "pad" => self.lifted(added),
                "append" | "+=" | "mixin" | "fill_with" | "set" => {
                    (added & (COLL | TREE)) | self.stored(added & !(COLL | TREE))
                }
                _ => 0,
            };
            self.join_var(&target, kind);
        }

        let first = args.first().copied().unwrap_or(0);
        if let Some(each) = each {
            // On a map, these call the function with each key and value, the value also as `this`.
            let wide = widen(first);
            if wide & (ITEM | TREE | TOP) != 0 {
                self.any_field(line!());
            }
            if wide & DATA != 0 {
                self.any_data = true;
            }
            let mut element = self.element(first);
            if wide & ROOT != 0 {
                element |= COLL;
            }
            if wide & INC != 0 {
                let passed = self.include_values();
                self.consume(passed & !INC);
                element |= passed & !INC;
            }
            if closures.is_empty() && matches!(name, "dedup" | "index_of" | "sort") {
                // Without a function these compare whole elements.
                self.consume(first);
            }
            let mut returned_all = 0;
            for (fn_name, captured) in closures {
                let params: Vec<String> = self
                    .fns
                    .get(&fn_name)
                    .into_iter()
                    .flatten()
                    .flat_map(|params| params.iter().skip(captured).cloned())
                    .collect();
                let kind = if name.starts_with("reduce") {
                    TOP
                } else {
                    element
                };
                for p in params {
                    self.join_param(&fn_name, &p, kind);
                }
                self.join_param(&fn_name, "this", kind);
                returned_all |= self.returns.get(&fn_name).copied().unwrap_or(0);
            }
            for k in args.iter().skip(1) {
                self.consume(*k);
            }
            return match each {
                Each::Same => first,
                Each::One => element,
                Each::Returned if name == "map" => {
                    let mut out = self.lifted(returned_all) | (returned_all & TOP);
                    if wide & !(COLL | TREE) != 0 && returned_all != 0 {
                        out |= TOP;
                    }
                    out
                }
                Each::Returned if name.starts_with("reduce") => returned_all | TOP,
                Each::Returned => returned_all,
                Each::Nothing => 0,
            };
        }
        // What a method is called on, or a function's first argument.
        let subject = match receiver {
            Some((_, at, _)) => Some(at),
            None => call.args.first().map(access_after),
        };
        self.native(name, call, &args, subject)
    }

    /// Passes the captured variables `values` to the first parameters of the closure `f`.
    fn curry(&mut self, f: &str, values: &[Expr]) {
        let kinds: Vec<Kind> = values.iter().map(|v| self.expr(v)).collect();
        let params: Vec<Vec<String>> = self.fns.get(f).cloned().unwrap_or_default();
        for params in params {
            for (param, kind) in params.iter().zip(&kinds) {
                self.join_param(f, param, *kind);
            }
        }
    }

    fn script_call(&mut self, name: &str, receiver: Option<Kind>, args: &[Kind]) -> Kind {
        let positional = match receiver {
            Some(this) => {
                self.join_param(name, "this", this);
                &args[1..]
            }
            None => args,
        };
        let params: Vec<Vec<String>> = self.fns[name].clone();
        for params in params {
            for (param, kind) in params.iter().zip(positional) {
                self.join_param(name, param, *kind);
            }
        }
        self.returns.get(name).copied().unwrap_or(0)
    }

    /// A native function, Rhai's or Reuben's.
    /// `subject` is the access of what a method is called on, or of a function's first argument.
    fn native(
        &mut self,
        name: &str,
        call: &FnCallExpr,
        args: &[Kind],
        subject: Option<Access>,
    ) -> Kind {
        let first = args.first().copied().unwrap_or(0);
        let literal = |i: usize| -> Option<String> {
            // For a method call the receiver isn't in `call.args`.
            let offset = args.len() - call.args.len();
            match call.args.get(i.checked_sub(offset)?) {
                Some(Expr::StringConstant(s, _)) => Some(s.to_string()),
                _ => None,
            }
        };
        match name {
            "type_of" | "is_def_var" | "is_def_fn" | "is_shared" => 0,
            "Fn" => {
                match literal(0) {
                    Some(target) => self.escape_fn(&target),
                    None => {
                        if !self.all_escaped {
                            self.all_escaped = true;
                            self.changed = true;
                        }
                    }
                }
                0
            }
            "curry" => {
                // A closure that captures variables, made into a pointer that can be called with anything: its
                // pointer constant was escaped as the first argument was walked.
                match call.args.first().and_then(closure_of) {
                    Some((fn_name, _)) if self.fns.contains_key(&fn_name) => {
                        self.curry(&fn_name, &call.args[1..]);
                    }
                    // Bound to a native function, or to a pointer the analysis can't follow.
                    _ => args.iter().skip(1).for_each(|k| self.consume(*k)),
                }
                0
            }
            "call" => {
                // A script function's parameters are anything already, as its pointer escaped where it was made; a
                // native function's pointer can't be followed, so what it's given counts as used whole.
                args.iter().skip(1).for_each(|k| self.consume(*k));
                TOP
            }
            "len" | "is_empty" => {
                let first = widen(first);
                if first & (ITEM | TOP) != 0 {
                    self.presence = true;
                }
                if first & DATA != 0 {
                    self.any_data = true;
                }
                0
            }
            "keys" => {
                let first = widen(first);
                if first & (ITEM | TOP) != 0 {
                    self.presence = true;
                }
                if first & DATA != 0 {
                    self.any_data = true;
                }
                0
            }
            "contains" => {
                let first = widen(first);
                let value = args.get(1).copied().unwrap_or(0);
                self.consume(value);
                if literal(1).is_none() && first & (COLL | TREE | TOP) != 0 {
                    // An array compares each element with the value.
                    self.any_field(line!());
                }
                match literal(1) {
                    Some(name) => {
                        if first & (ITEM | TREE | TOP) != 0 {
                            self.field(&name);
                        }
                        if first & DATA != 0 {
                            self.data_key(&name);
                        }
                        if let Some(at) = subject {
                            self.guard(at, args[0], name);
                        }
                    }
                    None => {
                        if first & (ITEM | TREE | TOP) != 0 {
                            self.any_field(line!());
                        }
                        if first & DATA != 0 {
                            self.any_data = true;
                        }
                    }
                }
                0
            }
            "sort_by" => {
                match literal(1) {
                    Some(key) => {
                        let key = key.strip_prefix('-').unwrap_or(&key).to_string();
                        if first & (COLL | TREE | TOP) != 0 {
                            self.field(&key);
                            // Ties are broken by path.
                            self.field("path");
                        }
                    }
                    None => {
                        if first & (COLL | TREE | TOP) != 0 {
                            self.any_field(line!());
                        }
                    }
                }
                args.iter().skip(1).for_each(|k| self.consume(*k));
                first & (COLL | TREE | TOP)
            }
            "pop" | "shift" => self.element(first) | (first & TOP),
            "get" | "remove" => {
                args.iter().skip(1).for_each(|k| self.consume(*k));
                // The same as indexing: by position on an array, by key on a map.
                let offset = args.len() - call.args.len();
                let int = matches!(
                    call.args.get(1usize.saturating_sub(offset)),
                    Some(Expr::IntegerConstant(..))
                ) && offset <= 1;
                self.index_by(first, literal(1), int)
            }
            // What's added is kept, not looked into: `call` merges it into the variable called on.
            "push" | "insert" | "append" | "pad" | "mixin" | "fill_with" | "set" => 0,
            "extract" | "split" | "chop" | "truncate" | "reverse" | "clear" | "splice" => {
                args.iter().skip(1).for_each(|k| self.consume(*k));
                first & (COLL | TREE | TOP)
            }
            _ => {
                // Anything else may read every part of what it's given: `to_string`, `print`, `to_json`, `values`,
                // `==` through a native function, a helper that takes a map.
                let mut any = 0;
                for kind in args {
                    self.consume(*kind);
                    any |= kind;
                }
                if any == 0 { 0 } else { TOP }
            }
        }
    }

    /// A binary operator applied to `a` and `b`.
    fn binary(&mut self, op: &str, a: Kind, b: Kind) -> Kind {
        let arrays = COLL | TREE | TOP;
        if op == "+" && a != 0 && b != 0 && a & !arrays == 0 && b & !arrays == 0 {
            // Joining two arrays keeps their elements.
            return a | b;
        }
        self.consume(a);
        self.consume(b);
        0
    }
}

fn is_operator(name: &str) -> bool {
    matches!(
        name,
        "+" | "-"
            | "*"
            | "/"
            | "%"
            | "**"
            | "=="
            | "!="
            | "<"
            | ">"
            | "<="
            | ">="
            | "&"
            | "|"
            | "^"
            | "<<"
            | ">>"
            | "!"
            | ".."
            | "..="
    )
}

/// What a value of `kind` may be read as: anything may also be `data` or an include's map.
fn widen(kind: Kind) -> Kind {
    if kind & TOP != 0 {
        kind | DATA | INC
    } else {
        kind
    }
}

/// The variable a `.` or `[]` chain starts from.
fn root_name(expr: &Expr) -> Option<String> {
    root_str(expr).map(str::to_string)
}

/// [`root_name`], borrowed from the syntax tree.
fn root_str(expr: &Expr) -> Option<&str> {
    match expr {
        Expr::Variable(var, ..) if var.2.is_empty() => Some(var.1.as_str()),
        Expr::ThisPtr(_) => Some("this"),
        Expr::Dot(chain, ..) | Expr::Index(chain, ..) => root_str(&chain.lhs),
        _ => None,
    }
}

/// The function a closure literal compiles to, and how many captured variables are passed before its own
/// parameters: a pointer constant, or `curry(pointer, captured...)` in a block that shares them.
fn closure_of(expr: &Expr) -> Option<(String, usize)> {
    match expr {
        Expr::DynamicConstant(value, _) => {
            let ptr = value.read_lock::<rhai::FnPtr>()?;
            Some((ptr.fn_name().to_string(), 0))
        }
        Expr::Stmt(_) => {
            let call = curry_call(expr)?;
            let (name, _) = closure_of(call.args.first()?)?;
            Some((name, call.args.len() - 1))
        }
        _ => None,
    }
}

/// The `curry(pointer, captured...)` call a capturing closure literal ends with.
fn curry_call(expr: &Expr) -> Option<&FnCallExpr> {
    let Expr::Stmt(block) = expr else {
        return None;
    };
    let call = match block.statements().last()? {
        Stmt::FnCall(call, _) => call,
        Stmt::Expr(inner) => match &**inner {
            Expr::FnCall(call, _) => call,
            _ => return None,
        },
        _ => return None,
    };
    (call.name == "curry").then_some(&**call)
}

/// The captured variables a closure literal passes, for walking them.
fn captured_args(expr: &Expr) -> &[Expr] {
    curry_call(expr).map_or(&[], |call| &call.args[1..])
}

#[cfg(test)]
mod tests;
