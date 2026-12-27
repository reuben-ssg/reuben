//! Gives each call of a shared function its own memory of function lookups.
//!
//! Rhai 1.27 remembers a function it looks up twice in one run, keyed by the function's name and arguments, and a
//! function built with its script's environment remembers its lookups in its caller's memory.
//! So once a folder script's, sidecar's or module's function ran, its caller could reach a `private` function of that
//! script, and that function could reach its caller's function of the same name instead of its own.
//! The memory decides what it keeps by a hash Rhai seeds afresh in every process, so the same site could build
//! differently.
//! Rhai starts a function's own memory when the function imports a module with a global function, so each public
//! function of such a script starts by importing [`PATH`], which no file can provide.
//! Rhai 1.28 gives such a function its own memory itself, but it also stops scripts adding keys to a constant, which
//! `data` relies on.

/// The import every shared public function starts with. The module registry answers it with [`module`].
pub(crate) const PATH: &str = "<own lookups>";

const IMPORT: &str = "import \"<own lookups>\";";

/// A module with one global function no script can name, so importing it only starts a new memory of lookups.
pub(crate) fn module() -> rhai::Shared<rhai::Module> {
    static MODULE: std::sync::LazyLock<rhai::Shared<rhai::Module>> =
        std::sync::LazyLock::new(|| {
            let mut module = rhai::Module::new();
            rhai::FuncRegistration::new(PATH)
                .with_namespace(rhai::FnNamespace::Global)
                .set_into_module(&mut module, || ());
            module.build_index();
            module.into()
        });
    MODULE.clone()
}

/// Where [`with_own_lookups`] put its imports in a file: for each, its line, the column it starts at in the rewritten
/// code and how many characters it has.
pub(crate) type Inserts = std::sync::Arc<[(usize, usize, usize)]>;

/// The column in the file of `column` on `line` of its code rewritten with `inserts`.
pub(crate) fn place(inserts: &[(usize, usize, usize)], line: usize, column: usize) -> usize {
    let before: usize = inserts
        .iter()
        .filter(|&&(l, start, _)| l == line && start <= column)
        .map(|&(_, _, len)| len)
        .sum();
    column.saturating_sub(before).max(1)
}

/// `source`, which compiled to `ast`, with an import of [`PATH`] first in the body of each public function, and where
/// the imports went.
pub(crate) fn with_own_lookups(source: &str, ast: &rhai::AST) -> (String, Inserts) {
    let mut braces: Vec<(usize, usize)> = ast
        .iter_fn_def()
        .filter(|f| f.access != rhai::FnAccess::Private)
        .filter_map(|f| {
            let pos = f.body.start_position();
            Some((pos.line()?, pos.position()?))
        })
        .collect();
    braces.sort_unstable();
    braces.dedup();
    let len = IMPORT.chars().count();
    let mut out = String::with_capacity(source.len() + braces.len() * IMPORT.len());
    let mut at = Vec::with_capacity(braces.len());
    let mut next = braces.iter().peekable();
    for (index, line) in source.split_inclusive('\n').enumerate() {
        let line_no = index + 1;
        let mut added = 0;
        for (column, ch) in line.chars().enumerate() {
            out.push(ch);
            if next
                .peek()
                .is_some_and(|&&(l, c)| l == line_no && c == column + 1)
            {
                next.next();
                // Rhai's position of a function's body is its `{`.
                if ch == '{' {
                    out.push_str(IMPORT);
                    at.push((line_no, column + 2 + added, len));
                    added += len;
                }
            }
        }
    }
    (out, at.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_public_function_starts_with_the_import() {
        let source = "fn a() { 1 } fn b() { 2 }\nprivate fn c() { 3 }\nfn d() {\n    4\n}\n";
        let ast = rhai::Engine::new().compile(source).unwrap();
        let (own, inserts) = with_own_lookups(source, &ast);
        assert_eq!(
            own,
            format!(
                "fn a() {{{IMPORT} 1 }} fn b() {{{IMPORT} 2 }}\nprivate fn c() {{ 3 }}\nfn d() {{{IMPORT}\n    4\n}}\n"
            )
        );
        let len = IMPORT.chars().count();
        assert_eq!(&*inserts, &[(1, 9, len), (1, 22 + len, len), (3, 9, len)]);
        // `2` is at column 23 of the file's first line.
        let two = own.lines().next().unwrap().find('2').unwrap() + 1;
        assert_eq!(place(&inserts, 1, two), 23);
        assert_eq!(place(&inserts, 1, 3), 3);
        assert_eq!(place(&inserts, 4, 5), 5);
    }
}
