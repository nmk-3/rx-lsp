//! End-to-end coverage through the public stdio protocol.
use serde_json::{json, Value};
use std::{
    io::{BufRead, Read, Write},
    process::{Command, Stdio},
};

fn exchange(args: &[&str], messages: Vec<Value>) -> Vec<Value> {
    let mut server = Command::new(env!("CARGO_BIN_EXE_rx-lsp"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = server.stdin.take().unwrap();
    let output = std::thread::scope(|scope| {
        scope.spawn(move || {
            for message in messages {
                let body = message.to_string();
                write!(input, "Content-Length: {}\r\n\r\n{}", body.len(), body).unwrap();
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
            let (name, value) = header.split_once(':').unwrap();
            if name.eq_ignore_ascii_case("content-length") {
                length = Some(value.trim().parse::<usize>().unwrap());
            }
        }
        let mut body = vec![0; length.unwrap()];
        bytes.read_exact(&mut body).unwrap();
        let frame: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(frame["jsonrpc"], "2.0");
        replies.push(frame);
    }
    replies
}

fn initialized() -> Vec<Value> {
    vec![
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":null,"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
    ]
}

fn finish(frames: &mut Vec<Value>) {
    frames.push(json!({"jsonrpc":"2.0","id":2,"method":"shutdown","params":null}));
    frames.push(json!({"jsonrpc":"2.0","method":"exit"}));
}

fn open(uri: &str, lang: &str, text: &str) -> Value {
    json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
        "textDocument":{"uri":uri,"languageId":lang,"version":1,"text":text}
    }})
}

fn replace(uri: &str, version: i64, text: &str) -> Value {
    json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
        "textDocument":{"uri":uri,"version":version},"contentChanges":[{"text":text}]
    }})
}

fn publications<'a>(frames: &'a [Value], uri: &str) -> Vec<&'a Value> {
    frames
        .iter()
        .filter(|m| m["method"] == "textDocument/publishDiagnostics" && m["params"]["uri"] == uri)
        .map(|m| &m["params"])
        .collect()
}

#[test]
fn parameter_diagnostics_follow_unicode_buffer_edits_and_closure() {
    let uri = "file:///semantic.py";
    let before = "def f(a='🌱', ";
    let invalid = format!("# 東京\r\n{before}a=2): pass\r\n");
    let fixed = format!("# 東京\r\n{before}b=2): pass\r\n");
    let character = before.encode_utf16().count();
    let mut messages = initialized();
    messages.push(open(uri, "python", &invalid));
    messages.push(json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
        "textDocument":{"uri":uri,"version":2},
        "contentChanges":[{
            "range":{"start":{"line":1,"character":character},"end":{"line":1,"character":character+1}},
            "text":"b"
        }]
    }}));
    // An old update cannot revive the previously reported error.
    messages.push(replace(uri, 1, &invalid));
    messages.push(replace(uri, 3, &fixed));
    messages.push(json!({"jsonrpc":"2.0","method":"textDocument/didClose",
        "params":{"textDocument":{"uri":uri}}}));
    finish(&mut messages);
    let replies = exchange(&["--stdio"], messages);
    let pubs = publications(&replies, uri);
    assert_eq!(pubs.len(), 4, "{pubs:?}");
    let diagnostics = pubs[0]["diagnostics"].as_array().unwrap();
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    let diagnostic = &diagnostics[0];
    assert_eq!(diagnostic["message"], "Duplicate parameter 'a'.");
    assert_eq!(diagnostic["severity"], 1);
    assert_eq!(
        diagnostic["range"],
        json!({
            "start":{"line":1,"character":character},
            "end":{"line":1,"character":character+1}
        })
    );
    assert_eq!(pubs[1]["version"], 2);
    assert_eq!(pubs[2]["version"], 3);
    for p in &pubs[1..] {
        assert_eq!(p["diagnostics"], json!([]));
    }
}

#[test]
fn parameter_checks_are_conservative() {
    let samples = [
        (
            "python",
            "def f(a=1,b): pass\n",
            Some("A required positional parameter follows one with a default."),
        ),
        ("python", "def f(a=1,*,b): pass\n", None),
        ("python", "def f(a: int = 'not an integer'): pass\n", None),
        (
            "javascript",
            "const f = (a,a) => a;\n",
            Some("Duplicate parameter 'a'."),
        ),
        (
            "javascript",
            "function f(a,a=1) {}\n",
            Some("Duplicate parameter 'a'."),
        ),
        (
            "javascript",
            "function f(a,a) { 'use strict'; }\n",
            Some("Duplicate parameter 'a'."),
        ),
        ("javascript", "function f(a,a) {}\n", None),
        (
            "ruby",
            "def f(a,a)\nend\n",
            Some("Duplicate parameter 'a'."),
        ),
        ("ruby", "def f(_a,_a)\nend\n", None),
        (
            "php",
            "<?php function f($a,$a) {}\n",
            Some("Duplicate parameter '$a'."),
        ),
    ];
    let mut messages = initialized();
    for (i, (lang, text, _)) in samples.iter().enumerate() {
        messages.push(open(&format!("file:///parameter-{i}"), lang, text));
    }
    finish(&mut messages);
    let replies = exchange(&["--stdio"], messages);
    for (i, (lang, text, expected)) in samples.iter().enumerate() {
        let uri = format!("file:///parameter-{i}");
        let pubs = publications(&replies, &uri);
        assert_eq!(pubs.len(), 1, "{lang}: {text}");
        let found = pubs[0]["diagnostics"].as_array().unwrap();
        match expected {
            Some(message) => {
                assert_eq!(found.len(), 1, "{lang}: {text}\n{found:?}");
                assert_eq!(found[0]["message"], *message);
            }
            None => assert!(found.is_empty(), "{lang}: {text}\n{found:?}"),
        }
    }
}

#[test]
fn explicit_literal_type_checks_and_valid_coercions() {
    let samples = [
        (
            "rust",
            "fn f() { let x: bool = 1; }",
            Some("Expected `bool`, found an incompatible integer literal."),
        ),
        (
            "rust",
            "fn f() -> bool { 1 }",
            Some("Expected `bool`, found an incompatible integer literal."),
        ),
        (
            "rust",
            "fn f() { let x: i32 = \"1\".parse().unwrap(); }",
            None,
        ),
        ("rust", "type bool = i32; fn f() { let x: bool = 1; }", None),
        (
            "java",
            "class C { boolean x = 1; }",
            Some("Expected `boolean`, found an incompatible integer literal."),
        ),
        (
            "java",
            "class C { byte x = 42; char c = 65; double d = 1; }",
            None,
        ),
        (
            "csharp",
            "class C { string x = true; }",
            Some("Expected `string`, found an incompatible boolean literal."),
        ),
        (
            "csharp",
            "class C { int x = 'a'; decimal d = 1; string s = null; }",
            None,
        ),
        (
            "typescript",
            "const x: number = 'a';",
            Some("Expected `number`, found an incompatible string literal."),
        ),
        ("javascript", "let x = 'a'; let y = 1;", None),
        ("typescript", "let x: number | string = 'a';", None),
        (
            "cpp",
            "int x = \"str\";",
            Some("Expected `int`, found an incompatible string literal."),
        ),
        ("cpp", "int x = true; bool b = \"str\"; int c = 'a';", None),
        (
            "c",
            "double x = \"str\";",
            Some("Expected `double`, found an incompatible string literal."),
        ),
        ("kotlin", "val x: kotlin.Int = \"bad\"", None),
        (
            "kotlin",
            "typealias Int = String\nval x: Int = \"ok\"",
            None,
        ),
        (
            "go",
            "package p\ntype int = string\nvar x int = \"ok\"",
            None,
        ),
        ("swift", "typealias Int = String\nlet x: Int = \"ok\"", None),
    ];
    let mut messages = initialized();
    for (i, (lang, text, _)) in samples.iter().enumerate() {
        messages.push(open(&format!("file:///literal-{i}"), lang, text));
    }
    finish(&mut messages);
    let replies = exchange(&["--stdio"], messages);
    for (i, (lang, text, expected)) in samples.iter().enumerate() {
        let uri = format!("file:///literal-{i}");
        let pubs = publications(&replies, &uri);
        assert_eq!(pubs.len(), 1, "{lang}: {text}");
        let found = pubs[0]["diagnostics"].as_array().unwrap();
        match expected {
            Some(message) => {
                assert_eq!(found.len(), 1, "{lang}: {text}\n{found:?}");
                assert_eq!(found[0]["message"], *message, "{lang}: {text}");
            }
            None => assert!(found.is_empty(), "{lang}: {text}\n{found:?}"),
        }
    }
}

#[test]
fn direct_assignments_and_returns_require_a_known_typed_binding() {
    let samples = [
        (
            "rust",
            "fn f(){ let mut x: bool = false; x = 1; }",
            Some("Expected `bool`, found an incompatible integer literal."),
        ),
        (
            "rust",
            "fn f(){ let x: bool; x = 1; }",
            Some("Expected `bool`, found an incompatible integer literal."),
        ),
        (
            "rust",
            "fn f(){ let mut x: bool = false; let mut x = 1; x = 2; }",
            None,
        ),
        (
            "rust",
            "fn f(){ let mut x: bool = false; x = predicate(); }",
            None,
        ),
        (
            "java",
            "class C { void f(){ boolean x = false; x = 1; } }",
            Some("Expected `boolean`, found an incompatible integer literal."),
        ),
        (
            "java",
            "class C { String x; void f(){ int x = 1; this.x = \"field\"; } }",
            None,
        ),
        (
            "csharp",
            "class C { void F(){ bool x; x = 1; } }",
            Some("Expected `bool`, found an incompatible integer literal."),
        ),
        ("csharp", "class C { void F(){ int x = 1; x = 2; } }", None),
        (
            "typescript",
            "let x: number = 1; x = 'bad';",
            Some("Expected `number`, found an incompatible string literal."),
        ),
        ("typescript", "let x: number = 1; x = '2'.length;", None),
        (
            "typescript",
            "let x: string | number = 1; x = 'allowed';",
            None,
        ),
        (
            "cpp",
            "void f(){ int x = 1; x = \"bad\"; }",
            Some("Expected `int`, found an incompatible string literal."),
        ),
        (
            "c",
            "void f(){ double x = 1; x = \"bad\"; }",
            Some("Expected `double`, found an incompatible string literal."),
        ),
        (
            "kotlin",
            "fun f(){ var x: kotlin.Boolean = false; x = 1; }",
            None,
        ),
        (
            "rust",
            "fn f() -> bool { let x = 1; return 1; }",
            Some("Expected `bool`, found an incompatible integer literal."),
        ),
        (
            "java",
            "class C { boolean f(){ int x = 0; return 1; } }",
            Some("Expected `boolean`, found an incompatible integer literal."),
        ),
        (
            "csharp",
            "class C { bool F() => 1; }",
            Some("Expected `bool`, found an incompatible integer literal."),
        ),
        (
            "typescript",
            "function f(): number { return\u{2028}'not returned'; }",
            None,
        ),
        (
            "typescript",
            "function f(): number { return\u{2029}'not returned'; }",
            None,
        ),
    ];
    let mut messages = initialized();
    for (i, (lang, text, _)) in samples.iter().enumerate() {
        messages.push(open(&format!("file:///assignment-{i}"), lang, text));
    }
    finish(&mut messages);
    let replies = exchange(&["--stdio"], messages);
    for (i, (lang, text, expected)) in samples.iter().enumerate() {
        let uri = format!("file:///assignment-{i}");
        let pubs = publications(&replies, &uri);
        assert_eq!(pubs.len(), 1, "{lang}: {text}");
        let found = pubs[0]["diagnostics"].as_array().unwrap();
        match expected {
            Some(message) => {
                assert_eq!(found.len(), 1, "{lang}: {text}\n{found:?}");
                assert_eq!(found[0]["message"], *message, "{lang}: {text}");
            }
            None => assert!(found.is_empty(), "{lang}: {text}\n{found:?}"),
        }
    }
}

#[test]
fn known_same_file_calls_diagnose_wrong_argument_counts() {
    let rust = "fn take(a: i32, b: i32) {} fn main() { take(1); }";
    let go = "package main\nfunc take(a int, b int) {}\nfunc main(){ take(1, 2, 3) }";
    let samples = [
        ("rust", rust, Some("Function 'take' expects 2 argument(s), but this call supplies 1.")),
        ("go", go, Some("Function 'take' expects 2 argument(s), but this call supplies 3.")),
        ("rust", "fn take(a: i32, b: i32) {} fn main() { take(1, 2); }", None),
        ("rust", "fn take(a: i32, b: i32) {} fn main() { let take = |a| a; take(1); }", None),
        ("rust", "fn take<T>(a: T, b: T) {} fn main() { take(1, 2); }", None),
        ("go", "package main\nfunc take(a int, b int) {}\nfunc main(){ take(1, 2) }", None),
        ("go", "package main\nfunc take(a int, b int) {}\nfunc pair() (int,int) { return 1,2 }\nfunc main(){ take(pair()) }", None),
        ("go", "package main\nfunc take(a int, b int) {}\nfunc main(){ take := func(x int){}; take(1) }", None),
        ("go", "package main\nfunc take(a,b int) {}\nfunc main(){ take(1,2) }", None),
        ("go", "package main\nfunc take(a,b int) {}\nfunc main(){ take(1) }", Some("Function 'take' expects 2 argument(s), but this call supplies 1.")),
        ("go", "package main\nfunc take(a ...int) {}\nfunc main(){ take(1,2,3) }", None),
    ];
    let mut messages = initialized();
    for (i, (lang, text, _)) in samples.iter().enumerate() {
        messages.push(open(&format!("file:///arity-{i}"), lang, text));
    }
    finish(&mut messages);
    let replies = exchange(&["--stdio"], messages);
    for (i, (lang, text, expected)) in samples.iter().enumerate() {
        let uri = format!("file:///arity-{i}");
        let pubs = publications(&replies, &uri);
        assert_eq!(pubs.len(), 1, "{lang}: {text}");
        let found = pubs[0]["diagnostics"].as_array().unwrap();
        match expected {
            Some(message) => {
                assert_eq!(found.len(), 1, "{lang}: {text}\n{found:?}");
                assert_eq!(found[0]["message"], *message, "{lang}: {text}");
                let at = text.rfind("take").unwrap();
                let before = &text[..at];
                let line = before.bytes().filter(|&b| b == b'\n').count();
                let character = before.rsplit('\n').next().unwrap().encode_utf16().count();
                assert_eq!(
                    found[0]["range"],
                    json!({
                        "start":{"line":line,"character":character},
                        "end":{"line":line,"character":character+4}
                    })
                );
            }
            None => assert!(found.is_empty(), "{lang}: {text}\n{found:?}"),
        }
    }
}

#[test]
fn semantic_analysis_respects_code_limits_and_regex_only() {
    let uri = "file:///bounded.py";
    let mut messages = initialized();
    let excessive_tokens = "x=1;".repeat(8500) + "\ndef f(a,a): pass\n";
    let many_errors = "def f(a,a): pass\n".repeat(25);
    messages.push(open(uri, "python", &excessive_tokens));
    messages.push(replace(uri, 2, &many_errors));
    finish(&mut messages);
    let replies = exchange(&["--stdio"], messages);
    let pubs = publications(&replies, uri);
    assert_eq!(pubs.len(), 2);
    assert_eq!(pubs[0]["diagnostics"], json!([]));
    assert_eq!(pubs[1]["diagnostics"].as_array().unwrap().len(), 20);

    let mut messages = initialized();
    messages.push(open(uri, "python", "def f(a,a): pass\n"));
    finish(&mut messages);
    let regex_replies = exchange(&["--stdio", "--regex-only"], messages);
    let pubs = publications(&regex_replies, uri);
    assert_eq!(pubs.len(), 1);
    assert_eq!(pubs[0]["diagnostics"], json!([]));
}

#[test]
fn existing_parser_and_dynamic_uncertainty_keep_semantics_conservative() {
    let malformed = "file:///malformed.py";
    let dynamic = "file:///dynamic.py";
    let mut messages = initialized();
    messages.push(open(malformed, "python", "def f(a,a): pass\nx = (\n"));
    messages.push(open(dynamic, "python", "def f(a,a): pass\nexec('pass')\n"));
    finish(&mut messages);
    let replies = exchange(&["--stdio"], messages);
    let parser = publications(&replies, malformed);
    assert_eq!(parser.len(), 1);
    let diagnostics = parser[0]["diagnostics"].as_array().unwrap();
    assert!(!diagnostics.is_empty(), "{diagnostics:?}");
    assert!(
        diagnostics
            .iter()
            .all(|d| d["message"] != "Duplicate parameter 'a'."),
        "{diagnostics:?}"
    );
    let dynamic_diagnostics = publications(&replies, dynamic);
    assert_eq!(dynamic_diagnostics.len(), 1);
    assert_eq!(dynamic_diagnostics[0]["diagnostics"], json!([]));
}

fn tokens_request(uri: &str, id: u32) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":"textDocument/semanticTokens/full","params":{"textDocument":{"uri":uri}}})
}

#[test]
fn declaration_tokens_use_utf16_and_follow_current_buffer_only() {
    let uri = "file:///highlight.rs";
    let mut messages = initialized();
    messages.push(tokens_request(uri, 10));
    messages.push(open(
        uri,
        "rust",
        "fn f() { let s = \"🌱\"; let x = 1; }\r\nfn g() {}\r\n",
    ));
    messages.push(tokens_request(uri, 11));
    messages.push(replace(uri, 2, "fn z() {}"));
    messages.push(tokens_request(uri, 12));
    messages.push(replace(uri, 1, "fn obsolete() {}"));
    messages.push(tokens_request(uri, 13));
    messages.push(json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{"textDocument":{"uri":uri,"version":3},"contentChanges":[{"range":{"start":{"line":0,"character":3},"end":{"line":0,"character":0}},"text":"x"}]}}));
    messages.push(tokens_request(uri, 14));
    messages.push(replace(uri, 4, "fn restored() {}"));
    messages.push(tokens_request(uri, 15));
    messages.push(json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":uri}}}));
    messages.push(tokens_request(uri, 16));
    finish(&mut messages);
    let replies = exchange(&["--stdio"], messages);
    let response = |id| replies.iter().find(|m| m["id"] == id).unwrap();
    let cap = &response(1)["result"]["capabilities"]["semanticTokensProvider"];
    assert_eq!(cap["full"], true);
    assert_eq!(cap["legend"]["tokenModifiers"], json!(["declaration"]));
    for id in [10, 14, 16] {
        assert_eq!(response(id)["result"]["data"], json!([]), "id {id}");
    }
    // f at 3, s at 13, x at 27 (astral character is two UTF-16 units), g at line1 col3.
    let data = response(11)["result"]["data"].as_array().unwrap();
    let mut decoded = Vec::new();
    let (mut line, mut col) = (0, 0);
    let (rows, remainder) = data.as_chunks::<5>();
    assert!(remainder.is_empty());
    for row in rows {
        let r: Vec<_> = row.iter().map(|x| x.as_u64().unwrap()).collect();
        line += r[0];
        col = if r[0] == 0 { col + r[1] } else { r[1] };
        decoded.push((line, col, r[2], r[3], r[4]));
    }
    let x_col = "fn f() { let s = \"🌱\"; let ".encode_utf16().count() as u64;
    assert_eq!(
        decoded,
        vec![
            (0, 3, 1, 8, 1),
            (0, 13, 1, 11, 1),
            (0, x_col, 1, 11, 1),
            (1, 3, 1, 8, 1)
        ]
    );
    assert_eq!(response(12)["result"]["data"], json!([0, 3, 1, 8, 1]));
    assert_eq!(
        response(13)["result"]["data"],
        response(12)["result"]["data"]
    );
    assert_eq!(response(15)["result"]["data"], json!([0, 3, 8, 8, 1]));
}

#[test]
fn declaration_tokens_absent_in_regex_only_mode() {
    let mut messages = initialized();
    messages.push(tokens_request("file:///sample.rs", 10));
    finish(&mut messages);
    let replies = exchange(&["--regex-only"], messages);
    assert!(
        replies.iter().find(|m| m["id"] == 1).unwrap()["result"]["capabilities"]
            .get("semanticTokensProvider")
            .is_none()
    );
    assert_eq!(
        replies.iter().find(|m| m["id"] == 10).unwrap()["error"]["code"],
        -32601
    );
}

#[test]
fn declaration_tokens_decline_uncertain_and_out_of_budget_documents() {
    let cases = [
        ("untitled:broken-rust", "rust", "fn f( {".to_owned()),
        (
            "untitled:dynamic-python",
            "python",
            "def f():\n    eval('x')\n".to_owned(),
        ),
        ("untitled:markup", "html", "<div id=\"x\"></div>".to_owned()),
        (
            "untitled:large",
            "rust",
            format!("fn f() {{}}\n//{}", "x".repeat(256 * 1024)),
        ),
        (
            "untitled:tokens",
            "rust",
            format!("fn f() {{ {} }}", "1;".repeat(17_000)),
        ),
    ];
    let mut messages = initialized();
    for (i, (uri, lang, source)) in cases.iter().enumerate() {
        messages.push(open(uri, lang, source));
        messages.push(tokens_request(uri, 10 + i as u32));
    }
    messages.push(open("file:///exact.rs", "rust", "fn exact() {}"));
    messages.push(tokens_request("file:///exact.rs", 20));
    messages.push(tokens_request("file:///./exact.rs", 21));
    messages.push(tokens_request("", 22));
    finish(&mut messages);
    let replies = exchange(&["--stdio"], messages);
    let response = |id| replies.iter().find(|m| m["id"] == id).unwrap();
    for id in [10, 11, 12, 13, 14, 21] {
        assert_eq!(response(id)["result"]["data"], json!([]), "id {id}");
    }
    assert_eq!(response(20)["result"]["data"], json!([0, 3, 5, 8, 1]));
    assert_eq!(response(22)["error"]["code"], -32602);
}

#[test]
fn rust_known_calls_check_proven_literal_arguments_only() {
    let samples = [
        (
            "fn take(a: bool) {} fn main(){ take(123); }",
            Some((
                "123",
                "Function 'take' argument 1 expects `bool`, found an incompatible integer literal.",
            )),
        ),
        ("fn take(a: bool) {} fn main(){ take(true); }", None),
        (
            "fn take(a: bool) {} fn main(){ let take = |a| a; take(123); }",
            None,
        ),
        ("fn take(a: f64) {} fn main(){ take(123); }", None),
        ("fn take<T>(a: T) {} fn main(){ take(123); }", None),
    ];
    let mut messages = initialized();
    for (i, (text, _)) in samples.iter().enumerate() {
        messages.push(open(&format!("file:///rust-arg-{i}.rs"), "rust", text));
    }
    finish(&mut messages);
    let replies = exchange(&["--stdio"], messages);
    for (i, (text, expected)) in samples.iter().enumerate() {
        let uri = format!("file:///rust-arg-{i}.rs");
        let p = publications(&replies, &uri);
        let diagnostics = p[0]["diagnostics"].as_array().unwrap();
        match expected {
            Some((literal, message)) => {
                assert_eq!(diagnostics.len(), 1, "{text}: {diagnostics:?}");
                assert_eq!(diagnostics[0]["message"], *message);
                let start = text.rfind(literal).unwrap();
                assert_eq!(
                    diagnostics[0]["range"],
                    json!({"start":{"line":0,"character":start},"end":{"line":0,"character":start+literal.len()}})
                );
            }
            None => assert!(diagnostics.is_empty(), "{text}: {diagnostics:?}"),
        }
    }
}

#[test]
fn closed_primitive_expression_categories_are_checked_but_unknowns_are_not_assumed() {
    let samples = [
        (
            "rust",
            "fn f(){ let x: bool = 1 + 2; }",
            Some((
                "1 + 2",
                "Expected `bool`, found an incompatible integer expression.",
            )),
        ),
        (
            "typescript",
            "const x: number = 2 < 3;",
            Some((
                "2 < 3",
                "Expected `number`, found an incompatible boolean expression.",
            )),
        ),
        (
            "java",
            "class C { boolean x = \"a\" + \"b\"; }",
            Some((
                "\"a\" + \"b\"",
                "Expected `boolean`, found an incompatible string expression.",
            )),
        ),
        ("rust", "fn f(){ let x: i32 = 1 + 2; }", None),
        ("rust", "fn f(){ let x: bool = mystery(1 + 2); }", None),
        ("typescript", "const x: number = value + 2;", None),
        ("java", "class C { boolean x = 1 < 2; }", None),
    ];
    let mut messages = initialized();
    for (i, (lang, text, _)) in samples.iter().enumerate() {
        messages.push(open(&format!("untitled:expressions-{i}"), lang, text));
    }
    finish(&mut messages);
    let replies = exchange(&["--stdio"], messages);
    for (i, (_, text, expected)) in samples.iter().enumerate() {
        let uri = format!("untitled:expressions-{i}");
        let p = publications(&replies, &uri);
        let diagnostics = p[0]["diagnostics"].as_array().unwrap();
        match expected {
            Some((expression, message)) => {
                assert_eq!(diagnostics.len(), 1, "{text}: {diagnostics:?}");
                assert_eq!(diagnostics[0]["message"], *message);
                let start = text.rfind(expression).unwrap();
                assert_eq!(
                    diagnostics[0]["range"],
                    json!({"start":{"line":0,"character":start},"end":{"line":0,"character":start+expression.len()}})
                );
            }
            None => assert!(diagnostics.is_empty(), "{text}: {diagnostics:?}"),
        }
    }
}

