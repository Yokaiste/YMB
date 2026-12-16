use std::collections::{BTreeMap, HashSet};

use serde_json::json;

use crate::{
    Diagnostic, generated, hash, i18n, localisation, ndf, parallel, paths, protocol, templates,
    text, values,
};

#[test]
fn i18n_formats_and_falls_back_cleanly() {
    assert_eq!(i18n::locale(), "en");
    assert!(i18n::LOCALES.contains(&"en"));
    assert_eq!(
        t!(ndf_block_not_found, name = "Unit_A"),
        "Block 'Unit_A' was not found."
    );
    assert_eq!(
        t!(templates_unterminated),
        "Unterminated template expression '${...}'."
    );
    assert_eq!(
        i18n::format(i18n::Key::templates_unterminated, &[("x", &"ignored")]),
        "Unterminated template expression '${...}'."
    );
}

#[test]
fn diagnostic_utf16_locations_and_grouping() {
    let src = "Alpha\r\n'\u{1f600}é' = ]";
    let err = Diagnostic::new("ParserError", "Invalid value", "Fix")
        .at("sample.ndf")
        .located(src, src.find(']').unwrap());
    assert_eq!(
        (err.line, err.column, err.offset),
        (Some(2), Some(9), Some(15))
    );
    assert!(
        err.to_string()
            .starts_with("sample.ndf:2:9: [E14] ParserError:")
    );
    let grouped = Diagnostic::group(vec![*err.clone(), *err]).unwrap();
    assert_eq!(grouped.related.len(), 2);

    // Control characters are sanitized, long lines window around the error, and
    // path-less diagnostics still display their line and column.
    let long = format!("{}\x1b{}]", "a".repeat(250), "b".repeat(20));
    let wide = Diagnostic::new("ParserError", "Bad", "Fix").located(&long, long.find(']').unwrap());
    assert!(
        wide.to_string()
            .starts_with("line 1:272: [E14] ParserError:")
    );
    let excerpt = wide.context["excerpt"].as_str().unwrap();
    assert!(!excerpt.contains('\x1b'));
    assert!(excerpt.contains("..."));
    assert!(excerpt.contains(']'));
}

#[test]
fn paths_security_atomic_writes_swap_and_native_file_lock() {
    let dir = tempfile::tempdir().unwrap();
    for bad in [
        "",
        ".",
        "../x",
        "C:x",
        "//s/a",
        "a/NUL.txt",
        "a/CONIN$",
        "a/COM¹.ndf",
        "a/x.",
        "GameData",
    ] {
        assert!(paths::game_relative(bad).is_err(), "{bad}");
    }
    assert_eq!(
        paths::game_relative("GameData/a/../Units.ndf").unwrap(),
        "GameData/Units.ndf"
    );
    assert_eq!(paths::key(r"c:\Mod\A.txt/"), paths::key("C:/mod/a.TXT"));
    assert_ne!(paths::key("ß.txt"), paths::key("ss.txt"));
    assert_eq!(
        paths::display(r"\\?\C:\Mods\雪\file.ndf"),
        "C:/Mods/雪/file.ndf"
    );

    let target = dir.path().join("target.bin");
    paths::write_atomic(&target, b"keep").unwrap();
    assert_eq!(paths::read_limited(&target, 4).unwrap(), b"keep");
    assert_eq!(
        paths::read_limited(&target, 3).unwrap_err().code.as_deref(),
        Some("E9")
    );

    // Atomic directory swap
    let a = dir.path().join("live");
    let b = dir.path().join("staged");
    let bak = dir.path().join("bak");
    paths::write_atomic(&a.join("f.txt"), b"old").unwrap();
    paths::write_atomic(&b.join("f.txt"), b"new").unwrap();
    paths::atomic_swap_dir(&a, &b, &bak).unwrap();
    assert_eq!(std::fs::read(a.join("f.txt")).unwrap(), b"new");
    assert!(!bak.exists());

    // Native FileLock blocks concurrent acquisition, exposes owner PID on Windows, and releases on drop
    let lock_path = dir.path().join("ops.lock");
    let lock = paths::FileLock::try_acquire(&lock_path, "1234").unwrap();
    let busy = paths::FileLock::try_acquire(&lock_path, "5678")
        .err()
        .unwrap();
    assert_eq!(busy.code.as_deref(), Some("E1"));
    assert!(
        busy.reason.contains("1234"),
        "expected owner PID in: {}",
        busy.reason
    );
    drop(lock);
    assert!(paths::FileLock::try_acquire(&lock_path, "5678").is_ok());
}

