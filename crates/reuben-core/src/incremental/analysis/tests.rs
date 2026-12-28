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
            module: false,
        })
        .collect()
}

fn reads(scripts: &[&str]) -> Reads {
    let units = units(scripts);
    analyse(&units.iter().collect::<Vec<_>>())
}

/// Whether `scripts`, as one paginated page's code, may read `pager.total`.
fn reads_total(scripts: &[&str]) -> bool {
    let units = units(scripts);
    may_read_pager_total(&units.iter().collect::<Vec<_>>())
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
            .receiver
    };
    assert_eq!(at(2, 6), Receiver::Page);
    assert_eq!(at(2, 16), Receiver::Item);
    assert_eq!(at(2, 29), Receiver::Data);
    assert_eq!(at(2, 34), Receiver::Data);
    assert_eq!(at(2, 43), Receiver::Unknown);
}

/// The read at `line` and `column` of `u0.rhai`.
fn read_at(r: &Reads, line: usize, column: usize) -> FieldRead {
    r.receivers[&ReadSite {
        file: "u0.rhai".into(),
        line,
        column,
    }]
        .clone()
}

fn field_read(name: &str, receiver: Receiver, data_file: Option<&str>, write: bool) -> FieldRead {
    FieldRead {
        name: name.to_string(),
        receiver,
        data_file: data_file.map(ToString::to_string),
        write,
    }
}

#[test]
fn a_page_read_names_its_field() {
    let r = reads(&["page.titel"]);
    assert_eq!(
        read_at(&r, 1, 6),
        field_read("titel", Receiver::Page, None, false)
    );
}

#[test]
fn an_item_read_names_its_field() {
    let r = reads(&["for p in collections.blog.pages { p.dat }"]);
    assert_eq!(
        read_at(&r, 1, 37),
        field_read("dat", Receiver::Item, None, false)
    );
}

#[test]
fn data_reads_name_their_data_file() {
    let r = reads(&["data.authors.bob.nmae"]);
    assert_eq!(
        read_at(&r, 1, 6),
        field_read("authors", Receiver::Data, None, false)
    );
    assert_eq!(
        read_at(&r, 1, 14),
        field_read("bob", Receiver::Data, Some("authors"), false)
    );
    assert_eq!(
        read_at(&r, 1, 18),
        field_read("nmae", Receiver::Data, Some("authors"), false)
    );

    let r = reads(&["data[\"authors\"][\"x\"]"]);
    assert_eq!(
        read_at(&r, 1, 6),
        field_read("authors", Receiver::Data, None, false)
    );
    assert_eq!(
        read_at(&r, 1, 17),
        field_read("x", Receiver::Data, Some("authors"), false)
    );
}

#[test]
fn a_data_read_past_a_method_call_is_unknown() {
    let r = reads(&["data.authors.get(\"bob\").nmae"]);
    assert_eq!(read_at(&r, 1, 25).receiver, Receiver::Unknown);
    assert_eq!(read_at(&r, 1, 25).data_file, None);
}

#[test]
fn assignments_are_writes() {
    let r = reads(&["page.extra = 1;\npage.count += 1;\npage.a.b = 2;"]);
    assert_eq!(
        read_at(&r, 1, 6),
        field_read("extra", Receiver::Page, None, true)
    );
    assert_eq!(
        read_at(&r, 2, 6),
        field_read("count", Receiver::Page, None, true)
    );
    // Assigning inside `page.a` changes `a`; `b` is a key of its value, not a page field.
    assert_eq!(
        read_at(&r, 3, 6),
        field_read("a", Receiver::Page, None, true)
    );
    assert_eq!(
        read_at(&r, 3, 8),
        field_read("b", Receiver::Unknown, None, true)
    );
}

#[test]
fn a_data_read_below_an_index_keeps_its_data_file() {
    let r = reads(&["data.posts[0].title"]);
    assert_eq!(
        read_at(&r, 1, 15),
        field_read("title", Receiver::Data, Some("posts"), false)
    );
}

