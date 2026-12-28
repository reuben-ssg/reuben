//! Rendering with copies of the shared values what can run into Rhai's data race, and again what did.
//!
//! Rhai write-locks a shared value for the whole of a method call on part of it, and a closure passed to the call
//! that captured the same value, as in `data.tags.map(|t| data.lead + t)`, fails it with "Data race detected".
//! Capturing a variable makes it shared, so a plain copy in the scope races the same way.
//! Such a page or include is rendered again from scratch with each constant in its scope its own, a read-only copy or,
//! for a value shared from outside it such as the thread's `data`, that value as it is, and every read of one gives a
//! copy no live value holds, so what a closure captures is never what a method call locks.
//! A local holding one is a single value, so a closure reading it inside a method called on it, as in
//! `let d = data; d.posts.filter(|p| p.author == d.owner)`, still races, and the error says to copy what the closure
//! reads first.
//! Copies are kept and handed out again once nothing holds them, so a render makes as many as it holds at once.
//! The race comes from the code alone, as each thread has its own shared values, so the same pages render twice
//! however many threads there are and in whatever order.
//!
//! Most never render twice: code that [`RaceNames::can_race`] says can race, which is worked out once each time it's
//! parsed, renders with copies from the start: an include, a data script or a `where` from its first line, and a page
//! from just before the first of its folder scripts, sidecar, blocks and layout's blocks runs whose names, with those
//! of the ones that ran before it, can race, when its scope's constants become copies, with no render given up and no
//! wait for the race.
//! A constant a block, sidecar or folder script declares once the render uses copies becomes a copy too.
//! A closure made in one of them can be passed to a method called in a later one, but not in one that already ran,
//! so a page needs copies only from the first one that meets the names before it.
//! A render that used copies and still runs into the race isn't rendered again.
//!
//! A render given up on leaves nothing behind: what it recorded for the incremental build, the asset misses of its
//! own code, the pages it named as callers of failed includes and the failed modules it reached are dropped.
//! What an include it rendered for the first time missed or reached is kept, as that include's render is cached and
//! isn't run again.
//! Only the lines it printed stay, as `print` and `debug` write as the code runs, so a render that runs again
//! writes its own lines a second time, after those of the render given up on.

use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicUsize, Ordering};

use rhai::{
    AST, ASTFlags, ASTNode, Dynamic, Expr, FnCallExpr, ImmutableString, Locked, Scope, Shared, Stmt,
};

use crate::incremental::record;

thread_local! {
    /// How many attempts are running on this thread.
    static DEPTH: Cell<usize> = const { Cell::new(0) };
    /// A data race was raised as an error in the innermost attempt.
    static RACED: Cell<bool> = const { Cell::new(false) };
    /// The innermost attempt renders with copies of the shared values.
    static COPIES: Cell<bool> = const { Cell::new(false) };
    /// What undoes each mark a running attempt left on state outside it, oldest first, each with whether it's kept if
    /// an enclosing attempt is given up.
    static UNDO: RefCell<Vec<(Undo, bool)>> = RefCell::new(Vec::new());
    /// The copies of each constant of the renders running again.
    static COPIED: RefCell<Vec<Copies>> = const { RefCell::new(Vec::new()) };
    /// The names of the pieces of the innermost attempt's page that ran so far.
    static PAGE_NAMES: RefCell<RaceNames> = RefCell::new(RaceNames::default());
}

type Undo = Box<dyn FnOnce()>;

/// How many renders ran again after a data race, and how many started on copies because their code can race, in
/// this process, for tests that check which renders use copies.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RaceCounts {
    pub retries: usize,
    pub copied: usize,
}

static RETRIES: AtomicUsize = AtomicUsize::new(0);
static COPIED_RENDERS: AtomicUsize = AtomicUsize::new(0);

/// The counts so far.
pub fn race_counts() -> RaceCounts {
    RaceCounts {
        retries: RETRIES.load(Ordering::Relaxed),
        copied: COPIED_RENDERS.load(Ordering::Relaxed),
    }
}

/// Built only with the `race-hook` feature, which the tests turn on, so a release build never has the hook.
#[cfg(feature = "race-hook")]
static RACE_HOOK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// For tests of the render again after a data race, which no known code reaches, as code that can race uses copies
/// from the start: engines made while it's on have `race_once()`, which fails as Rhai's data race does in a render not
/// using copies and does nothing in one using them, and `on_copies()`, which says whether the render uses copies.
/// `REUBEN_RACE_HOOK=1` turns it on too, for tests that run the CLI.
#[cfg(feature = "race-hook")]
#[doc(hidden)]
pub fn set_race_hook(on: bool) {
    RACE_HOOK.store(on, Ordering::Relaxed);
}

