//! A page's sidecar script, and the functions and imports it hands its blocks and layout.

use std::path::{Path, PathBuf};

use super::*;

/// The name the [`SidecarFns`] of the page being evaluated have in its scope. Like [`MODULES_VAR`], no script can read
/// or shadow it.
pub(crate) const SIDECAR_FNS_VAR: &str = "<sidecar fns>";

/// The functions and imports of a page's folder scripts and sidecar, which its blocks and its layout's blocks can use.
/// A function sees the imports made at the top level of the script it is compiled with, so `imports` goes with them,
/// and a layout gets them even when no script has functions. A layout never gets the imports of the page's blocks.
/// Each script adds to what the ones before it left: its functions replace theirs of the same name and arity.
#[derive(Clone)]
pub(crate) struct SidecarFns {
    /// `None` when the sidecar defines no function a block can call.
    pub(super) ast: Option<std::sync::Arc<rhai::AST>>,
    pub(super) imports: std::sync::Arc<str>,
    /// How many characters of imports went before each script's first line, by the file's name as Rhai reports it,
    /// so a frame in one of its functions is placed where the file has it.
    pub(super) prefixes: std::sync::Arc<[(PathBuf, usize)]>,
}

/// Moves each frame on the first line of a script in `prefixes` back by that script's imports.
pub(super) fn place_frames(err: &mut ScriptError, prefixes: &[(PathBuf, usize)]) {
    for frame in err.stack.iter_mut().filter(|f| f.line == 1) {
        if let Some((_, prefix)) = prefixes.iter().find(|(file, _)| *file == frame.file) {
            frame.column = frame.column.saturating_sub(*prefix).max(1);
        }
    }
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
                ErrorKind::Script(Box::new(ScriptError {
                    message: parse_message(&e),
                    location: in_file(Span { line: 1, column: 1 }, 0, e.position()),
                    stack: Vec::new(),
                    pages: Vec::new(),
                })),
            )
        })
    }

    /// Runs `path`, a folder script or the sidecar of `page`, in `scope`. Its code can call the modules bound in
    /// `scope`, as the page's blocks can, and the functions and imports of the scripts run in `scope` before it.
    pub fn run_file(
        &self,
        scope: &mut rhai::Scope<'static>,
        path: &Path,
        page: &Path,
    ) -> Result<(), ScriptError> {
        self.run_script(scope, path, page, false)
    }

    /// [`ScriptEngine::run_file`] for a folder script, which every page beneath its `_dir.toml` runs: its errors
    /// never name `page`, so the errors of all those pages merge into one.
    pub(crate) fn run_folder_script(
        &self,
        scope: &mut rhai::Scope<'static>,
        path: &Path,
        page: &Path,
    ) -> Result<(), ScriptError> {
        self.run_script(scope, path, page, true)
    }

    fn run_script(
        &self,
        scope: &mut rhai::Scope<'static>,
        path: &Path,
        page: &Path,
        folder_script: bool,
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
        let (prev, prev_prefixes) = scope
            .get(SIDECAR_FNS_VAR)
            .and_then(rhai::Dynamic::read_lock::<SidecarFns>)
            .map_or((None, None), |fns| {
                (fns.ast.clone(), Some(fns.prefixes.clone()))
            });
        // What the scripts before it imported come after the bound modules it names, as in a block.
        let imports = imports_for(scope, &src) + carried_imports(scope, page).as_str();
        let prefix = imports.chars().count();
        let prefixes: std::sync::Arc<[(PathBuf, usize)]> = prev_prefixes
            .iter()
            .flat_map(|p| p.iter().cloned())
            .chain((prefix > 0).then(|| (path.to_path_buf(), prefix)))
            .collect();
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
        let names = retry::RaceNames::of(&src, &ast);
        // The script can call the functions of the ones before it; its own of the same name and arity win.
        let run = match &prev {
            Some(prev) => std::borrow::Cow::Owned(prev.merge(&ast)),
            None => std::borrow::Cow::Borrowed(&ast),
        };
        let before = scope.len();
        modules::failing_on_failed_modules(|| {
            let run = retry::guarded_in_page(&names, scope, |scope| {
                self.engine.run_ast_with_scope(scope, &run)
            });
            run.map_err(|e| {
                let hint = self.missing_hint(&e, &source, scope, (!folder_script).then_some(page));
                let mut err = runtime_error(*e, map_pos, Some(&source));
                if let Some(hint) = hint {
                    err.message = hint;
                }
                place_frames(&mut err, &prefixes);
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
        let own = self.encapsulate(&ast, prev.as_deref(), scope, added, &carried, path)?;
        // A render with copies gives what the script declared copies too, so a block's closure can read one.
        retry::copy_constants(scope, before);
        let fns = match (prev, own) {
            (Some(prev), Some(own)) => Some(std::sync::Arc::new(prev.merge(&own))),
            (prev, own) => prev.or(own.map(std::sync::Arc::new)),
        };
        // The layout gets the scripts' imports whether or not they have functions, as it gets their variables.
        if fns.is_some() || !carried.is_empty() {
            scope.set_or_push(
                SIDECAR_FNS_VAR,
                SidecarFns {
                    ast: fns,
                    imports: carried.as_str().into(),
                    prefixes,
                },
            );
        }
        if !carried.is_empty() {
            carry_imports(scope, page, carried);
        }
        Ok(())
    }

    /// Builds the script's public functions into a module, so each keeps the script's imports, the constants it
    /// declared and its own calls when a block or layout calls it. `added` is how many scope entries the run added.
    /// `prev`, the functions of the scripts run before it, are in reach of its own but keep their own constants and
    /// imports, so only its own are returned.
    fn encapsulate(
        &self,
        ast: &rhai::AST,
        prev: Option<&rhai::AST>,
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
        for (name, is_constant, value) in scope.iter_raw().skip(scope.len() - added) {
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
        let own_fns = ast.clone_functions_only();
        let stub = match prev {
            // Rhai gives every function it builds into the module the new environment, so the earlier ones are
            // dropped from the module below; the copies in the environment's own library keep theirs.
            Some(prev) => stub.combine(prev.merge(&own_fns)),
            None => stub.combine(own_fns),
        };
        let module = modules::failing_on_failed_modules(|| {
            rhai::Module::eval_ast_as_new(consts, stub, &self.engine)
                .map_err(|e| runtime_error(*e, |_| None, None))
        })?;
        let mut fns = rhai::AST::new_from_module(module);
        // A sidecar function never replaces a built-in helper: Rhai prefers a script function to a native one of the
        // same name, so those stay with the sidecar's own code.
        let own: std::collections::HashSet<(&str, usize)> = ast
            .iter_functions()
            .map(|f| (f.name, f.params.len()))
            .collect();
        fns.retain_functions(|_, _, name, arity| {
            own.contains(&(name, arity)) && !helpers::clashes_with_helper(natives, name, arity)
        });
        Ok(fns.has_functions().then_some(fns))
    }
}
