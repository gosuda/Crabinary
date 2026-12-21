use super::*;
use crate::adapter::{AdapterRequest, AdapterResponse, RenamePayload, SignatureHelpPayload};
use crate::error::CrabinaryError;
use crate::wire::{DEFAULT_MAX_FRAME_BYTES, WireReader, read_frame, write_frame};

fn rustc(ws: &Workspace, args: &[&str]) {
    let run = Command::new("rustc")
        .current_dir(&ws.0)
        .arg("--edition=2024")
        .args(args)
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
}

fn bounds_location(ws: &Workspace, args: &[&str]) -> (u32, u32) {
    fs::write(
        ws.0.join("bounds.rs"),
        r#"
#[cfg(local_source)]
#[path = "lib.rs"]
mod probe;
fn main() {
    std::panic::set_hook(Box::new(|info| {
        let loc = info.location().unwrap();
        assert!(loc.file().ends_with("lib.rs"));
        println!("{}:{}", loc.line(), loc.column());
    }));
    #[cfg(not(inline_probe))]
    probe::get(&[0_u8], 1);
    #[cfg(inline_probe)]
    probe::read(&[0_u8], 1);
}
"#,
    )
    .unwrap();
    rustc(ws, args);
    let run = Command::new(ws.0.join("bounds")).output().unwrap();
    assert!(!run.status.success());
    let stdout = std::str::from_utf8(&run.stdout).unwrap();
    let (line, column) = stdout.trim().split_once(':').unwrap();
    (line.parse().unwrap(), column.parse().unwrap())
}

#[test]
fn contract_repack_requires_current_generic_and_inline_source_positions() {
    let ws = Workspace::new("exported-positions");
    let rebuilt = Workspace::new("exported-positions-rebuilt");
    let src = ws.0.join("lib.rs");
    let write_source = |pad: &str| {
        fs::write(
            &src,
            format!(
                "#[inline(never)] fn pad() -> u32 {{ {pad} }} \
                 pub fn get<T>(a: &[T], i: usize) -> &T {{ &a[i] }} \
                 #[inline(always)] pub fn read(a: &[u8], i: usize) -> u8 {{ a[i] }}\n"
            ),
        )
        .unwrap();
    };
    let mut args = Vec::new();
    let mut req = compile(
        &ws,
        &src,
        list(
            &["--edition=2024", "--crate-type=rlib", "-Cdebuginfo=2"],
            &mut args,
        ),
    );
    req.emit_kind = "link,metadata";
    let mut client = AdapterClient::spawn_binary(adapter_binary()).unwrap();
    write_source("let _ = \"ab\"; 1 + 1");
    let prior = client.compile_unit(&req).unwrap();
    assert!(prior.success, "{}", prior.stderr);
    let downstream = ["--extern", "probe=libprobe.rlib", "bounds.rs"];
    let local = ["--cfg", "local_source", "bounds.rs"];
    let (line, column) = bounds_location(&ws, &downstream);
    assert_eq!(bounds_location(&ws, &local), (line, column));
    req.out_dir = rebuilt.path();
    req.repack_svh = Some(prior.repack_evidence(req.config_id, ws.path()).unwrap());

    write_source("let _ = \"ab\"; 1 + 2");
    let same = client.compile_unit(&req).unwrap();
    assert!(same.success && same.svh_repacked, "{}", same.stderr);

    for (pad, expected_column, output, args) in [
        (
            "let _ = \"ab\";\n1 + 1",
            None,
            &rebuilt,
            downstream.as_slice(),
        ),
        (
            "let _ = \"é\"; 1 + 1",
            Some(column - 1),
            &rebuilt,
            downstream.as_slice(),
        ),
        (
            "let _ = \"ab\";\t1 + 1",
            Some(column + 3),
            &ws,
            local.as_slice(),
        ),
    ] {
        write_source(pad);
        let changed = client.compile_unit(&req).unwrap();
        assert!(changed.success, "{}", changed.stderr);
        let location = bounds_location(output, args);
        if let Some(expected) = expected_column {
            assert_eq!(location, (line, expected));
        } else {
            assert_eq!(location.0, line + 1);
        }
        assert!(
            !changed.svh_repacked,
            "old location {line}:{column}, now {location:?}"
        );
        assert_ne!(
            prior.i09.generic_bodies_hash,
            changed.i09.generic_bodies_hash
        );
        assert_ne!(prior.i09.inline_bodies_hash, changed.i09.inline_bodies_hash);
    }
    client.shutdown().unwrap();
}

#[test]
fn contract_repack_rejects_moved_inline_panic_with_fixed_generic_body() {
    let ws = Workspace::new("inline-position");
    let rebuilt = Workspace::new("inline-position-rebuilt");
    let src = ws.0.join("lib.rs");
    let write_source = |gap: char| {
        fs::write(
            &src,
            format!(
                "pub fn get<T>(a: &[T], i: usize) -> &T {{ &a[i] }}\n\
                 #[inline(never)] fn pad() -> u32 {{{gap}1 }}\n\
                 #[inline(always)] pub fn read(a: &[u8], i: usize) -> u8 {{ a[i] }}\n"
            ),
        )
        .unwrap();
    };
    let mut args = Vec::new();
    let mut req = compile(
        &ws,
        &src,
        list(
            &["--edition=2024", "--crate-type=rlib", "-Cdebuginfo=2"],
            &mut args,
        ),
    );
    req.emit_kind = "link,metadata";
    let mut client = AdapterClient::spawn_binary(adapter_binary()).unwrap();
    let generic = ["--extern", "probe=libprobe.rlib", "bounds.rs"];
    let inline = [
        "--extern",
        "probe=libprobe.rlib",
        "--cfg",
        "inline_probe",
        "bounds.rs",
    ];
    write_source(' ');
    let prior = client.compile_unit(&req).unwrap();
    assert!(prior.success, "{}", prior.stderr);
    let fixed = bounds_location(&ws, &generic);
    let (line, column) = bounds_location(&ws, &inline);
    assert_eq!((fixed.0, line), (1, 3));

    req.out_dir = rebuilt.path();
    req.repack_svh = Some(prior.repack_evidence(req.config_id, ws.path()).unwrap());
    write_source('\n');
    let changed = client.compile_unit(&req).unwrap();
    assert!(changed.success, "{}", changed.stderr);
    assert_eq!(bounds_location(&rebuilt, &generic), fixed);
    assert_eq!(bounds_location(&rebuilt, &inline), (line + 1, column));
    assert_eq!(
        prior.i09.generic_bodies_hash,
        changed.i09.generic_bodies_hash
    );
    assert_ne!(prior.i09.inline_bodies_hash, changed.i09.inline_bodies_hash);
    assert!(!changed.svh_repacked);
    client.shutdown().unwrap();
}