fn pull_initialized() -> Vec<Value> {
    let mut frames = initialized();
    frames[0]["params"]["capabilities"]["textDocument"]["diagnostic"] =
        json!({"dynamicRegistration":false});
    frames
}

fn pull_request(uri: &str, id: u32) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":"textDocument/diagnostic","params":{
        "textDocument":{"uri":uri},"identifier":"rx-lsp","previousResultId":"obsolete-client-id"
    }})
}

#[test]
fn negotiated_pull_diagnostics_are_full_current_reports_not_duplicate_pushes() {
    let uri = "file:///pull.py";
    let invalid = "def f(a='🌱', a=1): pass\r\n";
    let fixed = "def f(a='🌱', b=1): pass\r\n";
    let mut frames = pull_initialized();
    frames.insert(0, pull_request(uri, 9));
    frames.push(pull_request(uri, 10));
    frames.push(open(uri, "python", invalid));
    frames.push(pull_request(uri, 11));
    frames.push(replace(uri, 2, fixed));
    frames.push(pull_request(uri, 12));
    frames.push(replace(uri, 1, invalid));
    frames.push(pull_request(uri, 13));
    // Invalid reversed range invalidates this tracked document until recovery.
    frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{"textDocument":{"uri":uri,"version":3},"contentChanges":[{"range":{"start":{"line":0,"character":3},"end":{"line":0,"character":0}},"text":"x"}]}}));
    frames.push(pull_request(uri, 14));
    frames.push(replace(uri, 4, invalid));
    frames.push(pull_request(uri, 15));
    frames.push(pull_request("file:///./pull.py", 16));
    frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":uri}}}));
    frames.push(pull_request(uri, 17));
    let mut bad = pull_request(uri, 18);
    bad["params"]["identifier"] = "other".into();
    frames.push(bad);
    frames.push(json!({"jsonrpc":"2.0","id":19,"method":"workspace/diagnostic","params":{}}));
    let mut bad = pull_request(uri, 20);
    bad["params"]["previousResultId"] = true.into();
    frames.push(bad);
    frames.push(json!({"jsonrpc":"2.0","id":2,"method":"shutdown","params":null}));
    frames.push(pull_request(uri, 21));
    frames.push(json!({"jsonrpc":"2.0","method":"exit"}));
    let replies = exchange(&["--stdio"], frames);
    let reply = |id| replies.iter().find(|m| m["id"] == id).unwrap();
    assert!(publications(&replies, uri).is_empty());
    assert_eq!(
        reply(1)["result"]["capabilities"]["diagnosticProvider"],
        json!({"identifier":"rx-lsp","interFileDependencies":cfg!(all(target_os="linux",any(target_arch="x86_64",target_arch="aarch64"))),"workspaceDiagnostics":false})
    );
    for id in [10, 12, 13, 16, 17] {
        assert_eq!(reply(id)["result"], json!({"kind":"full","items":[]}));
    }
    assert_eq!(reply(11)["result"], reply(15)["result"]);
    let items = reply(11)["result"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["message"], "Duplicate parameter 'a'.");
    let pos = "def f(a='🌱', ".encode_utf16().count();
    assert_eq!(
        items[0]["range"],
        json!({"start":{"line":0,"character":pos},"end":{"line":0,"character":pos+1}})
    );
    assert!(reply(11)["result"].get("resultId").is_none());
    assert_eq!(reply(14)["result"]["items"][0]["severity"], 2);
    for (id, err) in [
        (9, -32002),
        (18, -32602),
        (19, -32601),
        (20, -32602),
        (21, -32600),
    ] {
        assert_eq!(reply(id)["error"]["code"], err, "id {id}");
    }
}

#[test]
fn legacy_push_stays_default_and_regex_only_can_negotiate_pull() {
    let uri = "untitled:pull-regex";
    let invalid = "[";
    for args in [&["--stdio"][..], &["--regex-only"][..]] {
        let mut frames = initialized();
        frames.push(open(uri, "regex", invalid));
        frames.push(pull_request(uri, 10));
        finish(&mut frames);
        let legacy = exchange(args, frames);
        let push = publications(&legacy, uri);
        assert_eq!(push.len(), 1);
        assert!(!push[0]["diagnostics"].as_array().unwrap().is_empty());
        assert!(
            legacy.iter().find(|m| m["id"] == 1).unwrap()["result"]["capabilities"]
                .get("diagnosticProvider")
                .is_none()
        );
        assert_eq!(
            legacy.iter().find(|m| m["id"] == 10).unwrap()["error"]["code"],
            -32601
        );
        let mut frames = pull_initialized();
        frames.push(open(uri, "regex", invalid));
        frames.push(pull_request(uri, 10));
        frames.push(replace(uri, 2, "[a]"));
        frames.push(pull_request(uri, 11));
        finish(&mut frames);
        let pull = exchange(args, frames);
        assert!(publications(&pull, uri).is_empty());
        let reply = |id| pull.iter().find(|m| m["id"] == id).unwrap();
        assert_eq!(reply(10)["result"]["items"], push[0]["diagnostics"]);
        assert_eq!(reply(11)["result"], json!({"kind":"full","items":[]}));
    }
}

#[test]
fn typed_local_value_references_require_a_proven_binding() {
    let samples = [
        (
            "rust",
            "fn f(){ let x:i32=1; let y:bool=x; }",
            Some((
                "x",
                "Expected `bool`, found an incompatible integer expression.",
            )),
        ),
        (
            "java",
            "class C { boolean f(int x) { return x + 1; } }",
            Some((
                "x + 1",
                "Expected `boolean`, found an incompatible integer expression.",
            )),
        ),
        (
            "csharp",
            "class C { int F(bool x) { return x; } }",
            Some((
                "x",
                "Expected `int`, found an incompatible boolean expression.",
            )),
        ),
        ("rust", "fn f(){ let x:i32=1; let y:i32=x; }", None),
        ("rust", "fn f(){ let x=unknown(); let y:bool=x; }", None),
        (
            "rust",
            "fn f(){ let x:i32=1; { let x=true; let y:bool=x; } }",
            None,
        ),
        (
            "typescript",
            "let x: number = 1; const y: boolean = x;",
            None,
        ),
    ];
    let mut frames = initialized();
    for (i, (lang, text, _)) in samples.iter().enumerate() {
        frames.push(open(&format!("untitled:local-types-{i}"), lang, text));
    }
    finish(&mut frames);
    let replies = exchange(&["--stdio"], frames);
    for (i, (_, text, expected)) in samples.iter().enumerate() {
        let uri = format!("untitled:local-types-{i}");
        let p = publications(&replies, &uri);
        let d = p[0]["diagnostics"].as_array().unwrap();
        match expected {
            Some((span, message)) => {
                assert_eq!(d.len(), 1, "{text}: {d:?}");
                assert_eq!(d[0]["message"], *message);
                let at = text.rfind(span).unwrap();
                assert_eq!(
                    d[0]["range"],
                    json!({"start":{"line":0,"character":at},"end":{"line":0,"character":at+span.len()}})
                );
            }
            None => assert!(d.is_empty(), "{text}: {d:?}"),
        }
    }
}

#[test]
fn known_rust_call_arguments_include_proven_local_values_and_closed_expressions() {
    let samples=[
        ("fn take(x: bool) {} fn main(){ let n: i32 = 7; take(n); }",Some(("n","Function 'take' argument 1 expects `bool`, found an incompatible integer value."))),
        ("fn take(x: bool) {} fn main(){ take(1 + 2); }",Some(("1 + 2","Function 'take' argument 1 expects `bool`, found an incompatible integer expression."))),
        ("fn take(x: i32) {} fn main(){ take((1 < 2)); }",Some(("(1 < 2)","Function 'take' argument 1 expects `i32`, found an incompatible boolean expression."))),
        ("fn take(x: i32) {} fn main(){ let n:i32=7; take(n); }",None),
        ("fn take(x: bool) {} fn main(){ let n=unknown(); take(n); }",None),
        ("fn take(x: bool) {} fn main(){ take(mystery()); }",None),
    ];
    let mut frames = initialized();
    for (i, (text, _)) in samples.iter().enumerate() {
        frames.push(open(
            &format!("untitled:argument-expressions-{i}"),
            "rust",
            text,
        ));
    }
    finish(&mut frames);
    let replies = exchange(&["--stdio"], frames);
    for (i, (text, expected)) in samples.iter().enumerate() {
        let uri = format!("untitled:argument-expressions-{i}");
        let p = publications(&replies, &uri);
        let d = p[0]["diagnostics"].as_array().unwrap();
        match expected {
            Some((span, message)) => {
                assert_eq!(d.len(), 1, "{text}: {d:?}");
                assert_eq!(d[0]["message"], *message);
                let at = text.rfind(span).unwrap();
                assert_eq!(
                    d[0]["range"],
                    json!({"start":{"line":0,"character":at},"end":{"line":0,"character":at+span.len()}})
                );
            }
            None => assert!(d.is_empty(), "{text}: {d:?}"),
        }
    }
}

fn semantic_token_spans(result: &Value, text: &str) -> Vec<(String, u32)> {
    let data = result["data"].as_array().unwrap();
    let (rows, rem) = data.as_chunks::<5>();
    assert!(rem.is_empty());
    let mut out = Vec::new();
    let (mut line, mut col) = (0usize, 0usize);
    let lines: Vec<_> = text
        .split('\n')
        .map(|line| line.trim_end_matches('\r'))
        .collect();
    for row in rows {
        let r = row.each_ref().map(|v| v.as_u64().unwrap() as usize);
        line += r[0];
        col = if r[0] == 0 { col + r[1] } else { r[1] };
        let units: Vec<_> = lines[line].encode_utf16().collect();
        out.push((
            String::from_utf16(&units[col..col + r[2]]).unwrap(),
            r[4] as u32,
        ));
    }
    out
}

#[test]
fn semantic_reference_tokens_are_only_proven_direct_local_values() {
    let cases = [
        (
            "rust",
            "fn f() -> i32 { let a: i32 = 1; let b = a; return b; }",
            vec!["a", "b"],
        ),
        ("rust", "fn f() -> i32 { let a = 1; a }", vec!["a"]),
        ("rust", "fn f() { let mut a = 1; a = 2; }", vec!["a"]),
        ("java", "class C { int f(int a) { return a; } }", vec!["a"]),
        (
            "csharp",
            "class C { int F(int a) { return a; } }",
            vec!["a"],
        ),
        ("go", "package p\nfunc f(a int) int { return a }", vec!["a"]),
        ("rust", "fn f(){ let a=1; { let a=2; let b=a; } }", vec![]),
        ("rust", "fn f(){ let a=1; let b=obj.a; }", vec![]),
        ("rust", "fn f(){ let a=1; let b=mystery(a); }", vec![]),
        ("rust", "fn f(){ let a=1; let b=a + 2; }", vec![]),
        (
            "rust",
            "fn f(){ let a=1; let b=a; println!(\"x\"); }",
            vec![],
        ),
        ("python", "def f(a):\n    return a\n", vec![]),
    ];
    let mut frames = initialized();
    for (i, (lang, text, _)) in cases.iter().enumerate() {
        let uri = format!("untitled:refs-{i}");
        frames.push(open(&uri, lang, text));
        frames.push(tokens_request(&uri, 10 + i as u32));
    }
    finish(&mut frames);
    let replies = exchange(&["--stdio"], frames);
    for (i, (_, text, expected)) in cases.iter().enumerate() {
        let response = replies.iter().find(|m| m["id"] == 10 + i as u32).unwrap();
        let got = semantic_token_spans(&response["result"], text);
        let references: Vec<_> = got
            .iter()
            .filter(|(_, m)| *m == 0)
            .map(|(t, _)| t.as_str())
            .collect();
        assert_eq!(references, *expected, "{text}: {got:?}");
        assert!(got.iter().all(|(_, m)| *m <= 1));
    }
}

#[test]
fn literal_inferred_bindings_are_checked_without_general_type_inference() {
    let samples = [
        (
            "rust",
            "fn f(){let mut x=1; x=true;}",
            Some((
                "true",
                "Inferred integer binding cannot accept a boolean literal.",
            )),
        ),
        (
            "go",
            "package p\nfunc f(){\n x := \"s\"\n x = 1\n}",
            Some((
                "1",
                "Inferred string binding cannot accept an integer literal.",
            )),
        ),
        (
            "rust",
            "fn f(){let x=1; let y:bool=x;}",
            Some((
                "x",
                "Expected `bool`, found an incompatible integer expression.",
            )),
        ),
        ("rust", "fn f(){let mut x=1; x=2;}", None),
        (
            "go",
            "package p\nfunc f(){\n x := \"s\"\n x = \"next\"\n}",
            None,
        ),
        ("rust", "fn f(){let x=unknown(); let y:bool=x;}", None),
        ("rust", "fn f(){let x=1; let x=true; let y:bool=x;}", None),
    ];
    let mut frames = initialized();
    for (i, (lang, text, _)) in samples.iter().enumerate() {
        frames.push(open(&format!("untitled:literal-inferred-{i}"), lang, text));
    }
    finish(&mut frames);
    let replies = exchange(&["--stdio"], frames);
    for (i, (_, text, expected)) in samples.iter().enumerate() {
        let uri = format!("untitled:literal-inferred-{i}");
        let p = publications(&replies, &uri);
        let d = p[0]["diagnostics"].as_array().unwrap();
        match expected {
            Some((literal, message)) => {
                assert_eq!(d.len(), 1, "{text}: {d:?}");
                assert_eq!(d[0]["message"], *message);
                let at = text.rfind(literal).unwrap();
                let prefix = &text[..at];
                let line = prefix.bytes().filter(|&b| b == b'\n').count();
                let col = prefix.rsplit('\n').next().unwrap().encode_utf16().count();
                assert_eq!(
                    d[0]["range"],
                    json!({"start":{"line":line,"character":col},"end":{"line":line,"character":col+literal.encode_utf16().count()}})
                );
            }
            None => assert!(d.is_empty(), "{text}: {d:?}"),
        }
    }
}

#[test]
fn go_arity_accepts_proven_single_value_expressions_and_rust_inferred_arguments() {
    let samples=[
        ("go","package p\nfunc take(a,b int) {}\nfunc f(){take((1+2)*3)}",Some("Function 'take' expects 2 argument(s), but this call supplies 1.")),
        ("go","package p\nfunc take(a,b int) {}\nfunc f(){take(1+2,3*4)}",None),
        ("go","package p\nfunc take(a,b int) {}\nfunc pair()(int,int){return 1,2}\nfunc f(){take((pair()))}",None),
        ("rust","fn take(n:bool){} fn f(){let x=1; take(x);}",Some("Function 'take' argument 1 expects `bool`, found an incompatible integer value.")),
        ("rust","fn take(n:bool){} fn f(){let x=unknown(); take(x);}",None),
    ];
    let mut frames = initialized();
    for (i, (lang, text, _)) in samples.iter().enumerate() {
        frames.push(open(&format!("untitled:expanded-call-{i}"), lang, text));
    }
    finish(&mut frames);
    let replies = exchange(&["--stdio"], frames);
    for (i, (_, text, expected)) in samples.iter().enumerate() {
        let uri = format!("untitled:expanded-call-{i}");
        let p = publications(&replies, &uri);
        let d = p[0]["diagnostics"].as_array().unwrap();
        match expected {
            Some(message) => {
                assert_eq!(d.len(), 1, "{text}: {d:?}");
                assert_eq!(d[0]["message"], *message);
            }
            None => assert!(d.is_empty(), "{text}: {d:?}"),
        }
    }
}

#[test]
fn rust_tuple_array_and_record_diagnostics_are_bounded_local_proofs() {
    let samples = [
        (
            "fn f(){let x:(i32,bool)=(1,2);}",
            vec!["Expected boolean element, found integer literal."],
        ),
        (
            "fn f(){let x:[i32;3]=[1,2];}",
            vec!["Expected array of length 3, found array of length 2."],
        ),
        (
            "fn f()->(i32,bool){ (1,2) }",
            vec!["Expected boolean element, found integer literal."],
        ),
        (
            "fn f()->[i32;2]{ return [0;1]; }",
            vec!["Expected array of length 2, found array of length 1."],
        ),
        ("fn f(){let x:(i32,bool)=(1,true);}", vec![]),
        ("fn f(){let x:[i32;3]=[0;3];}", vec![]),
        (
            "struct Point { x: u8, y: u8 } fn f(){let p=Point { x: 1, x: 2, z: 3 };}",
            vec![
                "Struct 'Point' is missing field 'y'.",
                "Field 'x' is supplied more than once in struct 'Point'.",
                "Struct 'Point' has no field named 'z'.",
            ],
        ),
        (
            "struct Point { x:u8,y:u8 } fn f(){let p=Point { x:1,y:2 };}",
            vec![],
        ),
        (
            "struct Point { x:u8,y:u8 } fn f(x:u8){let p=Point { x,y:2 };}",
            vec![],
        ),
    ];
    let mut frames = initialized();
    for (i, (source, _)) in samples.iter().enumerate() {
        frames.push(open(&format!("untitled:structural-{i}"), "rust", source));
    }
    finish(&mut frames);
    let replies = exchange(&["--stdio"], frames);
    for (i, (source, expected)) in samples.iter().enumerate() {
        let uri = format!("untitled:structural-{i}");
        let p = publications(&replies, &uri);
        let items = p[0]["diagnostics"].as_array().unwrap();
        let got: Vec<_> = items
            .iter()
            .map(|d| d["message"].as_str().unwrap())
            .collect();
        assert_eq!(got, *expected, "{source}: {items:?}");
    }
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[test]
fn cross_file_rust_diagnostics_are_pull_only_and_recompute_from_live_or_indexed_leaf_proofs() {
    use std::{fs, path::Path};
    let root =
        std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("semantic-workspace-pull");
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("src")).unwrap();
    let root = fs::canonicalize(root).unwrap(); // Fixture-only, no production canonicalization.
    let caller_text = "mod math; fn main(){crate::math::take(1);}";
    let target_text = "pub fn take(a: bool) {}";
    fs::write(root.join("src/main.rs"), caller_text).unwrap();
    fs::write(root.join("src/math.rs"), target_text).unwrap();
    let uri = |path: &Path| format!("file://{}", path.to_str().unwrap());
    let caller = uri(&root.join("src/main.rs"));
    let target = uri(&root.join("src/math.rs"));
    let mut frames = pull_initialized();
    frames[0]["params"]["rootUri"] = uri(&root).into();
    frames.push(open(&caller, "rust", caller_text));
    // Existing workspace-symbol request waits for the initial registered
    // scan. This makes the fixture deterministic; the diagnostic request
    // itself never waits for a scan. Closed leaf reads are bounded.
    frames.push(
        json!({"jsonrpc":"2.0","id":8,"method":"workspace/symbol","params":{"query":"take"}}),
    );
    frames.push(pull_request(&caller, 9));
    frames.push(open(&target, "rust", target_text));
    frames.push(pull_request(&caller, 10));
    frames.push(replace(&target, 2, "pub fn take(a: i32) {}"));
    frames.push(pull_request(&caller, 11));
    frames.push(replace(&target, 1, target_text));
    frames.push(pull_request(&caller, 12));
    frames.push(replace(&target, 3, "pub fn take(a: i32,b: i32) {}"));
    frames.push(pull_request(&caller, 13));
    frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{"textDocument":{"uri":target,"version":4},"contentChanges":[{"range":{"start":{"line":0,"character":3},"end":{"line":0,"character":0}},"text":"x"}]}}));
    frames.push(pull_request(&caller, 14));
    frames.push(replace(&target, 5, target_text));
    frames.push(pull_request(&caller, 15));
    frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":target}}}));
    frames.push(pull_request(&caller, 16));
    frames.push(open(&target, "rust", target_text));
    frames.push(pull_request(&caller, 17));
    frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":caller}}}));
    frames.push(pull_request(&caller, 18));
    finish(&mut frames);
    let replies = exchange(&["--stdio"], frames);
    assert!(publications(&replies, &caller).is_empty());
    assert!(publications(&replies, &target).is_empty());
    let reply = |id| replies.iter().find(|m| m["id"] == id).unwrap();
    let mismatch =
        "Function 'take' argument 1 expects `bool`, found an incompatible integer literal.";
    for id in [9, 10, 15, 16, 17] {
        let d = reply(id)["result"]["items"].as_array().unwrap();
        assert_eq!(d.len(), 1, "id {id}: {d:?}");
        assert_eq!(d[0]["message"], mismatch);
        let at = caller_text.rfind('1').unwrap();
        assert_eq!(
            d[0]["range"],
            json!({"start":{"line":0,"character":at},"end":{"line":0,"character":at+1}})
        );
    }
    for id in [11, 12, 14, 18] {
        assert_eq!(
            reply(id)["result"],
            json!({"kind":"full","items":[]}),
            "id {id}"
        );
    }
    assert_eq!(
        reply(13)["result"]["items"][0]["message"],
        "Function 'take' expects 2 argument(s), but this call supplies 1."
    );
    // Default push clients never receive interfile findings even when the
    // existing index has finished; their local publications stay compatible.
    let mut frames = initialized();
    frames[0]["params"]["rootUri"] = uri(&root).into();
    frames.push(open(&target, "rust", target_text));
    frames.push(open(&caller, "rust", caller_text));
    frames.push(
        json!({"jsonrpc":"2.0","id":8,"method":"workspace/symbol","params":{"query":"take"}}),
    );
    frames.push(replace(&caller, 2, caller_text));
    finish(&mut frames);
    let push = exchange(&["--stdio"], frames);
    assert!(publications(&push, &caller)
        .iter()
        .all(|d| d["diagnostics"] == json!([])));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn rust_raw_type_aliases_do_not_create_semantic_false_positives() {
    let uri = "untitled:raw-type-alias";
    let mut frames = initialized();
    frames.push(open(
        uri,
        "rust",
        "type r#i32=&'static str; fn f(){let x:i32=\"x\"; let y:(i32,bool)=(\"x\",true);}",
    ));
    finish(&mut frames);
    let replies = exchange(&["--stdio"], frames);
    let p = publications(&replies, uri);
    assert_eq!(p.len(), 1);
    assert_eq!(p[0]["diagnostics"], json!([]));
}