#[test]
fn text_diff_merge_and_generated_regions_enforce_ownership() {
    let base = "A\nB\nC\n";
    let b = text::DiffBudget::default();
    assert_eq!(
        text::merge(base, &["X\nB\nC\n", "A\nB\nY\n"], b).unwrap(),
        "X\nB\nY\n"
    );
    assert!(text::merge(base, &["X\nB\nC\n", "Y\nB\nC\n"], b).is_err());
    assert_eq!(
        text::merge(base, &["A\nX\nB\nC\n", "A\nX\nY\nB\nC\n"], b).unwrap(),
        "A\nX\nY\nB\nC\n"
    );
    let tight = text::DiffBudget {
        max_work: 1,
        max_side_bytes: 10_000,
        max_combined_bytes: 20_000,
    };
    assert!(text::changes("a\nb\n", "x\ny\n", tight).is_err());
    assert!(text::changes("a\n", &format!("{}a\n", "x\n".repeat(200)), tight).is_ok());

    let ra = generated::render("a", &["A is 1".into()], None, Some("owner-a")).unwrap();
    let rb = generated::render("b", &["B is 1".into()], None, Some("owner-b")).unwrap();
    let doc = format!("Header is 0\n{ra}{rb}");
    let ra2 = generated::render("a", &["A is 2".into()], None, Some("owner-a")).unwrap();
    let next = generated::upsert(&doc, &ra2, "a").unwrap();
    assert!(
        generated::merge(&doc, &doc, &next, &["owner-a".into()], b)
            .unwrap()
            .is_some()
    );
    assert!(generated::merge(&doc, &doc, &next, &["owner-b".into()], b).is_err());
    // Hijack attempt with forged Source: owner-b must fail
    let forged = generated::render("a", &["A is 9".into()], None, Some("owner-b")).unwrap();
    let hijacked = generated::upsert(&doc, &forged, "a").unwrap();
    assert!(generated::merge(&doc, &doc, &hijacked, &["owner-b".into()], b).is_err());
}

#[test]
fn text_edits_stream_unicode_lines_and_reject_invalid_ranges() {
    let input = "雪\r\nb\nc\nlast";
    let edit = |start, end| text::TextEdit {
        start,
        end,
        replacement: "x\n".into(),
    };
    assert_eq!(
        text::apply(input, &[edit(1, 3), edit(3, 3)]).unwrap(),
        "雪\r\nx\nx\nlast"
    );
    for edits in [
        vec![edit(4, 5)],
        vec![edit(5, 5)],
        vec![edit(3, 2)],
        vec![edit(1, 3), edit(2, 4)],
    ] {
        assert!(text::apply(input, &edits).is_err());
    }
    assert!(text::merge("", &["abc", "abcd"], text::DiffBudget::default()).is_err());
}

#[test]
fn insertions_keep_bom_and_multiple_generated_regions_in_source_order() {
    let base = "\u{feff}A is 1\nB is 2\n";
    let mut doc = ndf::Document::new(base).unwrap();
    doc.insert("First is 0".into(), 0).unwrap();
    assert_eq!(doc.render(), "\u{feff}First is 0\n\nA is 1\nB is 2\n");
    let render = |id: &str| generated::render(id, &[format!("{id} is 1")], None, None).unwrap();
    let (x, y, z) = (render("X"), render("Y"), render("Z"));
    let incoming = format!("\u{feff}{z}A is 1\n{y}{x}B is 2\n");
    let owners = vec!["X".into(), "Y".into(), "Z".into()];
    assert_eq!(generated::strip(&incoming).unwrap(), base);
    assert_eq!(
        generated::merge(base, base, &incoming, &owners, text::DiffBudget::default()).unwrap(),
        Some(incoming)
    );
}

#[test]
fn localisation_dictionary_roundtrip_and_existing_updates() {
    let src = "\u{feff}\"TOKEN\";\"REFTEXT\"\r\n\"YSM\";\"Old\"\r\n\"YSMTIT\";\"Old\"\r\n\"YSMMT\";\"Old\"\r\n\"KEEP\";\"Same\"\r\n";
    let mut dict = localisation::Dictionary::parse(src);
    dict.merge_csv(
        "\"TOKEN\";\"REFTEXT\"\n\"${modTag}_X\";\"Line 1\\n\"\"Q\"\"\"\n",
        Some("YSM"),
    )
    .unwrap();
    let rendered = dict.render();
    assert!(rendered.starts_with('\u{feff}'));
    assert!(rendered.contains("\"YSM_X\";\"Line 1\\n\"\"Q\"\"\""));
    dict.remove(&HashSet::from(["YSM_X".into()]));
    assert!(!dict.contains("YSM_X"));

    let reps = BTreeMap::from([
        ("YSM".into(), "WTO".into()),
        ("YSMTIT".into(), "WTO".into()),
        ("YSMMT".into(), "Sub".into()),
    ]);
    let groups = vec![vec!["YSMTIT".into(), "YSMMT".into()]];
    let updated = localisation::Dictionary::update_existing(src, &reps, &groups)
        .unwrap()
        .unwrap();
    assert!(updated.contains("\"YSMMT\";\"Sub\"\r\n"));
    assert!(
        localisation::Dictionary::update_existing(&updated, &reps, &groups)
            .unwrap()
            .is_none()
    );
    let broken = src.replace("\"YSMMT\"", "\"OTHER\"");
    assert!(localisation::Dictionary::update_existing(&broken, &reps, &groups).is_err());
    assert!(localisation::validate_token("TOO_LONG_TOKEN").is_err());
}

