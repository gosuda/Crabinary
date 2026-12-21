use super::*;

#[test]
fn get_str_only_treats_missing_table_keys_as_absent() -> Result<(), CrabinaryError> {
    let src = "scalar=1\narray=[{child='text'}]\ntable={child='borrowed'}\n[[items]]\nchild='item'";
    let mut arena = TomlArena::new();
    let mut scratch = String::new();
    for _ in 0..2 {
        let doc = TomlDoc::parse_into(src, TomlLimits::CARGO, &mut arena)?;
        for key in ["scalar", "array", "items"] {
            assert!(
                matches!(
                    doc.get_str(&[key, "child"], &mut scratch),
                    Err(CrabinaryError::InvalidInput { .. })
                ),
                "{key}"
            );
        }
        for path in [["absent", "child"], ["table", "absent"]] {
            assert_eq!(doc.get_str(&path, &mut scratch)?, None);
        }
        let value = doc.get_str(&["table", "child"], &mut scratch)?;
        assert_eq!(value, Some("borrowed"));
        assert!(value.is_some_and(|s| src.as_bytes().as_ptr_range().contains(&s.as_ptr())));
    }
    Ok(())
}

#[test]
fn parses_toml_1_1_features_and_borrows_unescaped_strings() -> Result<(), Box<dyn std::error::Error>>
{
    let src = r#"
[package]
name = "demo"
esc = "\e[31mhi\x21\u0020\U0001F600"
inline = {
    a = 1,
    b = [10, 20,], # trailing comma and comment
    c.d = "nested",
}
dt_no_sec = 2026-12-17T08:30Z
local_time = 14:05
multi = """
line1 \
   line2"""

[[package.items]]
id = 1
[[package.items]]
id = 2
"#;
    let mut arena = TomlArena::new();
    let doc = TomlDoc::parse_into(src, TomlLimits::CARGO, &mut arena)?;
    let mut scratch = String::new();

    let name = doc
        .get_str(&["package", "name"], &mut scratch)?
        .ok_or("missing TOML value")?;
    assert_eq!(name, "demo");
    assert!(src.as_bytes().as_ptr_range().contains(&name.as_ptr()));
    assert_eq!(scratch, "");

    let esc = doc
        .get_str(&["package", "esc"], &mut scratch)?
        .ok_or("missing TOML value")?;
    assert_eq!(esc, "\x1b[31mhi! \u{1F600}");

    let nested = doc
        .get_str(&["package", "inline", "c", "d"], &mut scratch)?
        .ok_or("missing TOML value")?;
    assert_eq!(nested, "nested");
    assert!(src.as_bytes().as_ptr_range().contains(&nested.as_ptr()));

    let multi = doc
        .get_str(&["package", "multi"], &mut scratch)?
        .ok_or("missing TOML value")?;
    assert_eq!(multi, "line1 line2");

    let root = doc.root();
    let pkg = root.get("package").ok_or("missing TOML value")?;
    assert_eq!(
        pkg.get("inline").ok_or("missing TOML value")?.kind(),
        TomlValueKind::InlineTable
    );
    assert_eq!(
        pkg.get("inline")
            .ok_or("missing TOML value")?
            .get("a")
            .ok_or("missing TOML value")?
            .as_i64(),
        Some(1)
    );
    assert_eq!(
        pkg.get("dt_no_sec").ok_or("missing TOML value")?.kind(),
        TomlValueKind::Datetime
    );
    assert_eq!(
        pkg.get("local_time").ok_or("missing TOML value")?.kind(),
        TomlValueKind::Datetime
    );
    let items = pkg.get("items").ok_or("missing TOML value")?;
    assert_eq!(items.kind(), TomlValueKind::Array);
    assert_eq!(items.len(), 2);
    Ok(())
}