#[test]
fn a_data_read_below_a_variable_key_is_unknown() {
    let r = reads(&["let k = \"a\"; data[k].x"]);
    assert_eq!(
        read_at(&r, 1, 22),
        field_read("x", Receiver::Unknown, None, false)
    );
}

#[test]
fn a_function_parameter_named_like_a_global_is_unknown() {
    let r = reads(&["fn card(data, page) { data.name + page.title }"]);
    assert_eq!(read_at(&r, 1, 28).receiver, Receiver::Unknown);
    assert_eq!(read_at(&r, 1, 40).receiver, Receiver::Unknown);
}

#[test]
fn a_let_named_like_a_global_is_unknown() {
    let r = reads(&["let page = #{a: 1}; let data = #{b: 2}; page.a + data.b"]);
    assert_eq!(read_at(&r, 1, 46).receiver, Receiver::Unknown);
    assert_eq!(read_at(&r, 1, 55).receiver, Receiver::Unknown);
}

#[test]
fn a_for_variable_named_like_a_global_is_unknown() {
    let r = reads(&["for page in [#{a: 1}] { page.a }"]);
    assert_eq!(read_at(&r, 1, 30).receiver, Receiver::Unknown);
}

#[test]
fn a_closure_parameter_named_like_a_global_is_unknown() {
    let r = reads(&["[#{a: 1}].map(|page| page.a)"]);
    assert_eq!(read_at(&r, 1, 27).receiver, Receiver::Unknown);
}

#[test]
fn a_closure_capturing_page_reads_the_page() {
    let r = reads(&["[1].map(|x| page.title)"]);
    assert_eq!(read_at(&r, 1, 18).receiver, Receiver::Page);
    let r = reads(&["[1].map(|x| data.menu)"]);
    assert_eq!(read_at(&r, 1, 18).receiver, Receiver::Data);
}

#[test]
fn a_nested_page_read_is_unknown() {
    let r = reads(&["page.author.name + page[\"author\"][\"name\"]"]);
    assert_eq!(read_at(&r, 1, 6).receiver, Receiver::Page);
    assert_eq!(
        read_at(&r, 1, 13),
        field_read("name", Receiver::Unknown, None, false)
    );
    assert_eq!(read_at(&r, 1, 25).receiver, Receiver::Page);
    assert_eq!(read_at(&r, 1, 35).receiver, Receiver::Unknown);
}

#[test]
fn a_nested_item_read_is_unknown() {
    let r = reads(&["for p in collections.blog.pages { p.meta.x }"]);
    assert_eq!(read_at(&r, 1, 37).receiver, Receiver::Item);
    assert_eq!(
        read_at(&r, 1, 42),
        field_read("x", Receiver::Unknown, None, false)
    );
}

