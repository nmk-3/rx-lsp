//! Bounded C# named argument signature presentation, public stdio.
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
fn exact_private_static_csharp_named_slots() {
    let uri = "file:///sample.cs";
    for (call, slot) in [
        ("f(b:§2,a:1)", 1),
        ("f(b:2,a:§1)", 0),
        ("f(1,c:§3)", 2),
        ("f(b:(2),a:§1)", 0),
        ("f(a:1,2,c:§3)", 2),
        ("f(a:1,b:§)", 1),
    ] {
        let src = format!("class C {{ static int f(int a,int b=2,int c=3) {{return a+b+c;}} static void M() {{ {call}; }} }}");
        expect(uri, "csharp", &src, &["int a", "int b=2", "int c=3"], slot);
    }
    for call in ["f(wrong:§2)", "f(a:1,a:§2)"] {
        let src = format!("class C {{ static int f(int a,int b=2,int c=3) {{return a+b+c;}} static void M() {{ {call}; }} }}");
        let got = signature(uri, "csharp", &src, false);
        assert_eq!(
            got["signatures"][0]["label"], "f(int a, int b=2, int c=3)",
            "{got}"
        );
        assert!(got.get("activeParameter").is_none(), "{got}");
    }
    let src = "class C { static int f(string a,string b){return 0;} static void M(){f(b:\"😀\",a:§\"x\");} }";
    let got = signature(uri, "csharp", src, true);
    assert_eq!(got["activeParameter"], 0, "{got}");
    assert_eq!(
        got["signatures"][0]["label"], "f(string a, string b)",
        "{got}"
    );
    assert_eq!(
        got["signatures"][0]["parameters"][0]["label"],
        json!([2, 10])
    );
    assert_eq!(
        got["signatures"][0]["parameters"][1]["label"],
        json!([12, 20])
    );
}

#[test]
fn uncertain_and_ordinary_csharp_calls_keep_previous_slots() {
    let uri = "file:///sample.cs";
    for (call, slot) in [
        ("f(b:2,1,c:§3)", 2),
        ("f(1,false?2:§3)", 1),
        ("C.f(b:§2,a:1)", 0),
        ("f(1,§2)", 1),
    ] {
        let src = format!("class C {{ static int f(int a,int b=2,int c=3) {{return a+b+c;}} static void M() {{ {call}; }} }}");
        expect(uri, "csharp", &src, &["int a", "int b=2", "int c=3"], slot);
    }
    for (src, labels) in [
        ("class C { public static int f(int a,int b=2){return a+b;} static void M(){f(b:§2,a:1);} }", vec!["int a","int b=2"]),
        ("class C { static int f(int a,params int[] b){return a;} static void M(){f(b:§null,a:1);} }", vec!["int a","params int[] b"]),
        ("class C { static int f(ref int a,int b){return a;} static void M(){int n=1;f(b:§2,a:ref n);} }", vec!["ref int a","int b"]),
        ("class C { static int f(int a,int b){return a;} static void M(){dynamic n=2;f(b:§n,a:1);} }", vec!["int a","int b"]),
        ("partial class C { static int f(int a,int b){return a;} static void M(){f(b:§2,a:1);} }", vec!["int a","int b"]),
        ("class C:B { static int f(int a,int b){return a;} static void M(){f(b:§2,a:1);} }", vec!["int a","int b"]),
    ] {
        expect(uri, "csharp", src, &labels, 0);
    }
}