fn build_observer(ws: &Workspace, external_output: &str) -> PathBuf {
    let log = ws.0.join("invocations");
    fs::write(ws.0.join("observer.rs"), format!(r#"
        extern crate proc_macro;
        use proc_macro::TokenStream;
        use std::io::Write;
        #[proc_macro_attribute]
        pub fn observe(_: TokenStream, item: TokenStream) -> TokenStream {{
            let mut log = std::fs::OpenOptions::new().create(true).append(true).open({log:?}).unwrap();
            writeln!(log, "expanded").unwrap();
            {external_output}
            item
        }}
    "#)).unwrap();
    rustc(ws, &["--crate-type=proc-macro", "observer.rs"]);
    log
}

#[test]
fn metadata_reuse_stops_before_an_unobservable_proc_macro_read_on_both_routes() {
    let ws = Workspace::new("macro-read");
    let input = ws.0.join("value");
    let log = build_observer(
        &ws,
        &format!(
            r#"
        let n = std::fs::read_to_string({input:?}).unwrap();
        let mut item = item;
        item.extend(format!("pub const GENERATED: usize = {{n}};").parse::<TokenStream>().unwrap());
    "#
        ),
    );
    let src = ws.0.join("lib.rs");
    fs::write(&src, "#[observer::observe] pub fn f() {}").unwrap();
    let mut args = Vec::new();
    let mut externs = Vec::new();
    let mut req = compile(
        &ws,
        &src,
        list(&["--edition=2024", "--crate-type=rlib"], &mut args),
    );
    let library = ws.0.join("libobserver.so");
    req.extern_rlibs = list(&["observer", library.to_str().unwrap()], &mut externs);
    req.emit_kind = "metadata";
    req.check_only = true;
    let mut client = AdapterClient::spawn_binary(adapter_binary()).unwrap();
    let mut barriers = Vec::new();
    for (value, route) in [
        ("1", CodegenPath::Reference(FallbackReason::PolicyDisabled)),
        ("2", req.codegen_path),
    ] {
        fs::write(&input, value).unwrap();
        req.codegen_path = route;
        let result = client.compile_unit(&req).unwrap();
        assert!(result.success, "{}", result.stderr);
        assert!(matches!(result.codegen_path, CodegenPath::Reference(_)));
        assert!(
            result
                .read_log
                .iter()
                .any(|entry| entry.kind == DepReadKind::UpstreamExtern
                    && Path::new(entry.key) == library)
        );
        fs::write(
            ws.0.join("verify.rs"),
            format!("const _: [(); {value}] = [(); probe::GENERATED];"),
        )
        .unwrap();
        rustc(
            &ws,
            &[
                "--crate-type=lib",
                "--emit=metadata",
                "--extern",
                "probe=libprobe.rmeta",
                "-Ldependency=.",
                "verify.rs",
            ],
        );
        fs::write(&input, "3").unwrap();
        barriers.push(
            result
                .read_log
                .first_changed(|entry| Some(entry.value_hash))
                .map(|(index, entry)| (index, entry.kind)),
        );
    }
    assert_eq!(fs::read(&log).unwrap(), b"expanded\nexpanded\n");
    assert_eq!(barriers, [Some((0, DepReadKind::Unordered)); 2]);
    client.shutdown().unwrap();
}

#[test]
fn only_selected_externs_determine_policy_not_neighboring_shared_objects() {
    let ws = Workspace::new("stale-dylib");
    fs::write(ws.0.join("dep.rs"), "pub const N: usize = 7;").unwrap();
    rustc(&ws, &["--crate-type=rlib", "dep.rs"]);
    let src = ws.0.join("lib.rs");
    fs::write(&src, "const _: [(); 7] = [(); dep::N];").unwrap();
    let mut args = Vec::new();
    let mut externs = Vec::new();
    let mut req = compile(
        &ws,
        &src,
        list(&["--edition=2024", "--crate-type=rlib"], &mut args),
    );
    let library = ws.0.join("libdep.rlib");
    req.extern_rlibs = list(&["dep", library.to_str().unwrap()], &mut externs);
    let mut client = AdapterClient::spawn_binary(adapter_binary()).unwrap();
    let clean = client.compile_unit(&req).unwrap();
    assert!(clean.success, "{}", clean.stderr);
    assert_eq!(clean.codegen_path, req.codegen_path);
    fs::write(ws.0.join("libunused.so"), b"stale").unwrap();
    let populated = client.compile_unit(&req).unwrap();
    assert!(populated.success, "{}", populated.stderr);
    assert_eq!(populated.codegen_path, clean.codegen_path);
    assert!(clean.read_log.is_ordered() && populated.read_log.is_ordered());
    assert_eq!(populated.read_log, clean.read_log);
    client.shutdown().unwrap();
}

#[test]
fn a_reexported_macro_forces_reference_before_abi_fallback_and_prevents_reuse() {
    let ws = Workspace::new("macro-reexport");
    let log = build_observer(&ws, "");
    fs::write(ws.0.join("bridge.rs"), "pub use observer::observe;").unwrap();
    rustc(
        &ws,
        &[
            "--crate-type=rlib",
            "--extern",
            "observer=libobserver.so",
            "bridge.rs",
        ],
    );
    let src = ws.0.join("lib.rs");
    fs::write(&src, "#[bridge::observe] pub extern \"C\" fn exported() {}").unwrap();
    let mut args = Vec::new();
    let mut externs = Vec::new();
    let mut req = compile(
        &ws,
        &src,
        list(&["--edition=2024", "--crate-type=rlib"], &mut args),
    );
    let bridge = ws.0.join("libbridge.rlib");
    req.extern_rlibs = list(&["bridge", bridge.to_str().unwrap()], &mut externs);
    let mut client = AdapterClient::spawn_binary(adapter_binary()).unwrap();
    let result = client.compile_unit(&req).unwrap();
    assert!(result.success, "{}", result.stderr);
    assert_eq!(fs::read(log).unwrap(), b"expanded\n");
    assert_eq!(
        result.codegen_path,
        CodegenPath::Reference(FallbackReason::ExternalGeneratorUnverified)
    );
    assert!(!result.read_log.is_ordered());
    client.shutdown().unwrap();
}

#[test]
fn rename_does_not_replay_external_expansion_from_a_metadata_reexport() {
    let ws = Workspace::new("rename-macro");
    let log = build_observer(&ws, "");
    fs::write(ws.0.join("bridge.rs"), "pub use observer::observe;").unwrap();
    rustc(
        &ws,
        &[
            "--crate-type=rlib",
            "--emit=metadata",
            "--extern",
            "observer=libobserver.so",
            "bridge.rs",
        ],
    );
    let mut args = Vec::new();
    let text = "#[bridge::observe] pub fn generated() {} pub fn original() {}";
    let request = InspectOverlayRequest {
        trusted: true,
        rustc_args: list(
            &[
                &format!("--extern=bridge={}/libbridge.rmeta", ws.path()),
                &format!("-Ldependency={}", ws.path()),
            ],
            &mut args,
        ),
        ..overlay(&ws, text, OverlayQuery::SemanticDiagnostics)
    };
    let mut client = worker("semantic");
    let analysis = client.inspect_overlay(&request).unwrap();
    assert!(analysis.complete, "{analysis:?}");
    assert_eq!(fs::read(&log).unwrap(), b"expanded\n");
    let reply = client
        .inspect_overlay(&InspectOverlayRequest {
            query: OverlayQuery::Rename {
                byte_offset: u32::try_from(text.find("original").unwrap()).unwrap(),
                new_name: "renamed",
            },
            ..request
        })
        .unwrap();
    assert_eq!(fs::read(log).unwrap(), b"expanded\n");
    let refused = RenamePayload::from_payload_bytes(&reply.payload).unwrap();
    assert!(refused.edits.is_empty() && refused.refusal_reason.is_some());
    client.shutdown().unwrap();
}

fn check_macro_consumer(name: &str, external_output: &str) {
    let ws = Workspace::new(name);
    let log = build_observer(&ws, external_output);
    let src = ws.0.join("lib.rs");
    fs::write(
        &src,
        "#[observer::observe] pub extern \"C\" fn exported() {} ",
    )
    .unwrap();
    rustc(
        &ws,
        &[
            "--crate-type=rlib",
            "--extern",
            "observer=libobserver.so",
            "lib.rs",
        ],
    );
    let reference = fs::read(&log).unwrap();
    assert_eq!(reference, b"expanded\n");
    fs::remove_file(&log).unwrap();
    let mut args = Vec::new();
    let mut externs = Vec::new();
    let mut req = compile(
        &ws,
        &src,
        list(&["--edition=2024", "--crate-type=rlib"], &mut args),
    );
    let library = ws.0.join("libobserver.so");
    req.extern_rlibs = list(&["observer", library.to_str().unwrap()], &mut externs);
    let mut client = AdapterClient::spawn_binary(adapter_binary()).unwrap();
    let result = client.compile_unit(&req).unwrap();
    assert!(result.success, "{}", result.stderr);
    assert_eq!(fs::read(&log).unwrap(), reference);
    assert!(matches!(result.codegen_path, CodegenPath::Reference(_)));
    assert_eq!(client.ping(0x0bad_f00d).unwrap(), 0x0bad_f00d);
    client.shutdown().unwrap();
}

#[test]
fn abi_fallback_does_not_replay_an_attribute_macro() {
    check_macro_consumer("single-expansion", "");
}

#[test]
fn macro_and_inherited_child_stdout_cannot_damage_worker_frames() {
    check_macro_consumer(
        "noisy-expansion",
        r#"assert!(std::process::Command::new("/bin/echo").arg("notice").status().unwrap().success()); println!("macro stdout");"#,
    );
}

#[test]
fn canonical_binding_includes_every_alternative_and_nested_capture_without_shadowing() {
    let ws = Workspace::new("binding-sites");
    let mut client = worker("semantic");
    let text = "fn f(r: Result<i32,i32>) -> i32 { match r { Ok(x) | Err(x) => { let get = || x; { let x = 0; get() + x } } } }";
    let expected = "fn f(r: Result<i32,i32>) -> i32 { match r { Ok(y) | Err(y) => { let get = || y; { let x = 0; get() + x } } } }";
    let byte_offset = u32::try_from(text.find("x) =>").unwrap()).unwrap();
    let request = overlay(
        &ws,
        text,
        OverlayQuery::Rename {
            byte_offset,
            new_name: "y",
        },
    );
    let result = client.inspect_overlay(&request).unwrap();
    let mut rename = RenamePayload::from_payload_bytes(&result.payload).unwrap();
    assert!(
        result.complete && rename.refusal_reason.is_none(),
        "{rename:?}"
    );
    rename
        .edits
        .sort_by_key(|edit| std::cmp::Reverse(edit.byte_start));
    let mut edited = text.to_owned();
    for edit in &rename.edits {
        assert_eq!(edit.expected_file_hash, Some(request.overlay_hash));
        edited.replace_range(
            edit.byte_start as usize..edit.byte_end as usize,
            &edit.new_text,
        );
    }
    fs::write(ws.0.join("lib.rs"), &edited).unwrap();
    rustc(&ws, &["--crate-type=lib", "--emit=metadata", "lib.rs"]);
    assert_eq!(edited, expected);
    let result = client
        .inspect_overlay(&InspectOverlayRequest {
            query: OverlayQuery::References { byte_offset },
            ..request
        })
        .unwrap();
    let mut locations = LocationsPayload::from_payload_bytes(&result.payload)
        .unwrap()
        .0;
    locations.sort_by_key(|span| std::cmp::Reverse(span.byte_start));
    assert_eq!(locations.len(), 3);
    for (span, edit) in locations.iter().zip(&rename.edits) {
        assert_eq!(
            (&span.file, span.byte_start, span.byte_end),
            (&edit.file, edit.byte_start, edit.byte_end)
        );
    }
    let rejected = client
        .inspect_overlay(&InspectOverlayRequest {
            query: OverlayQuery::Rename {
                byte_offset,
                new_name: "None",
            },
            ..request
        })
        .unwrap();
    let conflict = RenamePayload::from_payload_bytes(&rejected.payload).unwrap();
    assert!(
        conflict.refusal_reason.is_some() && conflict.edits.is_empty(),
        "{conflict:?}"
    );
    let changed = InspectOverlayRequest {
        document_version: 4,
        ..overlay(&ws, &edited, OverlayQuery::References { byte_offset })
    };
    let resolved = client.inspect_overlay(&changed).unwrap();
    let mut updated = LocationsPayload::from_payload_bytes(&resolved.payload)
        .unwrap()
        .0;
    updated.sort_by_key(|span| std::cmp::Reverse(span.byte_start));
    assert_eq!(updated, locations);
    for span in &updated {
        let reply = client
            .inspect_overlay(&InspectOverlayRequest {
                query: OverlayQuery::Definition {
                    byte_offset: span.byte_start,
                },
                ..changed
            })
            .unwrap();
        assert_eq!(
            LocationsPayload::from_payload_bytes(&reply.payload)
                .unwrap()
                .0,
            [updated.last().unwrap().clone()]
        );
    }
    client.shutdown().unwrap();
}

fn propose_rename(ws: &Workspace, text: &str, cursor: &str, new_name: &str) -> RenamePayload {
    let mut client = worker("semantic");
    let query = OverlayQuery::Rename {
        byte_offset: u32::try_from(text.find(cursor).unwrap()).unwrap(),
        new_name,
    };
    let reply = client
        .inspect_overlay(&InspectOverlayRequest {
            trusted: true,
            ..overlay(ws, text, query)
        })
        .unwrap();
    client.shutdown().unwrap();
    assert!(reply.complete, "{text}: {:?}", reply.diagnostics);
    RenamePayload::from_payload_bytes(&reply.payload).unwrap()
}

fn run_pair(ws: &Workspace, original: &str, edited: &str, checks: &str) {
    let program =
        format!("mod before {{ {original} }}\nmod after {{ {edited} }}\nfn main() {{ {checks} }}");
    fs::write(ws.0.join("verify.rs"), program).unwrap();
    rustc(ws, &["verify.rs"]);
    let run = Command::new(ws.0.join("verify")).output().unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
}

fn assert_rename(
    ws: &Workspace,
    (text, cursor, new_name): (&str, &str, &str),
    (count, expected, checks): (usize, &str, &str),
) {
    let mut rename = propose_rename(ws, text, cursor, new_name);
    assert!(rename.refusal_reason.is_none(), "{text}: {rename:?}");
    assert_eq!(rename.edits.len(), count, "{text}");
    rename
        .edits
        .sort_by_key(|edit| std::cmp::Reverse(edit.byte_start));
    let mut edited = text.to_owned();
    let file = ws.0.join("lib.rs");
    let hash = Some(SnapshotHash::hash_bytes(text.as_bytes()));
    for edit in rename.edits {
        assert_eq!(Path::new(&edit.file), file);
        assert_eq!(edit.expected_file_hash, hash);
        assert_eq!(edit.new_text, new_name);
        edited.replace_range(
            edit.byte_start as usize..edit.byte_end as usize,
            &edit.new_text,
        );
    }
    assert_eq!(edited, expected);
    run_pair(ws, text, &edited, checks);
}

#[test]
fn local_rename_preserves_field_roles_of_both_spellings() {
    let ws = Workspace::new("field-renames");
    for (other, checks) in [
        (
            "struct S{x:i32} pub fn g(x:i32)->i32{S{x}.x}",
            "assert_eq!((before::f(7),before::g(3)),(7,3)); assert_eq!((after::f(7),after::g(3)),(7,3));",
        ),
        (
            "struct S{x:i32} pub fn g(n:i32)->i32{let s=S{x:n};s.x}",
            "assert_eq!(before::g(before::f(7)),7); assert_eq!(after::g(after::f(7)),7);",
        ),
        (
            "pub struct S{pub x:i32} pub fn g(s:S)->i32{let S{x:k}=s;k}",
            "assert_eq!(before::g(before::S{x:before::f(7)}),7); assert_eq!(after::g(after::S{x:after::f(7)}),7);",
        ),
        (
            "pub struct S{pub x:i32,pub answer:i32} pub fn g(a:S)->i32{a.answer+a.x}",
            "assert_eq!(before::g(before::S{x:before::f(7),answer:3}),10); assert_eq!(after::g(after::S{x:after::f(7),answer:3}),10);",
        ),
        (
            "struct S{x:fn()->i32} fn x()->i32{11} pub fn g()->i32{(S{x}.x)()}",
            "assert_eq!((before::f(7),before::g()),(7,11)); assert_eq!((after::f(7),after::g()),(7,11));",
        ),
    ] {
        let text = format!("{other} pub fn f(x:i32)->i32{{x}}");
        let expected = format!("{other} pub fn f(answer:i32)->i32{{answer}}");
        assert_rename(
            &ws,
            (&text, "x:i32)->i32{x}", "answer"),
            (2, &expected, checks),
        );
    }
    let other = "struct S{x:i32,answer:i32} pub fn g(x:i32,answer:i32)->i32{let S{x,answer}=S{x,answer};x-answer}";
    let text = format!(
        "pub fn f(answer:i32)->i32{{let S{{x:a,answer:b}}=S{{x:answer,answer:answer+2}};a+b}} {other}"
    );
    let expected =
        format!("pub fn f(x:i32)->i32{{let S{{x:a,answer:b}}=S{{x:x,answer:x+2}};a+b}} {other}");
    let checks = "assert_eq!((before::f(7),before::g(8,3)),(16,5)); assert_eq!((after::f(7),after::g(8,3)),(16,5));";
    assert_rename(&ws, (&text, "answer+2", "x"), (3, &expected, checks));
}

#[test]
fn scoped_rename_edits_only_the_selected_binding_in_disjoint_scopes() {
    let ws = Workspace::new("disjoint-renames");
    for (text, cursor, new_name, count, expected, checks) in [
        (
            "pub struct S { pub x:i32 } pub fn g(x:i32, y:i32)->S { S { x } } pub fn f(x:i32)->i32 { x }",
            "x:i32)",
            "y",
            2,
            "pub struct S { pub x:i32 } pub fn g(x:i32, y:i32)->S { S { x } } pub fn f(y:i32)->i32 { y }",
            "assert_eq!((before::f(7), before::g(8,9).x), (7,8)); assert_eq!((after::f(7), after::g(8,9).x), (7,8));",
        ),
        (
            "pub fn f(x:i32)->i32 { x } pub struct S { pub x:i32 } pub fn g(S { x }:S, answer:i32)->i32 { x + answer }",
            "x:i32)",
            "answer",
            2,
            "pub fn f(answer:i32)->i32 { answer } pub struct S { pub x:i32 } pub fn g(S { x }:S, answer:i32)->i32 { x + answer }",
            "assert_eq!((before::f(7), before::g(before::S { x:8 },9)), (7,17)); assert_eq!((after::f(7), after::g(after::S { x:8 },9)), (7,17));",
        ),
        (
            "fn g(π:i32) -> i32 { π * 2 } pub fn f(a:i32) -> i32 { let x = g(a); let limit = 7; x + limit }",
            "x =",
            "π",
            2,
            "fn g(π:i32) -> i32 { π * 2 } pub fn f(a:i32) -> i32 { let π = g(a); let limit = 7; π + limit }",
            "assert_eq!(before::f(5), 17); assert_eq!(after::f(5), 17);",
        ),
        (
            "pub fn f(a:i32) -> i32 { let x = a + 1; x + other::read() } mod other { struct Data { y:i32 } pub fn read() -> i32 { Data { y: 5 }.y } }",
            "x =",
            "y",
            2,
            "pub fn f(a:i32) -> i32 { let y = a + 1; y + other::read() } mod other { struct Data { y:i32 } pub fn read() -> i32 { Data { y: 5 }.y } }",
            "assert_eq!(before::f(5), 11); assert_eq!(after::f(5), 11);",
        ),
        (
            "pub fn g(y:i32) -> i32 { y + 7 }\npub fn f(r: Result<i32,i32>) -> i32 { match r { Ok(x) | Err(x) => x } }\n",
            "x) =>",
            "y",
            3,
            "pub fn g(y:i32) -> i32 { y + 7 }\npub fn f(r: Result<i32,i32>) -> i32 { match r { Ok(y) | Err(y) => y } }\n",
            "for n in [-7, 3] { assert_eq!(before::g(n), n+7); assert_eq!(after::g(n), n+7); for r in [Ok(n), Err(n)] { assert_eq!(before::f(r), n); assert_eq!(after::f(r), n); } }",
        ),
        (
            "pub fn f(π:i32) -> i32 { let value = π + 1; g(value) + π }\r\nfn g(answer:i32) -> i32 { answer * 3 }",
            "π +",
            "answer",
            3,
            "pub fn f(answer:i32) -> i32 { let value = answer + 1; g(value) + answer }\r\nfn g(answer:i32) -> i32 { answer * 3 }",
            "assert_eq!(before::f(5), 23); assert_eq!(after::f(5), 23);",
        ),
        (
            "pub fn f(a:i32) -> i32 { let left = { let y=a; y }; { let x=a+1; x+left } }",
            "x=a",
            "y",
            2,
            "pub fn f(a:i32) -> i32 { let left = { let y=a; y }; { let y=a+1; y+left } }",
            "assert_eq!(before::f(3), 7); assert_eq!(after::f(3), 7);",
        ),
        (
            "mod a { pub fn original() -> i32 { 3 } } mod b { pub fn y() -> i32 { 11 } } pub fn f() -> i32 { a::original() + b::y() }",
            "original()",
            "y",
            2,
            "mod a { pub fn y() -> i32 { 3 } } mod b { pub fn y() -> i32 { 11 } } pub fn f() -> i32 { a::y() + b::y() }",
            "assert_eq!(before::f(), 14); assert_eq!(after::f(), 14);",
        ),
        (
            "pub fn f(y:i32) -> i32 { let old = y + 1; let read = || old; let y = 17; read() + y }",
            "old;",
            "y",
            2,
            "pub fn f(y:i32) -> i32 { let y = y + 1; let read = || y; let y = 17; read() + y }",
            "assert_eq!(before::f(5), 23); assert_eq!(after::f(5), 23);",
        ),
    ] {
        assert_rename(&ws, (text, cursor, new_name), (count, expected, checks));
    }
}

#[test]
fn local_references_exclude_field_roles_and_unrelated_bindings_of_either_spelling() {
    let ws = Workspace::new("field-references");
    let mut client = worker("semantic");
    let text = "struct S{x:i32,answer:i32} fn g(x:i32,answer:i32)->i32{let S{x:n,answer:m}=S{x,answer};S{x:n,answer:m}.x} fn f(x:i32)->i32{x} fn h(answer:i32)->i32{answer}";
    for name in ["x", "answer"] {
        let declaration = text.rfind(&format!("{name}:")).unwrap();
        let usage = text.rfind(name).unwrap();
        let reply = client
            .inspect_overlay(&overlay(
                &ws,
                text,
                OverlayQuery::References {
                    byte_offset: u32::try_from(usage).unwrap(),
                },
            ))
            .unwrap();
        assert!(reply.complete, "{:?}", reply.diagnostics);
        let mut references = LocationsPayload::from_payload_bytes(&reply.payload)
            .unwrap()
            .0;
        references.sort_by_key(|span| span.byte_start);
        assert_eq!(
            references,
            [declaration, usage].map(|start| crate::adapter::OverlaySpan {
                file: ws.0.join("lib.rs").display().to_string(),
                byte_start: u32::try_from(start).unwrap(),
                byte_end: u32::try_from(start + name.len()).unwrap(),
            })
        );
    }
    client.shutdown().unwrap();
}

#[test]
fn shorthand_blocks_only_its_own_field_and_binding_not_an_independent_reference_search() {
    let ws = Workspace::new("shorthand-roles");
    let mut client = worker("semantic");
    let text = "struct S { x:i32 } fn g(x:i32, y:i32)->S { S { x } } fn f(x:i32)->i32 { x }";
    for byte_offset in [11, 24, 47] {
        let req = overlay(&ws, text, OverlayQuery::References { byte_offset });
        assert!(matches!(
            client.inspect_overlay(&req),
            Err(CrabinaryError::AdapterFailed { .. })
        ));
        let reply = client
            .inspect_overlay(&InspectOverlayRequest {
                query: OverlayQuery::Rename {
                    byte_offset,
                    new_name: "other",
                },
                ..req
            })
            .unwrap();
        let rename = RenamePayload::from_payload_bytes(&reply.payload).unwrap();
        assert!(
            reply.complete && rename.refusal_reason.is_some() && rename.edits.is_empty(),
            "{byte_offset}: {rename:?}"
        );
    }
    let result = client
        .inspect_overlay(&overlay(
            &ws,
            text,
            OverlayQuery::References { byte_offset: 72 },
        ))
        .unwrap();
    assert!(result.complete, "{:?}", result.diagnostics);
    let mut references = LocationsPayload::from_payload_bytes(&result.payload)
        .unwrap()
        .0;
    references.sort_by_key(|span| span.byte_start);
    assert_eq!(
        references,
        [58, 72].map(|byte_start| crate::adapter::OverlaySpan {
            file: ws.0.join("lib.rs").display().to_string(),
            byte_start,
            byte_end: byte_start + 1,
        })
    );
    client.shutdown().unwrap();
}

#[test]
fn scoped_rename_refuses_capture_in_either_direction_even_when_both_programs_compile() {
    let ws = Workspace::new("capturing-renames");
    for (text, new_name, before, after) in [
        (
            "pub fn f() -> i32 { let y = 11; let x = 3; x + y }",
            "y",
            14,
            6,
        ),
        (
            "pub fn f() -> i32 { let x = 3; let y = 11; x + y }",
            "y",
            14,
            22,
        ),
        (
            "pub fn f() -> i32 { let answer = 11; let x = 3; let read = || answer; x + read() }",
            "answer",
            14,
            6,
        ),
        (
            "mod a { pub fn value() -> i32 { 11 } } use self::a::*; fn x() -> i32 { 3 } pub fn f() -> i32 { x() + value() }",
            "value",
            14,
            6,
        ),
    ] {
        let edited = text.replace('x', new_name);
        run_pair(
            &ws,
            text,
            &edited,
            &format!("assert_eq!(before::f(), {before}); assert_eq!(after::f(), {after});"),
        );
        let rename = propose_rename(&ws, text, "x", new_name);
        assert!(
            rename.edits.is_empty() && rename.refusal_reason.is_some(),
            "{text}: {rename:?}"
        );
    }
}

#[test]
fn scoped_rename_refuses_a_macro_argument_with_a_second_unmapped_meaning() {
    let ws = Workspace::new("stringified-rename");
    let text = "macro_rules! label { ($v:ident) => { ($v, stringify!($v)) } } pub fn f(x:i32) -> (i32, &'static str) { label!(x) }";
    let edited = text.replace('x', "labelled");
    run_pair(
        &ws,
        text,
        &edited,
        r#"assert_eq!(before::f(7), (7, "x")); assert_eq!(after::f(7), (7, "labelled"));"#,
    );
    let rename = propose_rename(&ws, text, "x:", "labelled");
    assert!(
        rename.edits.is_empty() && rename.refusal_reason.is_some(),
        "{rename:?}"
    );
}

#[test]
fn compiling_patterns_must_still_resolve_to_the_renamed_binding() {
    let ws = Workspace::new("variant-capture");
    let mut client = worker("semantic");
    for (version, text, new_name) in [
        (
            3,
            "fn f(r: Option<()>) -> Option<()> { match r { x => x, _ => Some(()) } }",
            "None",
        ),
        (
            4,
            "use std::cmp::Ordering::*; fn f(r: std::cmp::Ordering) -> std::cmp::Ordering { match r { x => x, _ => Less } }",
            "Equal",
        ),
    ] {
        fs::write(
            ws.0.join("edited.rs"),
            text.replace("x => x", &format!("{new_name} => {new_name}")),
        )
        .unwrap();
        rustc(&ws, &["--crate-type=lib", "--emit=metadata", "edited.rs"]);
        let request = InspectOverlayRequest {
            document_version: version,
            ..overlay(
                &ws,
                text,
                OverlayQuery::Rename {
                    byte_offset: u32::try_from(text.find("x =>").unwrap()).unwrap(),
                    new_name,
                },
            )
        };
        let reply = client.inspect_overlay(&request).unwrap();
        let conflict = RenamePayload::from_payload_bytes(&reply.payload).unwrap();
        assert!(
            reply.complete && conflict.refusal_reason.is_some() && conflict.edits.is_empty(),
            "{conflict:?}"
        );
    }
    client.shutdown().unwrap();
}

#[test]
fn unmappable_uses_cannot_certify_partial_references_or_rename() {
    let ws = Workspace::new("partial-references");
    let mut client = worker("semantic");
    for (version, text, cursor) in [
        (
            4,
            "pub fn f() {} macro_rules! call { () => { f() } } pub fn g() { call!(); }",
            "f()",
        ),
        (
            5,
            "mod a { pub fn f() {} } mod b { pub use crate::a::f as alias; } fn g() { b::alias(); }",
            "f()",
        ),
        (
            6,
            "struct A { f: i32 } fn g(value: A) -> i32 { value.f }",
            "f:",
        ),
        (7, "fn g(S { f }: S) -> i32 { f } struct S { f:i32 }", "f }"),
        (
            8,
            "fn g(f:i32)->i32{f} struct S{f:i32} macro_rules! both { ($v:ident) => { S{$v:0}.$v + $v } } fn h(f:i32)->i32{both!(f)}",
            "f:",
        ),
    ] {
        let byte_offset = u32::try_from(text.find(cursor).unwrap()).unwrap();
        let req = InspectOverlayRequest {
            trusted: true,
            document_version: version,
            ..overlay(&ws, text, OverlayQuery::References { byte_offset })
        };
        assert!(
            matches!(
                client.inspect_overlay(&req),
                Err(CrabinaryError::AdapterFailed { .. })
            ),
            "{text}"
        );
        let result = client
            .inspect_overlay(&InspectOverlayRequest {
                query: OverlayQuery::Rename {
                    byte_offset,
                    new_name: "renamed",
                },
                ..req
            })
            .unwrap();
        let rename = RenamePayload::from_payload_bytes(&result.payload).unwrap();
        assert!(
            rename.refusal_reason.is_some() && rename.edits.is_empty(),
            "{text}"
        );
    }
    client.shutdown().unwrap();
}

#[test]
fn only_the_participating_target_can_certify_overlay_diagnostics() {
    let ws = Workspace::new("target-selection");
    fs::create_dir(ws.0.join("src")).unwrap();
    fs::write(ws.0.join("src/lib.rs"), "pub fn clean() {}").unwrap();
    fs::write(ws.0.join("src/main.rs"), "fn main() {}").unwrap();
    let mut client = worker("semantic");
    let req = InspectOverlayRequest {
        document_path: "src/main.rs",
        ..overlay(
            &ws,
            "fn main() { let _: bool = 1; }",
            OverlayQuery::SemanticDiagnostics,
        )
    };
    let reply = client.inspect_overlay(&req).unwrap();
    assert!(!reply.complete && reply.diagnostics.iter().any(|diag| diag.code.as_deref() == Some("E0308") && diag.file.ends_with("main.rs")), "{reply:?}");
    let mut args = Vec::new();
    let excluded = InspectOverlayRequest {
        rustc_args: list(&["src/lib.rs"], &mut args),
        ..req
    };
    assert!(!client.inspect_overlay(&excluded).unwrap().complete);
    assert!(matches!(
        client.inspect_overlay(&InspectOverlayRequest {
            query: OverlayQuery::References { byte_offset: 3 },
            ..excluded
        }),
        Err(CrabinaryError::AdapterFailed { .. })
    ));
    let corrected = InspectOverlayRequest {
        document_path: req.document_path,
        document_version: 4,
        ..overlay(&ws, "fn main() {}", OverlayQuery::SemanticDiagnostics)
    };
    assert!(client.inspect_overlay(&corrected).unwrap().complete);
    assert!(matches!(
        client.inspect_overlay(&req),
        Err(CrabinaryError::AdapterFailed { .. })
    ));
    client.shutdown().unwrap();
}

#[test]
fn inferred_binary_requires_an_entry_point_but_explicit_library_does_not() {
    let ws = Workspace::new("entry-point");
    fs::create_dir(ws.0.join("src")).unwrap();
    fs::write(ws.0.join("src/lib.rs"), "pub fn clean() {}").unwrap();
    let mut client = worker("semantic");
    let req = InspectOverlayRequest {
        document_path: "src/main.rs",
        ..overlay(&ws, "pub fn helper() {}", OverlayQuery::SemanticDiagnostics)
    };
    let mut args = Vec::new();
    let explicit = InspectOverlayRequest {
        rustc_args: list(&["--crate-type", "lib"], &mut args),
        ..req
    };
    assert!(client.inspect_overlay(&explicit).unwrap().complete);
    let missing = client.inspect_overlay(&req).unwrap();
    assert!(
        !missing.complete
            && missing
                .diagnostics
                .iter()
                .any(|d| d.code.as_deref() == Some("E0601") && d.file.ends_with("main.rs")),
        "{missing:?}"
    );
    let rename = InspectOverlayRequest {
        document_path: req.document_path,
        document_version: 4,
        ..overlay(
            &ws,
            "fn main() {}",
            OverlayQuery::Rename {
                byte_offset: 3,
                new_name: "helper",
            },
        )
    };
    let reply = client.inspect_overlay(&rename).unwrap();
    let conflict = RenamePayload::from_payload_bytes(&reply.payload).unwrap();
    assert!(reply.complete && conflict.refusal_reason.is_some() && conflict.edits.is_empty());
    client.shutdown().unwrap();
}

#[test]
fn a_standalone_unknown_target_needs_an_explicit_owner_type_for_certification() {
    let ws = Workspace::new("unknown-target");
    let mut client = worker("semantic");
    let req = InspectOverlayRequest {
        document_path: "custom.rs",
        ..overlay(&ws, "pub fn helper() {}", OverlayQuery::SemanticDiagnostics)
    };
    let mut args = Vec::new();
    let explicit = InspectOverlayRequest {
        rustc_args: list(&["--crate-type=lib"], &mut args),
        ..req
    };
    assert!(client.inspect_overlay(&explicit).unwrap().complete);
    assert!(!client.inspect_overlay(&req).unwrap().complete);
    client.shutdown().unwrap();
}

#[test]
fn pinned_rename_refuses_every_edit_for_a_linked_external_definition() {
    let ws = Workspace::new("rename-linked-file");
    let outside = Workspace::new("rename-linked-file-outside");
    let target = outside.0.join("helper.rs");
    let source = "pub fn original() {}";
    fs::write(&target, source).unwrap();
    std::os::unix::fs::symlink(&target, ws.0.join("helper.rs")).unwrap();

    let rename = propose_rename(
        &ws,
        "mod helper; pub fn run() { helper::original(); }",
        "original",
        "replacement",
    );
    assert!(
        rename.refusal_reason.is_some() && rename.edits.is_empty(),
        "{rename:?}"
    );
    assert_eq!(fs::read_to_string(target).unwrap(), source);
    assert!(!ws.0.join("lib.rs").exists());
}

#[test]
fn linked_module_equal_open_aliases_block_rename_until_close() {
    let ws = Workspace::new("linked-open-equal-conflict");
    fs::create_dir(ws.0.join("helper")).unwrap();
    fs::write(ws.0.join("helper/mod.rs"), "pub fn old() {}").unwrap();
    std::os::unix::fs::symlink("helper", ws.0.join("inside")).unwrap();
    let byte_offset = u32::try_from(LINKED_CALL.find("live").unwrap()).unwrap();
    let req = overlay(&ws, LINKED_CALL, OverlayQuery::Definition { byte_offset });
    let opened = crate::adapter::UnsavedOverlay::new(
        req.base,
        req.session_id,
        req.document_generation + 1,
        ws.0.join("helper/mod.rs"),
        2,
        "#[inline]\npub fn live() {}".to_owned(),
    );
    let alias = crate::adapter::UnsavedOverlay::new(
        req.base,
        req.session_id,
        opened.document_generation() + 1,
        ws.0.join("inside/mod.rs"),
        1,
        "#[inline]\npub fn live() {}".to_owned(),
    );
    let mut client = worker("semantic");
    client.sync_overlay(&opened).unwrap();
    client.sync_overlay(&alias).unwrap();
    let reply = client
        .inspect_overlay(&InspectOverlayRequest {
            request_id: 10,
            query: OverlayQuery::Rename {
                byte_offset,
                new_name: "replacement",
            },
            ..req
        })
        .unwrap();
    let rename = RenamePayload::from_payload_bytes(&reply.payload).unwrap();
    assert!(
        !reply.complete && rename.refusal_reason.is_some() && rename.edits.is_empty(),
        "{rename:?}"
    );
    client.shutdown().unwrap();
}

#[test]
fn dangling_link_open_alias_blocks_rename() {
    let ws = Workspace::new("dangling-link-open-alias");
    std::os::unix::fs::symlink("payload.rs", ws.0.join("link.rs")).unwrap();
    let text = "mod payload; pub fn run() { payload::live(); }";
    let byte_offset = u32::try_from(text.find("live").unwrap()).unwrap();
    let req = overlay(&ws, text, OverlayQuery::Definition { byte_offset });
    let link = crate::adapter::UnsavedOverlay::new(
        req.base,
        req.session_id,
        req.document_generation + 1,
        ws.0.join("link.rs"),
        2,
        "#[inline]\npub fn live() {}".to_owned(),
    );
    let payload = crate::adapter::UnsavedOverlay::new(
        req.base,
        req.session_id,
        link.document_generation() + 1,
        ws.0.join("payload.rs"),
        1,
        "#[inline]\npub fn live() {}".to_owned(),
    );
    let mut client = worker("semantic");
    client.sync_overlay(&link).unwrap();
    client.sync_overlay(&payload).unwrap();
    let reply = client
        .inspect_overlay(&InspectOverlayRequest {
            request_id: 10,
            query: OverlayQuery::Rename {
                byte_offset,
                new_name: "replacement",
            },
            ..req
        })
        .unwrap();
    let rename = RenamePayload::from_payload_bytes(&reply.payload).unwrap();
    assert!(
        !reply.complete && rename.refusal_reason.is_some() && rename.edits.is_empty(),
        "{rename:?}"
    );
    client.shutdown().unwrap();
}

#[test]
fn pinned_rename_revalidates_a_warm_directory_link_with_identical_bytes() {
    use std::os::unix::fs::symlink;

    let ws = Workspace::new("rename-warm-link");
    let outside = Workspace::new("rename-warm-link-outside");
    let inside = ws.0.join("inside");
    fs::create_dir(&inside).unwrap();
    let helper = "pub fn original() {}";
    fs::write(inside.join("mod.rs"), helper).unwrap();
    fs::write(outside.0.join("mod.rs"), helper).unwrap();
    let link = ws.0.join("helper");
    symlink(&inside, &link).unwrap();
    let text = "mod helper; pub fn run() { helper::original(); }";
    let req = overlay(
        &ws,
        text,
        OverlayQuery::Rename {
            byte_offset: u32::try_from(text.find("original").unwrap()).unwrap(),
            new_name: "replacement",
        },
    );
    let mut client = worker("semantic");
    let reply = client.inspect_overlay(&req).unwrap();
    let rename = RenamePayload::from_payload_bytes(&reply.payload).unwrap();
    assert!(
        reply.complete && rename.refusal_reason.is_none(),
        "{rename:?}"
    );
    assert_eq!(rename.edits.len(), 2);
    for (path, original, expected) in [
        (
            ws.0.join("lib.rs"),
            text,
            "mod helper; pub fn run() { helper::replacement(); }",
        ),
        (link.join("mod.rs"), helper, "pub fn replacement() {}"),
    ] {
        let edit = rename
            .edits
            .iter()
            .find(|e| Path::new(&e.file) == path)
            .unwrap();
        assert_eq!(
            edit.expected_file_hash,
            Some(SnapshotHash::hash_bytes(original.as_bytes()))
        );
        let mut proposed = original.to_owned();
        let start = usize::try_from(edit.byte_start).unwrap();
        let end = usize::try_from(edit.byte_end).unwrap();
        proposed.replace_range(start..end, &edit.new_text);
        assert_eq!(proposed, expected);
    }

    fs::remove_file(&link).unwrap();
    symlink(&outside.0, &link).unwrap();
    let stale = client.inspect_overlay(&req).unwrap();
    let refused = RenamePayload::from_payload_bytes(&stale.payload).unwrap();
    assert!(
        !stale.complete && refused.refusal_reason.is_some() && refused.edits.is_empty(),
        "{refused:?}"
    );
    assert_eq!(fs::read_to_string(inside.join("mod.rs")).unwrap(), helper);
    assert_eq!(
        fs::read_to_string(outside.0.join("mod.rs")).unwrap(),
        helper
    );
    assert!(!ws.0.join("lib.rs").exists());
    client.shutdown().unwrap();
}

const ROUTED_HELPER: &str = "pub fn original() {}";

#[test]
fn pinned_rename_refuses_a_same_byte_local_link_retarget_until_refresh() {
    use std::os::unix::fs::symlink;

    let ws = Workspace::new("rename-warm-local-link");
    let targets = [ws.0.join("inside-a"), ws.0.join("inside-b")];
    for target in &targets {
        fs::create_dir(target).unwrap();
        fs::write(target.join("mod.rs"), ROUTED_HELPER).unwrap();
    }
    let link = ws.0.join("helper");
    symlink(&targets[0], &link).unwrap();
    let text = "mod helper; pub fn run() { helper::original(); }";
    let req = overlay(
        &ws,
        text,
        OverlayQuery::Rename {
            byte_offset: u32::try_from(text.find("original").unwrap()).unwrap(),
            new_name: "replacement",
        },
    );
    let assert_valid = |client: &mut AdapterClient, request: &InspectOverlayRequest<'_>| {
        let reply = client.inspect_overlay(request).unwrap();
        let rename = RenamePayload::from_payload_bytes(&reply.payload).unwrap();
        assert!(
            reply.complete && rename.refusal_reason.is_none(),
            "{rename:?}"
        );
        assert_eq!(rename.edits.len(), 2);
        for (path, source, span) in [
            (ws.0.join("lib.rs"), text, (35, 43)),
            (link.join("mod.rs"), ROUTED_HELPER, (7, 15)),
        ] {
            let edit = rename
                .edits
                .iter()
                .find(|edit| Path::new(&edit.file) == path)
                .unwrap();
            assert_eq!((edit.byte_start, edit.byte_end), span);
            assert_eq!(edit.new_text, "replacement");
            assert_eq!(
                edit.expected_file_hash,
                Some(SnapshotHash::hash_bytes(source.as_bytes()))
            );
        }
    };
    let mut client = worker("semantic");
    assert_valid(&mut client, &req);

    fs::remove_file(&link).unwrap();
    symlink(&targets[1], &link).unwrap();
    let stale = client.inspect_overlay(&req).unwrap();
    let refused = RenamePayload::from_payload_bytes(&stale.payload).unwrap();
    assert!(
        !stale.complete && refused.refusal_reason.is_some() && refused.edits.is_empty(),
        "{refused:?}"
    );

    let refreshed = InspectOverlayRequest {
        request_id: req.request_id + 1,
        base: SavedDisk(SnapshotHash::hash_bytes(b"helper -> inside-b")),
        ..req
    };
    assert_valid(&mut client, &refreshed);
    for target in targets {
        assert_eq!(
            fs::read_to_string(target.join("mod.rs")).unwrap(),
            ROUTED_HELPER
        );
    }
    assert!(!ws.0.join("lib.rs").exists());
    client.shutdown().unwrap();
}

#[test]
fn pinned_rename_refuses_when_a_directory_link_is_replaced_by_a_regular_file() {
    use std::os::unix::fs::symlink;

    let ws = Workspace::new("rename-dir-link-file");
    let saved = "pub fn original() {}";
    let unsaved = "#[inline] pub fn original() {}";
    let realdir = ws.0.join("src/realdir");
    fs::create_dir_all(&realdir).unwrap();
    fs::write(realdir.join("helper.rs"), saved).unwrap();
    let linkdir = ws.0.join("src/linkdir");
    symlink("realdir", &linkdir).unwrap();

    let text = r#"#[path = "realdir/helper.rs"] mod helper; pub fn run() { helper::original(); }"#;
    let req = InspectOverlayRequest {
        document_path: "src/lib.rs",
        ..overlay(
            &ws,
            text,
            OverlayQuery::Rename {
                byte_offset: u32::try_from(text.find("original").unwrap()).unwrap(),
                new_name: "replacement",
            },
        )
    };
    let mut client = worker("semantic");
    client
        .sync_overlay(&crate::adapter::UnsavedOverlay::new(
            req.base,
            req.session_id,
            req.document_generation,
            ws.0.join("src/linkdir/helper.rs"),
            req.document_version,
            unsaved.to_owned(),
        ))
        .unwrap();

    fs::remove_file(&linkdir).unwrap();
    fs::write(&linkdir, "not a directory\n").unwrap();

    let reply = client.inspect_overlay(&req).unwrap();
    let refused = RenamePayload::from_payload_bytes(&reply.payload).unwrap();
    assert!(
        refused.refusal_reason.is_some() && refused.edits.is_empty(),
        "{refused:?}"
    );
    assert_eq!(
        fs::read_to_string(realdir.join("helper.rs")).unwrap(),
        saved
    );
    assert_eq!(fs::read_to_string(&linkdir).unwrap(), "not a directory\n");
    assert!(!ws.0.join("src/lib.rs").exists());
    client.shutdown().unwrap();
}

const RETARGET_UNSAVED: &str = "#[inline] pub fn original() {}";
const RETARGET_LIB: &str = "mod helper; pub fn run() { helper::original(); }";

fn assert_retargeted_rename_applies(
    client: &mut AdapterClient,
    request: &InspectOverlayRequest<'_>,
    ws: &Workspace,
) {
    let reply = client.inspect_overlay(request).unwrap();
    let rename = RenamePayload::from_payload_bytes(&reply.payload).unwrap();
    assert!(
        reply.complete && rename.refusal_reason.is_none(),
        "{rename:?}"
    );
    assert_eq!(rename.edits.len(), 2, "{rename:?}");
    for (path, original, expected) in [
        (
            ws.0.join("helper/mod.rs"),
            RETARGET_UNSAVED,
            "#[inline] pub fn replacement() {}",
        ),
        (
            ws.0.join("lib.rs"),
            RETARGET_LIB,
            "mod helper; pub fn run() { helper::replacement(); }",
        ),
    ] {
        let edit = rename
            .edits
            .iter()
            .find(|edit| Path::new(&edit.file) == path)
            .unwrap();
        assert_eq!(
            edit.expected_file_hash,
            Some(SnapshotHash::hash_bytes(original.as_bytes()))
        );
        let mut proposed = original.to_owned();
        let start = usize::try_from(edit.byte_start).unwrap();
        let end = usize::try_from(edit.byte_end).unwrap();
        proposed.replace_range(start..end, &edit.new_text);
        assert_eq!(proposed, expected);
    }
}

#[test]
fn pinned_rename_refuses_a_same_byte_link_retarget_when_rustc_args_disable_the_warm_cache() {
    use std::os::unix::fs::symlink;

    let ws = Workspace::new("rename-retarget-link-args");
    let saved = "pub fn original() {}";
    let unsaved = RETARGET_UNSAVED;
    let lib_text = RETARGET_LIB;
    let targets = [ws.0.join("inside-a"), ws.0.join("inside-b")];
    for target in &targets {
        fs::create_dir(target).unwrap();
        fs::write(target.join("mod.rs"), saved).unwrap();
    }
    fs::write(ws.0.join("lib.rs"), lib_text).unwrap();
    let deps = ws.0.join("deps");
    fs::create_dir(&deps).unwrap();
    let link = ws.0.join("helper");
    symlink(&targets[0], &link).unwrap();

    let mut args = Vec::new();
    let req = InspectOverlayRequest {
        document_path: "helper/mod.rs",
        trusted: true,
        rustc_args: list(&["lib.rs"], &mut args),
        ..overlay(
            &ws,
            unsaved,
            OverlayQuery::Rename {
                byte_offset: u32::try_from(unsaved.find("original").unwrap()).unwrap(),
                new_name: "replacement",
            },
        )
    };
    let assert_refused = |client: &mut AdapterClient, request: &InspectOverlayRequest<'_>| {
        let reply = client.inspect_overlay(request).unwrap();
        let refused = RenamePayload::from_payload_bytes(&reply.payload).unwrap();
        assert!(
            refused.refusal_reason.is_some() && refused.edits.is_empty(),
            "{refused:?}"
        );
    };
    let mut client = worker("semantic");
    client
        .sync_overlay(&crate::adapter::UnsavedOverlay::new(
            req.base,
            req.session_id,
            req.document_generation,
            ws.0.join("helper/mod.rs"),
            req.document_version,
            unsaved.to_owned(),
        ))
        .unwrap();
    assert_retargeted_rename_applies(&mut client, &req, &ws);

    fs::remove_file(&link).unwrap();
    symlink(&targets[1], &link).unwrap();
    let dependency = format!("dependency={}", deps.to_str().unwrap());
    let mut linked_args = Vec::new();
    let with_dependency = InspectOverlayRequest {
        request_id: req.request_id + 1,
        rustc_args: list(&["-L", dependency.as_str(), "lib.rs"], &mut linked_args),
        ..req
    };
    assert_refused(&mut client, &with_dependency);

    let resynced = crate::adapter::UnsavedOverlay::new(
        req.base,
        req.session_id,
        req.document_generation,
        ws.0.join("helper/mod.rs"),
        req.document_version + 1,
        unsaved.to_owned(),
    );
    client.sync_overlay(&resynced).unwrap();
    let refreshed = InspectOverlayRequest {
        request_id: req.request_id + 2,
        document_version: req.document_version + 1,
        base: SavedDisk(SnapshotHash::hash_bytes(b"helper -> inside-b")),
        ..with_dependency
    };
    assert_retargeted_rename_applies(&mut client, &refreshed, &ws);
    for target in &targets {
        assert_eq!(fs::read_to_string(target.join("mod.rs")).unwrap(), saved);
    }
    assert_eq!(fs::read_to_string(ws.0.join("lib.rs")).unwrap(), lib_text);
    client.shutdown().unwrap();
}

