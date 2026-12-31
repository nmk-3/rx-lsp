//! View-only inherent impl parents for hierarchical outline clients.
use serde_json::{json, Value};
use std::{
    io::{BufRead, Read, Write},
    process::{Command, Stdio},
};

const URI: &str = "file:///outline.rs";

fn exchange(src: &str, hierarchy: bool) -> (Value, Value) {
    let frames = [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":null,"capabilities":{"textDocument":{"documentSymbol":{"hierarchicalDocumentSymbolSupport":hierarchy}}}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":URI,"languageId":"rust","version":1,"text":src}}}),
        json!({"jsonrpc":"2.0","id":10,"method":"textDocument/documentSymbol","params":{"textDocument":{"uri":URI}}}),
        json!({"jsonrpc":"2.0","id":11,"method":"workspace/symbol","params":{"query":"impl "}}),
        json!({"jsonrpc":"2.0","id":999,"method":"shutdown","params":null}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ];
    let mut server = Command::new(env!("CARGO_BIN_EXE_rx-lsp"))
        .arg("--stdio")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = server.stdin.take().unwrap();
    let output = std::thread::scope(|scope| {
        scope.spawn(move || {
            for message in frames {
                let body = message.to_string();
                write!(stdin, "Content-Length: {}\r\n\r\n{}", body.len(), body).unwrap();
            }
        });
        server.wait_with_output().unwrap()
    });
    assert!(output.status.success());
    let mut bytes = output.stdout.as_slice();
    let mut replies = Vec::new();
    while !bytes.is_empty() {
        let mut length = None;
        loop {
            let mut header = String::new();
            assert_ne!(bytes.read_line(&mut header).unwrap(), 0);
            if header == "\r\n" {
                break;
            }
            let (key, value) = header.split_once(':').unwrap();
            if key.eq_ignore_ascii_case("Content-Length") {
                length = Some(value.trim().parse::<usize>().unwrap());
            }
        }
        let mut body = vec![0; length.unwrap()];
        bytes.read_exact(&mut body).unwrap();
        replies.push(serde_json::from_slice::<Value>(&body).unwrap());
    }
    let result = |id| replies.iter().find(|r| r["id"] == id).unwrap()["result"].clone();
    (result(10), result(11))
}

fn point(src: &str, at: usize) -> Value {
    let before = &src[..at];
    json!({"line":before.matches('\n').count(),"character":before.rsplit('\n').next().unwrap().encode_utf16().count()})
}

fn range(src: &str, start: usize, end: usize) -> Value {
    json!({"start":point(src,start),"end":point(src,end)})
}

fn names(items: &Value) -> Vec<&str> {
    items
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["name"].as_str().unwrap())
        .collect()
}

fn check_impl(src: &str, node: &Value, start: usize, end: usize, owner: &str, expected: &[&str]) {
    assert_eq!(node["name"], format!("impl {owner}"));
    assert_eq!(node["kind"], 3);
    assert_eq!(node["detail"], "inherent implementation");
    assert_eq!(node["range"], range(src, start, end));
    let sel = start + "impl ".len();
    assert_eq!(node["selectionRange"], range(src, sel, sel + owner.len()));
    assert_eq!(names(&node["children"]), expected);
}