#[test]
fn templates_expressions_helpers_and_cycles() {
    let vars = json!({
        "a": 2,
        "b": "${a * 3}",
        "items": [{"id": "x"}, {"id": "y"}],
        "config": {"keep": "${missing}"}
    });
    assert_eq!(
        templates::resolve(&json!("${b + 1}"), &vars).unwrap(),
        json!(7)
    );
    assert_eq!(
        templates::resolve(&json!("${join(pluck(items, 'id'), '-')}"), &vars).unwrap(),
        json!("x-y")
    );
    assert_eq!(
        templates::resolve(&json!("${decimal(2)}"), &vars).unwrap(),
        json!("2.0")
    );
    assert_eq!(
        templates::resolve(&json!("${cartesian(['A'], 2, '{left}_{right}')}"), &vars).unwrap(),
        json!(["A_0", "A_1"])
    );
    assert_eq!(
        templates::resolve(&json!("${sum(range(1, 5))}"), &vars).unwrap(),
        json!(10)
    );
    assert_eq!(
        templates::resolve(&json!("${config.keep}"), &vars).unwrap(),
        json!("${missing}")
    );
    let cyc = json!({"x": "${y}", "y": "${x}"});
    assert!(templates::resolve(&json!("${x}"), &cyc).is_err());
}

#[test]
fn cartesian_borrows_inputs_and_bounds_nonempty_expansions() {
    let vars = json!({"items": ["{right}", "雪"]});
    let mut resolver = templates::Resolver::new(&vars);
    assert_eq!(
        resolver
            .expression(
                "cartesian(items, 2, '{x}{left}::{right}-{leftIndex}{rightIndex}/{index}!')"
            )
            .unwrap(),
        json!([
            "{x}{right}::0-00/0!",
            "{x}{right}::1-01/1!",
            "{x}雪::0-10/2!",
            "{x}雪::1-11/3!"
        ])
    );
    assert_eq!(
        resolver.expression("cartesian(100000000, [])").unwrap(),
        json!([])
    );
    assert!(resolver.expression("cartesian([], -1)").is_err());
    assert_eq!(
        resolver
            .expression("cartesian(100000000, 2)")
            .unwrap_err()
            .code
            .as_deref(),
        Some("E28")
    );
}

#[test]
fn bulk_edits_target_typed_fields_and_map_pairs_without_touching_unrelated_tuples() {
    let source = r#"Root is T meta (Count = 8) (
        Count: int = 1
        Label = 'Count = 8'
        Child = Nested(Count = 2)
        Flags = [1, 2]
        Pairs = [(Key, 3), (Key, 4, 5)]
        Colors = MAP [("Label", MAP [(Key, 6,)]),]
        Tuple = (Key, 7)
    )"#;
    let edits = serde_json::from_value::<Vec<ndf::ops::BulkEdit>>(json!([
        {"field": "Count", "multiply": 2},
        {"mapEntry": "Key", "multiply": 3},
        {"list": "Flags", "setEntry": {"index": -1, "value": {"$raw": "2.0"}}},
        {"list": "Flags", "setEntry": {"index": 0, "value": 5}}
    ]))
    .unwrap();
    let (out, changed, already) = ndf::patch::apply_bulk_edits(source, &edits).unwrap();
    assert_eq!((changed, already), (6, 0));
    assert_eq!(
        out,
        source
            .replace("int = 1", "int = 2")
            .replace("Count = 2", "Count = 4")
            .replace("Flags = [1, 2]", "Flags = [5, 2.0]")
            .replace("(Key, 3)", "(Key, 9)")
            .replace("(Key, 6,)", "(Key, 18,)")
    );
    ndf::validate(&out).unwrap();
}

#[test]
fn ndf_selectors_preserve_occurrences_predicates_and_diagnostics() {
    use ndf::read::{entries, entries_of_type, path_range, select_block, select_entry};

    let source = "[T(Inner = S(Value = 1)), 7, T(Inner = S(Value = 2)), U()]";
    let all = entries(source).unwrap();
    assert_eq!(entries_of_type(source, "T").unwrap().len(), 2);
    for selector in [
        "[2]",
        "[index: 2]",
        "[type:T#1]",
        "[object:T#1]",
        "[Inner.Value=2]",
    ] {
        let found = select_entry(source, selector).unwrap();
        assert_eq!(found.span, all[2].span, "{selector}");
        assert_eq!(found.separator_end, all[2].separator_end);
    }
    assert_eq!(
        &source[path_range(source, "[type:T#1].Inner.Value").unwrap()],
        "2"
    );
    for (selector, code) in [("[T]", "E17"), ("[T#2]", "E16"), ("[9]", "E16")] {
        assert_eq!(
            select_entry(source, selector).unwrap_err().code.as_deref(),
            Some(code)
        );
    }
    assert!(select_entry("[1, 2 3]", "[0]").is_err());
    let blocks = ndf::scan("A is T()\nB is T()").unwrap();
    assert_eq!(select_block(&blocks, "B").unwrap().name, Some("B"));
    assert_eq!(
        select_block(&blocks, "@type:T")
            .unwrap_err()
            .code
            .as_deref(),
        Some("E17")
    );
    assert_eq!(
        path_range("T(A = 1 A = 2)", "A")
            .unwrap_err()
            .code
            .as_deref(),
        Some("E17")
    );
}