/// Whether `REUBEN_RACE_HOOK` is `1`, which turns the hook on for the CLI's tests, as they run a binary.
#[cfg(feature = "race-hook")]
fn race_hook_from_env() -> bool {
    static FROM_ENV: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *FROM_ENV.get_or_init(|| std::env::var_os("REUBEN_RACE_HOOK").is_some_and(|v| v == "1"))
}

/// Registers `race_once()` and `on_copies()` on `engine` when the hook is on, so a test can render again and tell
/// what only the render given up on did.
#[cfg(feature = "race-hook")]
pub(crate) fn register_race_hook(engine: &mut rhai::Engine) {
    if !RACE_HOOK.load(Ordering::Relaxed) && !race_hook_from_env() {
        return;
    }
    engine.register_fn("on_copies", copies);
    engine.register_fn(
        "race_once",
        |ctx: rhai::NativeCallContext| -> Result<(), Box<rhai::EvalAltResult>> {
            if copies() {
                return Ok(());
            }
            // An `ErrorDataRace`, so the render is given up on and runs again as after a real race.
            Err(rhai::EvalAltResult::ErrorDataRace(
                "the value the test hook 'race_once()' pretends is shared".into(),
                ctx.call_position(),
            )
            .into())
        },
    );
}

/// Read-only, shared copies of one value, each with the address of the value it holds, and the value itself when the
/// scope holds it as it is, as it does a value shared from outside the render, such as the thread's `data`.
#[derive(Default)]
struct Copies {
    made: Vec<(Shared<Locked<Dynamic>>, usize)>,
    kept: Option<(Dynamic, usize)>,
}

impl Copies {
    /// A copy that nothing but this list holds, made if there's none.
    fn unheld(&mut self) -> Option<Dynamic> {
        if let Some((cell, _)) = self
            .made
            .iter()
            .find(|(cell, _)| Shared::strong_count(cell) == 1)
        {
            return Some(Dynamic::from(cell.clone()).into_read_only());
        }
        // Every copy is held, and the scope's, which no read is given, is never locked by the render.
        let value = match self.made.iter().find_map(|(cell, _)| cell.try_read().ok()) {
            Some(value) => value.clone(),
            None => self
                .kept
                .as_ref()?
                .0
                .read_lock::<Dynamic>()?
                .flatten_clone(),
        };
        Some(self.add(value))
    }

    fn add(&mut self, value: Dynamic) -> Dynamic {
        let cell = Shared::new(Locked::new(value.into_read_only()));
        let shared = Dynamic::from(cell.clone()).into_read_only();
        let at = address(&shared).expect("a copy is shared");
        self.made.push((cell, at));
        shared
    }

    /// Whether one of the values is at `at`.
    fn holds(&self, at: usize) -> bool {
        self.kept.as_ref().is_some_and(|(_, a)| *a == at) || self.made.iter().any(|(_, a)| *a == at)
    }
}

/// The variables the closures of some code capture and those its method calls are made on, which decide whether it
/// can run into the race. Each list is sorted, without repeats.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct RaceNames {
    /// The variables some closure captures, which the parser passes to a `curry` call after the closure.
    captured: Vec<ImmutableString>,
    /// The variables a chain calling a method starts at, as `data` in `data.posts.filter(..)`,
    /// `data["posts"].filter(..)` or `data.len()`.
    roots: Vec<ImmutableString>,
}

impl RaceNames {
    /// The names of `ast`, parsed from `source`, its functions' bodies included.
    pub(crate) fn of(source: &str, ast: &AST) -> Self {
        let mut names = Self::default();
        // A closure is written between `|`s, and a method call with `(`.
        let (closures, calls) = (source.contains('|'), source.contains('('));
        if !(closures || calls) {
            return names;
        }
        ast.walk(&mut |path: &[ASTNode]| {
            match path.last() {
                Some(
                    ASTNode::Expr(Expr::FnCall(call, _)) | ASTNode::Stmt(Stmt::FnCall(call, _)),
                ) if closures => {
                    names.captured.extend(captured(call).cloned());
                }
                Some(ASTNode::Expr(chain @ (Expr::Dot(..) | Expr::Index(..))))
                    if calls && calls_method(chain) =>
                {
                    names.roots.extend(root(chain).cloned());
                }
                _ => {}
            }
            true
        });
        for list in [&mut names.captured, &mut names.roots] {
            list.sort_unstable();
            list.dedup();
        }
        names
    }