fn routed_rename<'a>(ws: &'a Workspace, destination: &str) -> InspectOverlayRequest<'a> {
    fs::create_dir(ws.0.join("dir")).unwrap();
    fs::create_dir_all(ws.0.join("sub/dir")).unwrap();
    for file in ["helper.rs", "sub/helper.rs"] {
        fs::write(ws.0.join(file), ROUTED_HELPER).unwrap();
    }
    std::os::unix::fs::symlink(destination, ws.0.join("link")).unwrap();
    let text = r#"#[path="link/../helper.rs"] mod helper; pub fn run() { helper::original() }"#;
    overlay(
        ws,
        text,
        OverlayQuery::Rename {
            byte_offset: u32::try_from(text.find("original").unwrap()).unwrap(),
            new_name: "replacement",
        },
    )
}

#[test]
fn admission_navigation_never_attributes_routed_definitions_to_an_unrelated_overlay() {
    let ws = Workspace::new("navigation-routed-definition");
    let routed = routed_rename(&ws, "sub/dir");
    let mut client = worker("semantic");
    client
        .sync_overlay(&crate::adapter::UnsavedOverlay::new(
            routed.base,
            routed.session_id,
            routed.document_generation,
            ws.0.join("helper.rs"),
            routed.document_version,
            "pub fn unrelated() {}".to_owned(),
        ))
        .unwrap();

    let physical = ws.0.join("sub/helper.rs").canonicalize().unwrap();
    let assert_original = |span: &crate::adapter::OverlaySpan| {
        assert_eq!(fs::canonicalize(&span.file).unwrap(), physical, "{span:?}");
        assert_eq!((span.byte_start, span.byte_end), (7, 15), "{span:?}");
        let source = fs::read_to_string(&span.file).unwrap();
        assert_eq!(&source[7..15], "original");
    };
    let corrected = routed.document_text.replace("link/..", "sub");
    for (request_id, text, recovery) in [
        (10, routed.document_text, false),
        (12, routed.document_text, false),
        (14, corrected.as_str(), true),
    ] {
        let query = OverlayQuery::Definition {
            byte_offset: u32::try_from(text.find("original").unwrap()).unwrap(),
        };
        let req = InspectOverlayRequest {
            request_id,
            document_version: routed.document_version + i32::from(recovery),
            ..overlay(&ws, text, query)
        };
        let reply = client.inspect_overlay(&req).unwrap();
        assert!(!recovery || reply.complete, "{reply:?}");
        let locations = if reply.payload.is_empty() {
            LocationsPayload::default()
        } else {
            LocationsPayload::from_payload_bytes(&reply.payload).unwrap()
        };
        if reply.complete || !locations.0.is_empty() {
            assert_eq!(locations.0.len(), 1, "{reply:?}");
            assert_original(&locations.0[0]);
        }

        let reply = client
            .inspect_overlay(&InspectOverlayRequest {
                request_id: request_id + 1,
                query: OverlayQuery::WorkspaceSymbols { query: "original" },
                ..req
            })
            .unwrap();
        assert!(!recovery || reply.complete, "{reply:?}");
        let symbols = if reply.payload.is_empty() {
            crate::adapter::WorkspaceSymbolsPayload::default()
        } else {
            crate::adapter::WorkspaceSymbolsPayload::from_payload_bytes(&reply.payload).unwrap()
        };
        if reply.complete || !symbols.0.is_empty() {
            assert_eq!(symbols.0.len(), 1, "{reply:?}");
            assert_eq!(symbols.0[0].name, "original");
            assert_original(&symbols.0[0].span);
        }
    }
    client.shutdown().unwrap();
}