#[test]
fn rejects_redefinitions_and_invalid_toml_1_1_constructs() {
    let bad_cases = [
        "a = 1\na = 2\n",
        "[a]\nx = 1\n[a]\ny = 2\n",
        "a.b = 1\n[a]\nc = 2\n",
        "[a.b]\nc = 1\n[a]\nb.d = 2\n",
        "a = { b = 1 }\n[a]\nc = 2\n",
        "a = { b = 1 }\na.c = 2\n",
        "[[a]]\nx = 1\n[a]\ny = 2\n",
        "s = \"\\q\"",
        "s = \"\\x1\"",
        "s = \"\\uD800\"",
        "d = 2026-02-29",
        "t = 24:00",
        "n = 01",
        "n = 1__2",
        "s = \"hello\rworld\"",
    ];
    let mut arena = TomlArena::new();
    for bad in bad_cases {
        assert!(
            TomlDoc::parse_into(bad, TomlLimits::CARGO, &mut arena).is_err(),
            "expected error for: {bad:?}"
        );
    }
}

#[test]
fn enforces_limits_and_reuses_arena_capacity() -> Result<(), Box<dyn std::error::Error>> {
    let src = "[a]\nk = \"plain\"\n";
    let mut arena = TomlArena::new();
    let _ = TomlDoc::parse_into(src, TomlLimits::CARGO, &mut arena)?;
    let nodes_cap = arena.nodes.capacity();
    let index_cap = arena.index.capacity();

    let doc2 = TomlDoc::parse_into("[b]\nk = \"other\"\n", TomlLimits::CARGO, &mut arena)?;
    let mut scratch = String::new();
    assert_eq!(doc2.get_str(&["b", "k"], &mut scratch)?, Some("other"));
    assert_eq!(arena.nodes.capacity(), nodes_cap);
    assert_eq!(arena.index.capacity(), index_cap);
    assert_eq!(arena.key_buf, "");

    let tight_depth = TomlLimits {
        max_depth: 1,
        ..TomlLimits::CARGO
    };
    assert!(TomlDoc::parse_into("a = [[1]]", tight_depth, &mut arena).is_err());

    let tight_keys = TomlLimits {
        max_key_parts: 2,
        ..TomlLimits::CARGO
    };
    assert!(TomlDoc::parse_into("a.b.c = 1", tight_keys, &mut arena).is_err());

    let tight_nodes = TomlLimits {
        max_nodes: 2,
        ..TomlLimits::CARGO
    };
    assert!(TomlDoc::parse_into("a = 1\nb = 2", tight_nodes, &mut arena).is_err());

    let tight_bytes = TomlLimits {
        max_bytes: 3,
        ..TomlLimits::CARGO
    };
    assert!(TomlDoc::parse_into("abcd", tight_bytes, &mut arena).is_err());
    Ok(())
}