    /// Adds the names of `other`, code that runs in the same render.
    pub(crate) fn extend(&mut self, other: &Self) {
        for (list, more) in [
            (&mut self.captured, &other.captured),
            (&mut self.roots, &other.roots),
        ] {
            if more.iter().all(|name| list.binary_search(name).is_ok()) {
                continue;
            }
            list.extend(more.iter().cloned());
            list.sort_unstable();
            list.dedup();
        }
    }

    /// Whether the code can run into the race, so a render running it uses copies.
    ///
    /// A race needs a closure reading a variable it captured inside a method call that locks the value a chain starts
    /// at, so the rule is that some closure captures a variable of the name some method call's chain starts at.
    /// It over-approximates: the two may be different variables of one name.
    /// A closure that captures one variable can't race on a method call made on another, even one holding the same
    /// value, as `let` and a function's parameters hold a copy, as in
    /// `let d = data; d.posts.filter(|p| p.author == data.owner)`.
    pub(crate) fn can_race(&self) -> bool {
        self.captured
            .iter()
            .any(|name| self.roots.binary_search(name).is_ok())
    }
}

/// Whether `ast`, parsed from `source`, can run into the race on its own, as [`RaceNames::can_race`] says.
pub(crate) fn can_race(source: &str, ast: &AST) -> bool {
    RaceNames::of(source, ast).can_race()
}

/// The variables `call` captures, when it's the `curry` a closure that captures variables compiles to.
fn captured(call: &FnCallExpr) -> impl Iterator<Item = &ImmutableString> {
    let curried = if call.name == "curry" {
        call.args.get(1..).unwrap_or_default()
    } else {
        &[]
    };
    curried.iter().filter_map(|arg| match arg {
        Expr::Variable(var, ..) => Some(&var.1),
        _ => None,
    })
}

/// The variable of the code, not one of a module, that the chain `expr`, of properties and indexes alike, as in
/// `data.posts` or `data["posts"]`, starts at. A chain in parentheses, as in `(data.team).tags`, starts where the one
/// inside them does.
fn root(expr: &Expr) -> Option<&ImmutableString> {
    match expr {
        Expr::Variable(var, ..) => var.2.is_empty().then_some(&var.1),
        Expr::Dot(chain, ..) | Expr::Index(chain, ..) => root(&chain.lhs),
        _ => None,
    }
}

/// Whether the chain `expr` calls a method after where it starts.
fn calls_method(expr: &Expr) -> bool {
    match expr {
        Expr::Dot(chain, ..) => calls_method_in(&chain.rhs),
        Expr::Index(chain, flags, _) => {
            !flags.contains(ASTFlags::BREAK) && calls_method_in(&chain.rhs)
        }
        _ => false,
    }
}

/// Whether the rest of a chain, `expr`, calls a method.
/// Rhai ends a chain at an index with `BREAK`, whose right side is only the index, as in `data[k.len()]`.
fn calls_method_in(expr: &Expr) -> bool {
    match expr {
        Expr::MethodCall(..) => true,
        Expr::Dot(chain, ..) => calls_method_in(&chain.lhs) || calls_method_in(&chain.rhs),
        Expr::Index(chain, flags, _) => {
            calls_method_in(&chain.lhs)
                || (!flags.contains(ASTFlags::BREAK) && calls_method_in(&chain.rhs))
        }
        _ => false,
    }
}

/// Runs `run`, a folder script, sidecar or block of the page rendering, or of its layout, on `scope`, with copies of
/// the shared values when its `names`, with those of the ones that ran before it in the render, can race.
/// Outside a render it runs as [`guarded`] does on its own names.
pub(crate) fn guarded_in_page<'s, R>(
    names: &RaceNames,
    scope: &mut Scope<'s>,
    run: impl FnOnce(&mut Scope<'s>) -> R,
) -> R {
    let flagged = if copies() {
        false
    } else if DEPTH.with(Cell::get) > 0 {
        PAGE_NAMES.with(|seen| {
            let mut seen = seen.borrow_mut();
            seen.extend(names);
            seen.can_race()
        })
    } else {
        names.can_race()
    };
    guarded(flagged, scope, run)
}

