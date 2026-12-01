use std::collections::BTreeSet;
use std::path::Path;

use super::*;

/// One unit per script, each compiled on its own.
fn units(scripts: &[&str]) -> Vec<Unit> {
    let engine = crate::script::ScriptEngine::new(Path::new("."));
    scripts
        .iter()
        .enumerate()
        .map(|(i, src)| Unit {
            file: PathBuf::from(format!("u{i}.rhai")),
            asts: vec![(engine.parse(src).unwrap(), Span { line: 1, column: 1 })],
        })
        .collect()
}

fn reads(scripts: &[&str]) -> Reads {
    analyse(&units(scripts))
}

fn names(list: &[&str]) -> Fields {
    Fields::Names(list.iter().map(ToString::to_string).collect())
}

fn keys(list: &[&str]) -> DataReads {
    DataReads::Keys(list.iter().map(ToString::to_string).collect())
}

#[test]
fn property_of_an_item_names_the_field() {
    let r = reads(&["let out = []; for p in collections.blog { out.push(p.title); } out"]);
    assert!(r.collections);
    assert_eq!(r.fields, names(&["title"]));
    assert!(!r.presence);
    assert_eq!(r.data, keys(&[]));
}

#[test]
fn page_site_and_data_reads_are_not_item_fields() {
    let r = reads(&["`${page.title} ${site.title} ${page.extra.x}`"]);
    assert!(!r.collections);
    assert_eq!(r.fields, names(&[]));
    assert_eq!(r.data, keys(&[]));
}

#[test]
fn data_key_and_data_wildcard() {
    assert_eq!(reads(&["data.menu.items.len()"]).data, keys(&["menu"]));
    assert_eq!(reads(&["data[\"menu\"]"]).data, keys(&["menu"]));
    assert_eq!(reads(&["let k = \"m\"; data[k]"]).data, DataReads::Any);
    // `data` handed to a function: its reads of the parameter count.
    assert_eq!(
        reads(&["fn f(d) { d.release.version } f(data)"]).data,
        keys(&["release"])
    );
    assert_eq!(reads(&["`${data}`"]).data, DataReads::Any);
    assert_eq!(reads(&["let d = data; d.keys()"]).data, DataReads::Any);
}

#[test]
fn naming_collections_makes_a_reader() {
    let r = reads(&["collections.blog.len()"]);
    assert!(r.collections);
    assert_eq!(r.fields, names(&[]));
    assert!(!reads(&["page.title"]).collections);
}

#[test]
fn item_through_function_parameter() {
    let r = reads(&[
        "fn link(p) { `<a href=\"${p.url}\">${p.title}</a>` }",
        "let out = \"\"; for p in collections.blog { out += link(p); } out",
    ]);
    assert_eq!(r.fields, names(&["title", "url"]));
}

#[test]
fn item_through_closure_of_filter() {
    let r = reads(&[
        "let n = 3; let recent = collections.blog.filter(|p| p.weight > n); recent.map(|p| p.title)",
    ]);
    assert_eq!(r.fields, names(&["title", "weight"]));
}

#[test]
fn index_with_variable_key_is_a_wildcard() {
    let r = reads(&["let k = \"title\"; collections.blog[0][k]"]);
    assert_eq!(r.fields, Fields::Any);
    // An integer index into the collection is fine.
    let r = reads(&["let i = 1; collections.blog[i].title"]);
    assert_eq!(r.fields, names(&["title"]));
}

#[test]
fn interpolating_a_whole_item_is_a_wildcard() {
    assert_eq!(reads(&["`${collections.blog[0]}`"]).fields, Fields::Any);
    assert_eq!(
        reads(&["let p = collections.blog[0]; p.to_string()"]).fields,
        Fields::Any
    );
    assert_eq!(reads(&["collections.blog[0]"]).fields, Fields::Any);
}