#[test]
fn parses_all_scalar_forms_datetimes_quoted_keys_and_promotions()
-> Result<(), Box<dyn std::error::Error>> {
    let src = "\
\"escaped\\x20key\" = '''\r\nliteral\r\nline'''''\r\n\
'lit_key' = \"\"\"\r\nhello\\b\\t\\n\\f\\r\\\"\\\\\"\"\"\"\"\r\n\
hex = 0xdead_beef\r\n\
oct = 0o75_5\r\n\
bin = 0b1010_0101\r\n\
min_i64 = -9223372036854775808\r\n\
flt = 1_2.5e-2\r\n\
pinf = +inf\r\n\
ninf = -inf\r\n\
pnan = nan\r\n\
nnan = -nan\r\n\
flag_t = true\r\n\
flag_f = false\r\n\
dt_off = 2024-02-29 12:34:56.789+05:30\r\n\
dt_loc = 2000-02-29T00:00\r\n\
d_only = 2026-12-17\r\n\
p.w = 4\r\n\
[a.b]\r\nx = 1\r\n\
[a]\r\ny = 2\r\n\
[p.q]\r\nz = 3\r\n\
[[arr]]\r\nname = \"first\"\r\n\
[arr.sub]\r\nk = 10\r\n";
    let mut arena = TomlArena::new();
    let doc = TomlDoc::parse_into(src, TomlLimits::CARGO, &mut arena)?;
    assert_eq!(doc.source(), src);
    assert!(doc.node_count() > 10);

    let root = doc.root();
    assert!(root.is_table());
    assert!(!root.is_empty());
    assert!(!root.span().is_empty());

    let mut scratch = String::new();
    assert_eq!(
        doc.get_str(&["escaped key"], &mut scratch)?,
        Some("literal\nline''")
    );
    assert_eq!(
        doc.get_str(&["lit_key"], &mut scratch)?,
        Some("hello\u{8}\t\n\u{c}\r\"\\\"\"")
    );
    assert_eq!(doc.get_str(&["missing", "k"], &mut scratch)?, None);
    assert!(doc.get_str(&["hex"], &mut scratch).is_err());

    for (key, value) in [
        ("hex", 0xdead_beef),
        ("oct", 0o755),
        ("bin", 0b1010_0101),
        ("min_i64", i64::MIN),
    ] {
        assert_eq!(
            root.get(key).and_then(TomlNode::as_i64),
            Some(value),
            "{key}"
        );
    }
    let float = |key| {
        root.get(key)
            .and_then(TomlNode::as_f64)
            .ok_or("missing float")
    };
    assert!((float("flt")? - 0.125).abs() < 1e-12);
    assert_eq!(float("pinf")?, f64::INFINITY);
    assert_eq!(float("ninf")?, f64::NEG_INFINITY);
    for key in ["pnan", "nnan"] {
        assert!(float(key)?.is_nan(), "{key}");
    }
    for (key, value) in [("flag_t", true), ("flag_f", false)] {
        assert_eq!(
            root.get(key).and_then(TomlNode::as_bool),
            Some(value),
            "{key}"
        );
    }
    for key in ["dt_off", "dt_loc", "d_only"] {
        assert_eq!(
            root.get(key).map(TomlNode::kind),
            Some(TomlValueKind::Datetime),
            "{key}"
        );
    }
    assert_eq!(
        root.get("d_only").ok_or("missing date")?.as_raw_slice(),
        "2026-12-17"
    );

    let arr = root.get("arr").ok_or("missing TOML value")?;
    assert!(arr.is_array());
    let first = arr.children().next().ok_or("missing TOML value")?;
    for (node, table, key, value) in [
        (first, "sub", "k", 10),
        (root, "a", "y", 2),
        (root, "p", "w", 4),
    ] {
        assert_eq!(
            node.get(table)
                .and_then(|t| t.get(key))
                .and_then(TomlNode::as_i64),
            Some(value),
            "{table}.{key}"
        );
    }
    Ok(())
}

#[test]
fn rejects_additional_invalid_numbers_dates_escapes_and_headers() {
    let cases = [
        "a = 1900-02-29",
        "a = 2026-00-01",
        "a = 2026-13-01",
        "a = 2026-01-01T12:60",
        "a = 2026-01-01T12:00:00.",
        "a = 2026-01-01T12:00:00+24:00",
        "a = 2026-01-01T12:00:00+00:60",
        "a = 9223372036854775808",
        "a = -9223372036854775809",
        "a = 0x1_0000_0000_0000_0000",
        "a = 1e9999",
        "a = [1 2]",
        "a = { x = 1 y = 2 }",
        "a = \"unclosed",
        "a = 'unclosed",
        "a = \"\"\"unclosed",
        "a = '''unclosed",
        "a = \"\"\"too many\"\"\"\"\"\"",
        "a = '''too many''''''",
        "a = \"ctrl\u{0007}\"",
        "a = \"\"\"\\a\"\"\"",
        "# comment\rbad",
        "# comment\u{0001}",
        "[a\nb]\n",
        "a = 1\n[a.b]\nc = 2\n",
        "[a]\nb = 1\n[[a]]\n",
        "a = 1\n[[a]]\n",
    ];
    let mut arena = TomlArena::new();
    for case in cases {
        assert!(
            TomlDoc::parse_into(case, TomlLimits::CARGO, &mut arena).is_err(),
            "expected failure for {case:?}"
        );
    }
}