/// Runs `run` on `scope` with copies of the shared values when `flagged`, which [`can_race`] gives for the code it
/// runs, says it can race: a render running already switches to copies from here on, its scope's constants made its
/// own, and code run outside one runs in an attempt of its own.
pub(crate) fn guarded<'s, R>(
    flagged: bool,
    scope: &mut Scope<'s>,
    run: impl FnOnce(&mut Scope<'s>) -> R,
) -> R {
    if !flagged || copies() {
        return run(scope);
    }
    COPIED_RENDERS.fetch_add(1, Ordering::Relaxed);
    if DEPTH.with(Cell::get) > 0 {
        COPIES.with(|c| c.set(true));
        copy_constants(scope, 0);
        return run(scope);
    }
    let mut attempt = Attempt::start(true);
    copy_constants(scope, 0);
    let result = run(scope);
    attempt.end(true);
    result
}

/// Makes each constant of `scope` from entry `from` on a copy of the render's own, when it renders with copies: those
/// pushed before it switched to copies, and those a script declared, such as a sidecar's or a block's.
/// Rhai declares a constant as a plain value, and a closure capturing it later makes that one shared value in the
/// scope, which a method called on it locks, so one left as it is races though the render uses copies.
/// Names a script can't spell, such as the bound modules', are left as they are.
pub(crate) fn copy_constants(scope: &mut Scope<'_>, from: usize) {
    if !copies() {
        return;
    }
    let copied = |name: &str, value: &Dynamic| {
        value.is_read_only()
            && name.starts_with(|c: char| c == '_' || c.is_alphabetic())
            && !is_copy(value)
    };
    if !(&*scope)
        .into_iter()
        .skip(from)
        .any(|(name, value, _)| copied(name, value))
    {
        return;
    }
    let entries = std::mem::replace(scope, Scope::new());
    for (i, (name, value, aliases)) in entries.into_iter().enumerate() {
        if i >= from && copied(&name, &value) {
            scope.push_constant_dynamic(name.clone(), constant(value));
        } else {
            scope.push_dynamic(name.clone(), value);
        }
        for alias in aliases {
            scope.set_alias(name.clone(), alias);
        }
    }
}

/// Whether `value` is one of the copies of a render running with copies.
fn is_copy(value: &Dynamic) -> bool {
    let Some(at) = address(value) else {
        return false;
    };
    COPIED.with(|c| c.borrow().iter().any(|c| c.holds(at)))
}

/// The address of the value a shared `value` holds.
fn address(value: &Dynamic) -> Option<usize> {
    if !value.is_shared() {
        return None;
    }
    let inner = value.read_lock::<Dynamic>()?;
    Some(std::ptr::from_ref::<Dynamic>(&inner) as usize)
}

/// `value` for a scope's constant: as it is, or, when the render uses copies, the render's own copy.
/// A shared value no code is in a method call on, such as the thread's `data`, stays as it is, but as the render's
/// own, so a read of it gives a copy without its being copied first as well.
pub(crate) fn constant(value: Dynamic) -> Dynamic {
    if !copies() {
        return value;
    }
    let mut copies = Copies::default();
    let kept = (value.is_shared() && value.is_read_only() && !value.is_locked())
        .then(|| address(&value))
        .flatten();
    let value = match kept {
        Some(at) => {
            copies.kept = Some((value.clone(), at));
            value
        }
        None => copies.add(value.flatten()),
    };
    COPIED.with(|c| c.borrow_mut().push(copies));
    value
}

/// What a read of the variable `name` gives instead of its value: a copy no live value holds, when the variable holds
/// one of the copies of a render running again after a data race.
pub(crate) fn resolve(name: &str, ctx: &rhai::EvalContext) -> Option<Dynamic> {
    COPIED.with(|copied| {
        let mut copied = copied.borrow_mut();
        if copied.is_empty() {
            return None;
        }
        let at = address(ctx.scope().get(name)?)?;
        let copies = copied.iter_mut().find(|c| c.holds(at))?;
        copies.unheld()
    })
}

/// Runs `render` and, when `failed` says it failed and it raised a data race, runs it again with copies of the
/// shared values, giving that result.
pub(crate) fn on_race<R>(mut render: impl FnMut() -> R, failed: impl Fn(&R) -> bool) -> R {
    let mut first = Attempt::start(false);
    let (result, deps) = tentatively(&mut render);
    // A render that switched to copies runs into the race again.
    if !(RACED.with(Cell::get) && failed(&result)) || copies() {
        first.end(true);
        if let Some(deps) = deps {
            record::merge(&deps);
        }
        return result;
    }
    first.end(false);
    drop(result);
    RETRIES.fetch_add(1, Ordering::Relaxed);
    let mut again = Attempt::start(true);
    let result = render();
    again.end(true);
    result
}