#[test]
fn external_navigation_requires_the_physical_module_identity() {
    use crate::adapter::{OverlaySpan, UnsavedOverlay, WorkspaceSymbolsPayload};

    let ws = Workspace::new("external-navigation");
    let project = ws.0.join("project");
    fs::create_dir(&project).unwrap();
    fs::create_dir_all(ws.0.join("sub/dir")).unwrap();
    std::os::unix::fs::symlink("sub/dir", ws.0.join("link")).unwrap();
    let decoy = ws.0.join("helper.rs");
    fs::write(&decoy, "pub fn unrelated() {}").unwrap();
    let physical = ws.0.join("sub/helper.rs");
    fs::write(&physical, ROUTED_HELPER).unwrap();
    let physical = physical.canonicalize().unwrap();
    let source = fs::read_to_string(&physical).unwrap();
    let assert_original = |span: &OverlaySpan| {
        assert_eq!(fs::canonicalize(&span.file).unwrap(), physical, "{span:?}");
        let start = usize::try_from(span.byte_start).unwrap();
        let end = usize::try_from(span.byte_end).unwrap();
        assert_eq!(source.get(start..end), Some("original"), "{span:?}");
    };

    let text = r#"#[path="../link/../helper.rs"] mod helper; pub fn run() { helper::original() }"#;
    let corrected = text.replace("link/..", "sub");
    let [routed, mut direct] = [text, corrected.as_str()].map(|text| {
        let query = OverlayQuery::Definition {
            byte_offset: u32::try_from(text.find("original").unwrap()).unwrap(),
        };
        InspectOverlayRequest {
            workspace_root: project.to_str().unwrap(),
            ..overlay(&ws, text, query)
        }
    });
    direct.document_version += 1;

    let check = |client: &mut AdapterClient, root: &InspectOverlayRequest<'_>, request_id| {
        let req = InspectOverlayRequest {
            request_id,
            ..*root
        };
        let definition = client.inspect_overlay(&req).unwrap();
        let locations = if definition.payload.is_empty() {
            LocationsPayload::default()
        } else {
            LocationsPayload::from_payload_bytes(&definition.payload).unwrap()
        };
        if definition.complete || !locations.0.is_empty() {
            assert_eq!(locations.0.len(), 1, "{definition:?}");
            assert_original(&locations.0[0]);
        }

        let search = client
            .inspect_overlay(&InspectOverlayRequest {
                request_id: request_id + 1,
                query: OverlayQuery::WorkspaceSymbols { query: "original" },
                ..req
            })
            .unwrap();
        let symbols = if search.payload.is_empty() {
            WorkspaceSymbolsPayload::default()
        } else {
            WorkspaceSymbolsPayload::from_payload_bytes(&search.payload).unwrap()
        };
        if search.complete || !symbols.0.is_empty() {
            assert_eq!(symbols.0.len(), 1, "{search:?}");
            assert_eq!(symbols.0[0].name, "original");
            assert_original(&symbols.0[0].span);
        }
        (definition.complete, search.complete)
    };

    let unsaved = UnsavedOverlay::new(
        routed.base,
        routed.session_id,
        routed.document_generation,
        decoy,
        routed.document_version,
        "pub fn unsaved() {}".to_owned(),
    );
    for open in [true, false] {
        let mut client = worker("semantic");
        if open {
            client.sync_overlay(&unsaved).unwrap();
        }
        check(&mut client, &routed, 10);
        check(&mut client, &routed, 12);
        assert_eq!(check(&mut client, &direct, 14), (true, true), "open={open}");
        client.shutdown().unwrap();
    }
}

