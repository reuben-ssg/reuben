//! Rendering again, with copies of the shared values, what failed on Rhai's data race.
//!
//! Rhai write-locks a shared value for the whole of a method call on part of it, and a closure passed to the call
//! that captured the same value, as in `data.tags.map(|t| data.lead + t)`, fails it with "Data race detected".
//! Capturing a variable makes it shared, so a plain copy in the scope races the same way.
//! Such a page or include is rendered again from scratch with its own read-only copy of each constant in its scope,
//! and every read of one, or of a variable holding one, gives a copy no live value holds, so what a closure captures
//! is never what a method call locks.
//! Copies are kept and handed out again once nothing holds them, so a render makes as many as it holds at once.
//! The race comes from the code alone, as each thread has its own shared values, so the same pages render twice
//! however many threads there are and in whatever order.
//!
//! A render given up on leaves nothing behind: what it recorded for the incremental build, the asset misses and
//! printed lines of its own code, the pages it named as callers of failed includes and the failed modules it
//! reached are dropped.
//! What an include it rendered for the first time printed or missed is kept, as that include's render is cached
//! and isn't run again.

use std::cell::{Cell, RefCell};

use rhai::{Dynamic, Locked, Shared};

use crate::incremental::record;

thread_local! {
    /// How many attempts are running on this thread.
    static DEPTH: Cell<usize> = const { Cell::new(0) };
    /// A data race was raised as an error in the innermost attempt.
    static RACED: Cell<bool> = const { Cell::new(false) };
    /// The innermost attempt renders with copies of the shared values.
    static COPIES: Cell<bool> = const { Cell::new(false) };
    /// What undoes each mark a running attempt left on state outside it, oldest first.
    static UNDO: RefCell<Vec<Box<dyn FnOnce()>>> = RefCell::new(Vec::new());
    /// The lines printed while an attempt runs, each with whether it's kept if an enclosing attempt is given up.
    static PRINTS: RefCell<Vec<(String, bool)>> = const { RefCell::new(Vec::new()) };
    /// The copies of each constant of the renders running again.
    static COPIED: RefCell<Vec<Copies>> = const { RefCell::new(Vec::new()) };
}

/// Read-only, shared copies of one value, each with the address of the value it holds.
struct Copies(Vec<(Shared<Locked<Dynamic>>, usize)>);

impl Copies {
    /// A copy that nothing but this list holds, made if there's none.
    fn unheld(&mut self) -> Option<Dynamic> {
        if let Some((cell, _)) = self
            .0
            .iter()
            .find(|(cell, _)| Shared::strong_count(cell) == 1)
        {
            return Some(Dynamic::from(cell.clone()).into_read_only());
        }
        // Every copy is held, and the scope's, which no read is given, is never locked.
        let value = self
            .0
            .iter()
            .find_map(|(cell, _)| cell.try_read().ok())?
            .clone();
        Some(self.add(value))
    }

    fn add(&mut self, value: Dynamic) -> Dynamic {
        let cell = Shared::new(Locked::new(value.into_read_only()));
        let shared = Dynamic::from(cell.clone()).into_read_only();
        let at = address(&shared).expect("a copy is shared");
        self.0.push((cell, at));
        shared
    }
}

/// The address of the value a shared `value` holds.
fn address(value: &Dynamic) -> Option<usize> {
    if !value.is_shared() {
        return None;
    }
    let inner = value.read_lock::<Dynamic>()?;
    Some(std::ptr::from_ref::<Dynamic>(&inner) as usize)
}

/// `value` for a scope's constant: as it is, or the render's own copy when it renders again after a data race.
pub(crate) fn constant(value: Dynamic) -> Dynamic {
    if !copies() {
        return value;
    }
    let mut copies = Copies(Vec::new());
    let value = copies.add(value);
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
        let copies = copied
            .iter_mut()
            .find(|c| c.0.iter().any(|(_, a)| *a == at))?;
        copies.unheld()
    })
}

/// Runs `render` and, when `failed` says it failed and it raised a data race, runs it again with copies of the
/// shared values, giving that result.
pub(crate) fn on_race<R>(mut render: impl FnMut() -> R, failed: impl Fn(&R) -> bool) -> R {
    let mut first = Attempt::start(false);
    let (result, deps) = tentatively(&mut render);
    if !(RACED.with(Cell::get) && failed(&result)) {
        first.end(true);
        if let Some(deps) = deps {
            record::merge(&deps);
        }
        return result;
    }
    first.end(false);
    drop(result);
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
        UNDO.with(|u| u.borrow_mut().push(Box::new(undo)));
    }
}

/// Prints `line` to stderr, or holds it until no attempt is running.
pub(super) fn print(line: String) {
    if DEPTH.with(Cell::get) > 0 {
        PRINTS.with(|p| p.borrow_mut().push((line, false)));
    } else {
        eprintln!("{line}");
    }
}

/// One render of a page or include. Ending it puts back the enclosing attempt's state.
struct Attempt {
    raced: bool,
    copies: bool,
    copied: usize,
    undo: usize,
    prints: usize,
    misses: usize,
    ended: bool,
}

impl Attempt {
    fn start(copies: bool) -> Self {
        DEPTH.with(|d| d.set(d.get() + 1));
        Self {
            raced: RACED.with(|r| r.replace(false)),
            copies: COPIES.with(|c| c.replace(copies)),
            copied: COPIED.with(|c| c.borrow().len()),
            undo: UNDO.with(|u| u.borrow().len()),
            prints: PRINTS.with(|p| p.borrow().len()),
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
        COPIED.with(|c| c.borrow_mut().truncate(self.copied));
        let outermost = DEPTH.with(|d| {
            d.set(d.get() - 1);
            d.get() == 0
        });
        if keep {
            // The marks stay for an enclosing attempt to undo; with none they're for good.
            if outermost {
                UNDO.with(|u| u.borrow_mut().truncate(self.undo));
            }
            PRINTS.with(|p| {
                p.borrow_mut()[self.prints..]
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
            undo.into_iter().rev().for_each(|f| f());
            PRINTS.with(|p| retain_kept(&mut p.borrow_mut(), self.prints));
            super::ASSET_MISSES.with(|m| retain_kept(&mut m.borrow_mut(), self.misses));
        }
        if outermost {
            for (line, _) in PRINTS.with(|p| std::mem::take(&mut *p.borrow_mut())) {
                eprintln!("{line}");
            }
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
    fn a_given_up_attempt_keeps_only_what_a_kept_one_inside_it_held() {
        let mut top = Attempt::start(false);
        let mut outer = Attempt::start(false);
        print("page".into());
        let mut inner = Attempt::start(false);
        print("include".into());
        let undone = std::rc::Rc::new(Cell::new(0));
        let u = undone.clone();
        on_give_up(move || u.set(u.get() + 1));
        inner.end(true);
        assert_eq!(undone.get(), 0);
        print("page again".into());
        outer.end(false);
        assert_eq!(undone.get(), 1);
        let held: Vec<_> = PRINTS.with(|p| p.borrow().clone());
        assert_eq!(held, [("include".to_string(), true)]);
        top.end(true);
        assert!(PRINTS.with(|p| p.borrow().is_empty()));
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
