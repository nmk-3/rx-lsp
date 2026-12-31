//! Swift external argument labels: presentation-only, public stdio.
use serde_json::{json, Value};
use std::{
    io::{BufRead, Read, Write},
    process::{Command, Stdio},
};

fn exchange(messages: Vec<Value>) -> Vec<Value> {
    let mut server = Command::new(env!("CARGO_BIN_EXE_rx-lsp"))
        .arg("--stdio")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = server.stdin.take().unwrap();
    let output = std::thread::scope(|scope| {
        scope.spawn(move || {
            for msg in messages {
                let body = msg.to_string();
                write!(input, "Content-Length: {}\r\n\r\n{}", body.len(), body).unwrap();
            }
        });
        server.wait_with_output().unwrap()
    });
    assert!(output.status.success());
    let mut bytes = output.stdout.as_slice();
    let mut results = Vec::new();
    while !bytes.is_empty() {
        let mut head = String::new();
        let mut length = None;
        loop {
            head.clear();
            assert_ne!(bytes.read_line(&mut head).unwrap(), 0);
            if head == "\r\n" {
                break;
            }
            let (name, value) = head.split_once(':').unwrap();
            if name.eq_ignore_ascii_case("Content-Length") {
                length = Some(value.trim().parse::<usize>().unwrap());
            }
        }
        let mut body = vec![0; length.unwrap()];
        bytes.read_exact(&mut body).unwrap();
        results.push(serde_json::from_slice(&body).unwrap());
    }
    results
}

fn init() -> Vec<Value> {
    vec![
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":null,"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
    ]
}

fn position(text: &str, n: usize) -> Value {
    let before = &text[..n];
    json!({"line":before.matches('\n').count(),"character":before.rsplit('\n').next().unwrap().encode_utf16().count()})
}

fn open(uri: &str, lang: &str, text: &str) -> Value {
    json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"languageId":lang,"version":1,"text":text}}})
}

fn ask(uri: &str, id: u32, method: &str, pos: &Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":format!("textDocument/{method}"),"params":{"textDocument":{"uri":uri},"position":pos}})
}

fn finish(frames: &mut Vec<Value>) {
    frames.push(json!({"jsonrpc":"2.0","id":999,"method":"shutdown","params":null}));
    frames.push(json!({"jsonrpc":"2.0","method":"exit"}));
}

fn response(frames: &[Value], id: u32) -> &Value {
    frames.iter().find(|f| f["id"] == id).unwrap()
}

fn result(frames: &[Value], id: u32) -> &Value {
    &response(frames, id)["result"]
}

fn signature(uri: &str, lang: &str, marked: &str, offsets: bool) -> Value {
    let at = marked.find('§').unwrap();
    let text = marked.replace('§', "");
    let mut frames = init();
    frames[0]["params"]["capabilities"] = json!({"textDocument":{"signatureHelp":{"signatureInformation":{"parameterInformation":{"labelOffsetSupport":offsets}}}}});
    frames.push(open(uri, lang, &text));
    frames.push(ask(uri, 10, "signatureHelp", &position(&text, at)));
    finish(&mut frames);
    let replies = exchange(frames);
    result(&replies, 10).clone()
}