#[test]
fn admission_navigation_requires_the_module_to_still_resolve_to_the_routed_overlay() {
    use std::os::unix::fs::symlink;

    use crate::adapter::HoverPayload;

    let ws = Workspace::new("navigation-routed-overlay");
    let helper = ws.0.join("helper.rs");
    fs::create_dir_all(ws.0.join("sub/dir")).unwrap();
    symlink("sub/dir", ws.0.join("link")).unwrap();
    fs::write(ws.0.join("lib.rs"), "mod helper;").unwrap();
    fs::write(&helper, "pub fn on_disk() {}").unwrap();
    fs::write(ws.0.join("sub/helper.rs"), "pub fn saved() {}").unwrap();

    let mut args = Vec::new();
    let req = InspectOverlayRequest {
        document_path: "link/../helper.rs",
        rustc_args: list(&["--crate-type=lib", "lib.rs"], &mut args),
        ..overlay(
            &ws,
            "pub fn unsaved() {}",
            OverlayQuery::Hover { byte_offset: 8 },
        )
    };
    let physical = ws.0.join("sub/helper.rs").canonicalize().unwrap();
    assert_eq!(
        ws.0.join(req.document_path).canonicalize().unwrap(),
        physical
    );
    let assert_unsaved = |span: &crate::adapter::OverlaySpan| {
        assert_eq!(fs::canonicalize(&span.file).unwrap(), physical, "{span:?}");
        let start = usize::try_from(span.byte_start).unwrap();
        let end = usize::try_from(span.byte_end).unwrap();
        assert_eq!(
            req.document_text.get(start..end),
            Some("unsaved"),
            "{span:?}"
        );
    };
    let mut client = worker("semantic");
    let mut check = |first_id: u64, expected_module: &Path| {
        let module = helper.canonicalize().unwrap();
        assert_eq!(module, expected_module);
        for request_id in [first_id, first_id + 2] {
            let hover_reply = client
                .inspect_overlay(&InspectOverlayRequest { request_id, ..req })
                .unwrap();
            let hover = if hover_reply.payload.is_empty() {
                HoverPayload::default()
            } else {
                HoverPayload::from_payload_bytes(&hover_reply.payload).unwrap()
            };
            let definition_reply = client
                .inspect_overlay(&InspectOverlayRequest {
                    request_id: request_id + 1,
                    query: OverlayQuery::Definition { byte_offset: 8 },
                    ..req
                })
                .unwrap();
            let locations = if definition_reply.payload.is_empty() {
                LocationsPayload::default()
            } else {
                LocationsPayload::from_payload_bytes(&definition_reply.payload).unwrap()
            };

            if module != physical {
                assert!(!hover_reply.complete && !definition_reply.complete);
                assert_eq!(hover, HoverPayload::default(), "request {request_id}");
                assert!(locations.0.is_empty(), "{locations:?}");
                continue;
            }
            assert!(hover_reply.complete, "{hover_reply:?}");
            let contents = hover.contents.as_deref().unwrap();
            assert!(contents.contains("unsaved"), "{hover:?}");
            assert_unsaved(hover.span.as_ref().unwrap());
            assert!(definition_reply.complete, "{definition_reply:?}");
            assert_eq!(locations.0.len(), 1, "{locations:?}");
            assert_unsaved(&locations.0[0]);
        }
    };

    let ordinary = helper.canonicalize().unwrap();
    assert_ne!(ordinary, physical);
    check(10, &ordinary);
    fs::remove_file(&helper).unwrap();
    symlink("sub/helper.rs", &helper).unwrap();
    check(14, &physical);
    fs::remove_file(&helper).unwrap();
    fs::write(&helper, req.document_text).unwrap();
    check(18, &ordinary);
    client.shutdown().unwrap();
}