/// `f`'s result, with what it recorded in a frame of its own when this thread is recording, for the caller to merge
/// into the running frame if it keeps the result.
fn tentatively<R>(f: impl FnOnce() -> R) -> (R, Option<record::Deps>) {
    if record::recording() {
        let (result, deps) = record::capture(f);
        (result, Some(deps))
    } else {
        (f(), None)
    }
}

/// Notes that a data race was raised as an error.
pub(super) fn note_race() {
    RACED.with(|r| r.set(true));
}

/// Whether the render running on this thread uses copies of the shared values.
pub(super) fn copies() -> bool {
    COPIES.with(Cell::get)
}

/// Keeps `undo` to run if the running attempt, or one enclosing it, is given up. Outside an attempt it's dropped.
pub(crate) fn on_give_up(undo: impl FnOnce() + 'static) {
    if DEPTH.with(Cell::get) > 0 {
        UNDO.with(|u| u.borrow_mut().push((Box::new(undo), false)));
    }
}

/// One render of a page or include. Ending it puts back the enclosing attempt's state.
struct Attempt {
    raced: bool,
    copies: bool,
    names: RaceNames,
    copied: usize,
    undo: usize,
    misses: usize,
    ended: bool,
}

impl Attempt {
    fn start(copies: bool) -> Self {
        DEPTH.with(|d| d.set(d.get() + 1));
        Self {
            raced: RACED.with(|r| r.replace(false)),
            copies: COPIES.with(|c| c.replace(copies)),
            names: PAGE_NAMES.take(),
            copied: COPIED.with(|c| c.borrow().len()),
            undo: UNDO.with(|u| u.borrow().len()),
            misses: super::ASSET_MISSES.with(|m| m.borrow().len()),
            ended: false,
        }
    }

    /// Ends the attempt, keeping what it did, or else giving it up.
    fn end(&mut self, keep: bool) {
        if std::mem::replace(&mut self.ended, true) {
            return;
        }
        RACED.with(|r| r.set(self.raced));
        COPIES.with(|c| c.set(self.copies));
        PAGE_NAMES.set(std::mem::take(&mut self.names));
        COPIED.with(|c| c.borrow_mut().truncate(self.copied));
        let outermost = DEPTH.with(|d| {
            d.set(d.get() - 1);
            d.get() == 0
        });
        if keep {
            // With no enclosing attempt the marks are for good. Otherwise they stay, but one given up keeps them as it
            // keeps the asset misses: a kept attempt is an include's, whose render is cached, so a render again of
            // the enclosing one doesn't make them again.
            if outermost {
                UNDO.with(|u| u.borrow_mut().truncate(self.undo));
            }
            UNDO.with(|u| {
                u.borrow_mut()[self.undo..]
                    .iter_mut()
                    .for_each(|e| e.1 = true)
            });
            super::ASSET_MISSES.with(|m| {
                m.borrow_mut()[self.misses..]
                    .iter_mut()
                    .for_each(|e| e.1 = true)
            });
        } else {
            let undo = UNDO.with(|u| u.borrow_mut().split_off(self.undo));
            let mut kept = Vec::new();
            for (f, keep) in undo.into_iter().rev() {
                if keep {
                    kept.push((f, keep));
                } else {
                    f();
                }
            }
            UNDO.with(|u| u.borrow_mut().extend(kept.into_iter().rev()));
            super::ASSET_MISSES.with(|m| retain_kept(&mut m.borrow_mut(), self.misses));
        }
    }
}

impl Drop for Attempt {
    /// Only reached unended when the render unwinds.
    fn drop(&mut self) {
        self.end(true);
    }
}