#[test]
fn rust_record_field_and_exact_local_return_categories() {
    let samples = [
        (
            "struct S { x: bool } fn f(){let p=S{x:1};}",
            Some((
                "1",
                "Field 'x' of struct 'S' expects 'bool', but has an incompatible integer literal.",
            )),
        ),
        ("struct S { x: bool } fn f(){let p=S{x:true};}", None),
        (
            "fn n()->i32{1} fn f(){let b:bool=n();}",
            Some((
                "n()",
                "Expected `bool`, found an incompatible integer expression.",
            )),
        ),
        (
            "fn flag()->bool{true} fn f()->i32{return flag();}",
            Some((
                "flag()",
                "Expected `i32`, found an incompatible boolean expression.",
            )),
        ),
        ("fn n()->i32{1} fn f(){let b:i32=n();}", None),
        ("fn f(){let b:bool=unknown();}", None),
        ("fn n<T>()->T{unknown()} fn f(){let b:bool=n();}", None),
    ];
    let mut frames = initialized();
    for (i, (text, _)) in samples.iter().enumerate() {
        frames.push(open(
            &format!("untitled:local-return-record-{i}"),
            "rust",
            text,
        ));
    }
    finish(&mut frames);
    let replies = exchange(&["--stdio"], frames);
    for (i, (text, expected)) in samples.iter().enumerate() {
        let uri = format!("untitled:local-return-record-{i}");
        let p = publications(&replies, &uri);
        let d = p[0]["diagnostics"].as_array().unwrap();
        match expected {
            Some((span, message)) => {
                assert_eq!(d.len(), 1, "{text}: {d:?}");
                assert_eq!(d[0]["message"], *message);
                let at = text.rfind(span).unwrap();
                assert_eq!(
                    d[0]["range"],
                    json!({"start":{"line":0,"character":at},"end":{"line":0,"character":at+span.len()}})
                );
            }
            None => assert!(d.is_empty(), "{text}: {d:?}"),
        }
    }
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[test]
fn conventional_cargo_proof_and_exact_alias_relative_calls_follow_live_buffer_lifecycle() {
    use std::{fs, path::Path};
    let root =
        std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("semantic-workspace-cargo");
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("src")).unwrap();
    let root = fs::canonicalize(root).unwrap();
    let valid_manifest = "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
    let manifest = root.join("Cargo.toml");
    fs::write(&manifest, valid_manifest).unwrap();
    let caller_text = "mod math; use crate::math::take as renamed; fn main(){renamed(1);}";
    let target_text = "pub fn take(n:bool){}";
    fs::write(root.join("src/main.rs"), caller_text).unwrap();
    fs::write(root.join("src/math.rs"), target_text).unwrap();
    let uri = |p: &Path| format!("file://{}", p.to_str().unwrap());
    let caller = uri(&root.join("src/main.rs"));
    let target = uri(&root.join("src/math.rs"));
    let cargo_uri = uri(&manifest);
    let mut frames = pull_initialized();
    frames[0]["params"]["rootUri"] = uri(&root).into();
    frames.push(open(&caller, "rust", caller_text));
    frames.push(open(&target, "rust", target_text));
    frames.push(
        json!({"jsonrpc":"2.0","id":8,"method":"workspace/symbol","params":{"query":"take"}}),
    );
    frames.push(pull_request(&caller, 10));
    frames.push(open(&cargo_uri, "toml", "[workspace]\n"));
    frames.push(pull_request(&caller, 11));
    frames.push(replace(&cargo_uri, 2, "[lib]\npath=\"custom.rs\"\n"));
    frames.push(pull_request(&caller, 12));
    frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":cargo_uri}}}));
    frames.push(pull_request(&caller, 13));
    frames.push(replace(
        &caller,
        2,
        "mod math; use crate::math::take; fn main(){take(1);}",
    ));
    frames.push(pull_request(&caller, 14));
    frames.push(replace(
        &caller,
        3,
        "mod math; fn main(){self::math::take(1);}",
    ));
    frames.push(pull_request(&caller, 15));
    frames.push(replace(
        &caller,
        4,
        "mod math; use crate::math::take as renamed; fn main(){let renamed=|n:i32|n; renamed(1);}",
    ));
    frames.push(pull_request(&caller, 16));
    frames.push(replace(
        &caller,
        5,
        "mod math; pub fn take(n:bool){} fn main(){}",
    ));
    frames.push(replace(&target, 2, "fn f(){super::take(1);}"));
    frames.push(pull_request(&target, 17));
    finish(&mut frames);
    let replies = exchange(&["--stdio"], frames);
    let reply = |id| replies.iter().find(|m| m["id"] == id).unwrap();
    for id in [10, 13, 14, 15, 17] {
        let d = reply(id)["result"]["items"].as_array().unwrap();
        assert_eq!(d.len(), 1, "id {id}: {d:?}");
        let binding = if id == 10 || id == 13 {
            "renamed"
        } else {
            "take"
        };
        assert_eq!(d[0]["message"],format!("Function '{binding}' argument 1 expects `bool`, found an incompatible integer literal."),"id {id}");
    }
    for id in [11, 12, 16] {
        assert_eq!(
            reply(id)["result"],
            json!({"kind":"full","items":[]}),
            "id {id}"
        );
    }
    assert!(publications(&replies, &caller).is_empty());
    assert!(publications(&replies, &target).is_empty());
    // An existing custom or unsupported manifest, or an alternate config
    // file/directory, is not proof of the conventional crate graph.
    let direct = "mod math; fn main(){crate::math::take(1);}";
    let check_declined = || {
        let mut m = pull_initialized();
        m[0]["params"]["rootUri"] = uri(&root).into();
        m.push(open(&caller, "rust", direct));
        m.push(open(&target, "rust", target_text));
        m.push(
            json!({"jsonrpc":"2.0","id":8,"method":"workspace/symbol","params":{"query":"take"}}),
        );
        m.push(pull_request(&caller, 10));
        finish(&mut m);
        let result = exchange(&["--stdio"], m);
        assert_eq!(
            result.iter().find(|v| v["id"] == 10).unwrap()["result"],
            json!({"kind":"full","items":[]})
        );
    };
    fs::write(
        &manifest,
        format!("{valid_manifest}\n[lib]\npath = \"custom.rs\"\n"),
    )
    .unwrap();
    check_declined();
    fs::write(&manifest, "[workspace]\n").unwrap();
    check_declined();
    fs::write(&manifest, valid_manifest).unwrap();
    fs::write(root.join("build.rs"), "fn main() {}").unwrap();
    check_declined();
    fs::remove_file(root.join("build.rs")).unwrap();
    fs::create_dir(root.join(".cargo")).unwrap();
    check_declined();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn rust_simple_generic_and_owned_inherent_method_checks_are_conservative() {
    let samples = [
        ("struct S{} impl S{fn create(x:bool)->i32{1}} fn f(){let x:bool=S::create(true);}",Some(("create","Associated function 'create' returns 'i32', but this expression expects 'bool'."))),

        ("struct S{} impl S{fn create(x:bool)->i32{1}} fn f(){S::create(1);}",Some(("1","Associated function 'create' argument 1 expects 'bool', but has an incompatible integer literal."))),
        ("struct S{} impl S{fn m(&self,x:bool){}} fn f(){let s:S=S{};S::m(&s,1);}",Some(("1","Method 'm' argument 1 expects 'bool', but has an incompatible integer literal."))),
        ("struct S{} impl S{fn create(x:bool)->i32{1}} fn f(){S::create(true);}",None),

        ("struct Pair<T,U>{a:T,b:U,c:T} fn f(){let x=Pair{a:1,b:true,c:false};}",Some(("false","Generic parameter `T` of struct `Pair` cannot unify integer and boolean fields (`c`)."))),
        ("struct Pair<T,U>{a:T,b:U} fn f(){let x: Pair<i32,bool> = Pair{a:1,b:2};}",Some(("2","Generic parameter `U` of struct `Pair` cannot unify boolean and integer fields (`b`)."))),
        ("struct Pair<T,U>{a:T,b:U,c:T} fn f(){let x=Pair{a:1,b:true,c:2};}",None),

        (
            "fn first<T,U>(a:T,b:U)->T{a} fn f(){let x:bool=first(1,true);}",
            Some(("first(1,true)", "Expected `bool`, found an incompatible integer expression.")),
        ),
        (
            "fn same<T,U>(a:T,b:T,c:U,d:U)->(T,U){(a,c)} fn f(){let x=same(1,2,true,'a');}",
            Some(("'a'", "Generic parameter `U` cannot unify boolean and character arguments.")),
        ),
        (
            "fn pair<T,U>(a:T,b:U)->(T,U){(a,b)} fn f(){let x:(bool,bool)=pair(1,true);}",
            Some(("pair(1,true)", "Expected boolean element, found integer return value.")),
        ),
        ("fn pair<T,U>(a:T,b:U)->(T,U){(a,b)} fn f(){let x:(i32,bool)=pair(1,true);}",None),

        (
            "struct S{} impl S{fn m(self)->bool{true}} fn f(){let s:S=S{};let value:u8=s.m();}",
            Some(("m", "Method 'm' returns 'bool', but this expression expects 'u8'.")),
        ),
        ("struct S{} impl S{fn m(self)->u8{1}} fn f(){let s:S=S{};let value:u8=s.m();}",None),

        (
            "struct Pair<T>{a:T,b:T} fn f(){let x=Pair{a:1,b:true};}",
            Some(("true", "Generic parameter `T` of struct `Pair` cannot unify integer and boolean fields (`b`).")),
        ),
        ("struct Pair<T>{a:T,b:T} fn f(){let x=Pair{a:1,b:2};}",None),

        (
            "fn pair<T>(a:T,b:T)->(T,T){(a,b)} fn f(){let x:(bool,bool)=pair(1,2);}",
            Some((
                "pair(1,2)",
                "Expected boolean element, found integer return value.",
            )),
        ),
        (
            "fn wrap<T>(v:T)->[T;1]{[v]} fn f(){let x:[i32;2]=wrap(1);}",
            Some((
                "wrap(1)",
                "Expected array of length 2, found array of length 1.",
            )),
        ),
        (
            "fn pair<T>(a:T,b:T)->(T,T){(a,b)} fn f(){let x:(i32,i32)=pair(1,2);}",
            None,
        ),
        (
            "fn same<T>(a:T,b:T)->T{a} fn f(){let x=same(1,true);}",
            Some((
                "true",
                "Generic parameter `T` cannot unify integer and boolean arguments.",
            )),
        ),
        (
            "fn ident<T>(a:T)->T{a} fn f(){let x:bool=ident(1);}",
            Some((
                "ident(1)",
                "Expected `bool`, found an incompatible integer expression.",
            )),
        ),
        ("fn same<T>(a:T,b:T)->T{a} fn f(){let x=same(1,2);}", None),
        (
            "fn same<T>(a:T,b:T)->T{a} fn f(){let x=same(unknown(),true);}",
            None,
        ),
        (
            "struct S{} impl S{fn m(self,x:i32){}} fn f(){let s:S=S{};s.m();}",
            Some((
                "m",
                "Method 'm' expects 1 argument(s), but this call supplies 0.",
            )),
        ),
        (
            "struct S{} impl S{fn m(self,x:bool){}} fn f(){let s:S=S{};s.m(1);}",
            Some((
                "1",
                "Method 'm' argument 1 expects 'bool', but has an incompatible integer literal.",
            )),
        ),
        (
            "struct S{} impl S{fn m(self,x:bool){}} fn f(){let s:S=S{};s.m(true);}",
            None,
        ),
        (
            "struct S{} impl S{fn m(&self,x:bool){}} fn f(){let s:S=S{};s.m(1);}",
            None,
        ),
        (
            "struct S{} impl S{fn m(self,x:bool){}} fn f(){let s=S{};s.m(1);}",
            None,
        ),
    ];
    let mut frames = initialized();
    for (i, (text, _)) in samples.iter().enumerate() {
        frames.push(open(&format!("untitled:generic-method-{i}"), "rust", text));
    }
    finish(&mut frames);
    let replies = exchange(&["--stdio"], frames);
    for (i, (text, expected)) in samples.iter().enumerate() {
        let uri = format!("untitled:generic-method-{i}");
        let p = publications(&replies, &uri);
        let d = p[0]["diagnostics"].as_array().unwrap();
        match expected {
            Some((span, message)) => {
                assert_eq!(d.len(), 1, "{text}: {d:?}");
                assert_eq!(d[0]["message"], *message);
                let at = text.rfind(span).unwrap();
                assert_eq!(
                    d[0]["range"],
                    json!({"start":{"line":0,"character":at},"end":{"line":0,"character":at+span.len()}})
                );
            }
            None => assert!(d.is_empty(), "{text}: {d:?}"),
        }
    }
}

#[test]
fn separate_owned_method_pairs_do_not_require_a_single_root_function() {
    let source = "struct S{} struct T{x:u8} impl S{fn m(self,x:bool){}} impl T{fn n(self,y:u8){}} fn unrelated(){} fn f(){let q=1;let s:S=S{};s.m(1);let t:T=T{x:1};t.n(true);} fn g(){let u:S=S{};u.m();}";
    let valid = "struct S{} struct T{} impl S{fn m(self,x:bool){}} impl T{fn n(self,x:bool){}} fn f(){let a=1;let s:S=S{};s.m(true);let t:T=T{};t.n(false);}";
    let mut frames = initialized();
    frames.push(open("untitled:separate-methods-invalid", "rust", source));
    frames.push(open("untitled:separate-methods-valid", "rust", valid));
    finish(&mut frames);
    let replies = exchange(&["--stdio"], frames);
    let invalid = publications(&replies, "untitled:separate-methods-invalid");
    let findings = invalid[0]["diagnostics"].as_array().unwrap();
    assert_eq!(findings.len(), 3, "{findings:?}");
    let messages: Vec<_> = findings
        .iter()
        .map(|v| v["message"].as_str().unwrap())
        .collect();
    assert!(messages.contains(
        &"Method 'm' argument 1 expects 'bool', but has an incompatible integer literal."
    ));
    assert!(messages
        .contains(&"Method 'n' argument 1 expects 'u8', but has an incompatible boolean literal."));
    assert!(messages.contains(&"Method 'm' expects 1 argument(s), but this call supplies 0."));
    assert_eq!(
        publications(&replies, "untitled:separate-methods-valid")[0]["diagnostics"],
        json!([])
    );
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[test]
fn declared_cargo_member_dependency_calls_use_live_roots_and_current_indexed_leaves() {
    use std::{fs, path::Path};
    let root =
        std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("semantic-workspace-members");
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("app/src")).unwrap();
    fs::create_dir_all(root.join("math/src")).unwrap();
    let root = fs::canonicalize(root).unwrap();
    let ws = "[workspace]\nmembers = [\"app\", \"math\"]\nresolver = \"2\"\n";
    let app_manifest="[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\nmath={path=\"../math\"}\n";
    let math_manifest = "[package]\nname = \"math\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
    fs::write(root.join("Cargo.toml"), ws).unwrap();
    fs::write(root.join("app/Cargo.toml"), app_manifest).unwrap();
    fs::write(root.join("math/Cargo.toml"), math_manifest).unwrap();
    let caller_text = "fn main(){math::take(1);}";
    let target_text = "pub fn take(n:bool){} pub mod ops;";
    let nested_text = "pub fn nested(n:bool){}";
    fs::write(root.join("app/src/main.rs"), caller_text).unwrap();
    fs::write(root.join("math/src/lib.rs"), target_text).unwrap();
    fs::write(root.join("math/src/ops.rs"), nested_text).unwrap();
    let uri = |p: &Path| format!("file://{}", p.to_str().unwrap());
    let caller = uri(&root.join("app/src/main.rs"));
    let target = uri(&root.join("math/src/lib.rs"));
    let nested = uri(&root.join("math/src/ops.rs"));
    let manifest = uri(&root.join("app/Cargo.toml"));
    let mut frames = pull_initialized();
    frames[0]["params"]["rootUri"] = uri(&root).into();
    frames.push(open(&caller, "rust", caller_text));
    frames.push(open(&target, "rust", target_text));
    frames.push(open(&nested, "rust", nested_text));
    frames.push(
        json!({"jsonrpc":"2.0","id":8,"method":"workspace/symbol","params":{"query":"take"}}),
    );
    frames.push(pull_request(&caller, 10));
    frames.push(replace(&target, 2, "pub fn take(n:i32){} pub mod ops;"));
    frames.push(pull_request(&caller, 11));
    frames.push(replace(&target, 3, target_text));
    frames.push(pull_request(&caller, 12));
    frames.push(replace(&caller, 2, "fn main(){math::ops::nested(1);}"));
    frames.push(pull_request(&caller, 13));
    frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":nested}}}));
    frames.push(pull_request(&caller, 14));
    frames.push(open(&nested, "rust", nested_text));
    frames.push(pull_request(&caller, 15));
    frames.push(open(&manifest, "toml", "[dependencies]\n"));
    frames.push(pull_request(&caller, 16));
    frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":manifest}}}));
    frames.push(pull_request(&caller, 17));
    frames.push(replace(&caller, 3, "mod math; fn main(){math::take(1);}"));
    frames.push(pull_request(&caller, 18));
    finish(&mut frames);
    let replies = exchange(&["--stdio"], frames);
    let reply = |id| replies.iter().find(|m| m["id"] == id).unwrap();
    for id in [10, 12, 13, 14, 15, 17] {
        let d = reply(id)["result"]["items"].as_array().unwrap();
        let name = if id == 10 || id == 12 {
            "take"
        } else {
            "nested"
        };
        assert_eq!(d.len(), 1, "id {id}: {d:?}");
        assert_eq!(d[0]["message"],format!("Function '{name}' argument 1 expects `bool`, found an incompatible integer literal."),"id {id}");
    }
    for id in [11, 16, 18] {
        assert_eq!(
            reply(id)["result"],
            json!({"kind":"full","items":[]}),
            "id {id}"
        );
    }
    assert!(publications(&replies, &caller).is_empty());
    // Exact manifest crate identity is independent of a member directory
    // basename when the legacy declaration resolver has no candidate.
    fs::write(
        root.join("app/Cargo.toml"),
        app_manifest.replace("math={path=", "my-math={path="),
    )
    .unwrap();
    fs::write(
        root.join("math/Cargo.toml"),
        math_manifest.replace("name = \"math\"", "name = \"my-math\""),
    )
    .unwrap();
    let renamed_caller = "fn main(){my_math::take(1);}";
    let mut different_name = pull_initialized();
    different_name[0]["params"]["rootUri"] = uri(&root).into();
    different_name.push(open(&caller, "rust", renamed_caller));
    different_name.push(open(&target, "rust", target_text));
    different_name.push(
        json!({"jsonrpc":"2.0","id":8,"method":"workspace/symbol","params":{"query":"take"}}),
    );
    different_name.push(pull_request(&caller, 10));
    finish(&mut different_name);
    let named = exchange(&["--stdio"], different_name);
    let d = named.iter().find(|m| m["id"] == 10).unwrap()["result"]["items"]
        .as_array()
        .unwrap();
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(
        d[0]["message"],
        "Function 'take' argument 1 expects `bool`, found an incompatible integer literal."
    );
    fs::write(root.join("app/Cargo.toml"), app_manifest).unwrap();
    fs::write(root.join("math/Cargo.toml"), math_manifest).unwrap();
    // Changing the manifest to an unproven dependency edge does not permit
    // reading arbitrary path dependencies or guessing a crate by its name.
    let check_declined = || {
        let mut f = pull_initialized();
        f[0]["params"]["rootUri"] = uri(&root).into();
        f.push(open(&caller, "rust", caller_text));
        f.push(open(&target, "rust", target_text));
        f.push(open(&nested, "rust", nested_text));
        f.push(
            json!({"jsonrpc":"2.0","id":8,"method":"workspace/symbol","params":{"query":"take"}}),
        );
        f.push(pull_request(&caller, 10));
        finish(&mut f);
        let r = exchange(&["--stdio"], f);
        assert_eq!(
            r.iter().find(|v| v["id"] == 10).unwrap()["result"],
            json!({"kind":"full","items":[]})
        );
    };
    fs::write(
        root.join("app/Cargo.toml"),
        app_manifest.replace("../math", "../undeclared"),
    )
    .unwrap();
    check_declined();
    fs::write(
        root.join("app/Cargo.toml"),
        app_manifest.replace("math={path=", "renamed={package=\"math\",path="),
    )
    .unwrap();
    check_declined();
    fs::write(root.join("app/Cargo.toml"), app_manifest).unwrap();
    fs::write(root.join("Cargo.toml"), "[workspace]\nmembers=[\"*\"]\n").unwrap();
    check_declined();
    fs::remove_dir_all(root).unwrap();
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[test]
fn actual_cargo_graph_can_use_closed_crate_root_and_declaring_parents() {
    use std::{fs, path::Path};
    let root = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("semantic-workspace-closed-ancestors");
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("src/math")).unwrap();
    let root = fs::canonicalize(root).unwrap();
    let manifest = root.join("Cargo.toml");
    fs::write(
        &manifest,
        "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    let caller_text = "fn f(){crate::math::leaf::take(1);}";
    let crate_text = "mod work; mod math; fn main(){}";
    let parent_text = "pub mod leaf;";
    let target_text = "pub fn take(n:bool){}";
    fs::write(root.join("src/main.rs"), crate_text).unwrap();
    fs::write(root.join("src/work.rs"), caller_text).unwrap();
    fs::write(root.join("src/math.rs"), parent_text).unwrap();
    fs::write(root.join("src/math/leaf.rs"), target_text).unwrap();
    let uri = |p: &Path| format!("file://{}", p.to_str().unwrap());
    let caller = uri(&root.join("src/work.rs"));
    let crate_root = uri(&root.join("src/main.rs"));
    let intermediate = uri(&root.join("src/math.rs"));
    let target = uri(&root.join("src/math/leaf.rs"));
    let request = |m: &mut Vec<serde_json::Value>| {
        m.push(
            json!({"jsonrpc":"2.0","id":8,"method":"workspace/symbol","params":{"query":"take"}}),
        )
    };
    let mut frames = pull_initialized();
    frames[0]["params"]["rootUri"] = uri(&root).into();
    frames.push(open(&caller, "rust", caller_text));
    request(&mut frames);
    frames.push(pull_request(&caller, 10));
    frames.push(open(&crate_root, "rust", crate_text));
    frames.push(open(&intermediate, "rust", parent_text));
    frames.push(open(&target, "rust", target_text));
    frames.push(pull_request(&caller, 11));
    // A tracked unusable parent must never be silently replaced by disk.
    frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{"textDocument":{"uri":intermediate,"version":2},"contentChanges":[{"range":{"start":{"line":0,"character":3},"end":{"line":0,"character":0}},"text":"x"}]}}));
    frames.push(pull_request(&caller, 12));
    frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":intermediate}}}));
    frames.push(pull_request(&caller, 13));
    frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":crate_root}}}));
    frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":target}}}));
    frames.push(pull_request(&caller, 14));
    finish(&mut frames);
    let replies = exchange(&["--stdio"], frames);
    let reply = |id| replies.iter().find(|m| m["id"] == id).unwrap();
    for id in [10, 11, 13, 14] {
        let items = reply(id)["result"]["items"].as_array().unwrap();
        assert_eq!(items.len(), 1, "id {id}: {items:?}");
        assert_eq!(
            items[0]["message"],
            "Function 'take' argument 1 expects `bool`, found an incompatible integer literal."
        );
    }
    assert_eq!(reply(12)["result"], json!({"kind":"full","items":[]}));
    assert!(publications(&replies, &caller).is_empty());
    // Absent manifest permits the original virtual open-root/parent
    // subset, not new closed ancestry reads.
    fs::remove_file(manifest).unwrap();
    let mut virtual_frames = pull_initialized();
    virtual_frames[0]["params"]["rootUri"] = uri(&root).into();
    virtual_frames.push(open(&caller, "rust", caller_text));
    request(&mut virtual_frames);
    virtual_frames.push(pull_request(&caller, 10));
    virtual_frames.push(open(&crate_root, "rust", crate_text));
    virtual_frames.push(open(&intermediate, "rust", parent_text));
    virtual_frames.push(pull_request(&caller, 11));
    finish(&mut virtual_frames);
    let r = exchange(&["--stdio"], virtual_frames);
    let v = |id| r.iter().find(|m| m["id"] == id).unwrap();
    assert_eq!(v(10)["result"], json!({"kind":"full","items":[]}));
    assert_eq!(v(11)["result"]["items"].as_array().unwrap().len(), 1);
    fs::remove_dir_all(root).unwrap();
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[test]
fn go_same_directory_package_calls_allow_one_current_closed_member() {
    use std::{fs, path::Path};
    let root = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("semantic-go-package");
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    let root = fs::canonicalize(root).unwrap();
    let caller_text = "package p\nfunc f(){take(1)}";
    let target_text = "package p\nfunc take(a,b int){}";
    fs::write(root.join("caller.go"), caller_text).unwrap();
    fs::write(root.join("target.go"), target_text).unwrap();
    let uri = |p: &Path| format!("file://{}", p.to_str().unwrap());
    let caller = uri(&root.join("caller.go"));
    let target = uri(&root.join("target.go"));
    let mut frames = pull_initialized();
    frames[0]["params"]["rootUri"] = uri(&root).into();
    frames.push(open(&caller, "go", caller_text));
    frames.push(
        json!({"jsonrpc":"2.0","id":8,"method":"workspace/symbol","params":{"query":"take"}}),
    );
    frames.push(pull_request(&caller, 10));
    frames.push(open(&target, "go", target_text));
    frames.push(pull_request(&caller, 11));
    frames.push(replace(&target, 2, "package p\nfunc take(a int){}"));
    frames.push(pull_request(&caller, 12));
    frames.push(replace(&target, 3, "package other\nfunc take(a,b int){}"));
    frames.push(pull_request(&caller, 13));
    frames.push(replace(&target, 4, target_text));
    frames.push(pull_request(&caller, 14));
    frames.push(replace(&target, 5, "package p\nfunc take(a bool){}"));
    frames.push(pull_request(&caller, 16));
    frames.push(replace(&target, 6, "package p\nfunc take(a int){}"));
    frames.push(replace(&caller, 2, "package p\nfunc f(){take(true)}"));
    frames.push(pull_request(&caller, 17));
    frames.push(replace(&caller, 3, caller_text));
    frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":target}}}));
    frames.push(pull_request(&caller, 15));
    finish(&mut frames);
    let replies = exchange(&["--stdio"], frames);
    let reply = |id| replies.iter().find(|m| m["id"] == id).unwrap();
    for id in [10, 11, 14, 15] {
        let items = reply(id)["result"]["items"].as_array().unwrap();
        assert_eq!(items.len(), 1, "id {id}: {items:?}");
        assert_eq!(
            items[0]["message"],
            "Function 'take' expects 2 argument(s), but this call supplies 1."
        );
    }
    assert_eq!(
        reply(16)["result"]["items"][0]["message"],
        "Function 'take' argument 1 expects `bool`, found an incompatible numeric literal."
    );
    assert_eq!(
        reply(17)["result"]["items"][0]["message"],
        "Function 'take' argument 1 expects `int`, found an incompatible boolean literal."
    );
    for id in [12, 13] {
        assert_eq!(
            reply(id)["result"],
            json!({"kind":"full","items":[]}),
            "id {id}"
        );
    }
    assert!(publications(&replies, &caller).is_empty());
    let mut push = initialized();
    push[0]["params"]["rootUri"] = uri(&root).into();
    push.push(open(&target, "go", target_text));
    push.push(open(&caller, "go", caller_text));
    push.push(
        json!({"jsonrpc":"2.0","id":8,"method":"workspace/symbol","params":{"query":"take"}}),
    );
    push.push(replace(&caller, 2, caller_text));
    finish(&mut push);
    let r = exchange(&["--stdio"], push);
    assert!(publications(&r, &caller)
        .iter()
        .all(|m| m["diagnostics"] == json!([])));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn ordinary_same_class_managed_static_call_arguments() {
    let samples = [
        ("java","class C{static void take(boolean x){} static void run(){int n=42;take(n);}}",Some(("n","Method 'take' argument 1 expects 'boolean', but has an incompatible integer value."))),
        ("csharp","class C{static void take(bool x){} static void run(){string s=\"ok\";take(s);}}",Some(("s","Method 'take' argument 1 expects 'bool', but has an incompatible string value."))),
        ("java","class C{static void take(long x){} static void run(){int n=42;take(n);}}",None),

        ("java","class C { static boolean get(){return true;} static void run(){int value=get();} }",Some(("get","Method 'get' returns 'boolean', but this expression expects 'int'."))),
        ("csharp","class C { static bool get(){return true;} static void run(){int value=get();} }",Some(("get","Method 'get' returns 'bool', but this expression expects 'int'."))),
        ("java","class C { static int get(){return 1;} static void run(){long value=get();} }",None),

        ("java","class C { static void take(boolean x) {} static void run(){take(1);} }",Some(("1","Method 'take' argument 1 expects 'boolean', but has an incompatible integer literal."))),
        ("csharp","class C { static void take(bool x) {} static void run(){take();} }",Some(("take","Method 'take' expects 1 argument(s), but this call supplies 0."))),
        ("csharp","class C { static void take(string x) {} static void run(){take(true);} }",Some(("true","Method 'take' argument 1 expects 'string', but has an incompatible boolean literal."))),
        ("java","class C{static void take(long x){} static void run(){take(1);take('a');}}",None),
        ("java","class C{static void take(boolean x){} static void take(int x){} static void run(){take(1);}}",None),
        ("csharp","partial class C{static void take(bool x){} static void run(){take(1);}}",None),
    ];
    let mut frames = initialized();
    for (i, (lang, text, _)) in samples.iter().enumerate() {
        frames.push(open(&format!("untitled:managed-static-{i}"), lang, text));
    }
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    for (i, (_, text, expected)) in samples.iter().enumerate() {
        let p = publications(&r, &format!("untitled:managed-static-{i}"));
        let d = p[0]["diagnostics"].as_array().unwrap();
        match expected {
            Some((span, msg)) => {
                assert_eq!(d.len(), 1, "{text}: {d:?}");
                assert_eq!(d[0]["message"], *msg);
                let at = text.rfind(span).unwrap();
                assert_eq!(
                    d[0]["range"],
                    json!({"start":{"line":0,"character":at},"end":{"line":0,"character":at+span.len()}})
                );
            }
            None => assert!(d.is_empty(), "{text}: {d:?}"),
        }
    }
}

#[test]
fn ordinary_typescript_calls_compare_only_proven_primitive_annotations() {
    let samples = [
        (
            "function get():number{return 1;} const x:boolean=get();",
            Some((
                "get()",
                "Expected `boolean`, found an incompatible number return value.",
            )),
        ),
        (
            "function val(a:number):number{return a;} const tmp=val(1); const x:boolean=tmp;",
            Some((
                "tmp",
                "Expected `boolean`, found an incompatible number inferred value.",
            )),
        ),
        (
            "function get():number{return 1;} const x:number=get();",
            None,
        ),
        (
            "function f(a:number){} f(true);",
            Some((
                "true",
                "Argument 1 of `f` expects `number`, but has an incompatible boolean literal.",
            )),
        ),
        (
            "function f(a:number,b:boolean){} f(1);",
            Some(("f", "Function `f` expects 2 arguments, but received 1.")),
        ),
        ("function f(a:number,b:boolean){} f(1,true);", None),
        ("function f(a:number,b=true){} f(1);", None),
        ("function f(a:number|string){} f('x');", None),
        ("function f(a,b){} f('x',true,1);", None),
    ];
    let mut frames = initialized();
    for (i, (text, _)) in samples.iter().enumerate() {
        frames.push(open(
            &format!("untitled:ts-annotated-{i}"),
            "typescript",
            text,
        ));
    }
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    for (i, (text, expected)) in samples.iter().enumerate() {
        let p = publications(&r, &format!("untitled:ts-annotated-{i}"));
        let d = p[0]["diagnostics"].as_array().unwrap();
        match expected {
            Some((span, msg)) => {
                assert_eq!(d.len(), 1, "{text}: {d:?}");
                assert_eq!(d[0]["message"], *msg);
                let at = text.rfind(span).unwrap();
                assert_eq!(
                    d[0]["range"],
                    json!({"start":{"line":0,"character":at},"end":{"line":0,"character":at+span.len()}})
                );
            }
            None => assert!(d.is_empty(), "{text}: {d:?}"),
        }
    }
}

#[test]
fn ordinary_python_adjacent_direct_calls_prove_fixed_positional_arity() {
    let samples = [
        (
            "def f(a,b=1):\n    pass\nf(b=2)\n",
            Some(("f", "Function `f` is missing required argument `a`.")),
        ),
        (
            "def f(a,b=1):\n    pass\nf(1,a=2)\n",
            Some((
                "a",
                "Function `f` received multiple values for parameter `a`.",
            )),
        ),
        (
            "def f(a,b=1):\n    pass\nf(z=1)\n",
            Some(("z", "Function `f` has no parameter named `z`.")),
        ),
        ("def f(a,b=1):\n    pass\nf(a=1)\n", None),
        (
            "def take(a,b):\n    pass\ntake(1)\n",
            Some((
                "take",
                "Function `take` expects 2 positional arguments, but received 1.",
            )),
        ),
        ("def take(a,b):\n    pass\ntake(1,2)\n", None),
        ("def take(a,b=2):\n    pass\ntake(1)\n", None),
        ("def take(*args):\n    pass\ntake(1)\n", None),
        ("def take(a,b):\n    pass\ntake(a=1,b=2)\n", None),
        ("@decorator\ndef take(a,b):\n    pass\ntake(1)\n", None),
        ("def take(a,b):\n    pass\ntake=unknown\ntake(1)\n", None),
    ];
    let mut frames = initialized();
    for (i, (text, _)) in samples.iter().enumerate() {
        frames.push(open(&format!("untitled:python-arity-{i}"), "python", text));
    }
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    for (i, (text, expected)) in samples.iter().enumerate() {
        let p = publications(&r, &format!("untitled:python-arity-{i}"));
        let d = p[0]["diagnostics"].as_array().unwrap();
        match expected {
            Some((span, msg)) => {
                assert_eq!(d.len(), 1, "{text}: {d:?}");
                assert_eq!(d[0]["message"], *msg);
                let col = text.lines().nth(2).unwrap().rfind(span).unwrap();
                assert_eq!(
                    d[0]["range"],
                    json!({"start":{"line":2,"character":col},"end":{"line":2,"character":col+span.len()}})
                );
            }
            None => assert!(d.is_empty(), "{text}: {d:?}"),
        }
    }
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[test]
fn rust_cross_file_primitive_result_uses_existing_exact_module_proof() {
    use std::{fs, path::Path};
    let root = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("semantic-rust-result");
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("src")).unwrap();
    let root = fs::canonicalize(root).unwrap();
    let caller_text = "mod math; fn main(){let x:bool = crate::math::value();}";
    let target_text = "pub fn value()->i32{1}";
    fs::write(root.join("src/main.rs"), caller_text).unwrap();
    fs::write(root.join("src/math.rs"), target_text).unwrap();
    let uri = |p: &Path| format!("file://{}", p.to_str().unwrap());
    let caller = uri(&root.join("src/main.rs"));
    let target = uri(&root.join("src/math.rs"));
    let mut frames = pull_initialized();
    frames[0]["params"]["rootUri"] = uri(&root).into();
    frames.push(open(&caller, "rust", caller_text));
    frames.push(open(&target, "rust", target_text));
    frames.push(
        json!({"jsonrpc":"2.0","id":8,"method":"workspace/symbol","params":{"query":"value"}}),
    );
    frames.push(pull_request(&caller, 10));
    frames.push(replace(&target, 2, "pub fn value()->bool{true}"));
    frames.push(pull_request(&caller, 11));
    frames.push(replace(&target, 3, target_text));
    frames.push(pull_request(&caller, 12));
    frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":target}}}));
    frames.push(pull_request(&caller, 13));
    frames.push(replace(
        &caller,
        2,
        "mod math; fn main(){let x:i32 = crate::math::value();}",
    ));
    frames.push(pull_request(&caller, 14));
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    let reply = |id| r.iter().find(|m| m["id"] == id).unwrap();
    for id in [10, 12, 13] {
        let items = reply(id)["result"]["items"].as_array().unwrap();
        assert_eq!(items.len(), 1, "id {id}: {items:?}");
        assert_eq!(
            items[0]["message"],
            "Function 'value' returns `i32`, but this annotation expects `bool`."
        );
        let at = caller_text.rfind("value").unwrap();
        assert_eq!(
            items[0]["range"],
            json!({"start":{"line":0,"character":at},"end":{"line":0,"character":at+5}})
        );
    }
    for id in [11, 14] {
        assert_eq!(
            reply(id)["result"],
            json!({"kind":"full","items":[]}),
            "id {id}"
        );
    }
    assert!(publications(&r, &caller).is_empty());
    fs::remove_dir_all(root).unwrap();
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[test]
fn rust_relative_single_imports_use_exact_existing_module_graph() {
    use std::{fs, path::Path};
    let root =
        std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("semantic-rust-relative-import");
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("src")).unwrap();
    let root = fs::canonicalize(root).unwrap();
    let root_text = "mod math; mod work; use self::math::take as renamed; fn main(){renamed(1);}";
    let work_text = "use super::math::take; fn f(){take(1);}";
    let target_text = "pub fn take(n:bool){}";
    fs::write(root.join("src/main.rs"), root_text).unwrap();
    fs::write(root.join("src/work.rs"), work_text).unwrap();
    fs::write(root.join("src/math.rs"), target_text).unwrap();
    let uri = |p: &Path| format!("file://{}", p.to_str().unwrap());
    let root_uri = uri(&root.join("src/main.rs"));
    let work = uri(&root.join("src/work.rs"));
    let target = uri(&root.join("src/math.rs"));
    let mut frames = pull_initialized();
    frames[0]["params"]["rootUri"] = uri(&root).into();
    frames.push(open(&root_uri, "rust", root_text));
    frames.push(open(&work, "rust", work_text));
    frames.push(open(&target, "rust", target_text));
    frames.push(
        json!({"jsonrpc":"2.0","id":8,"method":"workspace/symbol","params":{"query":"take"}}),
    );
    frames.push(pull_request(&root_uri, 10));
    // The same root when it is a parent must have no imports (existing
    // conservative parent proof), so remove the unrelated root import.
    frames.push(replace(&root_uri, 2, "mod math; mod work; fn main(){}"));
    frames.push(pull_request(&work, 11));
    frames.push(replace(
        &work,
        2,
        "use super::math::take as renamed; fn f(){renamed(1);}",
    ));
    frames.push(pull_request(&work, 12));
    frames.push(replace(&target, 2, "pub fn take(n:i32){}"));
    frames.push(pull_request(&work, 13));
    frames.push(replace(&target, 3, target_text));
    frames.push(pull_request(&work, 14));
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    let reply = |id| r.iter().find(|m| m["id"] == id).unwrap();
    for (id, name) in [
        (10, "renamed"),
        (11, "take"),
        (12, "renamed"),
        (14, "renamed"),
    ] {
        let items = reply(id)["result"]["items"].as_array().unwrap();
        assert_eq!(items.len(), 1, "id {id}: {items:?}");
        assert_eq!(items[0]["message"],format!("Function '{name}' argument 1 expects `bool`, found an incompatible integer literal."));
    }
    assert_eq!(reply(13)["result"], json!({"kind":"full","items":[]}));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn static_c_and_cpp_prototypes_allow_only_proven_direct_literal_calls() {
    let samples = [
        ("c","static void take(int* p){} static void run(void){take(1.5);}",Some(("1.5","Function 'take' argument 1 expects 'int*', but has an incompatible floating-point literal."))),
        ("cpp","static void take(double* p){} static void run(int* q){take(q);}",Some(("q","Function 'take' argument 1 expects 'double*', but has an incompatible int pointer value."))),
        ("cpp","static void take(void* p){} static void run(int* q){take(q);}",None),

        (
            "c",
            "static void take(double x){} static void run(void){take();}",
            Some((
                "take",
                "Function 'take' expects 1 argument(s), but this call supplies 0.",
            )),
        ),
        (
            "cpp",
            "static void take(int x){} static void run(){take(\"a\");}",
            Some((
                "\"a\"",
                "Function 'take' argument 1 expects 'int', but has an incompatible string literal.",
            )),
        ),
        (
            "c",
            "static void take(){} static void run(void){take(1);}",
            None,
        ),
        (
            "cpp",
            "static void take(int x=1){} static void run(){take();}",
            None,
        ),
        (
            "cpp",
            "static void take(bool b){} static void run(){take(\"text\");}",
            None,
        ),
        (
            "cpp",
            "static void take(int x){} static void take(bool x){} static void run(){take(1);}",
            None,
        ),
    ];
    let mut frames = initialized();
    for (i, (lang, text, _)) in samples.iter().enumerate() {
        frames.push(open(&format!("untitled:c-static-call-{i}"), lang, text));
    }
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    for (i, (_, text, expected)) in samples.iter().enumerate() {
        let p = publications(&r, &format!("untitled:c-static-call-{i}"));
        let d = p[0]["diagnostics"].as_array().unwrap();
        match expected {
            Some((span, msg)) => {
                assert_eq!(d.len(), 1, "{text}: {d:?}");
                assert_eq!(d[0]["message"], *msg);
                let at = text.rfind(span).unwrap();
                assert_eq!(
                    d[0]["range"],
                    json!({"start":{"line":0,"character":at},"end":{"line":0,"character":at+span.len()}})
                );
            }
            None => assert!(d.is_empty(), "{text}: {d:?}"),
        }
    }
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[test]
fn go_same_package_result_category_uses_exact_explicit_local_annotation() {
    use std::{fs, path::Path};
    let root = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("semantic-go-result");
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    let root = fs::canonicalize(root).unwrap();
    let caller_text = "package p\nfunc f(){var x bool = take();}";
    let target_text = "package p\nfunc take() int{return 1}";
    fs::write(root.join("caller.go"), caller_text).unwrap();
    fs::write(root.join("target.go"), target_text).unwrap();
    let uri = |p: &Path| format!("file://{}", p.to_str().unwrap());
    let caller = uri(&root.join("caller.go"));
    let target = uri(&root.join("target.go"));
    let mut frames = pull_initialized();
    frames[0]["params"]["rootUri"] = uri(&root).into();
    frames.push(open(&caller, "go", caller_text));
    frames.push(open(&target, "go", target_text));
    frames.push(
        json!({"jsonrpc":"2.0","id":8,"method":"workspace/symbol","params":{"query":"take"}}),
    );
    frames.push(pull_request(&caller, 10));
    frames.push(replace(
        &target,
        2,
        "package p\nfunc take() bool{return true}",
    ));
    frames.push(pull_request(&caller, 11));
    frames.push(replace(&target, 3, target_text));
    frames.push(replace(
        &caller,
        2,
        "package p\nfunc f(){var x bool; x = take();}",
    ));
    frames.push(pull_request(&caller, 12));
    frames.push(replace(
        &caller,
        3,
        "package p\nfunc f(){var x int = take();}",
    ));
    frames.push(pull_request(&caller, 13));
    frames.push(replace(&caller, 4, caller_text));
    frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":target}}}));
    frames.push(pull_request(&caller, 14));
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    let reply = |id| r.iter().find(|m| m["id"] == id).unwrap();
    for id in [10, 12, 14] {
        let d = reply(id)["result"]["items"].as_array().unwrap();
        assert_eq!(d.len(), 1, "id {id}: {d:?}");
        assert_eq!(
            d[0]["message"],
            "Function 'take' returns `int`, but this annotation expects `bool`."
        );
    }
    for id in [11, 13] {
        assert_eq!(
            reply(id)["result"],
            json!({"kind":"full","items":[]}),
            "id {id}"
        );
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn kotlin_lexical_parameters_and_external_shadow_do_not_assume_primitive_types() {
    let duplicate = "fun test(x: Int, x: String) {}";
    let external_user = "package test\nfun f(){ val x: kotlin.Int = \"a\"; println(x) }";
    let external_type = "package test\nclass kotlin { typealias Int = String }";
    let mut frames = initialized();
    frames.push(open("untitled:kotlin-duplicate", "kotlin", duplicate));
    frames.push(open(
        "untitled:kotlin-external-use",
        "kotlin",
        external_user,
    ));
    frames.push(open(
        "untitled:kotlin-external-type",
        "kotlin",
        external_type,
    ));
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    let d = publications(&r, "untitled:kotlin-duplicate")[0]["diagnostics"]
        .as_array()
        .unwrap();
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0]["message"], "Duplicate formal parameter 'x'.");
    let at = duplicate.rfind("x:").unwrap();
    assert_eq!(
        d[0]["range"],
        json!({"start":{"line":0,"character":at},"end":{"line":0,"character":at+1}})
    );
    assert_eq!(
        publications(&r, "untitled:kotlin-external-use")[0]["diagnostics"],
        json!([])
    );
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[test]
fn conventional_cargo_dual_root_uses_exact_live_crate_root_only() {
    use std::{fs, path::Path};
    let root = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("semantic-dual-root");
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("src")).unwrap();
    let root = fs::canonicalize(root).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname=\"fixture\"\nversion=\"0.1.0\"\nedition=\"2021\"\n",
    )
    .unwrap();
    let main_text = "mod math; mod work; fn main(){crate::math::take(1);}";
    let lib_text = "mod math; mod work; pub fn run(){crate::math::take(1);}";
    let target_text = "pub fn take(n:bool){}";
    let work_text = "pub fn f(){crate::math::take(1);}";
    fs::write(root.join("src/main.rs"), main_text).unwrap();
    fs::write(root.join("src/lib.rs"), lib_text).unwrap();
    fs::write(root.join("src/math.rs"), target_text).unwrap();
    fs::write(root.join("src/work.rs"), work_text).unwrap();
    let uri = |p: &Path| format!("file://{}", p.to_str().unwrap());
    let main = uri(&root.join("src/main.rs"));
    let lib = uri(&root.join("src/lib.rs"));
    let target = uri(&root.join("src/math.rs"));
    let work = uri(&root.join("src/work.rs"));
    let mut frames = pull_initialized();
    frames[0]["params"]["rootUri"] = uri(&root).into();
    // The other conventional root is a metadata fact only.
    frames.push(open(&main, "rust", main_text));
    frames.push(open(&target, "rust", target_text));
    frames.push(
        json!({"jsonrpc":"2.0","id":8,"method":"workspace/symbol","params":{"query":"take"}}),
    );
    frames.push(pull_request(&main, 10));
    frames.push(open(&lib, "rust", lib_text));
    frames.push(pull_request(&lib, 11));
    frames.push(pull_request(&main, 12));
    frames.push(open(&work, "rust", work_text));
    frames.push(pull_request(&work, 16));
    frames.push(replace(&target, 2, "pub fn take(n:i32){}"));
    frames.push(pull_request(&main, 13));
    frames.push(pull_request(&lib, 14));
    frames.push(replace(&target, 3, target_text));
    frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":lib}}}));
    frames.push(pull_request(&main, 15));
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    let reply = |id| r.iter().find(|m| m["id"] == id).unwrap();
    for id in [10, 11, 12, 15] {
        let d = reply(id)["result"]["items"].as_array().unwrap();
        assert_eq!(d.len(), 1, "id {id}: {d:?}");
        assert_eq!(
            d[0]["message"],
            "Function 'take' argument 1 expects `bool`, found an incompatible integer literal."
        );
    }
    for id in [13, 14, 16] {
        assert_eq!(
            reply(id)["result"],
            json!({"kind":"full","items":[]}),
            "id {id}"
        );
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn rust_inlay_hints_are_exact_range_information_only_and_follow_lifecycle() {
    let uri = "untitled:rust-inlay-hints";
    let text = "fn f(){\nlet c='🌱'; let yes=true; let n=12u16; let unknown=1;\n}";
    let request = |id, start, end| json!({"jsonrpc":"2.0","id":id,"method":"textDocument/inlayHint","params":{"textDocument":{"uri":uri},"range":{"start":{"line":1,"character":start},"end":{"line":1,"character":end}}}});
    let mut frames = initialized();
    frames.push(open(uri, "rust", text));
    let line = text.lines().nth(1).unwrap().encode_utf16().count();
    let yes_at = text
        .lines()
        .nth(1)
        .unwrap()
        .split("yes")
        .next()
        .unwrap()
        .encode_utf16()
        .count()
        + 3;
    frames.push(request(10, 0, line));
    frames.push(request(11, yes_at, yes_at + 1));
    frames.push(request(12, 0, yes_at));
    // The astral character occupies two UTF-16 units.
    let astral = text
        .lines()
        .nth(1)
        .unwrap()
        .split('🌱')
        .next()
        .unwrap()
        .encode_utf16()
        .count();
    frames.push(request(13, astral + 1, line));
    frames.push(replace(uri, 2, "fn f(){\nlet unknown=1;\n}"));
    frames.push(request(14, 0, 14));
    frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":uri}}}));
    frames.push(request(15, 0, 14));
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    let reply = |id| r.iter().find(|m| m["id"] == id).unwrap();
    assert_eq!(
        r.iter().find(|m| m["id"] == 1).unwrap()["result"]["capabilities"]["inlayHintProvider"],
        true
    );
    let hints = reply(10)["result"].as_array().unwrap();
    assert_eq!(
        hints
            .iter()
            .map(|h| h["label"].as_str().unwrap())
            .collect::<Vec<_>>(),
        vec![": char", ": bool", ": u16"]
    );
    assert!(hints
        .iter()
        .all(|h| h["kind"] == 1 && h.get("textEdits").is_none()));
    assert_eq!(reply(11)["result"], json!([hints[1].clone()]));
    assert_eq!(reply(12)["result"], json!([hints[0].clone()]));
    assert_eq!(reply(13)["error"]["code"], -32602);
    assert_eq!(reply(14)["result"], json!([]));
    assert_eq!(reply(15)["result"], json!([]));
}

#[test]
fn shared_live_text_mutations_keep_exact_lsp_snapshots_transactional() {
    let uri = "untitled:cow-inlay-lifecycle";
    let original = "fn f(){let x=true;}";
    let hint = |id| json!({"jsonrpc":"2.0","id":id,"method":"textDocument/inlayHint","params":{"textDocument":{"uri":uri},"range":{"start":{"line":0,"character":0},"end":{"line":0,"character":17}}}});
    let mut frames = initialized();
    frames.push(open(uri, "rust", original));
    frames.push(hint(10));
    // First change in this batch is valid, second is invalid. A partial
    // shared snapshot must never be returned as current LSP evidence.
    frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{"textDocument":{"uri":uri,"version":2},"contentChanges":[
        {"range":{"start":{"line":0,"character":13},"end":{"line":0,"character":17}},"text":"false"},
        {"range":{"start":{"line":0,"character":2},"end":{"line":0,"character":1}},"text":"x"}
    ]}}));
    frames.push(hint(11));
    frames.push(replace(uri, 3, "fn f(){let x='a';}"));
    frames.push(hint(12));
    frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{"textDocument":{"uri":uri,"version":4},"contentChanges":[{"range":{"start":{"line":0,"character":14},"end":{"line":0,"character":15}},"text":"b"}]}}));
    frames.push(hint(13));
    frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":uri}}}));
    frames.push(hint(14));
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    let reply = |id| r.iter().find(|m| m["id"] == id).unwrap();
    assert_eq!(reply(10)["result"][0]["label"], ": bool");
    assert_eq!(reply(11)["result"], json!([]));
    assert_eq!(reply(12)["result"][0]["label"], ": char");
    assert_eq!(reply(13)["result"][0]["label"], ": char");
    assert_eq!(reply(14)["result"], json!([]));
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[test]
fn exact_main_caller_can_use_implicit_default_same_package_library() {
    use std::{fs, path::Path};
    let root = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("semantic-implicit-lib");
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("src")).unwrap();
    let root = fs::canonicalize(root).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname=\"my-math\"\nversion=\"0.1.0\"\nedition=\"2021\"\n",
    )
    .unwrap();
    let caller_text = "fn main(){my_math::value(1);my_math::ops::add(1);}";
    let lib_text = "pub mod ops; pub fn value(n:bool){}";
    let ops_text = "pub fn add(n:bool){}";
    fs::write(root.join("src/main.rs"), caller_text).unwrap();
    fs::write(root.join("src/lib.rs"), lib_text).unwrap();
    fs::write(root.join("src/ops.rs"), ops_text).unwrap();
    let uri = |p: &Path| format!("file://{}", p.to_str().unwrap());
    let caller = uri(&root.join("src/main.rs"));
    let lib = uri(&root.join("src/lib.rs"));
    let ops = uri(&root.join("src/ops.rs"));
    let mut frames = pull_initialized();
    frames[0]["params"]["rootUri"] = uri(&root).into();
    frames.push(open(&caller, "rust", caller_text));
    frames.push(
        json!({"jsonrpc":"2.0","id":8,"method":"workspace/symbol","params":{"query":"value"}}),
    );
    frames.push(pull_request(&caller, 10));
    frames.push(open(&lib, "rust", lib_text));
    frames.push(open(&ops, "rust", ops_text));
    frames.push(pull_request(&caller, 11));
    frames.push(replace(&lib, 2, "pub mod ops; pub fn value(n:i32){}"));
    frames.push(replace(&ops, 2, "pub fn add(n:i32){}"));
    frames.push(pull_request(&caller, 12));
    frames.push(replace(&lib, 3, lib_text));
    frames.push(replace(&ops, 3, ops_text));
    frames.push(pull_request(&caller, 13));
    frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":lib}}}));
    frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":ops}}}));
    frames.push(pull_request(&caller, 14));
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    let reply = |id| r.iter().find(|m| m["id"] == id).unwrap();
    for id in [10, 11, 13, 14] {
        let d = reply(id)["result"]["items"].as_array().unwrap();
        assert_eq!(d.len(), 2, "id {id}: {d:?}");
        for (i, name) in ["value", "add"].iter().enumerate() {
            assert_eq!(d[i]["message"],format!("Function '{name}' argument 1 expects `bool`, found an incompatible integer literal."));
        }
    }
    assert_eq!(reply(12)["result"], json!({"kind":"full","items":[]}));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn typescript_inlay_hints_use_only_exact_typescript_local_let_literals() {
    let source = "function f(){let yes=true;let n=1.25;let s=\"a\";let big=2n;const literal=true;}";
    let request = |id, uri| json!({"jsonrpc":"2.0","id":id,"method":"textDocument/inlayHint","params":{"textDocument":{"uri":uri},"range":{"start":{"line":0,"character":0},"end":{"line":0,"character":source.len()}}}});
    let mut frames = initialized();
    for (id, uri, lang) in [
        (10, "file:///C:/rx-stage16.ts", "typescript"),
        (11, "file:///C:/rx-stage16.js", "javascript"),
        (12, "file:///C:/rx-stage16.d.ts", "typescript"),
        (13, "untitled:rx-stage16.ts", "typescript"),
    ] {
        frames.push(open(uri, lang, source));
        frames.push(request(id, uri));
    }
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    let reply = |id| r.iter().find(|m| m["id"] == id).unwrap();
    let h = reply(10)["result"].as_array().unwrap();
    assert_eq!(
        h.iter()
            .map(|v| v["label"].as_str().unwrap())
            .collect::<Vec<_>>(),
        vec![": boolean", ": number", ": string", ": bigint"]
    );
    for id in [11, 12, 13] {
        assert_eq!(reply(id)["result"], json!([]), "id {id}");
    }
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[test]
fn nested_declared_cargo_members_require_absent_intermediate_configuration() {
    use std::{fs, path::Path};
    let root =
        std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("semantic-nested-members");
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("apps/app/src")).unwrap();
    fs::create_dir_all(root.join("libs/math/src")).unwrap();
    let root = fs::canonicalize(root).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers=[\"apps/app\",\"libs/math\"]\nresolver=\"2\"\n",
    )
    .unwrap();
    fs::write(root.join("apps/app/Cargo.toml"),"[package]\nname=\"app\"\nversion=\"0.1.0\"\nedition=\"2021\"\n[dependencies]\nmy-math={path=\"../../libs/math\"}\n").unwrap();
    fs::write(
        root.join("libs/math/Cargo.toml"),
        "[package]\nname=\"my-math\"\nversion=\"0.1.0\"\nedition=\"2021\"\n",
    )
    .unwrap();
    let caller_text = "fn main(){my_math::take(1);my_math::ops::add(1);}";
    let lib_text = "pub mod ops; pub fn take(n:bool){}";
    let ops_text = "pub fn add(n:bool){}";
    fs::write(root.join("apps/app/src/main.rs"), caller_text).unwrap();
    fs::write(root.join("libs/math/src/lib.rs"), lib_text).unwrap();
    fs::write(root.join("libs/math/src/ops.rs"), ops_text).unwrap();
    let uri = |p: &Path| format!("file://{}", p.to_str().unwrap());
    let caller = uri(&root.join("apps/app/src/main.rs"));
    let lib = uri(&root.join("libs/math/src/lib.rs"));
    let ops = uri(&root.join("libs/math/src/ops.rs"));
    let check = || {
        let mut frames = pull_initialized();
        frames[0]["params"]["rootUri"] = uri(&root).into();
        frames.push(open(&caller, "rust", caller_text));
        frames.push(open(&lib, "rust", lib_text));
        frames.push(open(&ops, "rust", ops_text));
        frames.push(
            json!({"jsonrpc":"2.0","id":8,"method":"workspace/symbol","params":{"query":"take"}}),
        );
        frames.push(pull_request(&caller, 10));
        finish(&mut frames);
        let r = exchange(&["--stdio"], frames);
        r.iter().find(|m| m["id"] == 10).unwrap()["result"]["items"]
            .as_array()
            .unwrap()
            .clone()
    };
    let d = check();
    assert_eq!(d.len(), 2, "{d:?}");
    assert_eq!(
        d[0]["message"],
        "Function 'take' argument 1 expects `bool`, found an incompatible integer literal."
    );
    assert_eq!(
        d[1]["message"],
        "Function 'add' argument 1 expects `bool`, found an incompatible integer literal."
    );
    fs::write(root.join("apps/Cargo.toml"), "[workspace]\n").unwrap();
    assert!(check().is_empty());
    fs::remove_file(root.join("apps/Cargo.toml")).unwrap();
    fs::create_dir(root.join("libs/.cargo")).unwrap();
    assert!(check().is_empty());
    fs::remove_dir(root.join("libs/.cargo")).unwrap();
    assert_eq!(check().len(), 2);
    fs::remove_dir_all(root).unwrap();
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[test]
fn go_directory_inventory_declines_two_closed_or_tracked_unsynchronized_members() {
    use std::{fs, path::Path};
    let root = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("semantic-go-one-closed");
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    let root = fs::canonicalize(root).unwrap();
    let caller_text = "package p\nfunc f(){take(1)}";
    let target_text = "package p\nfunc take(a,b int){}";
    let extra_text = "package p\nfunc extra(){}";
    fs::write(root.join("caller.go"), caller_text).unwrap();
    fs::write(root.join("target.go"), target_text).unwrap();
    fs::write(root.join("extra.go"), extra_text).unwrap();
    let uri = |p: &Path| format!("file://{}", p.to_str().unwrap());
    let caller = uri(&root.join("caller.go"));
    let target = uri(&root.join("target.go"));
    let extra = uri(&root.join("extra.go"));
    let mut frames = pull_initialized();
    frames[0]["params"]["rootUri"] = uri(&root).into();
    frames.push(open(&caller, "go", caller_text));
    frames.push(
        json!({"jsonrpc":"2.0","id":8,"method":"workspace/symbol","params":{"query":"take"}}),
    );
    frames.push(pull_request(&caller, 10));
    frames.push(open(&target, "go", target_text));
    frames.push(pull_request(&caller, 11));
    frames.push(open(&extra, "go", extra_text));
    frames.push(pull_request(&caller, 12));
    frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{"textDocument":{"uri":extra,"version":2},"contentChanges":[{"range":{"start":{"line":0,"character":3},"end":{"line":0,"character":0}},"text":"x"}]}}));
    frames.push(pull_request(&caller, 13));
    frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":extra}}}));
    frames.push(pull_request(&caller, 14));
    frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":target}}}));
    frames.push(pull_request(&caller, 15));
    frames.push(open(&extra, "go", extra_text));
    frames.push(pull_request(&caller, 16));
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    let reply = |id| r.iter().find(|m| m["id"] == id).unwrap();
    for id in [11, 12, 14, 16] {
        let d = reply(id)["result"]["items"].as_array().unwrap();
        assert_eq!(d.len(), 1, "id {id}: {d:?}");
        assert_eq!(
            d[0]["message"],
            "Function 'take' expects 2 argument(s), but this call supplies 1."
        );
    }
    for id in [10, 13, 15] {
        assert_eq!(
            reply(id)["result"],
            json!({"kind":"full","items":[]}),
            "id {id}"
        );
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn semantic_tokens_range_returns_whole_overlapping_tokens_with_document_relative_deltas() {
    let uri = "untitled:semantic-token-range";
    let text = "fn alpha(){}\nfn bravo(){}";
    let full = json!({"jsonrpc":"2.0","id":10,"method":"textDocument/semanticTokens/full","params":{"textDocument":{"uri":uri}}});
    let range = |id, start, end| json!({"jsonrpc":"2.0","id":id,"method":"textDocument/semanticTokens/range","params":{"textDocument":{"uri":uri},"range":{"start":{"line":1,"character":start},"end":{"line":1,"character":end}}}});
    let mut frames = initialized();
    frames.push(open(uri, "rust", text));
    frames.push(full);
    frames.push(range(11, 4, 5)); // a partial overlap with bravo
    frames.push(range(12, 8, 9)); // exclusive end, no overlap
    frames.push(range(13, 5, 4)); // reversed
    frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":uri}}}));
    frames.push(range(14, 4, 5));
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    let reply = |id| r.iter().find(|m| m["id"] == id).unwrap();
    assert_eq!(
        reply(1)["result"]["capabilities"]["semanticTokensProvider"]["range"],
        true
    );
    assert_eq!(
        semantic_token_spans(&reply(10)["result"], text),
        vec![("alpha".into(), 1), ("bravo".into(), 1)]
    );
    assert_eq!(
        semantic_token_spans(&reply(11)["result"], text),
        vec![("bravo".into(), 1)]
    );
    let data = reply(11)["result"]["data"].as_array().unwrap();
    assert_eq!(data[0], 1); // first token line relative to document, not request
    assert_eq!(data[1], 3);
    assert_eq!(data[2], 5);
    assert_eq!(reply(12)["result"]["data"], json!([]));
    assert_eq!(reply(13)["error"]["code"], -32602);
    assert_eq!(reply(14)["result"]["data"], json!([]));
}

#[test]
fn exact_rust_enum_literal_constructors_compare_only_proven_variants() {
    let samples = [
        (
            "enum E{A,B(i32),C{flag:bool}} fn f(){let x=E::B(true);}",
            Some((
                "true",
                "Variant 'E::B' argument 1 expects 'i32', but has an incompatible boolean literal.",
            )),
        ),
        (
            "enum E{A} fn f(){let x=E::A();}",
            Some(("A", "Unit variant 'E::A' is not callable.")),
        ),
        ("enum E{A,B(i32)} fn f(){let x=E::B(1);}", None),
        ("enum E{A,B(i32)} fn f(){let x=E::B;}", None),
    ];
    let mut frames = initialized();
    for (i, (text, _)) in samples.iter().enumerate() {
        frames.push(open(&format!("untitled:enum-literal-{i}"), "rust", text));
    }
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    for (i, (text, expected)) in samples.iter().enumerate() {
        let p = publications(&r, &format!("untitled:enum-literal-{i}"));
        let d = p[0]["diagnostics"].as_array().unwrap();
        match expected {
            Some((span, msg)) => {
                assert_eq!(d.len(), 1, "{text}: {d:?}");
                assert_eq!(d[0]["message"], *msg);
                let at = text.rfind(span).unwrap();
                assert_eq!(
                    d[0]["range"],
                    json!({"start":{"line":0,"character":at},"end":{"line":0,"character":at+span.len()}})
                );
            }
            None => assert!(d.is_empty(), "{text}: {d:?}"),
        }
    }
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[test]
fn ordinary_root_package_path_dependencies_use_only_exact_declared_descendants() {
    use std::{fs, path::Path};
    let root = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("semantic-root-path-dep");
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join("deps/math/src")).unwrap();
    let root = fs::canonicalize(root).unwrap();
    let manifest="[package]\nname=\"fixture\"\nversion=\"0.1.0\"\nedition=\"2021\"\n[dependencies]\nmy-math={path=\"deps/math\"}\n";
    fs::write(root.join("Cargo.toml"), manifest).unwrap();
    fs::write(
        root.join("deps/math/Cargo.toml"),
        "[package]\nname=\"my-math\"\nversion=\"0.1.0\"\nedition=\"2021\"\n",
    )
    .unwrap();
    let caller_text = "fn main(){my_math::take(1);my_math::ops::add(1);}";
    let lib_text = "pub mod ops; pub fn take(n:bool){}";
    let ops_text = "pub fn add(n:bool){}";
    fs::write(root.join("src/main.rs"), caller_text).unwrap();
    fs::write(root.join("deps/math/src/lib.rs"), lib_text).unwrap();
    fs::write(root.join("deps/math/src/ops.rs"), ops_text).unwrap();
    let uri = |p: &Path| format!("file://{}", p.to_str().unwrap());
    let caller = uri(&root.join("src/main.rs"));
    let lib = uri(&root.join("deps/math/src/lib.rs"));
    let ops = uri(&root.join("deps/math/src/ops.rs"));
    let check = || {
        let mut frames = pull_initialized();
        frames[0]["params"]["rootUri"] = uri(&root).into();
        frames.push(open(&caller, "rust", caller_text));
        frames.push(open(&lib, "rust", lib_text));
        frames.push(open(&ops, "rust", ops_text));
        frames.push(
            json!({"jsonrpc":"2.0","id":8,"method":"workspace/symbol","params":{"query":"take"}}),
        );
        frames.push(pull_request(&caller, 10));
        finish(&mut frames);
        let r = exchange(&["--stdio"], frames);
        r.iter().find(|m| m["id"] == 10).unwrap()["result"]["items"]
            .as_array()
            .unwrap()
            .clone()
    };
    let d = check();
    assert_eq!(d.len(), 2, "{d:?}");
    assert_eq!(
        d[0]["message"],
        "Function 'take' argument 1 expects `bool`, found an incompatible integer literal."
    );
    assert_eq!(
        d[1]["message"],
        "Function 'add' argument 1 expects `bool`, found an incompatible integer literal."
    );
    fs::write(
        root.join("Cargo.toml"),
        manifest.replace("deps/math", "deps/missing"),
    )
    .unwrap();
    assert!(check().is_empty());
    fs::write(root.join("Cargo.toml"), manifest).unwrap();
    fs::create_dir(root.join("deps/.cargo")).unwrap();
    assert!(check().is_empty());
    fs::remove_dir(root.join("deps/.cargo")).unwrap();
    assert_eq!(check().len(), 2);
    fs::remove_dir_all(root).unwrap();
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[test]
fn go_same_file_pull_categories_require_complete_current_package_proof() {
    use std::{fs, path::Path};
    let root =
        std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("semantic-go-local-proof");
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    let root = fs::canonicalize(root).unwrap();
    let text="package p\nfunc take(a bool) int{return 1}\nfunc run(){take(1);var x bool=take(true);_=x;take()}";
    fs::write(root.join("main.go"), text).unwrap();
    let uri = |p: &Path| format!("file://{}", p.to_str().unwrap());
    let doc = uri(&root.join("main.go"));
    let mut frames = pull_initialized();
    frames[0]["params"]["rootUri"] = uri(&root).into();
    frames.push(open(&doc, "go", text));
    frames.push(
        json!({"jsonrpc":"2.0","id":8,"method":"workspace/symbol","params":{"query":"take"}}),
    );
    frames.push(pull_request(&doc, 10));
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    let d = r.iter().find(|m| m["id"] == 10).unwrap()["result"]["items"]
        .as_array()
        .unwrap();
    let msgs: Vec<_> = d.iter().map(|v| v["message"].as_str().unwrap()).collect();
    assert_eq!(msgs.len(), 3, "{msgs:?}");
    assert!(msgs.contains(&"Function 'take' expects 1 argument(s), but this call supplies 0."));
    assert!(msgs.contains(
        &"Function 'take' argument 1 expects `bool`, found an incompatible numeric literal."
    ));
    assert!(msgs.contains(&"Function 'take' returns `int`, but this annotation expects `bool`."));
    let mut push = initialized();
    push[0]["params"]["rootUri"] = uri(&root).into();
    push.push(open(&doc, "go", text));
    finish(&mut push);
    let r = exchange(&["--stdio"], push);
    let p = publications(&r, &doc);
    let d = p[0]["diagnostics"].as_array().unwrap();
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(
        d[0]["message"],
        "Function 'take' expects 1 argument(s), but this call supplies 0."
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn simple_rust_match_exhaustiveness_uses_only_proven_bool_or_enum_cases() {
    let samples = [
        (
            "fn f(x:bool){match x{true=>(),}}",
            Some(("x", "Non-exhaustive match: missing false.")),
        ),
        (
            "enum E{A,B(i32)} fn f(x:E){match x{E::A=>(),}}",
            Some(("x", "Non-exhaustive match: missing E::B.")),
        ),
        (
            "enum E{A,B(i32,bool),C{x:bool}}fn f(x:E){match x{E::A=>(),E::B(_,_)=>(),}}",
            Some(("x", "Non-exhaustive match: missing E::C.")),
        ),
        ("fn f(x:bool){match x{true=>(),false=>(),}}", None),
        ("fn f(x:bool){match x{_=>(),}}", None),
        (
            "enum E{A,B(i32)} fn f(x:E){match x{E::A=>(),E::B(_)=>(),}}",
            None,
        ),
    ];
    let mut frames = initialized();
    for (i, (text, _)) in samples.iter().enumerate() {
        frames.push(open(&format!("untitled:match-proof-{i}"), "rust", text));
    }
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    for (i, (text, expected)) in samples.iter().enumerate() {
        let p = publications(&r, &format!("untitled:match-proof-{i}"));
        let d = p[0]["diagnostics"].as_array().unwrap();
        match expected {
            Some((span, msg)) => {
                assert_eq!(d.len(), 1, "{text}: {d:?}");
                assert_eq!(d[0]["message"], *msg);
                let at = text.rfind(span).unwrap();
                assert_eq!(
                    d[0]["range"],
                    json!({"start":{"line":0,"character":at},"end":{"line":0,"character":at+span.len()}})
                );
            }
            None => assert!(d.is_empty(), "{text}: {d:?}"),
        }
    }
}

#[test]
fn semantic_tokens_delta_is_negotiated_and_unknown_previous_id_falls_back_to_full() {
    let uri = "untitled:delta-negotiated";
    let source = "fn alpha(){}\nfn bravo(){}";
    let full = json!({"jsonrpc":"2.0","id":10,"method":"textDocument/semanticTokens/full","params":{"textDocument":{"uri":uri}}});
    let delta = json!({"jsonrpc":"2.0","id":11,"method":"textDocument/semanticTokens/full/delta","params":{"textDocument":{"uri":uri},"previousResultId":"not-this-session"}});
    let range = json!({"jsonrpc":"2.0","id":12,"method":"textDocument/semanticTokens/range","params":{"textDocument":{"uri":uri},"range":{"start":{"line":1,"character":3},"end":{"line":1,"character":5}}}});
    let mut frames = initialized();
    frames[0]["params"]["capabilities"] = json!({"textDocument":{"semanticTokens":{"requests":{"range":true,"full":{"delta":true}},"tokenTypes":[],"tokenModifiers":[],"formats":["relative"]}}});
    frames.push(open(uri, "rust", source));
    frames.push(full.clone());
    frames.push(range);
    frames.push(delta.clone());
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    let reply = |id| r.iter().find(|m| m["id"] == id).unwrap();
    assert_eq!(
        reply(1)["result"]["capabilities"]["semanticTokensProvider"]["full"],
        json!({"delta":true})
    );
    assert!(reply(10)["result"]["resultId"].as_str().is_some());
    assert_eq!(reply(10)["result"]["data"], reply(11)["result"]["data"]);
    assert!(reply(11)["result"]["resultId"].as_str().is_some());
    assert!(reply(11)["result"].get("edits").is_none());
    assert!(reply(12)["result"].get("resultId").is_none());
    let mut legacy = initialized();
    legacy.push(open(uri, "rust", source));
    legacy.push(full);
    legacy.push(delta);
    finish(&mut legacy);
    let r = exchange(&["--stdio"], legacy);
    let reply = |id| r.iter().find(|m| m["id"] == id).unwrap();
    assert_eq!(
        reply(1)["result"]["capabilities"]["semanticTokensProvider"]["full"],
        true
    );
    assert!(reply(10)["result"].get("resultId").is_none());
    assert_eq!(reply(11)["error"]["code"], -32601);
}

#[test]
fn adjacent_go_literal_const_assignment_uses_exact_local_binding() {
    let samples = [
        (
            "package p\nfunc f(){const x=1;x=2}",
            Some("Cannot assign to constant 'x'."),
        ),
        (
            "package p\nfunc f(){\nconst x=\"a\"\nx=\"b\"\n}",
            Some("Cannot assign to constant 'x'."),
        ),
        ("package p\nfunc f(){x:=1;x=2}", None),
        ("package p\nconst x=1\nfunc f(){x=2}", None),
        ("package p\nfunc f(){const x=1;{x:=3;x=4}}", None),
    ];
    let mut frames = initialized();
    for (i, (text, _)) in samples.iter().enumerate() {
        frames.push(open(&format!("untitled:go-const-{i}"), "go", text));
    }
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    for (i, (text, expected)) in samples.iter().enumerate() {
        let p = publications(&r, &format!("untitled:go-const-{i}"));
        let d = p[0]["diagnostics"].as_array().unwrap();
        match expected {
            Some(msg) => {
                assert_eq!(d.len(), 1, "{text}: {d:?}");
                assert_eq!(d[0]["message"], *msg);
                let at = text.rfind("x=").unwrap();
                let line = text[..at].bytes().filter(|b| *b == b'\n').count();
                let col = text[..at].rsplit('\n').next().unwrap().len();
                assert_eq!(
                    d[0]["range"],
                    json!({"start":{"line":line,"character":col},"end":{"line":line,"character":col+1}})
                );
            }
            None => assert!(d.is_empty(), "{text}: {d:?}"),
        }
    }
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[test]
fn verified_ordinary_path_dependencies_preserve_local_and_implicit_library_graphs() {
    use std::{fs, path::Path};
    let root =
        std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("semantic-path-dep-all-routes");
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join("deps/math/src")).unwrap();
    let root = fs::canonicalize(root).unwrap();
    fs::write(root.join("Cargo.toml"),"[package]\nname=\"root-app\"\nversion=\"0.1.0\"\nedition=\"2021\"\n[dependencies]\ndep-math={path=\"deps/math\"}\n").unwrap();
    let dep_manifest = "[package]\nname=\"dep-math\"\nversion=\"0.1.0\"\nedition=\"2021\"\n";
    let manifest = root.join("deps/math/Cargo.toml");
    fs::write(&manifest, dep_manifest).unwrap();
    let files = [
        (
            "src/main.rs",
            "mod local; fn main(){crate::local::take(1);root_app::value(1);dep_math::add(1);}",
        ),
        ("src/local.rs", "pub fn take(n:bool){}"),
        ("src/lib.rs", "pub fn value(n:bool){}"),
        ("deps/math/src/lib.rs", "pub fn add(n:bool){}"),
    ];
    for (p, s) in files {
        fs::write(root.join(p), s).unwrap();
    }
    let uri = |p: &Path| format!("file://{}", p.to_str().unwrap());
    let caller = uri(&root.join(files[0].0));
    let check = || {
        let mut frames = pull_initialized();
        frames[0]["params"]["rootUri"] = uri(&root).into();
        for (p, s) in files {
            frames.push(open(&uri(&root.join(p)), "rust", s));
        }
        frames.push(
            json!({"jsonrpc":"2.0","id":8,"method":"workspace/symbol","params":{"query":"take"}}),
        );
        frames.push(pull_request(&caller, 10));
        finish(&mut frames);
        let r = exchange(&["--stdio"], frames);
        r.iter().find(|m| m["id"] == 10).unwrap()["result"]["items"]
            .as_array()
            .unwrap()
            .clone()
    };
    let d = check();
    assert_eq!(d.len(), 3, "{d:?}");
    for (finding, name) in d.iter().zip(["take", "value", "add"]) {
        assert_eq!(finding["message"],format!("Function '{name}' argument 1 expects `bool`, found an incompatible integer literal."));
    }
    fs::write(
        &manifest,
        format!("{dep_manifest}\n[lib]\nname=\"custom_math\"\n"),
    )
    .unwrap();
    assert!(check().is_empty());
    fs::write(&manifest, dep_manifest).unwrap();
    assert_eq!(check().len(), 3);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn rust_inlay_exact_local_zero_argument_declared_return_uses_current_buffer() {
    let uri = "untitled:inlay-local-return";
    let initial =
        "fn number()->u64{3}\nfn flag()->bool{true}\nfn f(){let a=number();let b=flag();}";
    let updated =
        "fn number()->i16{3}\nfn flag()->bool{true}\nfn f(){let a=number();let b=flag();}";
    let request = |id| json!({"jsonrpc":"2.0","id":id,"method":"textDocument/inlayHint","params":{"textDocument":{"uri":uri},"range":{"start":{"line":2,"character":0},"end":{"line":2,"character":36}}}});
    let mut frames = initialized();
    frames.push(open(uri, "rust", initial));
    frames.push(request(10));
    frames.push(replace(uri, 2, updated));
    frames.push(request(11));
    frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":uri}}}));
    frames.push(request(12));
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    let reply = |id| r.iter().find(|m| m["id"] == id).unwrap();
    for (id, expect) in [(10, [": u64", ": bool"]), (11, [": i16", ": bool"])] {
        let hints = reply(id)["result"].as_array().unwrap();
        assert_eq!(
            hints
                .iter()
                .map(|h| h["label"].as_str().unwrap())
                .collect::<Vec<_>>(),
            expect
        );
        assert!(hints
            .iter()
            .all(|h| h["kind"] == 1 && h.get("textEdits").is_none()));
    }
    assert_eq!(reply(12)["result"], json!([]));
}

#[test]
fn direct_adjacent_immutable_rust_and_ecmascript_local_binding_assignments() {
    let samples = [
        (
            "rust",
            "fn f(){let x=1;x=2;}",
            Some("Cannot reassign immutable local binding 'x'."),
        ),
        ("rust", "fn f(){let mut x=1;x=2;}", None),
        (
            "javascript",
            "function f(){const x=1;x=2;}",
            Some("Cannot reassign immutable const binding 'x'."),
        ),
        (
            "typescript",
            "function f(){const x=1;x=2;}",
            Some("Cannot reassign immutable const binding 'x'."),
        ),
        ("javascript", "function f(){let x=1;x=2;}", None),
        ("javascript", "function f(){const x=1;{let x=3;x=4;}}", None),
    ];
    let mut frames = initialized();
    for (i, (lang, text, _)) in samples.iter().enumerate() {
        frames.push(open(&format!("untitled:immutable-local-{i}"), lang, text));
    }
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    for (i, (_, text, expected)) in samples.iter().enumerate() {
        let p = publications(&r, &format!("untitled:immutable-local-{i}"));
        let d = p[0]["diagnostics"].as_array().unwrap();
        match expected {
            Some(msg) => {
                assert_eq!(d.len(), 1, "{text}: {d:?}");
                assert_eq!(d[0]["message"], *msg);
                let at = text.rfind("x=").unwrap();
                assert_eq!(
                    d[0]["range"],
                    json!({"start":{"line":0,"character":at},"end":{"line":0,"character":at+1}})
                );
            }
            None => assert!(d.is_empty(), "{text}: {d:?}"),
        }
    }
}

#[test]
fn exact_local_initialized_kotlin_val_and_java_final_reassignment() {
    let samples = [
        (
            "kotlin",
            "fun f(){val x=1;x=2;}",
            Some("Initialized local 'val' binding 'x' cannot be reassigned."),
        ),
        ("kotlin", "fun f(){var x=1;x=2;}", None),
        ("kotlin", "fun f(){val x:Int;x=1;}", None),
        (
            "java",
            "class C{void f(){final int x=1;x=2;}}",
            Some("Initialized local 'final' binding 'x' cannot be reassigned."),
        ),
        ("java", "class C{void f(){int x=1;x=2;}}", None),
        ("java", "class C{void f(){final int x;x=1;}}", None),
    ];
    let mut frames = initialized();
    for (i, (lang, text, _)) in samples.iter().enumerate() {
        frames.push(open(&format!("untitled:immutable-managed-{i}"), lang, text));
    }
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    for (i, (_, text, expected)) in samples.iter().enumerate() {
        let p = publications(&r, &format!("untitled:immutable-managed-{i}"));
        let d = p[0]["diagnostics"].as_array().unwrap();
        match expected {
            Some(msg) => {
                assert_eq!(d.len(), 1, "{text}: {d:?}");
                assert_eq!(d[0]["message"], *msg);
                let at = text.rfind("x=").unwrap();
                assert_eq!(
                    d[0]["range"],
                    json!({"start":{"line":0,"character":at},"end":{"line":0,"character":at+1}})
                );
            }
            None => assert!(d.is_empty(), "{text}: {d:?}"),
        }
    }
}

#[test]
fn exact_adjacent_lua54_local_const_assignment() {
    let samples = [
        (
            "local x <const> = 1; x=2",
            Some("Cannot assign to constant 'x'."),
        ),
        ("local x = 1; x=2", None),
        ("local x <const> = 1; do local x=2; x=3 end", None),
    ];
    let mut frames = initialized();
    for (i, (text, _)) in samples.iter().enumerate() {
        frames.push(open(&format!("untitled:lua-const-{i}"), "lua", text));
    }
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    for (i, (text, expected)) in samples.iter().enumerate() {
        let p = publications(&r, &format!("untitled:lua-const-{i}"));
        let d = p[0]["diagnostics"].as_array().unwrap();
        match expected {
            Some(msg) => {
                assert_eq!(d.len(), 1, "{text}: {d:?}");
                assert_eq!(d[0]["message"], *msg);
                let at = text.rfind("x=").unwrap();
                assert_eq!(
                    d[0]["range"],
                    json!({"start":{"line":0,"character":at},"end":{"line":0,"character":at+1}})
                );
            }
            None => assert!(d.is_empty(), "{text}: {d:?}"),
        }
    }
}

#[test]
fn exact_ts_inlay_direct_local_call_result_and_current_source_lifecycle() {
    let uri = "file:///C:/rx-stage20.ts";
    let before = "function outer(){function f(a:number):number{return a;} let result=f(1);}";
    let changed = "function outer(){function f(a:number):boolean{return true;} let result=f(1);}";
    let bad = "function outer(){function f(a:number):number{return a;} let result=f(true);}";
    let request = |id, uri: &str, s: &str| json!({"jsonrpc":"2.0","id":id,"method":"textDocument/inlayHint","params":{"textDocument":{"uri":uri},"range":{"start":{"line":0,"character":0},"end":{"line":0,"character":s.len()}}}});
    let mut frames = initialized();
    frames.push(open(uri, "typescript", before));
    frames.push(request(10, uri, before));
    frames.push(replace(uri, 2, changed));
    frames.push(request(11, uri, changed));
    frames.push(replace(uri, 3, bad));
    frames.push(request(12, uri, bad));
    frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":uri}}}));
    frames.push(request(13, uri, bad));
    for (id, other) in [
        (14, "file:///C:/rx-stage20.js"),
        (15, "file:///C:/rx-stage20.d.ts"),
        (16, "untitled:rx-stage20.ts"),
    ] {
        frames.push(open(other, "typescript", before));
        frames.push(request(id, other, before));
    }
    let defaulted = "function outer(){function f(a:number=1):number{return a;} let result=f();}";
    let optional =
        "function outer(){function f(a:number,b?:boolean):number{return a;} let result=f(1);}";
    let complex_default =
        "function outer(){function f(a:number=1+2):number{return a;} let result=f();}";
    frames.push(open(uri, "typescript", defaulted));
    frames.push(request(17, uri, defaulted));
    frames.push(replace(uri, 2, optional));
    frames.push(request(18, uri, optional));
    frames.push(replace(uri, 3, complex_default));
    frames.push(request(19, uri, complex_default));
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    let reply = |id| r.iter().find(|m| m["id"] == id).unwrap();
    for (id, s, label) in [
        (10, before, ": number"),
        (11, changed, ": boolean"),
        (17, defaulted, ": number"),
        (18, optional, ": number"),
    ] {
        let h = reply(id)["result"].as_array().unwrap();
        assert_eq!(h.len(), 1, "{h:?}");
        assert_eq!(h[0]["label"], label);
        assert_eq!(
            h[0]["position"],
            json!({"line":0,"character":s.find("result").unwrap()+6})
        );
        assert_eq!(h[0]["kind"], 1);
        assert!(h[0].get("textEdits").is_none());
    }
    for id in (12..=16).chain(std::iter::once(19)) {
        assert_eq!(reply(id)["result"], json!([]), "id {id}");
    }
}

#[test]
fn adjacent_duplicate_lua_labels_require_same_exact_block() {
    let samples = [
        (
            "::a:: ::a::",
            Some("Label 'a' is already defined in this block."),
        ),
        (
            "::a:: ; ::a::",
            Some("Label 'a' is already defined in this block."),
        ),
        ("::a:: ::b::", None),
        ("::a:: do ::a:: end", None),
    ];
    let mut frames = initialized();
    for (i, (text, _)) in samples.iter().enumerate() {
        frames.push(open(&format!("untitled:lua-labels-{i}"), "lua", text));
    }
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    for (i, (text, expected)) in samples.iter().enumerate() {
        let p = publications(&r, &format!("untitled:lua-labels-{i}"));
        let d = p[0]["diagnostics"].as_array().unwrap();
        match expected {
            Some(msg) => {
                assert_eq!(d.len(), 1, "{text}: {d:?}");
                assert_eq!(d[0]["message"], *msg);
                let at = text.rfind('a').unwrap();
                assert_eq!(
                    d[0]["range"],
                    json!({"start":{"line":0,"character":at},"end":{"line":0,"character":at+1}})
                );
            }
            None => assert!(d.is_empty(), "{text}: {d:?}"),
        }
    }
}

#[test]
fn ordinary_same_class_constructor_arguments_require_exact_signature() {
    let samples = [
        (
            "java",
            "class C{C(boolean x){} static void run(){new C(1);C other=new C();}}",
            Some("boolean"),
        ),
        (
            "csharp",
            "class C{C(bool x){} static void run(){new C(1);C other=new C();}}",
            Some("bool"),
        ),
        (
            "java",
            "class C{C(long x,boolean y){} void run(){new C(1,true);C other=new C('a',false);}}",
            None,
        ),
        (
            "java",
            "class C{C(boolean x){} C(int x){} static void run(){new C(1);C other=new C(true);}}",
            None,
        ),
        (
            "csharp",
            "class C{C(bool x=true){} void run(){new C();}}",
            None,
        ),
    ];
    let mut frames = initialized();
    for (i, (lang, text, _)) in samples.iter().enumerate() {
        frames.push(open(&format!("untitled:constructor-proof-{i}"), lang, text));
    }
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    for (i, (_, text, expected)) in samples.iter().enumerate() {
        let p = publications(&r, &format!("untitled:constructor-proof-{i}"));
        let d = p[0]["diagnostics"].as_array().unwrap();
        match expected {
            Some(ty) => {
                assert_eq!(d.len(), 2, "{text}: {d:?}");
                assert_eq!(d[0]["message"],format!("Constructor 'C' argument 1 expects '{ty}', but has an incompatible integer literal."));
                assert_eq!(
                    d[1]["message"],
                    "Constructor 'C' expects 1 argument(s), but this call supplies 0."
                );
                for (diag, start) in d
                    .iter()
                    .zip([text.find("1)").unwrap(), text.rfind("C()").unwrap()])
                {
                    assert_eq!(
                        diag["range"],
                        json!({"start":{"line":0,"character":start},"end":{"line":0,"character":start+1}})
                    );
                }
            }
            None => assert!(d.is_empty(), "{text}: {d:?}"),
        }
    }
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[test]
fn exact_single_external_import_alias_uses_verified_existing_cargo_graph() {
    use std::{fs, path::Path};
    let root =
        std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("semantic-external-import-path");
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join("deps/math/src")).unwrap();
    let root = fs::canonicalize(root).unwrap();
    fs::write(root.join("Cargo.toml"),"[package]\nname=\"root-app\"\nversion=\"0.1.0\"\nedition=\"2021\"\n[dependencies]\ndep-math={path=\"deps/math\"}\n").unwrap();
    fs::write(
        root.join("deps/math/Cargo.toml"),
        "[package]\nname=\"dep-math\"\nversion=\"0.1.0\"\nedition=\"2021\"\n",
    )
    .unwrap();
    let others = [
        ("src/lib.rs", "pub fn value(n:bool){}"),
        ("deps/math/src/lib.rs", "pub mod ops;"),
        ("deps/math/src/ops.rs", "pub fn add(n:bool){}"),
    ];
    for (p, s) in others {
        fs::write(root.join(p), s).unwrap();
    }
    let uri = |p: &Path| format!("file://{}", p.to_str().unwrap());
    let caller = uri(&root.join("src/main.rs"));
    let check = |text: &str| {
        fs::write(root.join("src/main.rs"), text).unwrap();
        let mut frames = pull_initialized();
        frames[0]["params"]["rootUri"] = uri(&root).into();
        frames.push(open(&caller, "rust", text));
        for (p, s) in others {
            frames.push(open(&uri(&root.join(p)), "rust", s));
        }
        frames.push(
            json!({"jsonrpc":"2.0","id":8,"method":"workspace/symbol","params":{"query":"add"}}),
        );
        frames.push(pull_request(&caller, 10));
        finish(&mut frames);
        let r = exchange(&["--stdio"], frames);
        r.iter().find(|m| m["id"] == 10).unwrap()["result"]["items"]
            .as_array()
            .unwrap()
            .clone()
    };
    for (text, callee) in [
        (
            "use dep_math::ops::add as renamed; fn main(){renamed(1);}",
            "renamed",
        ),
        ("use dep_math::ops::add; fn main(){add(1);}", "add"),
        (
            "use root_app::value as renamed; fn main(){renamed(1);}",
            "renamed",
        ),
    ] {
        let d = check(text);
        assert_eq!(d.len(), 1, "{text}: {d:?}");
        assert_eq!(d[0]["message"],format!("Function '{callee}' argument 1 expects `bool`, found an incompatible integer literal."));
    }
    for text in [
        "use dep_math::ops::add as renamed; fn main(){renamed(true);}",
        "use dep_math::ops::{add}; fn main(){add(1);}",
        "use dep_math::ops::add as renamed; fn main(){let renamed=|x:i32|{};renamed(1);}",
    ] {
        assert!(check(text).is_empty(), "{text}");
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn lua_goto_reports_only_exact_globally_absent_lexical_label() {
    let samples = [
        (
            "goto absent",
            Some("No label named 'absent' exists for this goto."),
        ),
        (
            "local n=1; goto absent; n=2",
            Some("No label named 'absent' exists for this goto."),
        ),
        ("goto done; ::done::", None),
        ("do goto done end; ::done::", None),
        ("goto done; do ::done:: end", None),
    ];
    let mut frames = initialized();
    for (i, (text, _)) in samples.iter().enumerate() {
        frames.push(open(&format!("untitled:lua-goto-{i}"), "lua", text));
    }
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    for (i, (text, expected)) in samples.iter().enumerate() {
        let p = publications(&r, &format!("untitled:lua-goto-{i}"));
        let d = p[0]["diagnostics"].as_array().unwrap();
        match expected {
            Some(msg) => {
                assert_eq!(d.len(), 1, "{text}: {d:?}");
                assert_eq!(d[0]["message"], *msg);
                let at = text.find("absent").unwrap();
                assert_eq!(
                    d[0]["range"],
                    json!({"start":{"line":0,"character":at},"end":{"line":0,"character":at+6}})
                );
            }
            None => assert!(d.is_empty(), "{text}: {d:?}"),
        }
    }
}

#[test]
fn rust_nominal_constructor_inlay_hints_follow_exact_live_valid_initializers() {
    let uri = "untitled:rust-nominal-inlay";
    let point = "struct Point{x:bool} fn f(){let p=Point{x:true};}";
    let bad = "struct Point{x:bool} fn f(){let p=Point{x:1};}";
    let enum_cases = "enum E{A,B(bool)} fn f(){let a=E::A;let b=E::B(true);}";
    let enum_bad = "enum E{A,B(bool)} fn f(){let b=E::B;}";
    let request = |id, s: &str| json!({"jsonrpc":"2.0","id":id,"method":"textDocument/inlayHint","params":{"textDocument":{"uri":uri},"range":{"start":{"line":0,"character":0},"end":{"line":0,"character":s.len()}}}});
    let mut frames = initialized();
    frames.push(open(uri, "rust", point));
    frames.push(request(10, point));
    for (version, id, src) in [(2, 11, bad), (3, 12, enum_cases), (4, 13, enum_bad)] {
        frames.push(replace(uri, version, src));
        frames.push(request(id, src));
    }
    frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":uri}}}));
    frames.push(request(14, enum_bad));
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    let reply = |id| r.iter().find(|m| m["id"] == id).unwrap();
    for (id, labels) in [(10, vec![": Point"]), (12, vec![": E", ": E"])] {
        let h = reply(id)["result"].as_array().unwrap();
        assert_eq!(
            h.iter()
                .map(|v| v["label"].as_str().unwrap())
                .collect::<Vec<_>>(),
            labels
        );
        assert!(h
            .iter()
            .all(|v| v["kind"] == 1 && v.get("textEdits").is_none()));
    }
    for id in [11, 13, 14] {
        assert_eq!(reply(id)["result"], json!([]), "id {id}");
    }
}

#[test]
fn kotlin_boolean_when_expression_reports_only_proven_missing_branch() {
    let samples = [
        ("fun f(){val out=when(true){true->1}}", Some("false")),
        (
            "fun f(){val flag=false;val out=when(flag){false->2}}",
            Some("true"),
        ),
        ("fun f(){val out=when(true){true->1;false->2}}", None),
        ("fun f(){val out=when(true){true->1;else->2}}", None),
        ("fun f(){when(true){true->1}}", None),
        ("fun f(flag:Boolean){val out=when(flag){true->1}}", None),
    ];
    let mut frames = initialized();
    for (i, (text, _)) in samples.iter().enumerate() {
        frames.push(open(&format!("untitled:kotlin-when-{i}"), "kotlin", text));
    }
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    for (i, (text, expected)) in samples.iter().enumerate() {
        let p = publications(&r, &format!("untitled:kotlin-when-{i}"));
        let d = p[0]["diagnostics"].as_array().unwrap();
        match expected {
            Some(missing) => {
                assert_eq!(d.len(), 1, "{text}: {d:?}");
                assert_eq!(d[0]["message"],format!("Boolean 'when' expression must be exhaustive; add the '{missing}' branch or an 'else' branch."));
                let at = text.find("when").unwrap();
                assert_eq!(
                    d[0]["range"],
                    json!({"start":{"line":0,"character":at},"end":{"line":0,"character":at+4}})
                );
            }
            None => assert!(d.is_empty(), "{text}: {d:?}"),
        }
    }
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[test]
fn mixed_declared_external_and_local_imports_use_verified_current_cargo_graph() {
    use std::{fs, path::Path};
    let root =
        std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("semantic-mixed-import-proofs");
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join("deps/math/src")).unwrap();
    let root = fs::canonicalize(root).unwrap();
    fs::write(root.join("Cargo.toml"),"[package]\nname=\"root-app\"\nversion=\"0.1.0\"\nedition=\"2021\"\n[dependencies]\ndep-math={path=\"deps/math\"}\n").unwrap();
    fs::write(
        root.join("deps/math/Cargo.toml"),
        "[package]\nname=\"dep-math\"\nversion=\"0.1.0\"\nedition=\"2021\"\n",
    )
    .unwrap();
    let others = [
        ("src/lib.rs", "pub fn value(n:bool){}"),
        ("src/local.rs", "pub fn take(n:bool){}"),
        ("deps/math/src/lib.rs", "pub mod ops;"),
        ("deps/math/src/ops.rs", "pub fn add(n:bool){}"),
    ];
    for (p, s) in others {
        fs::write(root.join(p), s).unwrap();
    }
    let uri = |p: &Path| format!("file://{}", p.to_str().unwrap());
    let caller = uri(&root.join("src/main.rs"));
    let check = |text: &str| {
        fs::write(root.join("src/main.rs"), text).unwrap();
        let mut frames = pull_initialized();
        frames[0]["params"]["rootUri"] = uri(&root).into();
        frames.push(open(&caller, "rust", text));
        for (p, s) in others {
            frames.push(open(&uri(&root.join(p)), "rust", s));
        }
        frames.push(
            json!({"jsonrpc":"2.0","id":8,"method":"workspace/symbol","params":{"query":"add"}}),
        );
        frames.push(pull_request(&caller, 10));
        finish(&mut frames);
        let r = exchange(&["--stdio"], frames);
        r.iter().find(|m| m["id"] == 10).unwrap()["result"]["items"]
            .as_array()
            .unwrap()
            .clone()
    };
    let imports="use crate::local::take as lt; use root_app::value as own; use dep_math::ops::add as ext; mod local; ";
    let d = check(&format!("{imports}fn main(){{lt(1);own(1);ext(1);}}"));
    assert_eq!(d.len(), 3, "{d:?}");
    for (finding, callee) in d.iter().zip(["lt", "own", "ext"]) {
        assert_eq!(finding["message"],format!("Function '{callee}' argument 1 expects `bool`, found an incompatible integer literal."));
    }
    assert!(check(&format!(
        "{imports}fn main(){{lt(true);own(true);ext(true);}}"
    ))
    .is_empty());
    assert!(check(&format!(
        "use unknown::f as unknown_f; {imports}fn main(){{lt(1);own(1);ext(1);}}"
    ))
    .is_empty());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn go_intrinsic_literal_arithmetic_reports_only_proven_incompatible_operators() {
    let samples = [
        (
            "package p\nfunc f(){x:=1+\"a\";_=x}",
            Some((
                "+",
                "Operator '+' cannot combine numeric and string literals.",
            )),
        ),
        (
            "package p\nfunc f(){x:=\"a\"-1;_=x}",
            Some((
                "-",
                "Operator '-' cannot combine numeric and string literals.",
            )),
        ),
        ("package p\nfunc f(){x:=\"a\"+\"b\";_=x}", None),
        ("package p\nfunc f(){x:=1+2;_=x}", None),
        ("package p\nfunc f(){x:=name+\"a\";_=x}", None),
    ];
    let mut frames = initialized();
    for (i, (text, _)) in samples.iter().enumerate() {
        frames.push(open(&format!("untitled:go-operators-{i}"), "go", text));
    }
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    for (i, (text, expected)) in samples.iter().enumerate() {
        let p = publications(&r, &format!("untitled:go-operators-{i}"));
        let d = p[0]["diagnostics"].as_array().unwrap();
        match expected {
            Some((op, msg)) => {
                assert_eq!(d.len(), 1, "{text}: {d:?}");
                assert_eq!(d[0]["message"], *msg);
                let at = text.find(op).unwrap();
                let line = text[..at].bytes().filter(|b| *b == b'\n').count();
                let col = text[..at].rsplit('\n').next().unwrap().len();
                assert_eq!(
                    d[0]["range"],
                    json!({"start":{"line":line,"character":col},"end":{"line":line,"character":col+op.len()}})
                );
            }
            None => assert!(d.is_empty(), "{text}: {d:?}"),
        }
    }
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[test]
fn renamed_ordinary_cargo_path_dependency_requires_exact_actual_package_manifest() {
    use std::{fs, path::Path};
    let root =
        std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("semantic-renamed-path-dep");
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join("deps/math/src")).unwrap();
    let root = fs::canonicalize(root).unwrap();
    let manifest="[package]\nname=\"app\"\nversion=\"0.1.0\"\nedition=\"2021\"\n[dependencies]\nmy-alias={path=\"deps/math\",package=\"actual-math\"}\n";
    fs::write(root.join("Cargo.toml"), manifest).unwrap();
    fs::write(
        root.join("deps/math/Cargo.toml"),
        "[package]\nname=\"actual-math\"\nversion=\"0.1.0\"\nedition=\"2021\"\n",
    )
    .unwrap();
    let target_text = "pub fn take(n:bool){}";
    fs::write(root.join("deps/math/src/lib.rs"), target_text).unwrap();
    let uri = |p: &Path| format!("file://{}", p.to_str().unwrap());
    let caller = uri(&root.join("src/main.rs"));
    let target = uri(&root.join("deps/math/src/lib.rs"));
    let check = |text: &str| {
        fs::write(root.join("src/main.rs"), text).unwrap();
        let mut frames = pull_initialized();
        frames[0]["params"]["rootUri"] = uri(&root).into();
        frames.push(open(&caller, "rust", text));
        frames.push(open(&target, "rust", target_text));
        frames.push(
            json!({"jsonrpc":"2.0","id":8,"method":"workspace/symbol","params":{"query":"take"}}),
        );
        frames.push(pull_request(&caller, 10));
        finish(&mut frames);
        let r = exchange(&["--stdio"], frames);
        r.iter().find(|m| m["id"] == 10).unwrap()["result"]["items"]
            .as_array()
            .unwrap()
            .clone()
    };
    for (text, callee) in [
        ("fn main(){my_alias::take(1);}", "take"),
        (
            "use my_alias::take as renamed; fn main(){renamed(1);}",
            "renamed",
        ),
    ] {
        let d = check(text);
        assert_eq!(d.len(), 1, "{text}: {d:?}");
        assert_eq!(d[0]["message"],format!("Function '{callee}' argument 1 expects `bool`, found an incompatible integer literal."));
    }
    assert!(check("fn main(){my_alias::take(true);}").is_empty());
    assert!(check("fn main(){actual_math::take(1);}").is_empty());
    fs::write(
        root.join("Cargo.toml"),
        manifest.replace("actual-math", "wrong-package"),
    )
    .unwrap();
    assert!(check("fn main(){my_alias::take(1);}").is_empty());
    fs::write(root.join("Cargo.toml"), manifest).unwrap();
    assert_eq!(check("fn main(){my_alias::take(1);}").len(), 1);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn rust_boolean_character_intrinsic_literal_operators_are_proven_locally() {
    let samples = [
        (
            "fn f(){let x=true+1;}",
            Some((
                "+",
                "Operator '+' is not defined for these primitive boolean and integer literals.",
            )),
        ),
        (
            "fn f(){let x:i32='a'*2;}",
            Some((
                "*",
                "Operator '*' is not defined for these primitive character and integer literals.",
            )),
        ),
        (
            "fn f()->i32{return true+1;}",
            Some((
                "+",
                "Operator '+' is not defined for these primitive boolean and integer literals.",
            )),
        ),
        ("fn f(){let x=true&false;}", None),
        ("fn f(){let x='a'<'b';}", None),
        ("fn f(){let x=1+2;}", None),
        ("fn f(){let x=unknown+1;}", None),
    ];
    let mut frames = initialized();
    for (i, (text, _)) in samples.iter().enumerate() {
        frames.push(open(
            &format!("untitled:rust-literal-operators-{i}"),
            "rust",
            text,
        ));
    }
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    for (i, (text, expected)) in samples.iter().enumerate() {
        let p = publications(&r, &format!("untitled:rust-literal-operators-{i}"));
        let d = p[0]["diagnostics"].as_array().unwrap();
        match expected {
            Some((op, msg)) => {
                assert_eq!(d.len(), 1, "{text}: {d:?}");
                assert_eq!(d[0]["message"], *msg);
                let at = text.find(op).unwrap();
                assert_eq!(
                    d[0]["range"],
                    json!({"start":{"line":0,"character":at},"end":{"line":0,"character":at+op.len()}})
                );
            }
            None => assert!(d.is_empty(), "{text}: {d:?}"),
        }
    }
}

#[test]
fn go_intrinsic_literal_inlays_preserve_current_buffer_and_portable_labels() {
    let uri = "untitled:go-intrinsic-inlay";
    let before = "package p\nfunc f(){\n var count = 42\n total := 1.5\n label := \"hi\"\n}";
    let after = "package p\nfunc f(){\n var count = 2147483648\n total := 1.5\n label := \"hi\"\n}";
    let request = |id| json!({"jsonrpc":"2.0","id":id,"method":"textDocument/inlayHint","params":{"textDocument":{"uri":uri},"range":{"start":{"line":0,"character":0},"end":{"line":5,"character":1}}}});
    let mut frames = initialized();
    frames.push(open(uri, "go", before));
    frames.push(request(10));
    frames.push(replace(uri, 2, after));
    frames.push(request(11));
    frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":uri}}}));
    frames.push(request(12));
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    let reply = |id| r.iter().find(|m| m["id"] == id).unwrap();
    for (id, labels) in [
        (10, vec![": int", ": float64", ": string"]),
        (11, vec![": float64", ": string"]),
    ] {
        let h = reply(id)["result"].as_array().unwrap();
        assert_eq!(
            h.iter()
                .map(|v| v["label"].as_str().unwrap())
                .collect::<Vec<_>>(),
            labels
        );
        assert!(h
            .iter()
            .all(|v| v["kind"] == 1 && v.get("textEdits").is_none()));
    }
    assert_eq!(
        reply(10)["result"][0]["position"],
        json!({"line":2,"character":10})
    );
    assert_eq!(reply(12)["result"], json!([]));
}

#[test]
fn managed_intrinsic_literal_arithmetic_declines_valid_conversions_and_unknown_forms() {
    let samples = [
        (
            "java",
            "class C{void f(){boolean a=true+1;}}",
            Some((
                "+",
                "Operator '+' cannot be applied to boolean and integer literals.",
            )),
        ),
        (
            "csharp",
            "class C{void f(){bool a=true+1;}}",
            Some((
                "+",
                "Operator '+' cannot be applied to boolean and integer literals.",
            )),
        ),
        (
            "java",
            "class C{void f(){int e=\"a\"/1;}}",
            Some((
                "/",
                "Operator '/' cannot be applied to string and integer literals.",
            )),
        ),
        (
            "csharp",
            "class C{void f(){int f=1-\"a\";}}",
            Some((
                "-",
                "Operator '-' cannot be applied to integer and string literals.",
            )),
        ),
        (
            "java",
            "class C{void f(){int a='a'+1;boolean d=true&false;String s=\"a\"+true;}}",
            None,
        ),
        (
            "csharp",
            "class C{void f(){int a='a'+1;bool d=true&false;string s=\"a\"+true;}}",
            None,
        ),
        ("java", "class C{void f(){boolean x=true;int y=x+1;}}", None),
    ];
    let mut frames = initialized();
    for (i, (lang, text, _)) in samples.iter().enumerate() {
        frames.push(open(
            &format!("untitled:managed-arithmetic-{i}"),
            lang,
            text,
        ));
    }
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    for (i, (_, text, expected)) in samples.iter().enumerate() {
        let p = publications(&r, &format!("untitled:managed-arithmetic-{i}"));
        let d = p[0]["diagnostics"].as_array().unwrap();
        match expected {
            Some((op, msg)) => {
                assert_eq!(d.len(), 1, "{text}: {d:?}");
                assert_eq!(d[0]["message"], *msg);
                let at = text.find(op).unwrap();
                assert_eq!(
                    d[0]["range"],
                    json!({"start":{"line":0,"character":at},"end":{"line":0,"character":at+op.len()}})
                );
            }
            None => assert!(d.is_empty(), "{text}: {d:?}"),
        }
    }
}

#[test]
fn go_intrinsic_mixed_literal_comparisons_report_exact_operator() {
    let samples = [
        ("package p\nfunc f(){x:=1==\"s\";_=x}", Some("==")),
        ("package p\nfunc f(){x:=\"s\"<=1;_=x}", Some("<=")),
        ("package p\nfunc f(){x:=1!=2;_=x}", None),
        ("package p\nfunc f(){x:=\"a\"<\"b\";_=x}", None),
        ("package p\nfunc f(){x:=name==\"b\";_=x}", None),
    ];
    let mut frames = initialized();
    for (i, (text, _)) in samples.iter().enumerate() {
        frames.push(open(
            &format!("untitled:go-comparison-literal-{i}"),
            "go",
            text,
        ));
    }
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    for (i, (text, expected)) in samples.iter().enumerate() {
        let p = publications(&r, &format!("untitled:go-comparison-literal-{i}"));
        let d = p[0]["diagnostics"].as_array().unwrap();
        match expected {
            Some(op) => {
                assert_eq!(d.len(), 1, "{text}: {d:?}");
                assert_eq!(
                    d[0]["message"],
                    format!("Operator '{op}' cannot combine numeric and string literals.")
                );
                let at = text.find(op).unwrap();
                let col = text[..at].rsplit('\n').next().unwrap().len();
                assert_eq!(
                    d[0]["range"],
                    json!({"start":{"line":1,"character":col},"end":{"line":1,"character":col+op.len()}})
                );
            }
            None => assert!(d.is_empty(), "{text}: {d:?}"),
        }
    }
}

#[test]
fn rust_exact_invalid_intrinsic_boolean_character_comparison_logic_bitwise() {
    let samples = [
        (
            "fn f(){let x:bool=true==1;}",
            Some((
                "==",
                "Operator '==' is not defined for these primitive boolean and integer literals.",
            )),
        ),
        (
            "fn f()->bool{return 'a'<false;}",
            Some((
                "<",
                "Operator '<' is not defined for these primitive character and boolean literals.",
            )),
        ),
        (
            "fn f(){let x='a'&'b';}",
            Some((
                "&",
                "Operator '&' is not defined for these primitive character and character literals.",
            )),
        ),
        (
            "fn f(){let x=true&&1;}",
            Some((
                "&&",
                "Operator '&&' is not defined for these primitive boolean and integer literals.",
            )),
        ),
        ("fn f(){let x=true&&false;}", None),
        ("fn f(){let x=true&false;}", None),
        ("fn f(){let x='a'<'b';}", None),
        ("fn f(){let x=1==2;}", None),
    ];
    let mut frames = initialized();
    for (i, (text, _)) in samples.iter().enumerate() {
        frames.push(open(
            &format!("untitled:rust-comparison-literal-{i}"),
            "rust",
            text,
        ));
    }
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    for (i, (text, expected)) in samples.iter().enumerate() {
        let p = publications(&r, &format!("untitled:rust-comparison-literal-{i}"));
        let d = p[0]["diagnostics"].as_array().unwrap();
        match expected {
            Some((op, msg)) => {
                assert_eq!(d.len(), 1, "{text}: {d:?}");
                assert_eq!(d[0]["message"], *msg);
                let at = text.find(op).unwrap();
                assert_eq!(
                    d[0]["range"],
                    json!({"start":{"line":0,"character":at},"end":{"line":0,"character":at+op.len()}})
                );
            }
            None => assert!(d.is_empty(), "{text}: {d:?}"),
        }
    }
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[test]
fn strict_hybrid_root_package_workspace_requires_exact_explicit_members() {
    use std::{fs, path::Path};
    let root = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("semantic-hybrid-root");
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join("deps/math/src")).unwrap();
    let root = fs::canonicalize(root).unwrap();
    let manifest="[package]\nname=\"root-app\"\nversion=\"0.1.0\"\nedition=\"2021\"\n[workspace]\nmembers=[\"deps/math\"]\nresolver=\"2\"\n[dependencies]\nmath-alias={path=\"deps/math\",package=\"actual-math\"}\n";
    fs::write(root.join("Cargo.toml"), manifest).unwrap();
    fs::write(
        root.join("deps/math/Cargo.toml"),
        "[package]\nname=\"actual-math\"\nversion=\"0.1.0\"\nedition=\"2021\"\n",
    )
    .unwrap();
    let others = [
        ("src/local.rs", "pub fn take(n:bool){}"),
        ("src/lib.rs", "pub fn value(n:bool){}"),
        ("deps/math/src/lib.rs", "pub fn add(n:bool){}"),
    ];
    for (p, s) in others {
        fs::write(root.join(p), s).unwrap();
    }
    let uri = |p: &Path| format!("file://{}", p.to_str().unwrap());
    let caller = uri(&root.join("src/main.rs"));
    let check = |text: &str| {
        fs::write(root.join("src/main.rs"), text).unwrap();
        let mut frames = pull_initialized();
        frames[0]["params"]["rootUri"] = uri(&root).into();
        frames.push(open(&caller, "rust", text));
        for (p, s) in others {
            frames.push(open(&uri(&root.join(p)), "rust", s));
        }
        frames.push(
            json!({"jsonrpc":"2.0","id":8,"method":"workspace/symbol","params":{"query":"add"}}),
        );
        frames.push(pull_request(&caller, 10));
        finish(&mut frames);
        let r = exchange(&["--stdio"], frames);
        r.iter().find(|m| m["id"] == 10).unwrap()["result"]["items"]
            .as_array()
            .unwrap()
            .clone()
    };
    let src = "mod local; fn main(){crate::local::take(1);root_app::value(1);math_alias::add(1);}";
    let d = check(src);
    assert_eq!(d.len(), 3, "{d:?}");
    for (finding, callee) in d.iter().zip(["take", "value", "add"]) {
        assert_eq!(finding["message"],format!("Function '{callee}' argument 1 expects `bool`, found an incompatible integer literal."));
    }
    assert!(check(&src.replace("(1)", "(true)")).is_empty());
    fs::write(
        root.join("Cargo.toml"),
        manifest.replace("members=[\"deps/math\"]", "members=[]"),
    )
    .unwrap();
    assert!(check(src).is_empty());
    fs::write(root.join("Cargo.toml"), manifest).unwrap();
    assert_eq!(check(src).len(), 3);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn mutable_rust_and_go_import_inlays_keep_exact_intrinsic_types() {
    let rust =
        "fn flag()->bool{true} fn f(){let mut x=1u16; x=2;let mut b=flag();b=false;let mut n=1;}";
    let go = "package p\nimport \"fmt\"\nfunc f(){x:=1;fmt.Println(x)}";
    let dot = "package p\nimport . \"fmt\"\nfunc f(){x:=1;Println(x)}";
    let mut frames = initialized();
    for (id, uri, lang, src) in [
        (10, "untitled:rust-mut-hints", "rust", rust),
        (11, "untitled:go-import-hints", "go", go),
        (12, "untitled:go-dot-import-hints", "go", dot),
    ] {
        frames.push(open(uri, lang, src));
        let end = src.lines().last().unwrap().len();
        let line = src.lines().count() - 1;
        frames.push(json!({"jsonrpc":"2.0","id":id,"method":"textDocument/inlayHint","params":{"textDocument":{"uri":uri},"range":{"start":{"line":0,"character":0},"end":{"line":line,"character":end}}}}));
    }
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    let reply = |id| r.iter().find(|m| m["id"] == id).unwrap();
    for (id, labels) in [(10, vec![": u16", ": bool"]), (11, vec![": int"])] {
        let h = reply(id)["result"].as_array().unwrap();
        assert_eq!(
            h.iter()
                .map(|v| v["label"].as_str().unwrap())
                .collect::<Vec<_>>(),
            labels
        );
        assert!(h
            .iter()
            .all(|v| v["kind"] == 1 && v.get("textEdits").is_none()));
    }
    assert_eq!(reply(12)["result"], json!([]));
}

#[test]
fn managed_exact_literal_comparison_logic_bitwise_controls() {
    let samples=[
        ("java","class C{void f(){boolean a=true==1;boolean b=true<false;boolean c=1&&true;int d=1.0^2;boolean e=\"a\"==1;}}",true),
        ("csharp","class C{void f(){bool a=true==1;bool b=true<false;bool c=1&&true;int d=1.0^2;bool e=\"a\"==1;}}",true),
        ("java","class C{void f(){boolean a='a'<1;boolean b=\"a\"==\"b\";boolean c=true&&false;int d='a'^2;}}",false),
        ("csharp","class C{void f(){bool a='a'<1;bool b=\"a\"==\"b\";bool c=true&&false;int d='a'^2;}}",false),
    ];
    let mut frames = initialized();
    for (i, (lang, text, _)) in samples.iter().enumerate() {
        frames.push(open(
            &format!("untitled:managed-compare-ops-{i}"),
            lang,
            text,
        ));
    }
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    for (i, (_, text, bad)) in samples.iter().enumerate() {
        let p = publications(&r, &format!("untitled:managed-compare-ops-{i}"));
        let d = p[0]["diagnostics"].as_array().unwrap();
        if *bad {
            assert_eq!(d.len(), 5, "{text}: {d:?}");
            let starts = [
                text.find("true==1").unwrap() + 4,
                text.find("true<false").unwrap() + 4,
                text.find("1&&true").unwrap() + 1,
                text.find("1.0^2").unwrap() + 3,
                text.find("\"a\"==1").unwrap() + 3,
            ];
            let widths = [2, 1, 2, 1, 2];
            let messages = [
                "Operator '==' cannot be applied to boolean and integer literals.",
                "Operator '<' cannot be applied to boolean and boolean literals.",
                "Operator '&&' cannot be applied to integer and boolean literals.",
                "Operator '^' cannot be applied to floating-point and integer literals.",
                "Operator '==' cannot be applied to string and integer literals.",
            ];
            for (j, diag) in d.iter().enumerate() {
                assert_eq!(diag["message"], messages[j]);
                assert_eq!(
                    diag["range"],
                    json!({"start":{"line":0,"character":starts[j]},"end":{"line":0,"character":starts[j]+widths[j]}})
                );
            }
        } else {
            assert!(d.is_empty(), "{text}: {d:?}");
        }
    }
}

#[test]
fn go_exact_unnamed_result_signature_reports_direct_literal_return_arity() {
    let samples = [
        (
            "package p\nfunc f()(int,int){return 1}",
            Some("Function 'f' expects 2 return value(s), but this return supplies 1."),
        ),
        ("package p\nfunc f()(int,int){return 1,2}", None),
        ("package p\nfunc f()(a int,b int){return}", None),
        (
            "package p\nfunc pair()(int,int){return 1,2};func f()(int,int){return pair()}",
            None,
        ),
    ];
    let mut frames = initialized();
    for (i, (text, _)) in samples.iter().enumerate() {
        frames.push(open(&format!("untitled:go-return-arity-{i}"), "go", text));
    }
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    for (i, (text, expected)) in samples.iter().enumerate() {
        let p = publications(&r, &format!("untitled:go-return-arity-{i}"));
        let d = p[0]["diagnostics"].as_array().unwrap();
        match expected {
            Some(msg) => {
                assert_eq!(d.len(), 1, "{text}: {d:?}");
                assert_eq!(d[0]["message"], *msg);
                let at = text.find("return").unwrap();
                let col = text[..at].rsplit('\n').next().unwrap().len();
                assert_eq!(
                    d[0]["range"],
                    json!({"start":{"line":1,"character":col},"end":{"line":1,"character":col+6}})
                );
            }
            None => assert!(d.is_empty(), "{text}: {d:?}"),
        }
    }
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[test]
fn hybrid_explicit_members_can_use_exact_direct_member_path_dependency() {
    use std::{fs, path::Path};
    let root =
        std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("semantic-hybrid-member-edges");
    let _ = fs::remove_dir_all(&root);
    for p in ["src", "apps/caller/src", "libs/math/src"] {
        fs::create_dir_all(root.join(p)).unwrap();
    }
    let root = fs::canonicalize(root).unwrap();
    let root_manifest="[package]\nname=\"root-app\"\nversion=\"0.1.0\"\nedition=\"2021\"\n[workspace]\nmembers=[\"apps/caller\",\"libs/math\"]\nresolver=\"2\"\n";
    let caller_manifest="[package]\nname=\"caller-app\"\nversion=\"0.1.0\"\nedition=\"2021\"\n[dependencies]\nmath-alias={path=\"../../libs/math\",package=\"actual-math\"}\n";
    fs::write(root.join("Cargo.toml"), root_manifest).unwrap();
    fs::write(root.join("apps/caller/Cargo.toml"), caller_manifest).unwrap();
    fs::write(
        root.join("libs/math/Cargo.toml"),
        "[package]\nname=\"actual-math\"\nversion=\"0.1.0\"\nedition=\"2021\"\n",
    )
    .unwrap();
    fs::write(root.join("src/main.rs"), "fn main(){}").unwrap();
    let target_text = "pub fn take(n:bool){}";
    fs::write(root.join("libs/math/src/lib.rs"), target_text).unwrap();
    let uri = |p: &Path| format!("file://{}", p.to_str().unwrap());
    let caller = uri(&root.join("apps/caller/src/main.rs"));
    let target = uri(&root.join("libs/math/src/lib.rs"));
    let check = |text: &str| {
        fs::write(root.join("apps/caller/src/main.rs"), text).unwrap();
        let mut frames = pull_initialized();
        frames[0]["params"]["rootUri"] = uri(&root).into();
        frames.push(open(&caller, "rust", text));
        frames.push(open(&target, "rust", target_text));
        frames.push(
            json!({"jsonrpc":"2.0","id":8,"method":"workspace/symbol","params":{"query":"take"}}),
        );
        frames.push(pull_request(&caller, 10));
        finish(&mut frames);
        let r = exchange(&["--stdio"], frames);
        r.iter().find(|m| m["id"] == 10).unwrap()["result"]["items"]
            .as_array()
            .unwrap()
            .clone()
    };
    let src = "fn main(){math_alias::take(1);}";
    for (text, callee) in [
        (src, "take"),
        (
            "use math_alias::take as renamed;fn main(){renamed(1);}",
            "renamed",
        ),
    ] {
        let d = check(text);
        assert_eq!(d.len(), 1, "{text}: {d:?}");
        assert_eq!(d[0]["message"],format!("Function '{callee}' argument 1 expects `bool`, found an incompatible integer literal."));
    }
    assert!(check("fn main(){math_alias::take(true);}").is_empty());
    fs::write(
        root.join("Cargo.toml"),
        root_manifest.replace(",\"libs/math\"", ""),
    )
    .unwrap();
    assert!(check(src).is_empty());
    fs::write(root.join("Cargo.toml"), root_manifest).unwrap();
    fs::write(
        root.join("apps/caller/Cargo.toml"),
        caller_manifest.replace("actual-math", "wrong"),
    )
    .unwrap();
    assert!(check(src).is_empty());
    fs::write(root.join("apps/caller/Cargo.toml"), caller_manifest).unwrap();
    assert_eq!(check(src).len(), 1);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn c_family_and_csharp_exact_initialized_scalar_const_reassignment() {
    let samples = [
        (
            "c",
            "void f(void){const int x=1;x=2;}",
            Some("Initialized local 'const' binding 'x' cannot be reassigned."),
        ),
        (
            "cpp",
            "void f(){const bool x=true;x=false;}",
            Some("Initialized local 'const' binding 'x' cannot be reassigned."),
        ),
        (
            "csharp",
            "class C{void F(){const int x=1;x=2;}}",
            Some("Initialized local 'const' binding 'x' cannot be reassigned."),
        ),
        ("c", "void f(void){int x=1;x=2;}", None),
        ("cpp", "void f(){bool x=true;x=false;}", None),
        ("csharp", "class C{void F(){int x=1;x=2;}}", None),
    ];
    let mut frames = initialized();
    for (i, (lang, text, _)) in samples.iter().enumerate() {
        frames.push(open(
            &format!("untitled:immutable-primitive-{i}"),
            lang,
            text,
        ));
    }
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    for (i, (_, text, expected)) in samples.iter().enumerate() {
        let p = publications(&r, &format!("untitled:immutable-primitive-{i}"));
        let d = p[0]["diagnostics"].as_array().unwrap();
        match expected {
            Some(msg) => {
                assert_eq!(d.len(), 1, "{text}: {d:?}");
                assert_eq!(d[0]["message"], *msg);
                let at = text.rfind("x=").unwrap();
                assert_eq!(
                    d[0]["range"],
                    json!({"start":{"line":0,"character":at},"end":{"line":0,"character":at+1}})
                );
            }
            None => assert!(d.is_empty(), "{text}: {d:?}"),
        }
    }
}

#[test]
fn rust_exact_borrowed_primitive_literals_check_category_and_shared_mutability() {
    let samples = [
        (
            "fn f(){let x:&bool=&1;}",
            Some((
                "&1",
                "Expected '&bool', but this reference borrows an incompatible integer literal.",
            )),
        ),
        (
            "fn f(){let x:&mut bool=&true;}",
            Some((
                "&true",
                "Expected a mutable reference '&mut bool', but this literal is borrowed immutably.",
            )),
        ),
        (
            "fn f(){let x:&mut char=&mut true;}",
            Some((
                "&mut true",
                "Expected '&mut char', but this reference borrows an incompatible boolean literal.",
            )),
        ),
        ("fn f(){let x:&bool=&mut true;}", None),
        ("fn f(){let x:&mut bool=&mut true;}", None),
        ("fn f(){let x:&i32=&1;}", None),
        ("fn f(){let x:&i32=&name;}", None),
    ];
    let mut frames = initialized();
    for (i, (text, _)) in samples.iter().enumerate() {
        frames.push(open(
            &format!("untitled:rust-borrow-primitive-{i}"),
            "rust",
            text,
        ));
    }
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    for (i, (text, expected)) in samples.iter().enumerate() {
        let p = publications(&r, &format!("untitled:rust-borrow-primitive-{i}"));
        let d = p[0]["diagnostics"].as_array().unwrap();
        match expected {
            Some((span, msg)) => {
                assert_eq!(d.len(), 1, "{text}: {d:?}");
                assert_eq!(d[0]["message"], *msg);
                let at = text.rfind(span).unwrap();
                assert_eq!(
                    d[0]["range"],
                    json!({"start":{"line":0,"character":at},"end":{"line":0,"character":at+span.len()}})
                );
            }
            None => assert!(d.is_empty(), "{text}: {d:?}"),
        }
    }
}

#[test]
fn java_local_var_inlay_uses_exact_intrinsic_current_literal_types() {
    let uri = "untitled:java-local-var-hints";
    let before="class C{void f(){var a=1;var b=2L;var c=1.5f;var d=1.5;var e=true;var g='x';var s=\"hi\";}}";
    let updated="class C{void f(){var a=2147483648;var b=2L;var c=1.5f;var d=1.5;var e=true;var g='x';var s=\"hi\";}}";
    let request = |id, uri: &str, src: &str| json!({"jsonrpc":"2.0","id":id,"method":"textDocument/inlayHint","params":{"textDocument":{"uri":uri},"range":{"start":{"line":0,"character":0},"end":{"line":0,"character":src.len()}}}});
    let mut frames = initialized();
    frames.push(open(uri, "java", before));
    frames.push(request(10, uri, before));
    frames.push(replace(uri, 2, updated));
    frames.push(request(11, uri, updated));
    frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":uri}}}));
    frames.push(request(12, uri, updated));
    let cs = "class C{void F(){var x=1;}}";
    frames.push(open("untitled:csharp-var-hints", "csharp", cs));
    frames.push(request(13, "untitled:csharp-var-hints", cs));
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    let reply = |id| r.iter().find(|m| m["id"] == id).unwrap();
    for (id, labels) in [
        (
            10,
            vec![
                ": int",
                ": long",
                ": float",
                ": double",
                ": boolean",
                ": char",
                ": java.lang.String",
            ],
        ),
        (
            11,
            vec![
                ": long",
                ": float",
                ": double",
                ": boolean",
                ": char",
                ": java.lang.String",
            ],
        ),
    ] {
        let h = reply(id)["result"].as_array().unwrap();
        assert_eq!(
            h.iter()
                .map(|v| v["label"].as_str().unwrap())
                .collect::<Vec<_>>(),
            labels
        );
        assert!(h
            .iter()
            .all(|v| v["kind"] == 1 && v.get("textEdits").is_none()));
    }
    assert_eq!(reply(12)["result"], json!([]));
    assert_eq!(reply(13)["result"], json!([]));
}

#[test]
fn kotlin_inlay_literal_types_follow_current_document() {
    let uri = "untitled:kotlin-local-inlay";
    let before = "fun f(){val a=1;var b=2L;val c=1.5f;val d=true;}";
    let after = "fun f(){val a=other();var b=2L;val c=1.5f;val d=true;}";
    let request = |id, src: &str| json!({"jsonrpc":"2.0","id":id,"method":"textDocument/inlayHint","params":{"textDocument":{"uri":uri},"range":{"start":{"line":0,"character":0},"end":{"line":0,"character":src.encode_utf16().count()}}}});
    let mut frames = initialized();
    frames.push(open(uri, "kotlin", before));
    frames.push(request(10, before));
    frames.push(replace(uri, 2, after));
    frames.push(request(11, after));
    frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":uri}}}));
    frames.push(request(12, after));
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    let labels = |id| {
        r.iter().find(|m| m["id"] == id).unwrap()["result"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v["label"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        labels(10),
        [
            ": kotlin.Int",
            ": kotlin.Long",
            ": kotlin.Float",
            ": kotlin.Boolean"
        ]
    );
    assert_eq!(
        labels(11),
        [": kotlin.Long", ": kotlin.Float", ": kotlin.Boolean"]
    );
    assert!(labels(12).is_empty());
}

#[test]
fn named_go_primitive_results_check_only_explicit_literal_return_counts() {
    let samples = [
        (
            "package p\nfunc f()(x,y int){return 1}",
            Some("Function 'f' expects 2 return value(s), but this return supplies 1."),
        ),
        (
            "package p\nfunc f()(x int){return 1,2}",
            Some("Function 'f' expects 1 return value(s), but this return supplies 2."),
        ),
        ("package p\nfunc f()(x,y int){return}", None),
        ("package p\nfunc f()(x,y int){return 1,2}", None),
        ("package p\nfunc f()(x int){return unknown}", None),
    ];
    let mut frames = initialized();
    for (i, (text, _)) in samples.iter().enumerate() {
        frames.push(open(&format!("untitled:go-named-return-{i}"), "go", text));
    }
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    for (i, (text, expected)) in samples.iter().enumerate() {
        let p = publications(&r, &format!("untitled:go-named-return-{i}"));
        let d = p[0]["diagnostics"].as_array().unwrap();
        match expected {
            Some(msg) => {
                assert_eq!(d.len(), 1, "{text}: {d:?}");
                assert_eq!(d[0]["message"], *msg);
                let col = text[..text.find("return").unwrap()]
                    .rsplit('\n')
                    .next()
                    .unwrap()
                    .len();
                assert_eq!(
                    d[0]["range"],
                    json!({"start":{"line":1,"character":col},"end":{"line":1,"character":col+6}})
                );
            }
            None => assert!(d.is_empty(), "{text}: {d:?}"),
        }
    }
}

#[test]
fn php_variadic_and_ruby_block_formals_follow_exact_syntax_constraints() {
    let samples = [
        (
            "php",
            "<?php function f(...$a, $b) {}",
            Some(("$a", "A variadic parameter must be the last parameter.")),
        ),
        (
            "php",
            "<?php function f(int &...$a=1) {}",
            Some(("$a", "A variadic parameter cannot have a default value.")),
        ),
        ("php", "<?php function f($a,...$b) {}", None),
        (
            "ruby",
            "def f(&blk, a)\nend",
            Some(("blk", "A block parameter must be the last parameter.")),
        ),
        ("ruby", "def f(a, &blk)\nend", None),
    ];
    let mut frames = initialized();
    for (i, (lang, text, _)) in samples.iter().enumerate() {
        frames.push(open(&format!("untitled:formal-syntax-{i}"), lang, text));
    }
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    for (i, (_, text, expected)) in samples.iter().enumerate() {
        let p = publications(&r, &format!("untitled:formal-syntax-{i}"));
        let d = p[0]["diagnostics"].as_array().unwrap();
        match expected {
            Some((span, msg)) => {
                assert_eq!(d.len(), 1, "{text}: {d:?}");
                assert_eq!(d[0]["message"], *msg);
                let at = text.find(span).unwrap();
                assert_eq!(
                    d[0]["range"],
                    json!({"start":{"line":0,"character":at},"end":{"line":0,"character":at+span.len()}})
                );
            }
            None => assert!(d.is_empty(), "{text}: {d:?}"),
        }
    }
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[test]
fn verified_hybrid_listed_member_local_and_implicit_library_routes() {
    use std::{fs, path::Path};
    let root =
        std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("semantic-hybrid-member-local");
    let _ = fs::remove_dir_all(&root);
    for p in ["src", "apps/caller/src", "libs/math/src"] {
        fs::create_dir_all(root.join(p)).unwrap();
    }
    let root = fs::canonicalize(root).unwrap();
    let root_manifest="[package]\nname=\"root-app\"\nversion=\"0.1.0\"\nedition=\"2021\"\n[workspace]\nmembers=[\"apps/caller\",\"libs/math\"]\nresolver=\"2\"\n";
    fs::write(root.join("Cargo.toml"), root_manifest).unwrap();
    fs::write(
        root.join("apps/caller/Cargo.toml"),
        "[package]\nname=\"caller-app\"\nversion=\"0.1.0\"\nedition=\"2021\"\n",
    )
    .unwrap();
    fs::write(
        root.join("libs/math/Cargo.toml"),
        "[package]\nname=\"actual-math\"\nversion=\"0.1.0\"\nedition=\"2021\"\n",
    )
    .unwrap();
    fs::write(root.join("src/main.rs"), "fn main(){}").unwrap();
    fs::write(root.join("libs/math/src/lib.rs"), "pub fn other(){}").unwrap();
    let others = [
        ("apps/caller/src/lib.rs", "pub fn value(n:bool){}"),
        ("apps/caller/src/local.rs", "pub fn take(n:bool){}"),
    ];
    for (p, s) in others {
        fs::write(root.join(p), s).unwrap();
    }
    let uri = |p: &Path| format!("file://{}", p.to_str().unwrap());
    let caller = uri(&root.join("apps/caller/src/main.rs"));
    let check = |text: &str| {
        fs::write(root.join("apps/caller/src/main.rs"), text).unwrap();
        let mut frames = pull_initialized();
        frames[0]["params"]["rootUri"] = uri(&root).into();
        frames.push(open(&caller, "rust", text));
        for (p, s) in others {
            frames.push(open(&uri(&root.join(p)), "rust", s));
        }
        frames.push(
            json!({"jsonrpc":"2.0","id":8,"method":"workspace/symbol","params":{"query":"take"}}),
        );
        frames.push(pull_request(&caller, 10));
        finish(&mut frames);
        let r = exchange(&["--stdio"], frames);
        r.iter().find(|m| m["id"] == 10).unwrap()["result"]["items"]
            .as_array()
            .unwrap()
            .clone()
    };
    let src = "mod local;fn main(){crate::local::take(1);caller_app::value(1);}";
    let d = check(src);
    assert_eq!(d.len(), 2, "{d:?}");
    for (finding, callee) in d.iter().zip(["take", "value"]) {
        assert_eq!(finding["message"],format!("Function '{callee}' argument 1 expects `bool`, found an incompatible integer literal."));
    }
    assert!(check(&src.replace("(1)", "(true)")).is_empty());
    fs::write(
        root.join("Cargo.toml"),
        root_manifest.replace("\"apps/caller\",", ""),
    )
    .unwrap();
    assert!(check(src).is_empty());
    fs::write(root.join("Cargo.toml"), root_manifest).unwrap();
    assert_eq!(check(src).len(), 2);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn rust_borrowed_literal_inlay_hints_report_exact_reference_type_and_mutability() {
    let uri = "untitled:rust-reference-inlay";
    let before =
        "fn f(){let a=&true;let b=&mut 1u16;let mut c=&'🌱';let d=&mut 1.5f32;let e=&1i8;}";
    let updated =
        "fn f(){let a=&unknown;let b=&mut 1;let mut c=&'🌱';let d=&mut 1.5f32;let e=&1i8;}";
    let request = |id, src: &str| json!({"jsonrpc":"2.0","id":id,"method":"textDocument/inlayHint","params":{"textDocument":{"uri":uri},"range":{"start":{"line":0,"character":0},"end":{"line":0,"character":src.encode_utf16().count()}}}});
    let mut frames = initialized();
    frames.push(open(uri, "rust", before));
    frames.push(request(10, before));
    frames.push(replace(uri, 2, updated));
    frames.push(request(11, updated));
    frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":uri}}}));
    frames.push(request(12, updated));
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    let reply = |id| r.iter().find(|m| m["id"] == id).unwrap();
    for (id, labels) in [
        (
            10,
            vec![": &bool", ": &mut u16", ": &char", ": &mut f32", ": &i8"],
        ),
        (11, vec![": &char", ": &mut f32", ": &i8"]),
    ] {
        let h = reply(id)["result"].as_array().unwrap();
        assert_eq!(
            h.iter()
                .map(|v| v["label"].as_str().unwrap())
                .collect::<Vec<_>>(),
            labels
        );
        assert!(h
            .iter()
            .all(|v| v["kind"] == 1 && v.get("textEdits").is_none()));
    }
    let d = before.find("let d").unwrap() + "let d".len();
    assert_eq!(
        reply(10)["result"][3]["position"],
        json!({"line":0,"character":before[..d].encode_utf16().count()})
    );
    assert_eq!(reply(12)["result"], json!([]));
}

#[test]
fn rust_direct_return_unit_nonunit_shape_requires_exact_ordinary_function_body() {
    let samples = [
        (
            "fn f(){return true;}",
            Some((
                "true",
                "This function returns unit '()', but this expression has a non-unit value.",
            )),
        ),
        (
            "fn f()->(){let a=0; (1,2)}",
            Some((
                "(1,2)",
                "This function returns unit '()', but this expression has a non-unit value.",
            )),
        ),
        (
            "fn f()->i32{let a=0;return;}",
            Some((
                "return",
                "This function declares a non-unit return type, but returns no value.",
            )),
        ),
        ("fn f(){let a=0;return ();}", None),
        ("fn f()->bool{return true;}", None),
        ("fn f()->(){let a=0;1;}", None),
        ("fn f()->(){let a=0;return some();}", None),
    ];
    let mut frames = initialized();
    for (i, (text, _)) in samples.iter().enumerate() {
        frames.push(open(
            &format!("untitled:rust-shape-return-{i}"),
            "rust",
            text,
        ));
    }
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    for (i, (text, expected)) in samples.iter().enumerate() {
        let p = publications(&r, &format!("untitled:rust-shape-return-{i}"));
        let d = p[0]["diagnostics"].as_array().unwrap();
        match expected {
            Some((span, msg)) => {
                assert_eq!(d.len(), 1, "{text}: {d:?}");
                assert_eq!(d[0]["message"], *msg);
                let at = text.rfind(span).unwrap();
                assert_eq!(
                    d[0]["range"],
                    json!({"start":{"line":0,"character":at},"end":{"line":0,"character":at+span.len()}})
                );
            }
            None => assert!(d.is_empty(), "{text}: {d:?}"),
        }
    }
}

#[test]
fn c_and_cpp_duplicate_formal_diagnostics_are_exact_definition_local() {
    let mut frames = initialized();
    for (i, lang) in ["c", "cpp"].iter().enumerate() {
        let uri = format!("untitled:c-duplicate-formal-{i}");
        frames.push(open(&uri, lang, "int f(int x, double x) {return 0;}"));
        frames.push(replace(&uri, 2, "int f(int x, double y) {return 0;}"));
        frames.push(replace(
            &uri,
            3,
            "int f(int x, double y); int g(int x, double y) {return 0;}",
        ));
    }
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    for i in 0..2 {
        let pubs = publications(&r, &format!("untitled:c-duplicate-formal-{i}"));
        let d = pubs[0]["diagnostics"].as_array().unwrap();
        assert_eq!(d.len(), 1, "{d:?}");
        assert_eq!(d[0]["message"], "Duplicate formal parameter 'x'.");
        let src = "int f(int x, double x) {return 0;}";
        let at = src.rfind('x').unwrap();
        assert_eq!(
            d[0]["range"],
            json!({"start":{"line":0,"character":at},"end":{"line":0,"character":at+1}})
        );
        assert_eq!(pubs[1]["diagnostics"], json!([]));
        assert_eq!(pubs[2]["diagnostics"], json!([]));
    }
}

#[test]
fn lua_break_scope_is_exact_and_does_not_inherit_outer_loop() {
    let samples = [
        ("break", true),
        ("function f() break end", true),
        ("while true do local f=function() break end end", true),
        ("while true do break end", false),
        ("function f() while true do break end end", false),
        ("local s='break'; return s", false),
    ];
    let mut frames = initialized();
    for (i, (src, _)) in samples.iter().enumerate() {
        frames.push(open(&format!("untitled:lua-break-scope-{i}"), "lua", src));
    }
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    for (i, (src, expected)) in samples.iter().enumerate() {
        let p = publications(&r, &format!("untitled:lua-break-scope-{i}"));
        let d = p[0]["diagnostics"].as_array().unwrap();
        if *expected {
            assert_eq!(d.len(), 1, "{src}: {d:?}");
            assert_eq!(d[0]["message"], "Cannot use 'break' outside a loop.");
            let at = src.find("break").unwrap();
            assert_eq!(
                d[0]["range"],
                json!({"start":{"line":0,"character":at},"end":{"line":0,"character":at+5}})
            );
        } else {
            assert!(d.is_empty(), "{src}: {d:?}");
        }
    }
}

#[test]
fn managed_return_arity_is_exact_and_direct() {
    let mut frames = initialized();
    for (i, lang) in ["java", "csharp"].iter().enumerate() {
        let uri = format!("untitled:managed-return-arity-{i}");
        frames.push(open(&uri, lang, "class C{static int f(){return;}}"));
        frames.push(replace(&uri, 2, "class C{static void f(){return 1;}}"));
        frames.push(replace(&uri, 3, "class C{static void f(){return;}}"));
        frames.push(replace(&uri, 4, "class C{static int f(){return 1;}}"));
    }
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    for i in 0..2 {
        let p = publications(&r, &format!("untitled:managed-return-arity-{i}"));
        assert_eq!(p[0]["diagnostics"].as_array().unwrap().len(), 1);
        assert_eq!(
            p[0]["diagnostics"][0]["message"],
            "Method 'f' returns 'int', but this return has no value."
        );
        assert_eq!(
            p[0]["diagnostics"][0]["range"],
            json!({"start":{"line":0,"character":23},"end":{"line":0,"character":29}})
        );
        assert_eq!(p[1]["diagnostics"].as_array().unwrap().len(), 1);
        assert_eq!(
            p[1]["diagnostics"][0]["message"],
            "Void method 'f' cannot return a value."
        );
        let at = "class C{static void f(){return 1;}}".find('1').unwrap();
        assert_eq!(
            p[1]["diagnostics"][0]["range"],
            json!({"start":{"line":0,"character":at},"end":{"line":0,"character":at+1}})
        );
        assert_eq!(p[2]["diagnostics"], json!([]));
        assert_eq!(p[3]["diagnostics"], json!([]));
    }
}

#[test]
fn ruby_character_and_percent_word_literals_do_not_become_regex_diagnostics() {
    let samples = [
        ("url.start_with?(?/.freeze) ? url : ?/ + url", false),
        ("env = %w[/usr/bin/env /bin/env]", false),
        ("hosts = %w[https://rubygems.org/]", false),
        ("bad = /[/", true),
        ("a = ?/; bad = /[/", true),
    ];
    let mut frames = initialized();
    for (i, (src, _)) in samples.iter().enumerate() {
        frames.push(open(
            &format!("untitled:ruby-percent-char-{i}"),
            "ruby",
            src,
        ));
    }
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    for (i, (s, bad)) in samples.iter().enumerate() {
        let p = publications(&r, &format!("untitled:ruby-percent-char-{i}"));
        let d = p[0]["diagnostics"].as_array().unwrap();
        if *bad {
            assert_eq!(d.len(), 1, "{s}: {d:?}");
        } else {
            assert!(d.is_empty(), "{s}: {d:?}");
        }
    }
}

#[test]
fn new_language_return_reference_tokens_are_exact_and_local() {
    let cases = [
        ("c", "int f(int v) { return v; }", true),
        ("cpp", "int f(int v) { return v; }", true),
        ("javascript", "function f(v) { return v; }", true),
        (
            "typescript",
            "function f(v: number): number { return v; }",
            true,
        ),
        ("swift", "func f(_ v: Int) -> Int { return v }", true),
        ("kotlin", "fun f(v: Int): Int { return v }", true),
        ("javascript", "function f(v) { return\nv; }", false),
        ("cpp", "int f(int v) { return v+1; }", false),
        ("kotlin", "fun f(v: Int): Int { return v+1 }", false),
    ];
    let mut frames = initialized();
    for (i, (lang, src, _)) in cases.iter().enumerate() {
        let uri = format!("untitled:direct-return-ref-{i}");
        frames.push(open(&uri, lang, src));
        frames.push(tokens_request(&uri, 10 + i as u32));
        if let Some(at) = src.rfind("return v").map(|p| p + "return ".len()) {
            frames.push(json!({"jsonrpc":"2.0","id":100+i,"method":"textDocument/semanticTokens/range",
                "params":{"textDocument":{"uri":uri},"range":{"start":{"line":0,"character":at},"end":{"line":0,"character":at+1}}}}));
        }
    }
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    for (i, (_, src, good)) in cases.iter().enumerate() {
        let full = &r.iter().find(|m| m["id"] == 10 + i as u32).unwrap()["result"];
        let got = semantic_token_spans(full, src);
        let refs: Vec<_> = got
            .iter()
            .filter(|(_, m)| *m == 0)
            .map(|(w, _)| w.as_str())
            .collect();
        if *good {
            assert_eq!(refs, vec!["v"], "{src}: {got:?}");
        } else {
            assert!(refs.is_empty(), "{src}: {got:?}");
        }
        if let Some(response) = r.iter().find(|m| m["id"] == 100 + i) {
            let range = semantic_token_spans(&response["result"], src);
            if *good {
                assert_eq!(range, vec![("v".to_owned(), 0)]);
            } else {
                assert!(range.is_empty());
            }
        }
    }
}

#[test]
fn bash_posix_regex_word_keeps_inner_double_brackets_and_actual_closer() {
    let samples = [
        ("[[ $x =~ [[:alpha:]]+ ]]", false),
        ("[[ x =~ [[:digit:]] ]]", false),
        ("[[ x =~ foo]] ]]", false),
        ("[[ x =~ ]]foo ]]", false),
        ("[[ x =~ foo]]", true),
        ("[[ x =~ [[:alpha:]]]]", true),
    ];
    let mut frames = initialized();
    for (i, (src, _)) in samples.iter().enumerate() {
        frames.push(open(
            &format!("untitled:bash-regex-word-{i}"),
            "shellscript",
            src,
        ));
    }
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    for (i, (src, bad)) in samples.iter().enumerate() {
        let p = publications(&r, &format!("untitled:bash-regex-word-{i}"));
        let d = p[0]["diagnostics"].as_array().unwrap();
        if *bad {
            assert!(!d.is_empty(), "{src}: {d:?}");
        } else {
            assert!(d.is_empty(), "{src}: {d:?}");
        }
    }
}

#[test]
fn python_explicit_positional_and_keyword_only_calls_follow_exact_binding() {
    let cases = [
        (
            "def f(a,/):\n    pass\nf(a=1)\n",
            Some("positional-only parameter `a`"),
        ),
        (
            "def f(*,a):\n    pass\nf()\n",
            Some("missing required argument `a`"),
        ),
        ("def f(a,/,*,b):\n    pass\nf(1,b=2)\n", None),
        ("def f(a,/,**kwargs):\n    pass\nf(1,a=2)\n", None),
        ("def f(*,a=1,b):\n    pass\nf(b=2)\n", None),
    ];
    let mut frames = initialized();
    for (i, (src, _)) in cases.iter().enumerate() {
        frames.push(open(&format!("untitled:py-poskw-{i}"), "python", src));
    }
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    for (i, (src, expected)) in cases.iter().enumerate() {
        let p = publications(&r, &format!("untitled:py-poskw-{i}"));
        let d = p[0]["diagnostics"].as_array().unwrap();
        if let Some(text) = expected {
            assert_eq!(d.len(), 1, "{src}: {d:?}");
            assert!(
                d[0]["message"].as_str().unwrap().contains(text),
                "{src}: {d:?}"
            );
            assert_eq!(d[0]["range"]["start"]["line"], 2);
        } else {
            assert!(d.is_empty(), "{src}: {d:?}");
        }
    }
}

#[test]
fn js_ts_plain_rest_formals_use_exact_diagnostics_and_refuse_unknown_forms() {
    let cases = [
        (
            "function f(...args, x){}",
            Some("A rest parameter must be the last parameter."),
        ),
        (
            "function f(...args=[]){}",
            Some("A rest parameter cannot have a default value."),
        ),
        (
            "function f(...args,){}",
            Some("A rest parameter cannot be followed by a trailing comma."),
        ),
        ("function f(x,...args){}", None),
        ("function f(...args){}", None),
    ];
    let mut frames = initialized();
    for (j, lang) in ["javascript", "typescript"].iter().enumerate() {
        for (i, (src, _)) in cases.iter().enumerate() {
            frames.push(open(&format!("untitled:js-rest-{j}-{i}"), lang, src));
        }
    }
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    for j in 0..2 {
        for (i, (src, expected)) in cases.iter().enumerate() {
            let p = publications(&r, &format!("untitled:js-rest-{j}-{i}"));
            let d = p[0]["diagnostics"].as_array().unwrap();
            if let Some(text) = expected {
                assert_eq!(d.len(), 1, "{src}: {d:?}");
                assert_eq!(d[0]["message"], *text);
                let at = src.find("args").unwrap();
                assert_eq!(
                    d[0]["range"],
                    json!({"start":{"line":0,"character":at},"end":{"line":0,"character":at+4}})
                );
            } else {
                assert!(d.is_empty(), "{src}: {d:?}");
            }
        }
    }
}

#[test]
fn bash_grouped_static_regex_ends_at_proven_condition_parenthesis() {
    let cases = [
        "[[ ( x =~ a) ]]",
        "[[ ($x =~ [[:alpha:]]+) ]]",
        "[[ ( x =~ [[:alpha:]]) ]]",
        "[[ ( x =~ (a|b)) ]]",
        r"[[ ( x =~ a\)) ]]",
        "[[ ( ( x =~ a)) ]]",
    ];
    let mut frames = initialized();
    for (i, src) in cases.iter().enumerate() {
        frames.push(open(
            &format!("untitled:bash-grouped-static-{i}"),
            "shellscript",
            src,
        ));
    }
    finish(&mut frames);
    let r = exchange(&["--stdio"], frames);
    for (i, src) in cases.iter().enumerate() {
        let p = publications(&r, &format!("untitled:bash-grouped-static-{i}"));
        assert_eq!(p[0]["diagnostics"], json!([]), "{src}: {p:?}");
    }
}