#[test]
fn strict_bulk_distinguishes_satisfied_list_edits_from_missing_targets() {
    let operations = ndf::ops::expand(
        &[json!({
            "op": "bulk", "strictNoChange": true, "allowAlreadySatisfied": true,
            "match": {"conditions": [{"on": "type", "is": "equals", "value": "T"}]},
            "edits": [
                {"list": "Items", "setEntry": {"index": 0, "value": 1}},
                {"list": "Items", "insert": {"value": 2}}
            ]
        })],
        &json!({}),
    )
    .unwrap();
    let apply = |src| ndf::patch::apply(src, &operations, &ndf::ops::Identity::default());
    let source = "A is T(Items = [1, 2])";
    let result = apply(source).unwrap();
    assert_eq!(source, result.text);
    assert_eq!(result.notices.len(), 2);
    assert!(result.notices.iter().all(|n| n.already_satisfied));
    assert!(apply(&format!("{source}\nB is T()")).is_err());
}

#[test]
fn cloning_preserves_modifiers_and_reidentifies_whitespace_variants() {
    let guid = "GUID:{12345678-abcd-abcd-abcd-123456789abc}";
    let source =
        format!("Root is T(Children = [private /* vat */ vat is Item(DescriptorId = {guid})])");
    let clone = |src| ndf::patch::clone_block(src, "Copy", "ns").unwrap();
    let out = clone(&source);
    assert_eq!(out, clone(&source.replace("GUID:", "GUID  : ")));
    assert!(!out.contains(guid));
    assert!(out.contains("private /* vat */ Copy_vat is Item"));
    ndf::validate(&out).unwrap();
}

#[test]
fn ndf_parse_patch_bulk_strict_and_sdk_helpers() {
    let src = "\
export Unit_A is TEntityDescriptor
(
    DescriptorId = GUID:{11111111-2222-3333-4444-555555555555}
    MaxSpeed = 10.5
    TagSet = ['Ground', 'Tank']
    Vision = MAP [(EVision/Std, 100), (EVision/Air, 200)]
    ModulesDescriptors = [TMod(Inner is TSub(DescriptorId = GUID:{aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee} Val = 1))]
)
export Unit_B is TEntityDescriptor
(
    DescriptorId = GUID:{66666666-7777-8888-9999-000000000000}
    MaxSpeed = 20
    TagSet = ['Air']
)
";
    ndf::validate(src).unwrap();
    let ops = ndf::ops::expand(
        &[
            json!({
                "op": "copy",
                "selector": {"kind": "object", "by": "name", "value": "Unit_A"},
                "destination": {"name": "Unit_Clone"},
                "reidentify": true
            }),
            json!({
                "op": "modify",
                "selector": {"kind": "field", "by": "path", "value": "Unit_Clone.MaxSpeed"},
                "value": 99
            }),
            json!({
                "op": "bulk",
                "match": {"conditions": [{"on": "field", "field": "TagSet", "is": "hasEntry", "value": "Tank"}]},
                "edits": [
                    {"field": "MaxSpeed", "multiply": 2.0, "minChanges": 1},
                    {"mapEntry": "EVision/Std", "multiply": 1.5, "minChanges": 1},
                    {"list": "TagSet", "insert": {"value": {"$string": "Elite"}}}
                ]
            }),
        ],
        &json!({}),
    )
    .unwrap();
    let id = ndf::ops::Identity {
        mod_id: "m".into(),
        mod_name: "M".into(),
        patch_id: "p".into(),
        path: "GameData/U.ndf".into(),
        ..Default::default()
    };
    let patched = ndf::patch::apply(src, &ops, &id).unwrap();
    assert!(patched.text.contains("Unit_Clone is TEntityDescriptor"));
    assert!(patched.text.contains("MaxSpeed = 21.0"));
    assert!(patched.text.contains("(EVision/Std, 150)"));
    assert!(patched.text.contains("'Elite'"));

    // Strict bulk fails on unreached alternative (E18) and passes when alreadySatisfied allowed
    let strict_ops = ndf::ops::expand(
        &[json!({
            "op": "bulk",
            "strictNoChange": true,
            "match": {"conditions": [{"on": "name", "is": "equals", "value": ["Unit_B", "Missing_Unit"]}]},
            "edits": [{"field": "MaxSpeed", "set": 30}]
        })],
        &json!({}),
    )
    .unwrap();
    assert_eq!(
        ndf::patch::apply(src, &strict_ops, &id)
            .unwrap_err()
            .code
            .as_deref(),
        Some("E18")
    );
}

