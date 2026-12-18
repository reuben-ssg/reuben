//! Which shared modules a page has, and under which namespaces, from the `modules` lists of its `_dir.toml` files
//! and its front matter.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use super::modules::ModuleRegistry;
use crate::error::{Error, ErrorKind};

/// The front matter and `_dir.toml` key that binds modules. It never reaches the page's other values.
pub(crate) const KEY: &str = "modules";

/// A module bound under a namespace: `alias::f()` calls `f` in the module compiled from `key`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Binding {
    pub alias: String,
    pub key: PathBuf,
}

/// A page's bindings, each alias at most once.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ModuleSet(Vec<Binding>);

impl ModuleSet {
    pub(crate) fn iter(&self) -> impl Iterator<Item = &Binding> {
        self.0.iter()
    }

    /// Adds `binding`, replacing an earlier binding of the same alias.
    fn bind(&mut self, binding: Binding) {
        match self.0.iter_mut().find(|b| b.alias == binding.alias) {
            Some(old) => *old = binding,
            None => self.0.push(binding),
        }
    }

    /// Adds every binding of `more`, which is more granular than `self`, so it wins a clash.
    pub(crate) fn extend(&mut self, more: &ModuleSet) {
        for binding in &more.0 {
            self.bind(binding.clone());
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Later bindings of an alias replace earlier ones.
impl FromIterator<Binding> for ModuleSet {
    fn from_iter<I: IntoIterator<Item = Binding>>(iter: I) -> Self {
        let mut set = ModuleSet::default();
        for binding in iter {
            set.bind(binding);
        }
        set
    }
}

/// The modules bound by `layers` (each a `_dir.toml`'s values and file, outermost first) and then by the page's own
/// front matter `modules` value, from `source`.
/// Every bad entry in every layer is reported, each naming the file that wrote it, and the good entries are bound
/// beside them, so the modules they name can still be checked.
pub(crate) fn module_set(
    layers: &[(&Map<String, Value>, &Path)],
    front_matter_modules: Option<&Value>,
    source: &Path,
    registry: &ModuleRegistry,
) -> (ModuleSet, Vec<Error>) {
    let mut set = ModuleSet::default();
    let mut errors = Vec::new();
    let lists = layers
        .iter()
        .map(|(values, file)| (values.get(KEY), *file))
        .chain(std::iter::once((front_matter_modules, source)));
    for (list, file) in lists {
        let Some(list) = list else { continue };
        let Value::Array(entries) = list else {
            errors.push(error(
                file,
                "`modules` must be a list of module names".to_string(),
            ));
            continue;
        };
        // The entry that took each namespace in this list, so a second one is an error rather than a silent win.
        let mut taken: Vec<(String, &Value)> = Vec::new();
        for entry in entries {
            match binding(entry, file, registry) {
                Ok(b) => match taken.iter().find(|(alias, _)| *alias == b.alias) {
                    Some((alias, first)) => errors.push(error(
                        file,
                        format!(
                            "`modules` binds the namespace `{alias}` twice, with `{}` and `{}`; give one of them another name with `as`",
                            shown(first),
                            shown(entry)
                        ),
                    )),
                    None => {
                        taken.push((b.alias.clone(), entry));
                        set.bind(b);
                    }
                },
                Err(message) => errors.push(error(file, message)),
            }
        }
    }
    (set, errors)
}

/// A `modules` entry as written in a `_dir.toml`.
fn shown(entry: &Value) -> String {
    match entry {
        Value::Object(table) => {
            let fields: Vec<String> = ["path", "as"]
                .into_iter()
                .filter_map(|k| Some(format!("{k} = {}", table.get(k)?)))
                .collect();
            format!("{{ {} }}", fields.join(", "))
        }
        other => other.to_string(),
    }
}

fn binding(entry: &Value, file: &Path, registry: &ModuleRegistry) -> Result<Binding, String> {
    let (path, alias) = match entry {
        Value::String(path) => (path.as_str(), None),
        Value::Object(table) => {
            let unknown: Vec<String> = table
                .keys()
                .filter(|k| !matches!(k.as_str(), "path" | "as"))
                .map(|k| format!("`{k}`"))
                .collect();
            if !unknown.is_empty() {
                return Err(format!(
                    "a `modules` table takes only `path` and `as`, not {}: write it like `{{ path = \"price\", as = \"money\" }}`",
                    unknown.join(", ")
                ));
            }
            let path = match table.get("path") {
                Some(Value::String(path)) => path,
                Some(_) => {
                    return Err(
                        "a `modules` table's `path` must be a string naming the module, like `{ path = \"price\", as = \"money\" }`"
                            .to_string(),
                    );
                }
                None => {
                    return Err(
                        "a `modules` table needs a `path` naming the module, like `{ path = \"price\", as = \"money\" }`"
                            .to_string(),
                    );
                }
            };
            match table.get("as") {
                None => (path.as_str(), None),
                Some(Value::String(alias)) => (path.as_str(), Some(alias.as_str())),
                Some(_) => return Err(format!("the `as` of module `{path}` must be a string")),
            }
        }
        _ => {
            return Err(format!(
                "`modules` entry `{entry}` must be a module name or a table like `{{ path = \"price\", as = \"money\" }}`"
            ));
        }
    };
    let key = registry.key_for(path, Some(file)).map_err(|e| e.0)?;
    let alias = match alias {
        Some(alias) => alias.to_string(),
        None => Path::new(path)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default(),
    };
    if !is_identifier(&alias) {
        return Err(format!(
            "module `{path}` can't be the namespace `{alias}`, which isn't a Rhai name: give it one with `{{ path = \"{path}\", as = \"some_name\" }}`"
        ));
    }
    Ok(Binding { alias, key })
}

/// Whether `alias` can follow `as` in a Rhai `import`: an identifier that isn't a keyword.
fn is_identifier(alias: &str) -> bool {
    let mut chars = alias.chars();
    let shaped = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && alias.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && alias.chars().any(|c| c.is_ascii_alphanumeric());
    // Rhai doesn't export its keyword list; its parser knows it. Only checked names reach the parser, so the
    // source can't be anything but one import.
    shaped
        && rhai::Engine::new_raw()
            .compile(format!("import \"m\" as {alias};"))
            .is_ok()
}

fn error(file: &Path, message: String) -> Error {
    Error::new(file, ErrorKind::Config(message))
}

#[cfg(test)]
mod tests {
    use assert_fs::TempDir;
    use assert_fs::prelude::*;
    use serde_json::json;

    use super::*;
    use crate::script::{IncludeFiles, Roots};

    fn site(files: &[&str]) -> (TempDir, ModuleRegistry) {
        let dir = TempDir::new().unwrap();
        for path in files {
            dir.child(path).write_str("fn f() { 1 }").unwrap();
        }
        let registry = ModuleRegistry::new(
            Roots {
                site: dir.path().to_path_buf(),
                theme: None,
                ignore: Default::default(),
            },
            IncludeFiles::default(),
        );
        (dir, registry)
    }

    /// `module_set`'s result as a set with no errors, or as its errors.
    trait Checked {
        fn unwrap(self) -> ModuleSet;
        fn unwrap_err(self) -> Vec<Error>;
    }

    impl Checked for (ModuleSet, Vec<Error>) {
        fn unwrap(self) -> ModuleSet {
            assert!(self.1.is_empty(), "{:?}", self.1);
            self.0
        }

        fn unwrap_err(self) -> Vec<Error> {
            assert!(!self.1.is_empty(), "no errors");
            self.1
        }
    }

    fn map(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    fn aliases(set: &ModuleSet) -> Vec<&str> {
        set.iter().map(|b| b.alias.as_str()).collect()
    }

    fn real(dir: &TempDir, rel: &str) -> PathBuf {
        dir.path().join(rel).canonicalize().unwrap()
    }

    #[test]
    fn lists_add_up_outermost_first() {
        let (dir, registry) = site(&["modules/a.rhai", "modules/b.rhai"]);
        let root = map(json!({"modules": ["a"]}));
        let shop = map(json!({"modules": ["b"]}));
        let (root_file, shop_file) = (
            dir.path().join("content/_dir.toml"),
            dir.path().join("content/shop/_dir.toml"),
        );
        let page = dir.path().join("content/shop/p.md");
        let set = module_set(
            &[(&root, &root_file), (&shop, &shop_file)],
            None,
            &page,
            &registry,
        )
        .unwrap();
        assert_eq!(aliases(&set), ["a", "b"]);
        assert_eq!(set.iter().next().unwrap().key, real(&dir, "modules/a.rhai"));
    }

    #[test]
    fn granular_folder_wins_a_namespace_clash() {
        let (dir, registry) = site(&["modules/price.rhai", "modules/shop/price.rhai"]);
        let root = map(json!({"modules": ["price"]}));
        let shop = map(json!({"modules": [{"path": "shop/price", "as": "price"}]}));
        let root_file = dir.path().join("content/_dir.toml");
        let shop_file = dir.path().join("content/shop/_dir.toml");
        let in_shop = module_set(
            &[(&root, &root_file), (&shop, &shop_file)],
            None,
            &dir.path().join("content/shop/p.md"),
            &registry,
        )
        .unwrap();
        assert_eq!(aliases(&in_shop), ["price"]);
        assert_eq!(
            in_shop.iter().next().unwrap().key,
            real(&dir, "modules/shop/price.rhai")
        );
        let above = module_set(
            &[(&root, &root_file)],
            None,
            &dir.path().join("content/p.md"),
            &registry,
        )
        .unwrap();
        assert_eq!(
            above.iter().next().unwrap().key,
            real(&dir, "modules/price.rhai")
        );
    }

    #[test]
    fn relative_path_in_dir_toml_is_relative_to_that_file() {
        let (dir, registry) = site(&["content/shop/discounts.rhai"]);
        let shop = map(json!({"modules": ["./discounts.rhai"]}));
        let shop_file = dir.path().join("content/shop/_dir.toml");
        let set = module_set(
            &[(&shop, &shop_file)],
            None,
            &dir.path().join("content/shop/deep/p.md"),
            &registry,
        )
        .unwrap();
        assert_eq!(aliases(&set), ["discounts"]);
        assert_eq!(
            set.iter().next().unwrap().key,
            real(&dir, "content/shop/discounts.rhai")
        );
    }

    #[test]
    fn front_matter_adds_last() {
        let (dir, registry) = site(&["modules/a.rhai", "modules/b.rhai", "modules/c.rhai"]);
        let root = map(json!({"modules": ["a", {"path": "b", "as": "x"}]}));
        let root_file = dir.path().join("content/_dir.toml");
        let fm = json!(["c", {"path": "a", "as": "x"}]);
        let set = module_set(
            &[(&root, &root_file)],
            Some(&fm),
            &dir.path().join("content/p.md"),
            &registry,
        )
        .unwrap();
        assert_eq!(aliases(&set), ["a", "x", "c"]);
        let x = set.iter().find(|b| b.alias == "x").unwrap();
        assert_eq!(x.key, real(&dir, "modules/a.rhai"));
    }

    #[test]
    fn empty_list_binds_nothing() {
        let (dir, registry) = site(&[]);
        let root = map(json!({"modules": []}));
        let root_file = dir.path().join("content/_dir.toml");
        let set = module_set(
            &[(&root, &root_file)],
            Some(&json!([])),
            &dir.path().join("content/p.md"),
            &registry,
        )
        .unwrap();
        assert_eq!(set, ModuleSet::default());
        let none = module_set(&[], None, &dir.path().join("content/p.md"), &registry).unwrap();
        assert_eq!(none, ModuleSet::default());
    }

    #[test]
    fn bad_entries_each_report_in_one_run() {
        let (dir, registry) = site(&["modules/a.rhai"]);
        let root = map(json!({"modules": "a"}));
        let shop = map(json!({"modules": [{"as": "x"}]}));
        let root_file = dir.path().join("content/_dir.toml");
        let shop_file = dir.path().join("content/shop/_dir.toml");
        let page = dir.path().join("content/shop/p.md");
        let fm = json!(["nope"]);
        let errors = module_set(
            &[(&root, &root_file), (&shop, &shop_file)],
            Some(&fm),
            &page,
            &registry,
        )
        .unwrap_err();
        let paths: Vec<&Path> = errors.iter().map(|e| e.path.as_path()).collect();
        assert_eq!(paths, [&root_file, &shop_file, &page]);
        let texts: Vec<String> = errors.iter().map(|e| e.kind.to_string()).collect();
        assert!(texts[0].contains("must be a list"), "{texts:?}");
        assert!(texts[1].contains("needs a `path`"), "{texts:?}");
        assert!(texts[2].contains("no module `nope`"), "{texts:?}");
    }

    #[test]
    fn good_entries_bind_beside_bad_ones() {
        let (dir, registry) = site(&["modules/a.rhai"]);
        let page = dir.path().join("content/p.md");
        let (set, errors) = module_set(&[], Some(&json!(["nope", "a"])), &page, &registry);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(aliases(&set), ["a"]);
    }

    #[test]
    fn table_keys_are_checked() {
        let (dir, registry) = site(&["modules/a.rhai"]);
        let page = dir.path().join("content/p.md");
        let fm = json!([{"path": "a", "alias": "x"}, {"path": 3}]);
        let (set, errors) = module_set(&[], Some(&fm), &page, &registry);
        let texts: Vec<String> = errors.iter().map(|e| e.kind.to_string()).collect();
        assert_eq!(texts.len(), 2, "{texts:?}");
        assert!(
            texts[0].contains("`alias`") && texts[0].contains("`path` and `as`"),
            "{texts:?}"
        );
        assert!(texts[1].contains("`path` must be a string"), "{texts:?}");
        assert!(set.is_empty());
    }

    #[test]
    fn the_same_namespace_twice_in_one_list_is_an_error() {
        let (dir, registry) = site(&["modules/price.rhai", "modules/shop/price.rhai"]);
        let root = map(json!({"modules": ["price", {"path": "shop/price", "as": "price"}]}));
        let root_file = dir.path().join("content/_dir.toml");
        let page = dir.path().join("content/p.md");
        let (_, errors) = module_set(&[(&root, &root_file)], None, &page, &registry);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].path, root_file);
        let text = errors[0].kind.to_string();
        assert!(
            text.contains("`price` twice")
                && text.contains("`\"price\"`")
                && text.contains("`{ path = \"shop/price\", as = \"price\" }`"),
            "{text}"
        );
    }

    #[test]
    fn entry_that_is_neither_name_nor_table_is_an_error() {
        let (dir, registry) = site(&[]);
        let page = dir.path().join("content/p.md");
        let errors = module_set(&[], Some(&json!([3])), &page, &registry).unwrap_err();
        assert_eq!(errors.len(), 1);
        assert!(
            errors[0].kind.to_string().contains("must be a module name"),
            "{errors:?}"
        );
    }

    #[test]
    fn alias_must_be_a_rhai_name() {
        let (dir, registry) = site(&["modules/my-mod.rhai", "modules/a.rhai"]);
        let page = dir.path().join("content/p.md");
        let fm = json!([
            "my-mod",
            {"path": "a", "as": "fn"},
            {"path": "a", "as": "_"},
            {"path": "my-mod", "as": "my_mod"},
        ]);
        let errors = module_set(&[], Some(&fm), &page, &registry).unwrap_err();
        assert_eq!(errors.len(), 3, "{errors:#?}");
        assert!(
            errors[0].kind.to_string().contains("`my-mod`"),
            "{errors:?}"
        );
    }
}
