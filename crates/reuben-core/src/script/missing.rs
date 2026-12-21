//! Says which module has a function a page called under a namespace it doesn't bind, and where to bind it.

use std::path::Path;
use std::str::Chars;

use rhai::EvalAltResult;

use super::modules::ModuleRegistry;

/// A call like `price::format(x)`: `namespace`, `function` and how many arguments it passed.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Call {
    pub namespace: String,
    pub function: String,
    pub arity: usize,
}

/// The namespaced call that `err` reports missing, when the code in `source` made it directly.
/// A miss inside a module function is the module's to fix, so it gives `None`.
pub(super) fn call(err: &EvalAltResult, source: &str) -> Option<Call> {
    match err {
        EvalAltResult::ErrorFunctionNotFound(signature, _) => from_signature(signature),
        // Rhai names only the namespace, so the function and its arguments are read from the call in the source.
        EvalAltResult::ErrorModuleNotFound(namespace, pos) => {
            let at = offset(source, pos.line()?, pos.position()?)?;
            let (function, arity) = call_at(&source[at..], namespace)?;
            Some(Call {
                namespace: namespace.clone(),
                function,
                arity,
            })
        }
        _ => None,
    }
}

/// The hint that replaces Rhai's message for `call`, made from the page at `page`, or `None` when no shared module
/// has the function with that many parameters. `page` is `None` in a folder script, whose hint is the same for every
/// page that runs it.
pub(super) fn hint(call: &Call, registry: &ModuleRegistry, page: Option<&Path>) -> Option<String> {
    let providers = registry.providers(&call.function, call.arity);
    let shown: Vec<String> = providers
        .iter()
        .map(|p| format!("`{}`", p.path.display()))
        .collect();
    let has = match shown.as_slice() {
        [] => return None,
        [one] => format!("{one} has it"),
        [rest @ .., last] => format!("{} and {last} have it", rest.join(", ")),
    };
    let Call {
        namespace,
        function,
        ..
    } = call;
    let content = registry.site_root().join("content");
    let in_content = page.is_none_or(|page| page.starts_with(&content));
    let entries: Vec<String> = providers
        .iter()
        .map(|p| format!("`{}`", entry(&p.name, namespace, in_content)))
        .collect();
    let entries = match entries.as_slice() {
        [rest @ .., last] if !rest.is_empty() => format!("{} or {last}", rest.join(", ")),
        _ => entries.concat(),
    };
    let Some(page) = page else {
        return Some(format!(
            "`{namespace}::{function}` isn't available here: {has}, but no `_dir.toml` binds it for the pages that run this folder script; add {entries} to the `modules` of a `_dir.toml` above them"
        ));
    };
    let page_text = registry.site_relative(page);
    let fix = if !in_content {
        format!("but `{page_text}` doesn't list {entries} in its front matter `modules`")
    } else if let Some(nearest) = page
        .ancestors()
        .skip(1)
        .take_while(|dir| dir.starts_with(&content))
        .map(|dir| dir.join("_dir.toml"))
        .find(|toml| toml.is_file())
    {
        let nearest = registry.site_relative(&nearest);
        format!(
            "but no `_dir.toml` above `{page_text}` lists {entries}; add it to the `modules` in `{nearest}`"
        )
    } else {
        let folder = page
            .parent()
            .map_or_else(String::new, |p| registry.site_relative(p));
        format!(
            "but there's no `_dir.toml` above `{page_text}`: create `{folder}/_dir.toml` and list {entries} in its `modules`"
        )
    };
    Some(format!(
        "`{namespace}::{function}` isn't available here: {has}, {fix}"
    ))
}

/// The `modules` entry that binds the module `name` as `namespace`: the bare name when its file stem is the
/// namespace, otherwise a table renaming it, written in TOML for a `_dir.toml` or YAML for front matter.
fn entry(name: &str, namespace: &str, toml: bool) -> String {
    let stem = name.rsplit('/').next().unwrap_or(name);
    if stem == namespace {
        name.to_string()
    } else {
        let (name, namespace) = (escaped(name), escaped(namespace));
        if toml {
            format!("{{ path = \"{name}\", as = \"{namespace}\" }}")
        } else {
            format!("{{ path: \"{name}\", as: \"{namespace}\" }}")
        }
    }
}

/// `text` for the inside of a double-quoted TOML or YAML string.
fn escaped(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"")
}

/// From Rhai's signature for a missing namespaced function, `price::format (i64, map)`.
fn from_signature(signature: &str) -> Option<Call> {
    let (name, args) = signature.split_once(" (")?;
    let (namespace, function) = name.split_once("::")?;
    if function.contains("::") {
        return None;
    }
    let args = args.strip_suffix(')')?;
    // Rhai writes a string argument's type as `&str | ImmutableString | String`, which has no comma.
    let arity = if args.is_empty() {
        0
    } else {
        args.split(", ").count()
    };
    Some(Call {
        namespace: namespace.to_string(),
        function: function.to_string(),
        arity,
    })
}

/// The byte offset of 1-based `line` and character `column` in `source`.
fn offset(source: &str, line: usize, column: usize) -> Option<usize> {
    let mut start = 0;
    for _ in 1..line {
        start += source[start..].find('\n')? + 1;
    }
    let (at, _) = source[start..].char_indices().nth(column.checked_sub(1)?)?;
    Some(start + at)
}