#[test]
fn comparing_items_is_a_wildcard() {
    assert_eq!(
        reads(&["collections.blog[0] == collections.blog[1]"]).fields,
        Fields::Any
    );
    // Comparing field values is not.
    assert_eq!(
        reads(&["collections.blog[0].url == page.url"]).fields,
        names(&["url"])
    );
}

#[test]
fn len_of_an_item_depends_on_presence() {
    let r = reads(&["collections.blog[0].len()"]);
    assert!(r.presence);
    assert_eq!(r.fields, names(&[]));
    // The length of a collection is membership, not presence.
    assert!(!reads(&["collections.blog.len()"]).presence);
    let r = reads(&["if \"nav_title\" in collections.blog[0] { 1 } else { 2 }"]);
    assert_eq!(r.fields, names(&["nav_title"]));
}

#[test]
fn sort_by_literal_names_the_key_and_path() {
    let r = reads(&["collections.blog.sort_by(\"-date\").map(|p| 1)"]);
    assert_eq!(r.fields, names(&["date", "path"]));
    let r = reads(&["let k = \"date\"; collections.blog.sort_by(k)"]);
    assert_eq!(r.fields, Fields::Any);
}

#[test]
fn tree_reads_name_their_fields() {
    let r = reads(&[
        "fn walk(nodes) { let s = \"\"; for n in nodes { s += n.title; s += walk(n.children); } s }",
        "walk(collections.docs.tree.children)",
    ]);
    assert_eq!(r.fields, names(&["children", "title"]));
}

#[test]
fn item_stored_in_a_map_and_read_back() {
    // The map may hold items, so what's read back may be one, and turning it into text is a wildcard.
    let r = reads(&["let m = #{}; m.first = collections.blog[0]; `${m.first}`"]);
    assert_eq!(r.fields, Fields::Any);
    // Reading a field through it is still counted.
    let r = reads(&["let m = #{ first: collections.blog[0] }; let t = m.first.title;"]);
    assert_eq!(r.fields, names(&["first", "title"]));
}

#[test]
fn pushed_items_stay_items() {
    let r = reads(&[
        "let list = []; for p in collections.blog { if p.draft { continue; } list.push(p); } list.map(|p| p.url)",
    ]);
    assert_eq!(r.fields, names(&["draft", "url"]));
}

#[test]
fn unknown_native_function_on_an_item_is_a_wildcard() {
    assert_eq!(reads(&["to_json(collections.blog[0])"]).fields, Fields::Any);
    assert_eq!(
        reads(&["escape(collections.blog[0].title)"]).fields,
        names(&["title"])
    );
}

#[test]
fn fn_pointer_called_indirectly() {
    let r = reads(&[
        "fn show(p) { `${p}` }",
        "let f = Fn(\"show\"); f.call(collections.blog[0])",
    ]);
    assert_eq!(r.fields, Fields::Any);
    let r = reads(&["let f = |p| p.title; f.call(collections.blog[0])"]);
    assert!(r.fields == Fields::Any || r.fields == names(&["title"]));
}

#[test]
fn closure_stored_then_called_gets_anything() {
    let r = reads(&["let f = |p| `${p}`; collections.blog.map(f)"]);
    assert_eq!(r.fields, Fields::Any);
}

#[test]
fn include_args_flow_into_the_include() {
    let r = reads(&[
        "for p in collections.blog { include(\"card.md\", #{ post: p, n: 1 }) }",
        "`${include.post.title} ${include.n}`",
    ]);
    assert_eq!(r.fields, names(&["title"]));
    let r = reads(&[
        "for p in collections.blog { include(\"card.md\", #{ post: p }) }",
        "`${include.post}`",
    ]);
    assert_eq!(r.fields, Fields::Any);
}

#[test]
fn shadowed_page_is_an_item() {
    let r = reads(&["let s = \"\"; for page in collections.docs { s += page.title; } s"]);
    assert_eq!(r.fields, names(&["title"]));
}