/// Drops the entries of `list` from `from` on that aren't kept.
fn retain_kept<T>(list: &mut Vec<(T, bool)>, from: usize) {
    let mut i = 0;
    list.retain(|(_, kept)| {
        i += 1;
        i <= from || *kept
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_can_race_when_a_closure_captures_the_variable_a_method_call_starts_at() {
        let engine = rhai::Engine::new();
        for (code, want) in [
            ("data.posts.filter(|p| p.author == data.site.owner)", true),
            ("let d = data; d.posts.filter(|p| d.x)", true),
            ("let n = 1; tags.len() + [1].map(|x| x + n).len()", false),
            ("let f = |p| p.x == data.owner; data.posts.filter(f)", true),
            (
                "let d = data; d.posts.filter(|p| p.author == data.owner)",
                false,
            ),
            (
                "fn cnt(d, f) { d.posts.filter(f) } cnt(data, |p| p.x == data.owner)",
                false,
            ),
            (
                "let cutoff = 1; collections.blog.pages.filter(|p| p.date > cutoff)",
                false,
            ),
            ("data.posts.map(|p| p.tags.filter(|t| t != p.title))", true),
            ("data.posts[0].tags.map(|t| data.lead + t)", true),
            ("data[\"posts\"].filter(|p| p.author == data.owner)", true),
            ("page[\"tags\"].filter(|t| t != page.title)", true),
            (
                "collections[\"blog\"].pages.filter(|p| p.x == collections.y)",
                true,
            ),
            ("data[\"team\"][\"tags\"].map(|t| data.lead + t)", true),
            ("(data.team).tags.map(|t| data.lead + t)", true),
            ("data?.team.tags.map(|t| data.lead + t)", true),
            (
                "let n = 1; data[[1].len()] + [1].map(|x| x + n).len()",
                false,
            ),
            ("fn f(d) { d.tags.map(|t| d.lead + t) } f(data)", true),
            ("data.posts.filter(|p| p.author == \"Grace\")", false),
            ("let n = 1; [1, 2].map(|x| x + n)", false),
            ("data.team.lead.len() || page.draft", false),
            ("data.tags.len()", false),
        ] {
            let ast = engine.compile(code).unwrap();
            assert_eq!(can_race(code, &ast), want, "{code}");
        }
    }

    /// A shared constant, such as the thread's `data`, stays in the scope when a render switches to copies, so only a
    /// read of it makes a copy, and a closure capturing it still reads it inside a method called on it.
    #[test]
    fn switching_to_copies_keeps_a_shared_constant_without_copying_it() {
        let mut engine = rhai::Engine::new();
        engine.on_var(|name, _, ctx| Ok(resolve(name, &ctx)));
        let team = rhai::Map::from_iter([
            ("lead".into(), "G".into()),
            (
                "tags".into(),
                vec![Dynamic::from("a"), Dynamic::from("b")].into(),
            ),
        ]);
        let data =
            super::super::shared_data::shared(rhai::Map::from_iter([("team".into(), team.into())]));
        let mut scope = Scope::new();
        scope.push_constant("data", data.clone());
        let mut attempt = Attempt::start(true);
        copy_constants(&mut scope, 0);
        assert_eq!(address(scope.get("data").unwrap()), address(&data));
        let tags = engine
            .eval_with_scope::<rhai::Array>(
                &mut scope,
                "data.team.tags.map(|t| data.team.lead + t)",
            )
            .unwrap();
        assert_eq!(format!("{tags:?}"), r#"["Ga", "Gb"]"#);
        attempt.end(true);
    }

    #[test]
    fn a_given_up_attempt_keeps_only_what_a_kept_one_inside_it_held() {
        let mut top = Attempt::start(false);
        let mut outer = Attempt::start(false);
        let undone = std::rc::Rc::new(Cell::new(0));
        let u = undone.clone();
        on_give_up(move || u.set(u.get() + 1));
        let mut inner = Attempt::start(false);
        let u = undone.clone();
        on_give_up(move || u.set(u.get() + 10));
        inner.end(true);
        assert_eq!(undone.get(), 0);
        outer.end(false);
        assert_eq!(undone.get(), 1, "only the page's own mark is undone");
        top.end(true);
        assert!(UNDO.with(|u| u.borrow().is_empty()));
        assert_eq!(DEPTH.with(Cell::get), 0);
    }

    #[test]
    fn a_retry_starts_without_the_race_and_ends_restoring_the_enclosing_state() {
        let mut outer = Attempt::start(false);
        note_race();
        let calls = Cell::new(0);
        let result = on_race(
            || {
                calls.set(calls.get() + 1);
                if copies() {
                    Ok(())
                } else {
                    note_race();
                    Err(())
                }
            },
            Result::is_err,
        );
        assert_eq!((result, calls.get()), (Ok(()), 2));
        assert!(RACED.with(Cell::get) && !copies());
        outer.end(true);
        assert!(!RACED.with(Cell::get));
        let caught: Result<(), ()> = on_race(
            || {
                note_race();
                Ok(())
            },
            Result::is_err,
        );
        assert_eq!(caught, Ok(()));
    }
}