fn assert_routed_files_untouched(ws: &Workspace) {
    for file in ["helper.rs", "sub/helper.rs"] {
        assert_eq!(fs::read_to_string(ws.0.join(file)).unwrap(), ROUTED_HELPER);
    }
    assert!(!ws.0.join("lib.rs").exists());
}

#[test]
fn resolve_rename_rejects_a_warm_internal_retarget_even_with_identical_bytes() {
    let ws = Workspace::new("rename-internal-retarget");
    let req = routed_rename(&ws, "dir");
    let mut client = worker("semantic");
    let reply = client.inspect_overlay(&req).unwrap();
    let rename = RenamePayload::from_payload_bytes(&reply.payload).unwrap();
    assert!(
        reply.complete && rename.refusal_reason.is_none(),
        "{rename:?}"
    );
    assert_eq!(rename.edits.len(), 2);
    for (file, text) in [("lib.rs", req.document_text), ("helper.rs", ROUTED_HELPER)] {
        let path = ws.0.join(file);
        let edit = rename
            .edits
            .iter()
            .find(|edit| Path::new(&edit.file) == path)
            .unwrap();
        let start = usize::try_from(edit.byte_start).unwrap();
        let end = usize::try_from(edit.byte_end).unwrap();
        assert_eq!(&text[start..end], "original");
        assert_eq!(edit.new_text, "replacement");
        assert_eq!(
            edit.expected_file_hash,
            Some(SnapshotHash::hash_bytes(text.as_bytes()))
        );
    }
    assert_routed_files_untouched(&ws);

    let link = ws.0.join("link");
    fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink("sub/dir", link).unwrap();
    let stale = client.inspect_overlay(&req).unwrap();
    let refused = RenamePayload::from_payload_bytes(&stale.payload).unwrap();
    assert!(
        !stale.complete && refused.refusal_reason.is_some() && refused.edits.is_empty(),
        "{refused:?}"
    );
    assert_routed_files_untouched(&ws);
    client.shutdown().unwrap();
}