#[test]
fn a_returned_item_is_tracked() {
    let r = reads(&[
        "fn first(c) { for p in c.pages { return p; } () }",
        "let p = first(collections.blog); `${p.title}`",
    ]);
    assert_eq!(r.fields, names(&["title"]));
    let r = reads(&[
        "fn first(c) { for p in c.pages { return p; } () }",
        "let p = first(collections.blog); `${p}`",
    ]);
    assert_eq!(r.fields, Fields::Any);
}

#[test]
fn receivers_are_classified_at_each_read() {
    let r =
        reads(&["let p = collections.blog[0];\npage.title + p.title + data.menu.x + site.title"]);
    let at = |line: usize, column: usize| {
        r.receivers[&ReadSite {
            file: "u0.rhai".into(),
            line,
            column,
        }]
    };
    assert_eq!(at(2, 6), Receiver::Page);
    assert_eq!(at(2, 16), Receiver::Item);
    assert_eq!(at(2, 29), Receiver::Data);
    assert_eq!(at(2, 34), Receiver::Data);
    assert_eq!(at(2, 43), Receiver::Unknown);
}

#[test]
fn a_parse_failure_free_script_without_code_reads_nothing() {
    let r = analyse(&[]);
    assert_eq!(r, Reads::nothing());
}

/// The docs site's theme draws its sidebar, breadcrumb and header from collections. The analysis must name exactly
/// the fields it reads, or every edit to any page would rebuild the whole site.
#[test]
fn docs_theme_navigation_is_precise() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/docs_like/theme");
    let read = |p: &str| std::fs::read_to_string(dir.join(p)).unwrap();
    let modules: Vec<String> = ["nav_data", "page_chrome", "header", "logo", "sandwich"]
        .iter()
        .map(|m| read(&format!("modules/{m}.rhai")))
        .collect();
    let layout = read("layouts/default.html");
    let engine = crate::script::ScriptEngine::new(&dir);
    let mut all = Vec::new();
    for (i, m) in modules.iter().enumerate() {
        all.push(Unit {
            file: format!("m{i}.rhai").into(),
            asts: vec![(engine.parse(m).unwrap(), Span { line: 1, column: 1 })],
        });
    }
    let blocks = crate::blocks::extract_all(&layout, 1).unwrap();
    all.push(Unit {
        file: "default.html".into(),
        asts: blocks
            .blocks
            .iter()
            .map(|b| {
                (
                    engine
                        .parse(&b.source)
                        .unwrap_or_else(|e| panic!("{e}: {}", b.source)),
                    b.span,
                )
            })
            .collect(),
    });
    let r = analyse(&all);
    assert!(r.collections);
    let Fields::Names(fields) = &r.fields else {
        panic!(
            "the docs theme analyses to a wildcard: {:#?}",
            why_any(&all)
        );
    };
    let expected: BTreeSet<String> = ["children", "is_dir", "nav_title", "path", "title", "url"]
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(fields, &expected);
    assert!(!r.presence);
}

#[test]
fn a_function_keeps_its_variables_to_itself() {
    // `p` in `f` is a string; the loop's `p` is an item. Merged, `${p}` would look like a whole item.
    let r = reads(&[
        "fn f(s) { let p = escape(s); `<b>${p}</b>` }",
        "let out = \"\"; for p in collections.blog { out += f(p.title); } out",
    ]);
    assert_eq!(r.fields, names(&["title"]));
}

#[test]
fn a_captured_item_is_an_item_inside_the_closure() {
    let r = reads(&[
        "let me = collections.blog[0]; collections.blog.filter(|x| x.url != me.url).len()",
    ]);
    assert_eq!(r.fields, names(&["url"]));
    let r = reads(&[
        "let me = collections.blog[0]; collections.blog.filter(|x| `${me}` != \"\").len()",
    ]);
    assert_eq!(r.fields, Fields::Any);
}

#[test]
fn a_method_on_this_reads_the_item() {
    let r = reads(&[
        "fn label() { this.title }",
        "let s = \"\"; for p in collections.blog { s += p.label(); } s",
    ]);
    assert_eq!(r.fields, names(&["title"]));
}
