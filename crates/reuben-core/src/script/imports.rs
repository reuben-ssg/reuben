//! The imports a module binding or an earlier block carries into later blocks.

use std::path::{Path, PathBuf};

use super::{bindings, modules};

/// The name the page's [`bindings::ModuleSet`] has in its scope. It isn't a Rhai name, so no script can read or
/// shadow it.
pub(crate) const MODULES_VAR: &str = "<modules>";

/// Puts `set` in `scope`, so blocks evaluated in it can call the bound modules by namespace.
/// An empty set adds nothing, so a page without bindings pays nothing.
pub(crate) fn push_modules(scope: &mut rhai::Scope<'static>, set: &bindings::ModuleSet) {
    if !set.is_empty() {
        scope.push_constant(MODULES_VAR, set.clone());
    }
}

/// Calls `f` with the module set `push_modules` put in `scope`, or `None` when it put none.
pub(super) fn with_modules<R>(
    scope: &rhai::Scope<'static>,
    f: impl FnOnce(Option<&bindings::ModuleSet>) -> R,
) -> R {
    let set = scope
        .get(MODULES_VAR)
        .and_then(rhai::Dynamic::read_lock::<bindings::ModuleSet>);
    f(set.as_deref())
}

/// The name the [`CarriedImports`] of the file being evaluated have in its scope. Like [`MODULES_VAR`], no script can
/// read or shadow it.
pub(crate) const IMPORTS_VAR: &str = "<imports>";

/// The imports the blocks of `file` run so far made at their top level, as `import` statements, which go before each
/// later block of `file`. A sidecar's imports are its page's. A layout shares its page's scope but is another `file`,
/// so it gets only the sidecar's imports, through [`SidecarFns`], never the imports of the page's blocks.
#[derive(Clone)]
pub(crate) struct CarriedImports {
    pub(crate) file: PathBuf,
    pub(crate) text: String,
}

/// The imports carried in `scope` for `file`'s blocks.
pub(super) fn carried_imports(scope: &rhai::Scope<'static>, file: &Path) -> String {
    scope
        .get(IMPORTS_VAR)
        .and_then(rhai::Dynamic::read_lock::<CarriedImports>)
        .filter(|carried| carried.file == file)
        .map(|carried| carried.text.clone())
        .unwrap_or_default()
}

/// Makes `text` the imports carried in `scope` for `file`'s blocks.
pub(super) fn carry_imports(scope: &mut rhai::Scope<'static>, file: &Path, text: String) {
    let carried = CarriedImports {
        file: file.to_path_buf(),
        text,
    };
    scope.set_or_push(IMPORTS_VAR, carried);
}

/// An `import` statement for each top-level `import "path" as alias;` in `ast` after its first `prefix` characters,
/// for the blocks after it. Each names the module's key, as a bound import does, so it finds the same module from a
/// layout as from `from`. An import whose path names no module from `from` is left out, so its error is reported
/// once, where it's written.
pub(crate) fn own_imports(
    ast: &rhai::AST,
    prefix: usize,
    registry: &modules::ModuleRegistry,
    from: &Path,
) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    for stmt in ast.statements() {
        let rhai::Stmt::Import(import, pos) = stmt else {
            continue;
        };
        if pos.line() == Some(1) && pos.position().is_some_and(|column| column <= prefix) {
            continue;
        }
        let (rhai::Expr::StringConstant(path, _), alias) = (&import.0, &import.1) else {
            continue;
        };
        if alias.name.is_empty() {
            continue;
        }
        if let Ok(key) = registry.key_for(path, Some(from)) {
            let key = modules::string_literal(&key.to_string_lossy());
            let _ = write!(out, "import {key} as {}; ", alias.name);
        }
    }
    out
}

/// The imports to put before `source`: one for each binding in `scope` whose `alias::` appears in it.
pub(super) fn imports_for(scope: &rhai::Scope<'static>, source: &str) -> String {
    with_modules(scope, |set| {
        set.map(|set| imports(set, source)).unwrap_or_default()
    })
}

pub(super) fn imports(set: &bindings::ModuleSet, source: &str) -> String {
    let mut out = String::new();
    for binding in set.iter() {
        let alias = binding.alias.as_str();
        let named = source
            .match_indices(alias)
            .any(|(i, _)| source[i + alias.len()..].starts_with("::"));
        if named {
            let key = modules::string_literal(&binding.key.to_string_lossy());
            out.push_str(&format!("import {key} as {alias}; "));
        }
    }
    out
}