#[test]
fn resolve_rename_refuses_a_cold_internal_path_mismatch_on_disk_or_under_an_overlay() {
    let ws = Workspace::new("rename-internal-mismatch");
    let req = routed_rename(&ws, "sub/dir");
    let mut client = worker("semantic");
    for open in [false, true] {
        if open {
            client
                .sync_overlay(&crate::adapter::UnsavedOverlay::new(
                    req.base,
                    req.session_id,
                    req.document_generation,
                    ws.0.join("helper.rs"),
                    req.document_version,
                    ROUTED_HELPER.to_owned(),
                ))
                .unwrap();
        }
        let reply = client.inspect_overlay(&req).unwrap();
        let refused = RenamePayload::from_payload_bytes(&reply.payload).unwrap();
        assert!(
            refused.refusal_reason.is_some() && refused.edits.is_empty(),
            "open={open}: {refused:?}"
        );
        assert_routed_files_untouched(&ws);
    }
    client.shutdown().unwrap();
}

const ROUTED_ROOT: &str = "link/../lib.rs";

fn root_rename<'a>(ws: &'a Workspace, destination: &str) -> InspectOverlayRequest<'a> {
    fs::create_dir(ws.0.join("dir")).unwrap();
    fs::create_dir_all(ws.0.join("sub/dir")).unwrap();
    for file in ["lib.rs", "sub/lib.rs"] {
        fs::write(ws.0.join(file), ROUTED_HELPER).unwrap();
    }
    std::os::unix::fs::symlink(destination, ws.0.join("link")).unwrap();
    overlay(
        ws,
        ROUTED_HELPER,
        OverlayQuery::Rename {
            byte_offset: 7,
            new_name: "replacement",
        },
    )
}

fn assert_bound_root(client: &mut AdapterClient, req: &InspectOverlayRequest<'_>, file: &Path) {
    let reply = client.inspect_overlay(req).unwrap();
    let rename = RenamePayload::from_payload_bytes(&reply.payload).unwrap();
    assert!(
        reply.complete && rename.refusal_reason.is_none(),
        "{rename:?}"
    );
    assert_eq!(rename.edits.len(), 1, "{rename:?}");
    let edit = &rename.edits[0];
    assert_eq!(Path::new(&edit.file), file);
    assert_eq!(edit.expected_file_hash, Some(req.overlay_hash));
    let mut proposed = req.document_text.to_owned();
    proposed.replace_range(
        usize::try_from(edit.byte_start).unwrap()..usize::try_from(edit.byte_end).unwrap(),
        &edit.new_text,
    );
    assert_eq!(proposed, "pub fn replacement() {}");
}

fn retarget_root(ws: &Workspace) {
    let link = ws.0.join("link");
    fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink("sub/dir", link).unwrap();
}

fn assert_root_refused(client: &mut AdapterClient, req: &InspectOverlayRequest<'_>) {
    let root = Path::new(req.workspace_root);
    assert_eq!(
        root.join(ROUTED_ROOT).canonicalize().unwrap(),
        root.join("sub/lib.rs").canonicalize().unwrap()
    );
    let reply = client.inspect_overlay(req).unwrap();
    let rename = RenamePayload::from_payload_bytes(&reply.payload).unwrap();
    assert!(
        !reply.complete && rename.refusal_reason.is_some() && rename.edits.is_empty(),
        "{rename:?}"
    );
    for file in ["lib.rs", "sub/lib.rs"] {
        assert_eq!(fs::read_to_string(root.join(file)).unwrap(), ROUTED_HELPER);
    }
}

#[test]
fn third_diagnostics_use_the_unsaved_routed_root_instead_of_a_clean_disk_alias() {
    let ws = Workspace::new("diagnostic-root-route");
    let text = "pub fn f() { let _: bool = 1; }";
    let req = InspectOverlayRequest {
        document_path: ROUTED_ROOT,
        document_text: text,
        overlay_hash: SnapshotHash::hash_bytes(text.as_bytes()),
        query: OverlayQuery::SemanticDiagnostics,
        ..root_rename(&ws, "sub/dir")
    };
    let mut client = worker("semantic");
    let reply = client.inspect_overlay(&req).unwrap();
    assert!(
        !reply.complete
            && reply
                .diagnostics
                .iter()
                .any(|diag| diag.code.as_deref() == Some("E0308") && diag.file.ends_with("lib.rs")),
        "{reply:?}"
    );
    client.shutdown().unwrap();
}

#[test]
fn third_rename_rechecks_the_requested_document_even_when_the_open_path_is_normalized() {
    let ws = Workspace::new("document-route");
    let mut args = Vec::new();
    let req = InspectOverlayRequest {
        rustc_args: list(&["lib.rs"], &mut args),
        ..root_rename(&ws, "dir")
    };
    let mut client = worker("semantic");
    assert_bound_root(&mut client, &req, &ws.0.join("lib.rs"));
    let routed = InspectOverlayRequest {
        document_path: ROUTED_ROOT,
        ..req
    };
    assert_bound_root(&mut client, &routed, &ws.0.join("lib.rs"));
    retarget_root(&ws);
    assert_root_refused(&mut client, &routed);
    client.shutdown().unwrap();
}

#[test]
fn third_rename_rechecks_the_explicit_absolute_root_on_warm_reuse() {
    let ws = Workspace::new("explicit-root-route");
    let absolute = ws.0.join(ROUTED_ROOT);
    let mut args = Vec::new();
    let req = InspectOverlayRequest {
        rustc_args: list(&[absolute.to_str().unwrap()], &mut args),
        ..root_rename(&ws, "dir")
    };
    let mut client = worker("semantic");
    assert_bound_root(&mut client, &req, &ws.0.join("lib.rs"));
    retarget_root(&ws);
    assert_root_refused(&mut client, &req);
    client.shutdown().unwrap();
}

#[test]
fn third_rename_preserves_the_synced_spelling_until_close_and_reopen() {
    let ws = Workspace::new("synced-root-route");
    assert_synced_root_lifetime(&ws, [(ws.0.join(ROUTED_ROOT), 3)]);
    for history in [
        [("./lib.rs", 2), (ROUTED_ROOT, 3)],
        [("./lib.rs", 3), (ROUTED_ROOT, 3)],
        [(ROUTED_ROOT, 2), ("./lib.rs", 3)],
    ] {
        let ws = Workspace::new("multiple-synced-root-routes");
        assert_synced_root_lifetime(
            &ws,
            history.map(|(path, version)| (PathBuf::from(path), version)),
        );
    }
}

fn assert_synced_root_lifetime(ws: &Workspace, history: impl IntoIterator<Item = (PathBuf, i32)>) {
    let req = root_rename(ws, "dir");
    let mut client = worker("semantic");
    for (path, version) in history {
        client
            .sync_overlay(&crate::adapter::UnsavedOverlay::new(
                req.base,
                req.session_id,
                req.document_generation,
                path,
                version,
                req.document_text.to_owned(),
            ))
            .unwrap();
    }
    assert_bound_root(&mut client, &req, &ws.0.join("lib.rs"));
    retarget_root(ws);
    assert_root_refused(&mut client, &req);
    client
        .close_overlay(req.session_id, req.document_path)
        .unwrap();
    assert!(client.inspect_overlay(&req).is_err());
    let reopened = InspectOverlayRequest {
        document_generation: req.document_generation + 1,
        document_version: 1,
        ..req
    };
    assert_bound_root(&mut client, &reopened, &ws.0.join("lib.rs"));
    client.shutdown().unwrap();
}

#[test]
fn third_rename_refuses_cold_document_and_root_mismatches_independently() {
    let ws = Workspace::new("cold-root-route");
    let req = root_rename(&ws, "sub/dir");
    let absolute = ws.0.join(ROUTED_ROOT);
    let mut args = Vec::new();
    for request in [
        InspectOverlayRequest {
            document_path: absolute.to_str().unwrap(),
            ..req
        },
        InspectOverlayRequest {
            rustc_args: list(&[ROUTED_ROOT], &mut args),
            ..req
        },
    ] {
        let mut client = worker("semantic");
        assert_root_refused(&mut client, &request);
        client.shutdown().unwrap();
    }
}

#[test]
fn third_rename_accepts_only_matching_virtual_suffixes_without_creating_them() {
    let ws = Workspace::new("virtual-root-route");
    let req = InspectOverlayRequest {
        document_path: "link/../src/lib.rs",
        ..root_rename(&ws, "dir")
    };
    let mut client = worker("semantic");
    assert_bound_root(&mut client, &req, &ws.0.join("src/lib.rs"));
    retarget_root(&ws);
    assert_root_refused(&mut client, &req);
    assert!(!ws.0.join("src").exists());
    assert!(!ws.0.join("sub/src").exists());
    client.shutdown().unwrap();
}