#[test]
fn ndf_regression_edge_cases_and_bulk_exclude() {
    // 1. Lexer errors (E34/E35/E36), multi-byte escaped string, and bare A/B-1 tokenization
    assert_eq!(
        ndf::Lexer::new("雪", 1)
            .next_token()
            .unwrap_err()
            .code
            .as_deref(),
        Some("E34")
    );
    assert_eq!(
        ndf::validate("/* unclosed").unwrap_err().code.as_deref(),
        Some("E35")
    );
    assert_eq!(
        ndf::validate("A is 'unclosed").unwrap_err().code.as_deref(),
        Some("E36")
    );
    ndf::validate("A is T(Label = 'x\\雪' Expr = EVision/Std-1)").unwrap();

    // 2. `unnamed` inside collections & `Entry.type_name` skipping modifiers/names
    let coll = "[export Named is TMod(V = 1), private unnamed TMod(V = 2)]";
    ndf::validate(&format!("Root is T(Items = {coll})")).unwrap();
    let ents = ndf::read::entries(coll).unwrap();
    assert_eq!(ents[0].type_name, Some("TMod"));
    assert_eq!(ents[1].type_name, Some("TMod"));
    assert_eq!(ndf::read::entries_of_type(coll, "TMod").unwrap().len(), 2);
    assert_eq!(
        ndf::read::select_entry(coll, "[type:TMod#0]").unwrap().span,
        ents[0].span
    );
    assert_eq!(
        ndf::read::select_entry(coll, "[V ~ = 2]").unwrap().span,
        ents[1].span
    );
    assert!(ndf::read::select_entry(coll, "[(TMod]").is_err());

    // 3. `first_body` on bare typed-field body
    assert!(ndf::read::first_body("(Count: int = 1)").unwrap().is_some());

    // 4. Nested objects & MAPs inside `meta(...)` must never leak into bulk edits
    let meta_src = "Root is T meta (Sub = Inner(Count = 1) Colors = MAP [(Key, 2)]) (Count = 3 Colors = MAP [(Key, 4)])";
    let edits: Vec<ndf::ops::BulkEdit> = serde_json::from_value(json!([
        {"field": "Count", "multiply": 10},
        {"mapEntry": "Key", "multiply": 10}
    ]))
    .unwrap();
    let (out, changed, _) = ndf::patch::apply_bulk_edits(meta_src, &edits).unwrap();
    assert_eq!(changed, 2);
    assert!(out.contains("meta (Sub = Inner(Count = 1) Colors = MAP [(Key, 2)])"));
    assert!(out.contains("(Count = 30 Colors = MAP [(Key, 40)])"));

    // 5. `BulkMatch.exclude` with `mode: any`, plus `removeEntry` + `allowAlreadySatisfied`
    let bulk_src = "Ammo_Direct is TAmmunitionDescriptor(TagSet = ['A'] Damage = 0.50)\n\
                    Ammo_Direct_HE is TAmmunitionDescriptor(TagSet = ['A'] Damage = 0.50)\n\
                    Ammo_YS_Direct is TAmmunitionDescriptor(TagSet = ['A'] Damage = 0.25)\n";
    let ops = ndf::ops::expand(
        &[json!({
            "op": "bulk",
            "strictNoChange": true,
            "allowAlreadySatisfied": true,
            "match": {
                "mode": "any",
                "conditions": [
                    {"on": "name", "is": "endsWith", "value": "Direct"},
                    {"on": "name", "is": "contains", "value": "_Direct_"}
                ],
                "exclude": [
                    {"on": "name", "is": "contains", "value": "_YS_"}
                ]
            },
            "edits": [
                {"field": "Damage", "multiply": 0.5},
                {"list": "TagSet", "removeEntry": "'Absent'"}
            ]
        })],
        &json!({}),
    )
    .unwrap();
    let res = ndf::patch::apply(bulk_src, &ops, &ndf::ops::Identity::default()).unwrap();
    // 0.50 * 0.5 = 0.25 (2 decimals -> 0.25), while Ammo_YS_Direct is excluded and untouched
    assert!(
        res.text
            .contains("Ammo_Direct is TAmmunitionDescriptor(TagSet = ['A'] Damage = 0.25)")
    );
    assert!(
        res.text
            .contains("Ammo_YS_Direct is TAmmunitionDescriptor(TagSet = ['A'] Damage = 0.25)")
    );
    assert!(res.notices.iter().any(|n| n.already_satisfied));

    // Dyadic half-away-from-zero midpoint rounding (0.5 * 0.5 = 0.25 -> 0.3 at 1 decimal)
    let round_edit: Vec<ndf::ops::BulkEdit> =
        serde_json::from_value(json!([{"field": "V", "multiply": 0.5}])).unwrap();
    let (rounded, _, _) = ndf::patch::apply_bulk_edits("A is T(V = 0.5)", &round_edit).unwrap();
    assert_eq!(rounded, "A is T(V = 0.3)");

    // 6. Validation guards: Copy destination identifier & anchor rejected on start/end
    assert!(
        ndf::ops::Operation::from_value(json!({
            "op": "copy",
            "selector": {"kind": "object", "by": "name", "value": "A"},
            "destination": {"name": "Bad Name!"}
        }))
        .is_err()
    );
    assert!(
        ndf::ops::Operation::from_value(json!({
            "op": "add",
            "value": "B is T()",
            "position": {"mode": "end", "anchor": "A"}
        }))
        .is_err()
    );

    // 7. `insert_collection` after-anchor formatting, empty start, semantic dedup & field marker
    let list = "[\n    'A',\n    'B',\n]";
    let after = ndf::patch::insert_collection(
        list,
        "'X'",
        Some(&ndf::ops::Position {
            mode: "after".into(),
            anchor: Some("'A'".into()),
        }),
    )
    .unwrap();
    assert_eq!(after, "[\n    'A',\n    'X',\n    'B',\n]");
    assert_eq!(
        ndf::patch::insert_collection("['Tank']", "\"Tank\"", None).unwrap(),
        "['Tank']"
    );
    let mod_ops = ndf::ops::expand(
        &[json!({
            "op": "modify",
            "selector": {"kind": "field", "by": "path", "value": "A.V"},
            "value": 2
        })],
        &json!({}),
    )
    .unwrap();
    let mod_out = ndf::patch::apply(
        "A is T(\n    V = 1\n    W = 3\n)\n",
        &mod_ops,
        &ndf::ops::Identity::default(),
    )
    .unwrap();
    assert!(!mod_out.text.contains("\n\n    W = 3"));
}