#[test]
fn ordinary_impls_group_exact_members_and_leave_flat_output_unchanged() {
    let src = "// 🌱\nstruct Counter;\nstruct Timer;\n/*🌱*/ impl Counter {\n    fn new() -> Self { Self }\n    fn get(&self) -> i32 { 1 }\n    const LIMIT: i32 = 2;\n}\nimpl Timer {\n    fn new() -> Self { Self }\n    fn get(&self) -> i32 { 3 }\n}\nfn independent() {}\n";
    let (hierarchy, indexed) = exchange(src, true);
    assert_eq!(
        names(&hierarchy),
        [
            "Counter",
            "Timer",
            "impl Counter",
            "impl Timer",
            "independent"
        ]
    );
    // View-only parent does not appear in workspace index.
    assert!(indexed.as_array().unwrap().is_empty());
    let a = src.find("impl Counter").unwrap();
    let b = src.find("impl Timer").unwrap();
    check_impl(
        src,
        &hierarchy[2],
        a,
        src[..b].rfind('}').unwrap() + 1,
        "Counter",
        &["new", "get", "LIMIT"],
    );
    check_impl(
        src,
        &hierarchy[3],
        b,
        src[..src.find("fn independent").unwrap()]
            .rfind('}')
            .unwrap()
            + 1,
        "Timer",
        &["new", "get"],
    );
    let (flat, _) = exchange(src, false);
    assert_eq!(
        names(&flat),
        [
            "Counter",
            "Timer",
            "new",
            "get",
            "LIMIT",
            "new",
            "get",
            "independent"
        ]
    );
    for (i, owner, name, decl, head) in [
        (
            2,
            "Counter",
            "new",
            "fn new() -> Self { Self }",
            "fn new() -> Self",
        ),
        (
            3,
            "Counter",
            "get",
            "fn get(&self) -> i32 { 1 }",
            "fn get(&self) -> i32",
        ),
        (
            4,
            "Counter",
            "LIMIT",
            "const LIMIT: i32 = 2;",
            "const LIMIT: i32 = 2;",
        ),
        (
            5,
            "Timer",
            "new",
            "fn new() -> Self { Self }",
            "fn new() -> Self",
        ),
        (
            6,
            "Timer",
            "get",
            "fn get(&self) -> i32 { 3 }",
            "fn get(&self) -> i32",
        ),
    ] {
        let group = if owner == "Counter" { 2 } else { 3 };
        let j = if group == 2 { i - 2 } else { i - 5 };
        let child = &hierarchy[group]["children"][j];
        let base = if group == 2 { a } else { b };
        let start = base + src[base..].find(decl).unwrap();
        let at = start + decl.find(name).unwrap();
        assert_eq!(flat[i]["name"], name);
        assert_eq!(flat[i]["containerName"], owner);
        assert_eq!(flat[i]["kind"], child["kind"]);
        assert_eq!(
            flat[i]["location"],
            json!({"uri":URI,"range":range(src,start,start+decl.len())})
        );
        assert_eq!(child["range"], flat[i]["location"]["range"]);
        assert_eq!(child["selectionRange"], range(src, at, at + name.len()));
        assert_eq!(child["detail"], head);
        assert!(child["children"].as_array().unwrap().is_empty());
    }
}

fn assert_no_impl_parent(tree: &Value) {
    for node in tree.as_array().unwrap() {
        assert!(
            !node["name"].as_str().unwrap().starts_with("impl "),
            "{tree}"
        );
        assert_no_impl_parent(&node["children"]);
    }
}

#[test]
fn ambiguous_or_nested_impls_keep_ordinary_outline() {
    for src in [
        "trait T { fn f(&self); } struct A; impl T for A { fn f(&self) {} }",
        "struct A<T>(T); impl<T> A<T> { fn f(&self) {} }",
        "struct A; impl A where A: Sized { fn f(&self) {} }",
        "mod m { pub struct A; } impl m::A { fn f(&self) {} }",
        "mod m { struct A; impl A { fn f(&self) {} } }",
        "fn outer(){ struct A; impl A { fn f(&self) {} } }",
        "struct A; #[cfg(test)] impl A { fn f(&self) {} }",
        "struct A; impl A { fn f(&self) { fn nested() {} } }",
        "struct A; macro_rules! make { () => { impl A { fn f(&self) {} } }; }",
        "struct A; cfg_if! { if #[cfg(test)] { impl A { fn f(&self) {} } } }",
        "struct A; impl A { generate! { fn f(&self) {} } }",
        "struct A; impl A { generate!(); fn f(&self) {} }",
        "struct A; impl A {}",
        "struct A; impl A { fn f(&self) {}",
    ] {
        let (hierarchy, indexed) = exchange(src, true);
        assert_no_impl_parent(&hierarchy);
        assert!(indexed.as_array().unwrap().is_empty(), "{src}");
    }
}

#[test]
fn repeated_inherent_blocks_remain_separate_in_source_order() {
    let src = "struct A; impl A { fn first() {} } impl A { fn second() {} } fn other() {}";
    let (h, _) = exchange(src, true);
    assert_eq!(names(&h), ["A", "impl A", "impl A", "other"]);
    let first = src.find("impl A").unwrap();
    let second = src.rfind("impl A").unwrap();
    check_impl(
        src,
        &h[1],
        first,
        src[..second].rfind('}').unwrap() + 1,
        "A",
        &["first"],
    );
    check_impl(
        src,
        &h[2],
        second,
        src[..src.find("fn other").unwrap()].rfind('}').unwrap() + 1,
        "A",
        &["second"],
    );
}