#[test]
fn a_local_map_read_is_unknown() {
    let r = reads(&["let m = #{}; m.x"]);
    assert_eq!(
        read_at(&r, 1, 16),
        field_read("x", Receiver::Unknown, None, false)
    );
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
            module: true,
        });
    }
    let blocks = crate::blocks::extract_all(&layout, 1).unwrap();
    all.push(Unit {
        file: "default.html".into(),
        module: false,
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
    let all: Vec<&Unit> = all.iter().collect();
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

/// Scripts that read a field or a data key in ways an earlier version of the analysis missed. Each must report
/// what it reads: the field `secret` or the data key `secretkey`, or a wildcard.
#[test]
fn reads_found_in_review() {
    let has_secret = |r: &Reads| match &r.fields {
        Fields::Any => true,
        Fields::Names(n) => n.contains("secret"),
    };
    let has_key = |r: &Reads| match &r.data {
        DataReads::Any => true,
        DataReads::Keys(k) => k.contains("secretkey"),
    };
    let fields = [
        // A closure that writes a variable it captured.
        "let out = []; collections.blog.pages.for_each(|| out.push(this)); out[0].secret",
        "let pages = collections.blog.pages; let x = (); pages.map(|p| { x = p; }); x.secret",
        "let x = (); let f = || { x = collections.blog.pages[0]; }; f.call(); x.secret",
        // `this` bound to each element.
        "collections.blog.pages.filter(|| this.secret == 1).len()",
        // A map's own `map` and `filter`.
        "collections.map(|k, c| c.pages[0].secret)",
        "let p = collections.blog[0]; p.filter(|k, v| true).to_json()",
        "let p = collections.blog[0]; p.map(|k, v| v).secret",
        "let p = collections.blog[0]; p.filter(|k| this == 1)",
        // `get` on a map.
        "collections.get(\"blog\").pages[0].secret",
        "collections.blog.tree.get(\"secret\").len()",
        // Whole elements compared.
        "let ps = collections.blog.pages; ps.dedup(); ps.len()",
        "collections.blog.pages.index_of(#{ title: \"A\" })",
        "collections.blog.pages.contains(#{ title: \"A\" })",
        "#{ title: \"A\" } in collections.blog.pages",
        // One value back from the function, not an array.
        "collections.blog.pages.find_map(|p| p).secret",
        // Added to something inside a variable.
        "let a = #{ b: [] }; for p in collections.blog { a.b.push(p); } a.b[0].secret",
        "let a = #{ b: [] }; a.b.append(collections.blog.pages); a.b[0].secret",
        "let a = #{ b: [] }; for p in collections.blog { push(a.b, p); } a.b[0].secret",
        // A top-level constant read from a function.
        "const P = collections.blog.pages[0]; fn f() { global::P.secret } f()",
        // A script function of another arity doesn't stop the native one.
        "fn to_json(a, b) { a } collections.blog[0].to_json()",
    ];
    for script in fields {
        let r = reads(&[script]);
        assert!(has_secret(&r), "{script}: {r:?}");
    }
    let includes = [[
        "fn include(a, b, c) {} for p in collections.blog { include(\"card.md\", #{ post: p }) }",
        "include.post.secret",
    ]];
    for scripts in includes {
        let r = reads(&scripts);
        assert!(has_secret(&r), "{scripts:?}: {r:?}");
    }
    let data = [
        "data.filter(|k, v| v.x == 1).len()",
        "let f = |d| d.secretkey; f.call(data)",
        "let f = || data; f.call().secretkey",
        "fn g(d, x) { d.secretkey } Fn(\"g\").curry(data).call(1)",
        "data.get(\"secretkey\")",
    ];
    for script in data {
        let r = reads(&[script]);
        assert!(has_key(&r), "{script}: {r:?}");
    }
    let r = reads(&[
        "for p in collections.blog { include(\"card.md\", #{ post: p }) }",
        "include.get(\"post\").secret",
    ]);
    assert!(has_secret(&r), "{r:?}");
}

#[test]
fn reads_found_in_the_final_review() {
    // A pointer to a native function passes the item whole.
    let r = reads(&["let f = Fn(\"to_string\"); f.call(collections.blog.pages[0]).len()"]);
    assert_eq!(r.fields, Fields::Any);
    // A module's `get` doesn't stand in for the native `get` in an unqualified call outside the module.
    let engine = crate::script::ScriptEngine::new(Path::new("."));
    let module = Unit {
        file: "util.rhai".into(),
        asts: vec![(
            engine.parse("fn get(k) { k }").unwrap(),
            Span { line: 1, column: 1 },
        )],
        module: true,
    };
    let page = Unit {
        file: "page.md".into(),
        asts: vec![(
            engine
                .parse("let x = collections.blog.pages[0].get(\"title\"); x")
                .unwrap(),
            Span { line: 1, column: 1 },
        )],
        module: false,
    };
    let r = analyse(&[&module, &page]);
    assert_eq!(r.fields, names(&["title"]));
}

/// The dependency results and the receiver of `p.rank` on line 3, column 3 of `script`.
fn merged(script: &str) -> (Fields, bool, Receiver) {
    let r = reads(&[script]);
    let receiver = read_at(&r, 3, 3).receiver;
    (r.fields, r.presence, receiver)
}

#[test]
fn a_read_on_an_item_merged_into_with_plus_assign_is_unknown() {
    let (fields, presence, receiver) =
        merged("let p = collections.blog[0];\np += #{rank: 1};\np.rank");
    assert_eq!((fields, presence), (Fields::Any, false));
    assert_eq!(receiver, Receiver::Unknown);
}

#[test]
fn a_read_on_an_item_merged_into_with_mixin_is_unknown() {
    let (fields, presence, receiver) =
        merged("let p = collections.blog[0];\np.mixin(#{rank: 1});\np.rank");
    assert_eq!((fields, presence), (names(&["rank"]), false));
    assert_eq!(receiver, Receiver::Unknown);
}

#[test]
fn a_read_on_an_item_merged_into_with_fill_with_is_unknown() {
    let (fields, presence, receiver) =
        merged("let p = collections.blog[0];\np.fill_with(#{rank: 1});\np.rank");
    assert_eq!((fields, presence), (names(&["rank"]), false));
    assert_eq!(receiver, Receiver::Unknown);
}

#[test]
fn a_read_on_the_page_merged_into_is_unknown() {
    let r = reads(&["page += #{extra: 1};\npage.extra"]);
    assert_eq!(read_at(&r, 2, 6).receiver, Receiver::Unknown);
    let r = reads(&["page.mixin(#{extra: 1});\npage.extra"]);
    assert_eq!(read_at(&r, 2, 6).receiver, Receiver::Unknown);
}

#[test]
fn a_merge_into_one_variable_leaves_others_known() {
    let r = reads(&["let p = collections.blog[0];\nlet q = p;\nq += #{rank: 1};\np.title"]);
    assert_eq!(read_at(&r, 4, 3).receiver, Receiver::Item);
}

/// The receiver of each read of `name`, in read-site order.
fn receivers_of(r: &Reads, name: &str) -> Vec<Receiver> {
    r.receivers
        .values()
        .filter(|read| read.name == name)
        .map(|read| read.receiver)
        .collect()
}

#[test]
fn a_page_read_guarded_by_in_is_unknown() {
    let r = reads(&["if \"hero\" in page { page.hero } else { page.titel }"]);
    assert_eq!(receivers_of(&r, "hero"), [Receiver::Unknown]);
    assert_eq!(receivers_of(&r, "titel"), [Receiver::Page]);
}

#[test]
fn a_page_read_guarded_by_contains_is_unknown() {
    let r = reads(&["if page.contains(\"hero\") { page.hero }"]);
    assert_eq!(receivers_of(&r, "hero"), [Receiver::Unknown]);
    let r = reads(&["if contains(page, \"hero\") { page.hero }"]);
    assert_eq!(receivers_of(&r, "hero"), [Receiver::Unknown]);
}

#[test]
fn a_page_read_left_of_coalesce_is_unknown() {
    let r = reads(&["page.subtitle ?? page.titel"]);
    assert_eq!(receivers_of(&r, "subtitle"), [Receiver::Unknown]);
    // The fallback is read only when the left side is `()`, so it isn't guarded.
    assert_eq!(receivers_of(&r, "titel"), [Receiver::Page]);
    let r = reads(&["page[\"subtitle\"] ?? \"\""]);
    assert_eq!(receivers_of(&r, "subtitle"), [Receiver::Unknown]);
}

#[test]
fn item_reads_guarded_by_in_contains_or_coalesce_are_unknown() {
    let r = reads(&[
        "for p in collections.blog.pages { if \"hero\" in p { p.hero } }\n\
         for p in collections.blog.pages { if p.contains(\"badge\") { p.badge } }\n\
         for p in collections.blog.pages { p.subtitle ?? \"\" }\n\
         for p in collections.blog.pages { p.titel }",
    ]);
    assert_eq!(receivers_of(&r, "hero"), [Receiver::Unknown]);
    assert_eq!(receivers_of(&r, "badge"), [Receiver::Unknown]);
    assert_eq!(receivers_of(&r, "subtitle"), [Receiver::Unknown]);
    assert_eq!(receivers_of(&r, "titel"), [Receiver::Item]);
    // The guard changes only the warning: each field is still a dependency.
    assert_eq!(r.fields, names(&["badge", "hero", "subtitle", "titel"]));
    assert!(!r.presence);
}

#[test]
fn a_guard_covers_only_its_own_file() {
    let r = reads(&["if \"hero\" in page { 1 }", "page.hero"]);
    assert_eq!(receivers_of(&r, "hero"), [Receiver::Page]);
}

#[test]
fn a_guard_on_another_receiver_does_not_count() {
    let r = reads(&["let p = collections.blog[0]; if \"hero\" in p { page.hero }"]);
    assert_eq!(receivers_of(&r, "hero"), [Receiver::Page]);
    let r = reads(&["if \"hero\" in page { let p = collections.blog[0]; p.hero }"]);
    assert_eq!(receivers_of(&r, "hero"), [Receiver::Item]);
    // `page.extra` holds keys inside a field, not page fields.
    let r = reads(&["if \"hero\" in page.extra { page.hero }"]);
    assert_eq!(receivers_of(&r, "hero"), [Receiver::Page]);
}

#[test]
fn a_data_read_guarded_in_the_same_data_file_is_unknown() {
    let r = reads(&["if \"bob\" in data.authors { data.authors.bob }"]);
    assert_eq!(receivers_of(&r, "bob"), [Receiver::Unknown]);
    let r = reads(&["if data.authors.contains(\"bob\") { data.authors.bob }"]);
    assert_eq!(receivers_of(&r, "bob"), [Receiver::Unknown]);
    // Below `data.<top>` a value may be text or an array, so its `contains` tests no key.
    let r = reads(&["if data.authors[0].contains(\"bio\") { data.authors[0].bio }"]);
    assert_eq!(receivers_of(&r, "bio"), [Receiver::Data]);
    let r = reads(&["if \"authors\" in data { data.authors }"]);
    assert_eq!(receivers_of(&r, "authors"), [Receiver::Unknown]);
    let r = reads(&["if \"bob\" in data.team { data.authors.bob }"]);
    assert_eq!(
        r.receivers
            .values()
            .find(|read| read.name == "bob")
            .cloned(),
        Some(field_read("bob", Receiver::Data, Some("authors"), false))
    );
    // A guarded read is still a dependency on its data file.
    assert_eq!(reads(&["data.menu ?? ()"]).data, keys(&["menu"]));
}

#[test]
fn a_guarded_assignment_is_still_a_write() {
    let r = reads(&["if !(\"badge\" in page) { page.badge = 1; }"]);
    assert_eq!(
        r.receivers
            .values()
            .find(|read| read.name == "badge")
            .cloned(),
        Some(field_read("badge", Receiver::Page, None, true))
    );
}

#[test]
fn a_page_read_followed_by_optional_chaining_is_unknown() {
    let r = reads(&["page.eee?.url ?? \"\""]);
    assert_eq!(receivers_of(&r, "eee"), [Receiver::Unknown]);
    let r = reads(&["page.eee?.url"]);
    assert_eq!(receivers_of(&r, "eee"), [Receiver::Unknown]);
    let r = reads(&["page.eee?[\"url\"]"]);
    assert_eq!(receivers_of(&r, "eee"), [Receiver::Unknown]);
    // Without `?.`, a missing field fails at the next step, so the read is checked.
    let r = reads(&["page.titel.url"]);
    assert_eq!(receivers_of(&r, "titel"), [Receiver::Page]);
}

#[test]
fn an_item_read_followed_by_optional_chaining_is_unknown() {
    let r = reads(&["for p in collections.blog.pages { p.eee?.x }"]);
    assert_eq!(receivers_of(&r, "eee"), [Receiver::Unknown]);
    // The guard changes only the warning.
    assert_eq!(r.fields, names(&["eee"]));
}

#[test]
fn a_data_read_followed_by_optional_chaining_is_unknown() {
    let r = reads(&["data.site?.fff ?? \"\""]);
    assert_eq!(receivers_of(&r, "site"), [Receiver::Unknown]);
    assert_eq!(r.data, keys(&["site"]));
}

#[test]
fn contains_on_a_value_inside_a_data_file_guards_nothing() {
    let r = reads(&["if data.release.version.contains(\"beta\") { data.release.beta }"]);
    assert_eq!(
        r.receivers
            .values()
            .find(|read| read.name == "beta")
            .cloned(),
        Some(field_read("beta", Receiver::Data, Some("release"), false))
    );
    let r = reads(&["if \"beta\" in data.release.version { data.release.beta }"]);
    assert_eq!(receivers_of(&r, "beta"), [Receiver::Data]);
}

#[test]
fn item_is_a_root_that_records_no_reads() {
    let r = reads(&["`${item.role} ${item[\"name\"]} ${item} ${item.len()}`"]);
    assert!(!r.collections);
    assert_eq!(r.fields, names(&[]));
    assert!(!r.presence);
    assert_eq!(r.data, keys(&[]));
    assert!(!r.item_key);
    // The fields of a generated page's item come from its source, not from any page, so no read of one is checked.
    assert_eq!(read_at(&r, 1, 9).receiver, Receiver::Unknown);
}

#[test]
fn pager_is_a_root_that_records_no_reads() {
    let r = reads(&["`${pager.number} ${pager.items[0].title} ${pager[\"urls\"]}`"]);
    assert!(!r.collections);
    assert_eq!(r.fields, names(&[]));
    assert!(!r.presence);
    assert_eq!(r.data, keys(&[]));
    assert!(!r.item_key);
    // A paginated page's items are read through its pager, not through `collections`, so no read of one is checked.
    assert_eq!(read_at(&r, 1, 35).receiver, Receiver::Unknown);
}

#[test]
fn only_pager_fields_named_other_than_total_leave_the_total_unread() {
    for script in [
        "`${pager.number} ${pager.items[0].title} ${pager[\"urls\"]} ${pager.items.len()}`",
        "pager?.last",
        "for p in pager.items { p.total }",
        "item.total + page.title",
    ] {
        assert!(!reads_total(&[script]), "{script}");
    }
    for script in [
        "pager.total",
        "pager?.total",
        "pager[\"total\"]",
        "let p = pager; p.count",
        "`${pager}`",
        "pager.keys()",
        "let k = \"count\"; pager[k]",
        "fn f(p) { p.count } f(pager)",
        "#{ p: pager }",
        "\"total\" in pager",
        "fn f() { pager.total } f()",
        "let f = || pager.count; f.call()",
    ] {
        assert!(reads_total(&[script]), "{script}");
        assert!(
            !reads(&[script]).pager_total,
            "{script}: only asked of a paginated page"
        );
    }
    assert!(reads_total(&["1", "pager.total"]), "any unit of the page");
    assert!(Reads::everything().pager_total);
    assert!(!Reads::nothing().pager_total);
}

#[test]
fn naming_item_key_makes_a_reader_of_it() {
    assert!(reads(&["item_key"]).item_key);
    assert!(reads(&["fn f(k) { k } `${f(item_key)}`"]).item_key);
    assert!(reads(&["item_key.to_upper()"]).item_key);
    assert!(reads(&["fn f() { global::item_key } f()"]).item_key);
    assert!(!reads(&["item.role + page.title"]).item_key);
    assert!(Reads::everything().item_key);
    assert!(!Reads::nothing().item_key);
}
