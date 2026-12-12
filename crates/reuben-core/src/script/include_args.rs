//! `include`, the parameters an include was called with: reading one the call didn't pass is an error when the read
//! runs, so a guarded read (`"x" in include`) or one on a branch not taken is fine.

use std::sync::Arc;

use rhai::{Array, Dynamic, Engine, EvalAltResult, Map, NativeCallContext};

#[derive(Clone)]
pub(crate) struct IncludeArgs {
    args: Arc<Map>,
    /// The include's name, for messages.
    include: Arc<str>,
}

impl IncludeArgs {
    pub(crate) fn new(args: Map, include: &str) -> Self {
        Self {
            args: Arc::new(args),
            include: include.into(),
        }
    }

    pub(crate) fn map(&self) -> &Map {
        &self.args
    }

    /// `include.<key>` or `include["<key>"]`.
    fn read(&self, ctx: &NativeCallContext, key: &str) -> Result<Dynamic, Box<EvalAltResult>> {
        if let Some(value) = self.args.get(key) {
            return Ok(value.clone());
        }
        let pos = ctx.call_position();
        // The line is the include's own only when the include's code does the read, not a module it passed `include` to.
        let line = super::current_span(ctx, pos)
            .map_or_else(String::new, |span| format!(" line {}", span.line));
        // A dot-expression error shows its message as it is, where a runtime error's starts "Runtime error: ".
        Err(Box::new(EvalAltResult::ErrorDotExpr(
            format!(
                "`{}`{line} reads `include.{key}`, but the call passes no `{key}`; to leave it empty on purpose, pass `{key}: ()`",
                self.include
            ),
            pos,
        )))
    }
}

pub(super) fn register(engine: &mut Engine) {
    engine
        .register_type_with_name::<IncludeArgs>("IncludeArgs")
        .register_indexer_get(
            |ctx: NativeCallContext, args: &mut IncludeArgs, key: &str| args.read(&ctx, key),
        )
        .register_fn("contains", |args: &mut IncludeArgs, key: &str| {
            args.args.contains_key(key)
        })
        // Unlike a read, `get` is a way to ask for a parameter that may not be there.
        .register_fn("get", |args: &mut IncludeArgs, key: &str| {
            args.args.get(key).cloned().unwrap_or(Dynamic::UNIT)
        })
        .register_fn("keys", |args: &mut IncludeArgs| -> Array {
            args.args.keys().map(|k| k.clone().into()).collect()
        })
        .register_fn("values", |args: &mut IncludeArgs| -> Array {
            args.args.values().cloned().collect()
        })
        .register_fn("len", |args: &mut IncludeArgs| args.args.len() as i64)
        .register_fn("is_empty", |args: &mut IncludeArgs| args.args.is_empty())
        .register_fn("to_string", |args: &mut IncludeArgs| {
            Dynamic::from_map((*args.args).clone()).to_string()
        })
        .register_fn("to_debug", |args: &mut IncludeArgs| {
            format!("{:?}", Dynamic::from_map((*args.args).clone()))
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `code`'s value, compiled without the scope as an include's code is.
    fn eval(code: &str, args: Map) -> Result<Dynamic, Box<EvalAltResult>> {
        let mut engine = Engine::new();
        register(&mut engine);
        let ast = engine.compile(code).unwrap();
        let mut scope = rhai::Scope::new();
        scope.push_constant("include", IncludeArgs::new(args, "card.md"));
        engine.eval_ast_with_scope::<Dynamic>(&mut scope, &ast)
    }

    fn one() -> Map {
        let mut args = Map::new();
        args.insert("a".into(), Dynamic::from(1_i64));
        args
    }

    #[test]
    fn a_property_read_falls_back_to_the_indexer() {
        assert_eq!(eval("include.a", one()).unwrap().as_int(), Ok(1));
        assert_eq!(eval("include[\"a\"]", one()).unwrap().as_int(), Ok(1));
        let err = eval("include.b", one()).unwrap_err().to_string();
        assert!(err.contains("reads `include.b`"), "{err}");
    }

    #[test]
    fn map_methods_work_on_the_constant() {
        let found = |code: &str| eval(code, one()).unwrap().to_string();
        assert_eq!(found("\"a\" in include"), "true");
        assert_eq!(found("\"b\" in include"), "false");
        assert_eq!(found("include.keys()"), "[\"a\"]");
        assert_eq!(found("include.values()"), "[1]");
        assert_eq!(found("include.len()"), "1");
        assert_eq!(found("include.is_empty()"), "false");
        assert_eq!(found("include.get(\"b\")"), "");
        assert_eq!(found("`${include}`"), "#{\"a\": 1}");
    }
}
