//! The hints added to a script error when a module call or constant is misused.

use std::path::Path;

use super::imports::with_modules;
use super::*;

impl ScriptEngine {
    /// What to say instead of Rhai's message when `err` is a call, made in `source`, to a namespace the page's scope
    /// doesn't bind and a shared module has the function.
    pub(super) fn missing_hint(
        &self,
        err: &rhai::EvalAltResult,
        source: &str,
        scope: &rhai::Scope<'static>,
        page: Option<&Path>,
    ) -> Option<String> {
        let call = missing::call(err, source)?;
        let bound = with_modules(scope, |set| {
            set.is_some_and(|set| set.iter().any(|b| b.alias == call.namespace))
        });
        // An alias the block imported itself, or carries from an earlier block, is bound, and the function just
        // isn't in it, which Rhai's own message says.
        if bound || self.imports_alias(source, &call.namespace) {
            return None;
        }
        missing::hint(&call, &self.modules, page)
    }

    /// Adds to `err`'s message, when a module function failed to find a variable its module declares as a top-level
    /// `const`, that the function has to read it as `global::NAME`.
    pub(super) fn add_global_hint(&self, err: &mut ScriptError) {
        let Some(frame) = err.stack.last() else {
            return;
        };
        let Some(name) = err
            .message
            .strip_prefix("Variable not found: ")
            .and_then(|rest| rest.split_whitespace().next())
        else {
            return;
        };
        let Some(source) = self.modules.source_of(&frame.file) else {
            return;
        };
        let declared = self.engine.compile(&source).is_ok_and(|ast| {
            ast.statements().iter().any(|stmt| {
                matches!(stmt, rhai::Stmt::Var(var, flags, _)
                    if flags.intersects(rhai::ASTFlags::CONSTANT) && var.0.name == name)
            })
        });
        if declared {
            err.message = format!(
                "{}; a module function can't see the module's top-level variables, so read the constant as `global::{name}`",
                err.message
            );
        }
    }

    /// Whether `source` imports a module as `alias` at its top level.
    pub(super) fn imports_alias(&self, source: &str, alias: &str) -> bool {
        self.engine.compile(source).is_ok_and(|ast| {
            ast.statements()
                .iter()
                .any(|stmt| matches!(stmt, rhai::Stmt::Import(import, _) if import.1.name == alias))
        })
    }
}