fn expect(uri: &str, lang: &str, src: &str, params: &[&str], active: usize) {
    let got = signature(uri, lang, src, false);
    let sig = &got["signatures"][0];
    let labels = sig["parameters"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["label"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(labels, params, "{src}: {got}");
    assert_eq!(got["activeParameter"], active, "{src}: {got}");
}

#[test]
fn exact_swift_external_labels_and_default_skip() {
    const URI: &str = "file:///sample.swift";
    for (src, params, active) in [
        (
            "func f(first a:Int, middle b:Int=2, third c:Int) {}\nf(first:1,third:§3)",
            vec!["first a:Int", "middle b:Int=2", "third c:Int"],
            2,
        ),
        (
            "func f(first a:Int, middle b:Int=2, third c:Int) {}\nf(first:§1,third:3)",
            vec!["first a:Int", "middle b:Int=2", "third c:Int"],
            0,
        ),
        (
            "func f(first a:Int, middle b:Int=2, third c:Int) {}\nf(first:1,middle:2,third:§3)",
            vec!["first a:Int", "middle b:Int=2", "third c:Int"],
            2,
        ),
        (
            "func f(first:Int, middle:Int=2, third:Int) {}\nf(first:1,third:§3)",
            vec!["first:Int", "middle:Int=2", "third:Int"],
            2,
        ),
        (
            "func f(_ a:Int, middle b:Int=2, third c:Int) {}\nf(1,third:§3)",
            vec!["_ a:Int", "middle b:Int=2", "third c:Int"],
            2,
        ),
        (
            "func f(first a:Int, middle b:Int=2, _ c:Int) {}\nf(first:1,§3)",
            vec!["first a:Int", "middle b:Int=2", "_ c:Int"],
            2,
        ),
        (
            "func g(_ a:Int,_ b:Int)->Int{a+b}\nfunc f(first a:Int, middle b:Int=2, third c:Int) {}\nf(first:g(1,2),third:§3)",
            vec!["first a:Int", "middle b:Int=2", "third c:Int"],
            2,
        ),
    ] {
        expect(URI, "swift", src, &params, active);
    }
}

#[test]
fn unproved_swift_bindings_keep_historical_slots() {
    const URI: &str = "file:///sample.swift";
    let params = ["first a:Int", "middle b:Int=2", "third c:Int"];
    for (src, active) in [
        (
            "func f(first a:Int, middle b:Int=2, third c:Int) {}\nf(first:1,c:§3)",
            1,
        ),
        (
            "func f(first a:Int, middle b:Int=2, third c:Int) {}\nf(third:§3)",
            0,
        ),
        (
            "func f(first a:Int, middle b:Int=2, third c:Int) {}\nf(third:3,first:§1)",
            1,
        ),
        (
            "func f(first a:Int, middle b:Int=2, third c:Int) {}\nf(first:1,first:§2,third:3)",
            1,
        ),
        (
            "func f(first a:Int, middle b:Int=2, third c:Int) {}\nf(first:1,th§)",
            1,
        ),
        (
            "func f(first a:Int, middle b:Int=2, third c:Int) {}\nf(first:1,th§ird:3)",
            1,
        ),
    ] {
        expect(URI, "swift", src, &params, active);
    }
    expect(
        URI,
        "swift",
        "func f(label a:Int=1,label b:Int) {}\nf(label:§2)",
        &["label a:Int=1", "label b:Int"],
        0,
    );
    expect(
        URI,
        "swift",
        "func f(label a:Int,label b:Int) {}\nf(label:1,label:§2)",
        &["label a:Int", "label b:Int"],
        1,
    );
    expect(
        URI,
        "swift",
        "func f(_ a:Int=1,_ b:Int) {}\nf(§2)",
        &["_ a:Int=1", "_ b:Int"],
        0,
    );
    expect(
        URI,
        "swift",
        "func f(first a:Int,middle b:Int=1+2,third c:Int) {}\nf(first:1,third:§3)",
        &["first a:Int", "middle b:Int=1+2", "third c:Int"],
        1,
    );
    assert!(signature(URI, "swift", "unknown.f(first:1,third:§3)", false).is_null());
    let overloaded = signature(
        URI, "swift",
        "func f(first a:Int,middle b:Int=2,third c:Int) {}\nfunc f(first a:String,third c:Int) {}\nf(first:1,third:§3)", false,
    );
    assert_eq!(overloaded["signatures"].as_array().unwrap().len(), 2);
    assert_eq!(overloaded["activeParameter"], 1);
}

#[test]
fn swift_named_slot_retains_utf16_label_offsets() {
    const URI: &str = "file:///sample.swift";
    let src =
        "/*🌱*/ func f(first a:Int, middle b:String=\"🌱\", third c:Int) {}\nf(first:1,third:§3)";
    let got = signature(URI, "swift", src, true);
    assert_eq!(got["activeParameter"], 2, "{got}");
    let sig = &got["signatures"][0];
    let label: Vec<u16> = sig["label"].as_str().unwrap().encode_utf16().collect();
    let parts: Vec<_> = sig["parameters"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            let p = p["label"].as_array().unwrap();
            let a = p[0].as_u64().unwrap() as usize;
            let b = p[1].as_u64().unwrap() as usize;
            String::from_utf16(&label[a..b]).unwrap()
        })
        .collect();
    assert_eq!(
        parts,
        ["first a:Int", "middle b:String=\"🌱\"", "third c:Int"]
    );
}

#[test]
fn exact_struct_method_external_label_slots_with_explicit_receiver() {
    const URI: &str = "file:///sample.swift";
    let params = ["first a:Int", "middle b:Int=2", "third c:Int"];
    for src in [
        "struct A {func f(first a:Int,middle b:Int=2,third c:Int) {}}\nlet a: A = A()\na.f(first:1,third:§3)",
        "struct A {func f(first a:Int,middle b:Int=2,third c:Int) {}}\nfunc g(_ a:A){a.f(first:1,third:§3)}",
        "struct A {func f(first a:Int,middle b:Int=2,third c:Int){}}\nstruct B {func f(first a:Int,third c:Int){}}\nlet a:A=A()\na.f(first:1,third:§3)",
    ] {
        expect(URI, "swift", src, &params, 2);
    }
    for src in [
        "struct A {func f(first a:Int,middle b:Int=2,third c:Int){}}\nvar a:A=A()\na.f(first:1,third:§3)",
        "class A {func f(first a:Int,middle b:Int=2,third c:Int){}}\nlet a:A=A()\na.f(first:1,third:§3)",
        "struct A {func f(first a:Int,middle b:Int=2,third c:Int){}}\nlet a:A?=A()\na?.f(first:1,third:§3)",
        "struct A{}\nextension A {func f(first a:Int,middle b:Int=2,third c:Int){}}\nlet a:A=A()\na.f(first:1,third:§3)",
        "struct A {func f(first a:Int,middle b:Int=2,third c:Int){}}\nlet a:A=A()\na.f(first:1,c:§3)",
        "struct A {func f(first a:Int,middle b:Int=2,third c:Int){}}\nlet a:A=A()\na.f(first:1,th§ird:3)",
    ] {
        expect(URI, "swift", src, &params, 1);
    }
    assert!(signature(
        URI, "swift",
        "struct A {func f(first a:Int,middle b:Int=2,third c:Int){}}\nlet a=A()\na.f(first:1,third:§3)",
        false
    ).is_null());
}