#[test]
fn templates_paths_text_and_parallel_regression_invariants() {
    // 1. Templates: reject `\u+041`, keep `true` literal consistent, bound `merge` depth
    let vars = json!({"true": 99});
    assert_eq!(
        templates::resolve(&json!("${true}"), &vars).unwrap(),
        json!(true)
    );
    assert_eq!(
        templates::resolve(&json!("${(true)}"), &vars).unwrap(),
        json!(true)
    );
    assert!(templates::resolve(&json!("${'\\u+041'}"), &json!({})).is_err());
    let mut deep = json!(1);
    let mut overlay = json!(2);
    for _ in 0..160 {
        deep = json!({"k": deep});
        overlay = json!({"k": overlay});
    }
    templates::merge(&mut deep, &overlay);

    // 2. Text: blank line in `generated::render` title keeps `Source:`, BOM preserved on merge
    let blk = generated::render(
        "r1",
        &["X is 1".into()],
        Some("Title\n\nSub"),
        Some("owner-1"),
    )
    .unwrap();
    let parsed = generated::regions(&blk).unwrap();
    assert_eq!(parsed[0].source_path, Some("owner-1"));
    let base = "\u{feff}A is 1\nB is 2\n";
    let current = "\u{feff}A is 1\nB is 9\n";
    let incoming = format!("\u{feff}{blk}A is 1\nB is 2\n");
    let merged = generated::merge(
        base,
        current,
        &incoming,
        &["owner-1".into()],
        text::DiffBudget::default(),
    )
    .unwrap()
    .unwrap();
    assert!(merged.starts_with("\u{feff}// YMB GENERATED BLOCK START | r1\n"));
    assert!(merged.ends_with("A is 1\nB is 9\n"));

    // 3. Localisation: reject padded token, preserve no-trailing-newline, O(k) remove index
    assert!(localisation::validate_token(" ABC ").is_err());
    let mut dict = localisation::Dictionary::parse("\"TOKEN\";\"REFTEXT\"\n\"A\";\"1\"");
    dict.upsert("B", "2");
    assert_eq!(
        dict.render(),
        "\"TOKEN\";\"REFTEXT\"\n\"A\";\"1\"\n\"B\";\"2\""
    );
    dict.remove(&HashSet::from(["A".into()]));
    assert!(!dict.contains("A"));
    assert!(dict.contains("B"));

    // 4. Paths: copy_tree overlap/excluded, remove_tree root refusal, atomic_swap_dir rollback
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    let dst = src.join("out");
    paths::write_atomic(&src.join("a.txt"), b"hi").unwrap();
    assert!(paths::copy_tree(&src, &dst).is_err());
    paths::copy_tree_filtered_volatile(&src, &dst, &["out"]).unwrap();
    assert_eq!(std::fs::read(dst.join("a.txt")).unwrap(), b"hi");
    assert!(paths::remove_tree(dir.path(), dir.path()).is_err());
    let live = dir.path().join("live");
    let bak = dir.path().join("bak");
    paths::write_atomic(&live.join("keep.txt"), b"ok").unwrap();
    paths::write_atomic(&bak, b"stale-file").unwrap();
    assert!(paths::atomic_swap_dir(&live, &dir.path().join("missing"), &bak).is_err());
    assert_eq!(std::fs::read(live.join("keep.txt")).unwrap(), b"ok");

    // 5. Parallel: empty input, item > memory budget, and panic propagation without deadlock
    assert!(
        parallel::map::<i32, i32, usize>(&[], parallel::Limits::default(), |_| 1, |x| *x)
            .is_empty()
    );
    let big = parallel::map(
        &[1, 2, 3],
        parallel::Limits {
            threads: 2,
            memory_bytes: 16,
        },
        |_| parallel::Cost {
            memory_bytes: 1024,
            work_bytes: 512 << 10,
        },
        |n| n + 1,
    );
    assert_eq!(big, [2, 3, 4]);
    let panicked = std::panic::catch_unwind(|| {
        parallel::map(
            &[1, 2, 3, 4],
            parallel::Limits {
                threads: 2,
                memory_bytes: 1 << 20,
            },
            |_| parallel::Cost {
                memory_bytes: 64 << 10,
                work_bytes: 512 << 10,
            },
            |&n| {
                assert!(n != 2, "boom");
                n
            },
        )
    });
    assert!(panicked.is_err());

    // 6. Protocol: reject zero-length and oversized frames
    assert!(protocol::read_frame::<protocol::PluginMessage>(&mut &[0u8; 4][..]).is_err());
    let huge = ((protocol::MAX_FRAME_BYTES as u32) + 1).to_le_bytes();
    assert!(protocol::read_frame::<protocol::PluginMessage>(&mut &huge[..]).is_err());
}

