//! A page's sidecar script, and the functions and imports it hands its blocks and layout.

use std::path::Path;

use super::*;

/// The name the [`SidecarFns`] of the page being evaluated have in its scope. Like [`MODULES_VAR`], no script can read
/// or shadow it.
pub(crate) const SIDECAR_FNS_VAR: &str = "<sidecar fns>";

/// The functions and imports of a page's sidecar, which its blocks and its layout's blocks can use. A function sees
/// the imports made at the top level of the script it is compiled with, so `imports` goes with them, and a layout gets
/// them even when the sidecar has no functions. A layout never gets the imports of the page's blocks.
#[derive(Clone)]
pub(crate) struct SidecarFns {
    /// `None` when the sidecar defines no function a block can call.
    pub(super) ast: Option<std::sync::Arc<rhai::AST>>,
    pub(super) imports: std::sync::Arc<str>,
}

impl ScriptEngine {
    /// Parses the script at `path` without running it, so one that doesn't parse is reported once, on its own file,
    /// however many pages run it.
    pub(crate) fn check_script(&self, path: &Path) -> Result<(), crate::error::Error> {
        use crate::error::{Error, ErrorKind};
        let src = std::fs::read_to_string(path).map_err(|e| Error::new(path, e))?;
        self.engine.compile(&src).map(|_| ()).map_err(|e| {
            Error::new(
                path,
                ErrorKind::Script(ScriptError {
                    message: parse_message(&e),
                    location: in_file(Span { line: 1, column: 1 }, 0, e.position()),
                    stack: Vec::new(),
                    pages: Vec::new(),
                }),
            )
        })
    }

    /// Runs `path`, the sidecar of `page`, in `scope`. Its code can call the modules bound in `scope`, as the page's
    /// blocks can.
    pub fn run_file(
        &self,
        scope: &mut rhai::Scope<'static>,
        path: &Path,
        page: &Path,
    ) -> Result<(), ScriptError> {
        let path_str = path.display().to_string();
        let start = Span { line: 1, column: 1 };
        set_position(&path_str, start, 0);
        let src = std::fs::read_to_string(path).map_err(|e| ScriptError {
            message: e.to_string(),
            location: None,
            stack: Vec::new(),
            pages: Vec::new(),
        })?;
        let imports = imports_for(scope, &src);
        let prefix = imports.chars().count();
        let source = imports.clone() + src.as_str();
        set_position(&path_str, start, prefix);
        let map_pos = |pos: rhai::Position| in_file(start, prefix, pos);
        let mut ast = self.engine.compile(&source).map_err(|e| ScriptError {
            message: parse_message(&e),
            location: map_pos(e.position()),
            stack: Vec::new(),
            pages: Vec::new(),
        })?;
        ast.set_source(path_str);
        let before = scope.len();
        modules::failing_on_failed_modules(|| {
            self.engine.run_ast_with_scope(scope, &ast).map_err(|e| {
                let hint = self.missing_hint(&e, &source, scope, page);
                let mut err = runtime_error(*e, map_pos);
                if let Some(hint) = hint {
                    err.message = hint;
                }
                self.add_global_hint(&mut err);
                err
            })
        })?;
        // The page's blocks get what the sidecar imported, and the bound modules it used, as a block of the page would.
        let own = own_imports(&ast, prefix, &self.modules, path);
        let carried = imports + own.as_str();
        // A function reads constants only through `global::`, so a sidecar without it needs none captured.
        let added = if src.contains("global::") {
            scope.len() - before
        } else {
            0
        };
        let fns = self.encapsulate(&ast, scope, added, &carried, path)?;
        // The layout gets the sidecar's imports whether or not the sidecar has functions, as it gets its variables.
        if fns.is_some() || !carried.is_empty() {
            scope.set_or_push(
                SIDECAR_FNS_VAR,
                SidecarFns {
                    ast: fns.map(std::sync::Arc::new),
                    imports: carried.as_str().into(),
                },
            );
        }
        if !carried.is_empty() {
            carry_imports(scope, page, carried);
        }
        Ok(())
    }

    /// Builds the sidecar's public functions into a module, so each keeps the sidecar's imports, the constants it
    /// declared and its own calls when a block or layout calls it. `added` is how many scope entries the run added.
    fn encapsulate(
        &self,
        ast: &rhai::AST,
        scope: &rhai::Scope<'static>,
        added: usize,
        carried: &str,
        path: &Path,
    ) -> Result<Option<rhai::AST>, ScriptError> {
        let natives = self.natives();
        if !ast.iter_functions().any(|f| {
            f.access != rhai::FnAccess::Private
                && !helpers::clashes_with_helper(natives, f.name, f.params.len())
        }) {
            return Ok(None);
        }
        let mut consts = rhai::Scope::new();
        let mut text = carried.to_string();
        for (name, is_constant, value) in scope.iter_raw().take(added) {
            if is_constant {
                text.push_str(&format!("const {name} = {name};\n"));
                consts.push_constant(name.to_string(), value.clone());
            }
        }
        // Unreachable after a successful run: the carried imports are registry keys that already resolved there, and
        // the `const` lines read only names in the constants scope.
        let mut stub = self.engine.compile(&text).map_err(|e| ScriptError {
            message: parse_message(&e),
            location: None,
            stack: Vec::new(),
            pages: Vec::new(),
        })?;
        stub.set_source(path.display().to_string());
        let stub = stub.combine(ast.clone_functions_only());
        let module = modules::failing_on_failed_modules(|| {
            rhai::Module::eval_ast_as_new(consts, stub, &self.engine)
                .map_err(|e| runtime_error(*e, |_| None))
        })?;
        let mut fns = rhai::AST::new_from_module(module);
        // A sidecar function never replaces a built-in helper: Rhai prefers a script function to a native one of the
        // same name, so those stay with the sidecar's own code.
        fns.retain_functions(|_, _, name, arity| {
            !helpers::clashes_with_helper(natives, name, arity)
        });
        Ok(fns.has_functions().then_some(fns))
    }
}