/// The function and argument count of the call `namespace::function(…)` that `text` starts with, or `None` when
/// `text` starts with something else, such as a namespaced variable.
fn call_at(text: &str, namespace: &str) -> Option<(String, usize)> {
    let rest = text.strip_prefix(namespace)?.trim_start();
    let rest = rest.strip_prefix("::")?.trim_start();
    let end = rest
        .find(|c: char| !(c.is_alphanumeric() || c == '_'))
        .unwrap_or(rest.len());
    let (function, rest) = rest.split_at(end);
    let rest = rest.trim_start().strip_prefix('(')?;
    let arity = items(&mut rest.chars(), ')')?;
    (!function.is_empty()).then(|| (function.to_string(), arity))
}

/// Reads up to the `close` that ends the bracket being read, and returns how many comma-separated items it held.
fn items(chars: &mut Chars<'_>, close: char) -> Option<usize> {
    let (mut count, mut item) = (0, false);
    while let Some(c) = chars.next() {
        match c {
            c if c == close => return Some(count + usize::from(item)),
            ',' => {
                count += usize::from(item);
                item = false;
                continue;
            }
            '(' | '[' | '{' => {
                let inner = match c {
                    '(' => ')',
                    '[' => ']',
                    _ => '}',
                };
                items(chars, inner)?;
            }
            ')' | ']' | '}' => return None,
            // A `|` that starts an item opens a closure's parameter list, whose commas aren't arguments; `||` is an
            // empty one. Anywhere else it's the `|` operator.
            '|' if !item => {
                chars.find(|&c| c == '|')?;
            }
            '"' | '\'' => quoted(chars, c)?,
            '`' => backtick(chars)?,
            '/' if chars.clone().next() == Some('/') => {
                chars.find(|&c| c == '\n');
                continue;
            }
            '/' if chars.clone().next() == Some('*') => {
                chars.next();
                while chars.next()? != '*' || chars.clone().next() != Some('/') {}
                chars.next();
                continue;
            }
            c if c.is_whitespace() => continue,
            _ => {}
        }
        item = true;
    }
    None
}

fn quoted(chars: &mut Chars<'_>, quote: char) -> Option<()> {
    loop {
        match chars.next()? {
            '\\' => {
                chars.next()?;
            }
            c if c == quote => return Some(()),
            _ => {}
        }
    }
}

/// A backtick string, whose `${…}` parts are code.
fn backtick(chars: &mut Chars<'_>) -> Option<()> {
    loop {
        match chars.next()? {
            '`' => return Some(()),
            '$' if chars.clone().next() == Some('{') => {
                chars.next();
                items(chars, '}')?;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arity(text: &str) -> Option<usize> {
        call_at(text, "ns").map(|(_, n)| n)
    }

    #[test]
    fn counts_top_level_arguments() {
        assert_eq!(arity("ns::f()"), Some(0));
        assert_eq!(arity("ns :: f ( 1 )"), Some(1));
        assert_eq!(arity("ns::f(a(1, 2), [3, 4], #{ a: 5, b: 6 })"), Some(3));
        assert_eq!(arity("ns::f(\"a, b\", 'c', `d, ${e(1, 2)}`)"), Some(3));
        assert_eq!(arity("ns::f(1, // a, b\n 2 /* c, d */)"), Some(2));
        assert_eq!(arity("ns::f(1, 2,)"), Some(2));
        assert_eq!(arity("ns::f(\"\\\", x\")"), Some(1));
    }

    #[test]
    fn closure_parameters_are_not_arguments() {
        assert_eq!(arity("ns::f(|a, b| a, 2)"), Some(2));
        assert_eq!(arity("ns::f(|a, b| a < b)"), Some(1));
        assert_eq!(arity("ns::f(|| 1)"), Some(1));
        assert_eq!(arity("ns::f(1, || 2, |x| x | 1)"), Some(3));
        assert_eq!(arity("ns::f(a | b, c)"), Some(2));
    }

    #[test]
    fn anything_but_a_call_is_none() {
        assert_eq!(arity("ns::X + 1"), None);
        assert_eq!(arity("other::f(1)"), None);
        assert_eq!(arity("ns::f(1"), None);
    }

    #[test]
    fn signature_gives_namespace_function_and_arity() {
        let call = from_signature("price::format (i64, &str | ImmutableString | String)").unwrap();
        assert_eq!(
            call,
            Call {
                namespace: "price".into(),
                function: "format".into(),
                arity: 2
            }
        );
        assert_eq!(from_signature("price::now ()").unwrap().arity, 0);
        assert_eq!(from_signature("format (i64)"), None);
        assert_eq!(from_signature("a::b::f (i64)"), None);
    }

    #[test]
    fn offset_counts_characters() {
        assert_eq!(offset("ab\ncé x", 2, 4), Some(7));
        assert_eq!(offset("ab", 3, 1), None);
    }

    #[test]
    fn entry_escapes_quotes_and_backslashes() {
        assert_eq!(
            entry("we\"ird", "x", true),
            r#"{ path = "we\"ird", as = "x" }"#
        );
        assert_eq!(
            entry("we\"ird", "x", false),
            r#"{ path: "we\"ird", as: "x" }"#
        );
        assert_eq!(entry("a\\b", "x", true), r#"{ path = "a\\b", as = "x" }"#);
    }
}