#[test]
fn protocol_parallel_cache_and_values() {
    let msg = protocol::PluginMessage::Ready {
        protocol: crate::metadata::PLUGIN_VERSION,
        requires: "^3".into(),
    };
    let mut buf = Vec::new();
    protocol::write_frame(&mut buf, &msg).unwrap();
    let back: protocol::PluginMessage = protocol::read_frame(&mut buf.as_slice()).unwrap();
    assert!(matches!(back, protocol::PluginMessage::Ready { .. }));
    assert!(protocol::check_protocol(crate::metadata::PLUGIN_VERSION + 1).is_err());

    let out = parallel::map(
        &[1, 2, 3, 4],
        parallel::Limits {
            threads: 2,
            memory_bytes: 1 << 20,
        },
        |_| parallel::Cost {
            memory_bytes: 64 << 10,
            work_bytes: 512 << 10,
        },
        |n| n * 10,
    );
    assert_eq!(out, [10, 20, 30, 40]);

    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("c.json");
    assert!(crate::context::write_cache_json(&p, &vec!["x"; 50], 10).is_err());
    let (bytes, digest) = crate::context::write_cache_json(&p, &vec!["x"; 5], 1024).unwrap();
    assert_eq!(digest, hash(std::fs::read(&p).unwrap()));
    assert!(bytes > 0);

    assert_eq!(values::positive_integer(&json!("42"), "n").unwrap(), 42);
    assert!(values::positive_integer(&json!(0), "n").is_err());

    let nested = json!({
        "mod": {"version": "2.9.1", "folder": "YSM"},
        "items": [{"id": "a"}, {"id": "b"}]
    });
    assert_eq!(
        crate::context::value_at_path::<String>(&nested, "mod.version").unwrap(),
        "2.9.1"
    );
    assert_eq!(
        crate::context::value_at_path::<String>(&nested, "mod.folder").unwrap(),
        "YSM"
    );
    assert_eq!(
        crate::context::value_at_path::<String>(&nested, "items.1.id").unwrap(),
        "b"
    );
    for bad in ["", ".mod", "mod.", "mod..version", "mod.missing", "items.9"] {
        assert!(
            crate::context::value_at_path::<String>(&nested, bad).is_err(),
            "{bad}"
        );
    }
    assert!(crate::context::value_at_path::<u32>(&nested, "mod.folder").is_err());

    let scope: protocol::OwnedScope = serde_json::from_value(json!("data")).unwrap();
    assert!(matches!(scope, protocol::OwnedScope::Data));
    assert_eq!(crate::metadata::VERSION, "3.1.0");
    assert_eq!(
        (
            crate::metadata::CONFIG_VERSION,
            crate::metadata::JSON_VERSION,
            crate::metadata::PLUGIN_VERSION,
            crate::metadata::CACHE_VERSION,
            crate::metadata::JOURNAL_VERSION,
            crate::metadata::BACKUP_VERSION,
        ),
        (4, 6, 4, 3, 4, 2)
    );
    #[cfg(feature = "regex")]
    {
        assert!(crate::assert_text_matches("A is T()", "^A is", "m", "f").is_ok());
        assert_eq!(text::escape_regex("a.b+c"), r"a\.b\+c");
    }
}