#[test]
fn pinned_rename_does_not_treat_a_dangling_link_as_a_new_document() {
    let ws = Workspace::new("rename-dangling");
    let outside = Workspace::new("rename-dangling-outside");
    let missing = outside.0.join("missing.rs");
    std::os::unix::fs::symlink(&missing, ws.0.join("lib.rs")).unwrap();
    let mut client = worker("semantic");
    let req = overlay(
        &ws,
        "pub fn original() {}",
        OverlayQuery::Rename {
            byte_offset: 7,
            new_name: "replacement",
        },
    );
    let reply = client.inspect_overlay(&req).unwrap();
    let refused = RenamePayload::from_payload_bytes(&reply.payload).unwrap();
    assert!(
        refused.refusal_reason.is_some() && refused.edits.is_empty(),
        "{refused:?}"
    );
    assert!(!missing.exists());
    client.shutdown().unwrap();
}

#[test]
fn pinned_rename_requires_a_local_destination_for_an_unsaved_document() {
    use std::os::unix::fs::symlink;

    let ws = Workspace::new("rename-new-document");
    let outside = Workspace::new("rename-new-document-outside");
    let mut client = worker("semantic");
    let req = InspectOverlayRequest {
        document_path: "src/lib.rs",
        ..overlay(
            &ws,
            "pub fn original() {}",
            OverlayQuery::Rename {
                byte_offset: 7,
                new_name: "replacement",
            },
        )
    };
    let first = client.inspect_overlay(&req).unwrap();
    let rename = RenamePayload::from_payload_bytes(&first.payload).unwrap();
    assert_eq!(rename.edits.len(), 1, "{rename:?}");
    assert_eq!(rename.edits[0].new_text, "replacement");
    symlink(&outside.0, ws.0.join("src")).unwrap();
    for _ in 0..2 {
        let reply = client.inspect_overlay(&req).unwrap();
        let refused = RenamePayload::from_payload_bytes(&reply.payload).unwrap();
        assert!(
            refused.refusal_reason.is_some() && refused.edits.is_empty(),
            "{refused:?}"
        );
    }
    assert!(!outside.0.join("lib.rs").exists());
    fs::remove_file(ws.0.join("src")).unwrap();
    let restored = client
        .inspect_overlay(&InspectOverlayRequest {
            query: OverlayQuery::SemanticDiagnostics,
            ..req
        })
        .unwrap();
    assert!(restored.complete, "{restored:?}");
    let reply = client.inspect_overlay(&req).unwrap();
    let local = RenamePayload::from_payload_bytes(&reply.payload).unwrap();
    assert_eq!(local.edits.len(), 1, "{local:?}");
    assert_eq!(local.edits[0].file, rename.edits[0].file);
    assert_eq!(local.edits[0].new_text, "replacement");
    client.shutdown().unwrap();
}

#[test]
fn closed_module_changes_invalidate_warm_analysis_even_for_an_unchanged_overlay() {
    let ws = Workspace::new("closed-source-revalidation");
    let helper = ws.0.join("helper.rs");
    fs::write(&helper, "pub fn get() -> bool { true }").unwrap();
    let mut client = worker("semantic");
    let req = overlay(
        &ws,
        "mod helper; fn run() -> bool { helper::get() }",
        OverlayQuery::SemanticDiagnostics,
    );
    assert!(client.inspect_overlay(&req).unwrap().complete);
    fs::write(&helper, "pub fn get() -> i32 { 1234 }").unwrap();
    let changed = client.inspect_overlay(&req).unwrap();
    assert!(
        !changed.complete
            && changed
                .diagnostics
                .iter()
                .any(|d| d.code.as_deref() == Some("E0308")),
        "{changed:?}"
    );
    fs::write(&helper, "pub fn get() -> bool { true }").unwrap();
    assert!(client.inspect_overlay(&req).unwrap().complete);
    fs::create_dir(ws.0.join("helper")).unwrap();
    fs::write(ws.0.join("helper/mod.rs"), "").unwrap();
    let ambiguous = client.inspect_overlay(&req).unwrap();
    assert!(
        !ambiguous.complete
            && ambiguous
                .diagnostics
                .iter()
                .any(|d| d.code.as_deref() == Some("E0761")),
        "{ambiguous:?}"
    );
    client.shutdown().unwrap();
}

#[test]
fn signature_indices_follow_argument_spans_not_commas_inside_expressions() {
    let ws = Workspace::new("argument-spans");
    let mut client = worker("semantic");
    let text = r#"struct S;
        impl S { fn apply(&self, left: i32, right: i32) {} }
        fn pair(a: &str, b: i32) -> i32 { b }
        fn run(op: fn(i32,i32)->i32, last: i32) {}
        fn go() {
            S.apply(pair(",", 13), 27);
            run(|a, b| a + b, 42);
            pair("a,b", 51);
        }"#;
    for (cursor, function, parameter, count) in [
        ("13", "pair", 1, 2),
        ("27", "apply", 2, 3),
        ("a + b", "run", 0, 2),
        ("42", "run", 1, 2),
        ("51", "pair", 1, 2),
    ] {
        let byte_offset = u32::try_from(text.find(cursor).unwrap()).unwrap();
        let answer = client
            .inspect_overlay(&overlay(
                &ws,
                text,
                OverlayQuery::SignatureHelp { byte_offset },
            ))
            .unwrap();
        let sig = SignatureHelpPayload::from_payload_bytes(&answer.payload).unwrap();
        assert!(
            answer.complete && sig.signatures[0].label.contains(function),
            "{sig:?}"
        );
        assert_eq!(sig.signatures[0].params.len(), count);
        assert_eq!(sig.active_parameter, parameter, "{cursor}: {sig:?}");
    }
    client.shutdown().unwrap();
}

fn probe_without_target_env(root: &Path, home: &Path) -> AdapterResponse {
    let mut child = Command::new(adapter_binary())
        .arg("--ipc")
        .current_dir(root)
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut bytes = Vec::new();
    AdapterRequest::ProbeCargoLayout {
        workspace_root: root.to_str().unwrap(),
        cargo_home: home.to_str(),
        fetch_if_missing: false,
    }
    .encode(&mut WireWriter::new(&mut bytes))
    .unwrap();
    write_frame(&mut child.stdin.take().unwrap(), &bytes).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let frame = read_frame(
        &mut output.stdout.as_slice(),
        &mut bytes,
        DEFAULT_MAX_FRAME_BYTES,
    )
    .unwrap()
    .unwrap();
    AdapterResponse::decode(&mut WireReader::new(frame)).unwrap()
}

#[test]
fn layout_uses_cargo_config_priority_and_workspace_relative_build_outputs() {
    let ws = Workspace::new("cargo-priority");
    let home = ws.0.join("home");
    let member = ws.0.join("member");
    for dir in [
        &home,
        &ws.0.join(".cargo"),
        &member.join(".cargo"),
        &member.join("src"),
    ] {
        fs::create_dir_all(dir).unwrap();
    }
    fs::write(
        ws.0.join("Cargo.toml"),
        "[workspace]\nresolver='3'\nmembers=['member']\n",
    )
    .unwrap();
    fs::write(
        member.join("Cargo.toml"),
        "[package]\nname='demo'\nversion='1.0.0'\nedition='2024'\n",
    )
    .unwrap();
    fs::write(member.join("src/lib.rs"), "pub fn f() {}").unwrap();
    let global = home.join("config.toml");
    let workspace = ws.0.join(".cargo/config.toml");
    let legacy = member.join(".cargo/config");
    let ignored = member.join(".cargo/config.toml");
    fs::write(&global, "[build]\ntarget-dir='global'\n").unwrap();
    fs::write(&workspace, "[build]\ntarget-dir='parent'\n").unwrap();
    fs::write(&ignored, "[build]\ntarget-dir='other'\n").unwrap();
    fs::write(&legacy, "build.target-dir='legacy'\n").unwrap();
    for target in [
        member.join("legacy"),
        ws.0.join("parent"),
        ws.0.join("target"),
    ] {
        let output = Command::new(env!("CARGO"))
            .current_dir(&member)
            .env("CARGO_HOME", &home)
            .env_remove("CARGO_TARGET_DIR")
            .env_remove("CARGO_BUILD_TARGET_DIR")
            .env_remove("CARGO_BUILD_BUILD_DIR")
            .args(["build", "--offline"])
            .output()
            .unwrap();
        assert!(
            output.status.success() && target.join("debug/libdemo.rlib").is_file(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let AdapterResponse::CargoLayout {
            config_files,
            target_dir,
            ..
        } = probe_without_target_env(&member, &home)
        else {
            panic!("missing layout")
        };
        assert_eq!(Path::new(&target_dir), target);
        let local: Vec<_> = config_files
            .iter()
            .map(Path::new)
            .filter(|p| p.starts_with(&ws.0))
            .collect();
        assert_eq!(
            local,
            [&global, &workspace, &legacy]
                .into_iter()
                .filter(|path| path.exists())
                .collect::<Vec<_>>()
        );
        if legacy.exists() {
            fs::remove_file(&legacy).unwrap();
            fs::remove_file(&ignored).unwrap();
        } else if workspace.exists() {
            fs::remove_file(&workspace).unwrap();
            fs::remove_file(&global).unwrap();
        }
    }
}

#[test]
fn included_configs_take_effect_before_their_owner_and_resolve_paths_from_their_location() {
    let ws = Workspace::new("config-inclusion");
    let home = ws.0.join("home");
    let configs = ws.0.join(".cargo");
    fs::create_dir_all(configs.join("common")).unwrap();
    fs::create_dir_all(&home).unwrap();
    fs::create_dir(ws.0.join("src")).unwrap();
    fs::write(
        ws.0.join("Cargo.toml"),
        "[workspace]\n[package]\nname='single'\nversion='1.0.0'\nedition='2024'\n",
    )
    .unwrap();
    fs::write(ws.0.join("src/lib.rs"), "pub fn f() {}").unwrap();
    let owner = configs.join("config.toml");
    let base = configs.join("common/base.toml");
    let shared = configs.join("shared.toml");
    fs::write(
        &owner,
        "include = ['shared.toml', { path = 'absent.toml', optional = true }]\n",
    )
    .unwrap();
    fs::write(&shared, "include = ['common/base.toml']\n").unwrap();
    fs::write(&base, "[build]\ntarget-dir='included-target'\n").unwrap();
    let target = configs.join("included-target");
    let built = Command::new(env!("CARGO"))
        .current_dir(&ws.0)
        .env("CARGO_HOME", &home)
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .env_remove("CARGO_BUILD_BUILD_DIR")
        .args(["build", "--offline"])
        .output()
        .unwrap();
    assert!(
        built.status.success() && target.join("debug/libsingle.rlib").is_file(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let AdapterResponse::CargoLayout {
        config_files,
        target_dir,
        ..
    } = probe_without_target_env(&ws.0, &home)
    else {
        panic!("missing layout")
    };
    assert_eq!(Path::new(&target_dir), target);
    let files: Vec<_> = config_files
        .iter()
        .map(Path::new)
        .filter(|p| p.starts_with(&ws.0))
        .collect();
    assert_eq!(files, [base.as_path(), shared.as_path(), owner.as_path()]);
    fs::write(&shared, "include=['config.toml']\n").unwrap();
    assert!(matches!(
        probe_without_target_env(&ws.0, &home),
        AdapterResponse::Error { .. }
    ));
}