#[test]
fn templates_string_version_and_slice_helpers() {
    let vars = json!({});
    let eval = |expr: &str| templates::Resolver::new(&vars).expression(expr);

    // majorMinor: valid forms & invalid inputs
    assert_eq!(eval("majorMinor('2.9.1')").unwrap(), json!("2.9"));
    assert_eq!(eval("majorMinor('v2.9.1-beta.1')").unwrap(), json!("2.9"));
    assert_eq!(eval("majorMinor('V2.9.1+build.7')").unwrap(), json!("2.9"));
    assert_eq!(eval("majorMinor('2.9')").unwrap(), json!("2.9"));
    assert_eq!(
        eval("majorMinor(' 0.1.0-alpha.1+exp ')").unwrap(),
        json!("0.1")
    );
    for bad in [
        "majorMinor('2')",
        "majorMinor('')",
        "majorMinor('2.9.')",
        "majorMinor('2.9.x')",
        "majorMinor('2.9-')",
        "majorMinor('2.9+')",
        "majorMinor('vv2.9.1')",
        "majorMinor(123)",
    ] {
        assert!(eval(bad).is_err(), "{bad}");
    }

    // split & composition with slice + join
    assert_eq!(eval("split('2.9.1', '.')").unwrap(), json!(["2", "9", "1"]));
    assert_eq!(eval("split('a,,b', ',')").unwrap(), json!(["a", "", "b"]));
    assert_eq!(eval("split('', ',')").unwrap(), json!([""]));
    assert_eq!(
        eval("split('a雪🚀', '')").unwrap(),
        json!(["a", "雪", "🚀"])
    );
    assert_eq!(eval("split('', '')").unwrap(), json!([]));
    assert_eq!(
        eval("join(slice(split('2.9.1', '.'), 0, 2), '.')").unwrap(),
        json!("2.9")
    );

    // slice: arrays & strings, negative indices, bounds clamping, Unicode safety
    assert_eq!(
        eval("slice([10, 20, 30, 40], 1, 3)").unwrap(),
        json!([20, 30])
    );
    assert_eq!(eval("slice([10, 20, 30], -1)").unwrap(), json!([30]));
    assert_eq!(eval("slice([10, 20, 30], -2, -1)").unwrap(), json!([20]));
    assert_eq!(eval("slice([10, 20], -99, 99)").unwrap(), json!([10, 20]));
    assert_eq!(eval("slice([10, 20], 2, 1)").unwrap(), json!([]));
    assert_eq!(eval("slice('a雪🚀z', 1, 3)").unwrap(), json!("雪🚀"));
    assert_eq!(eval("slice('a雪🚀z', -2)").unwrap(), json!("🚀z"));
    assert_eq!(eval("slice('abc', -99, 99)").unwrap(), json!("abc"));
    assert_eq!(eval("slice('abc', 5, 10)").unwrap(), json!(""));
    assert!(eval("slice(42, 0)").is_err());

    // replace, trim, lower, upper + budget enforcement
    assert_eq!(
        eval("replace('foo-bar-foo', 'foo', 'baz')").unwrap(),
        json!("baz-bar-baz")
    );
    assert_eq!(eval("replace('ab', '', '-')").unwrap(), json!("-a-b-"));
    assert_eq!(
        eval("trim('  Héllo 雪 \\t\\n')").unwrap(),
        json!("Héllo 雪")
    );
    assert_eq!(eval("lower('YSM Héllo')").unwrap(), json!("ysm héllo"));
    assert_eq!(eval("upper('ysm héllo')").unwrap(), json!("YSM HÉLLO"));
    assert_eq!(
        eval("replace(join(repeat('a', 100000), ''), 'a', join(repeat('x', 5000), ''))")
            .unwrap_err()
            .code
            .as_deref(),
        Some("E28")
    );
}

#[test]
fn templates_lazy_self_referencing_config_and_cycle_detection() {
    let vars = json!({
        "baseVersion": "2.9",
        "ymb": {"version": "3.1.0"},
        "mod": {
            "id": "ysm",
            "name": "${config.mod.name}",
            "version": "${config.mod.version}",
            "description": "${config.mod.description}",
            "repository": "${config.mod.repository}",
            "folder": "YSM",
            "dataDir": "C:/Mods/${literal_dir}/data"
        },
        "config": {
            "mod": {
                "id": "ysm",
                "name": "Yokaiste's Sandbox Mod",
                "version": "${baseVersion}.1",
                "description": "${mod.name} v${mod.version} for YMB ${ymb.version}",
                "repository": "https://github.com/Yokaiste/YSM",
                "release": {
                    "url": "${mod.repository}/releases/download/${majorMinor(mod.version)}/YSM-config.zip"
                },
                "localisation": [{"file": "${unresolved_read_var}"}]
            }
        }
    });
    let literals = HashSet::from([
        "ymb".to_owned(),
        "mod.folder".to_owned(),
        "mod.dataDir".to_owned(),
    ]);
    let mut resolver = templates::Resolver::with_literals(&vars, literals);
    assert_eq!(
        resolver
            .resolve_path(&["config".into(), "mod".into(), "release".into()])
            .unwrap(),
        json!({"url": "https://github.com/Yokaiste/YSM/releases/download/2.9/YSM-config.zip"})
    );
    assert_eq!(
        resolver
            .resolve(&vars["config"]["mod"]["description"])
            .unwrap(),
        json!("Yokaiste's Sandbox Mod v2.9.1 for YMB 3.1.0")
    );
    assert_eq!(
        resolver.expression("mod.dataDir").unwrap(),
        json!("C:/Mods/${literal_dir}/data")
    );

    // Direct, indirect, and mutual config cycles are all caught cleanly.
    for (label, cyclic) in [
        (
            "mod.version -> config.mod.version -> mod.version",
            json!({
                "mod": {"version": "${config.mod.version}"},
                "config": {"mod": {"version": "${mod.version}"}}
            }),
        ),
        (
            "direct self config ref",
            json!({"config": {"mod": {"version": "${config.mod.version}"}}}),
        ),
        (
            "indirect via variable",
            json!({
                "v": "${mod.version}",
                "mod": {"version": "${config.mod.version}"},
                "config": {"mod": {"version": "${v}"}}
            }),
        ),
        (
            "mutual config fields",
            json!({
                "mod": {"name": "${config.mod.name}", "description": "${config.mod.description}"},
                "config": {"mod": {"name": "${mod.description}", "description": "${mod.name}"}}
            }),
        ),
    ] {
        let mut r = templates::Resolver::with_literals(&cyclic, HashSet::new());
        let target = cyclic["config"]["mod"]
            .get("version")
            .unwrap_or(&cyclic["config"]["mod"]["name"]);
        let err = r.resolve(target).unwrap_err();
        assert!(
            err.reason.contains("Circular"),
            "{label}: expected circular error, got: {}",
            err.reason
        );
    }
}
