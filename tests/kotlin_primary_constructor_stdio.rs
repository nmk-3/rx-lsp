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
fn primary_constructor_duplicates_follow_edits_and_exact_utf16_ranges() {
    let cases = [
        "class C(x: Int, x: Int)",
        "class C(val x: Int, var x: String) {}",
        "class C(x: Int, val x: String) {}",
        "class C(var x: Int, x: String) {}",
        "data class C(val x: Int, var x: String)",
        "class C private constructor(x: Int, x: Int) {}",
        "class C(x: String = \"🌱\", x: Int)",
    ];
    let negatives = [
        "class C(val x: Int, y: Int) { fun f(x: Int) {} }",
        "class C(val x: Int) {}\nclass D(val x: Int) {}",
        "class C(x: Int) { constructor(x: String): this(1) {} }",
        "class C<T>(x: T, x: T)",
        "class C(x: Int, x: Int): Base()",
        "@Ann class C(x: Int, x: Int)",
        "class C(`x`: Int, x: Int)",
        "class C(x: Int=f(), x: Int)",
    ];
    let mut frames = initialized();
    for (i, text) in cases.iter().enumerate() {
        let uri = format!("untitled:kotlin-primary-{i}");
        frames.push(open(&uri, "kotlin", text));
        let at = text.rfind("x:").unwrap();
        let mut fixed = text.to_string();
        fixed.replace_range(at..at + 1, "y");
        frames.push(replace(&uri, 2, &fixed));
        frames.push(replace(&uri, 3, text));
    }
    for (i, text) in negatives.iter().enumerate() {
        frames.push(open(
            &format!("untitled:kotlin-primary-negative-{i}"),
            "kotlin",
            text,
        ));
    }
    finish(&mut frames);
    let replies = exchange(&["--stdio"], frames);
    for (i, text) in cases.iter().enumerate() {
        let uri = format!("untitled:kotlin-primary-{i}");
        let publications = publications(&replies, &uri);
        assert_eq!(publications.len(), 3, "{text:?}: {publications:?}");
        let at = text[..text.rfind("x:").unwrap()].encode_utf16().count();
        for index in [0, 2] {
            let d = publications[index]["diagnostics"].as_array().unwrap();
            assert_eq!(d.len(), 1, "{text:?}: {d:?}");
            assert_eq!(d[0]["message"], "Duplicate formal parameter 'x'.");
            assert_eq!(
                d[0]["range"],
                json!({"start":{"line":0,"character":at},"end":{"line":0,"character":at+1}})
            );
        }
        assert_eq!(publications[1]["diagnostics"], json!([]));
    }
    for (i, text) in negatives.iter().enumerate() {
        let p = publications(&replies, &format!("untitled:kotlin-primary-negative-{i}"));
        assert_eq!(p[0]["diagnostics"], json!([]), "{text:?}");
    }
}

#[test]
fn secondary_constructor_parameters_are_confined_to_one_exact_list() {
    let cases = [
        "class C { constructor(x:Int,x:Int) {} }",
        "class C { private constructor(x:Int,x:Int) {} }",
        "class C { constructor(x:Int,x:Int=1,){} }",
        "class C { constructor(x:List<Int>,x:String) {} }",
        "class C { constructor(x:String=\"🌱\", x:Int) {} }",
        "class C(val n:Int){constructor(x:Int,x:Int):this(x){}}",
    ];
    let negatives = [
        "class C { constructor(x:Int,y:Int) {} }",
        "class C { constructor(x:Int){}; constructor(x:String){} }",
        "class C(x:Int) { constructor(x:String):this(1){} }",
        "class C<T> { constructor(x:T,x:T){} }",
        "class C { @Ann constructor(x:Int,x:Int){} }",
        "class C { constructor(`x`:Int,x:Int){} }",
        "class C { constructor(x:Int=g(),x:Int){} }",
        "class C : Base { constructor(x:Int,x:Int):super(){} }",
    ];
    let mut frames = initialized();
    for (i, text) in cases.iter().enumerate() {
        let uri = format!("untitled:kotlin-secondary-{i}");
        frames.push(open(&uri, "kotlin", text));
        let at = text.rfind("x:").unwrap();
        let mut fixed = text.to_string();
        fixed.replace_range(at..at + 1, "y");
        frames.push(replace(&uri, 2, &fixed));
        frames.push(replace(&uri, 3, text));
    }
    for (i, text) in negatives.iter().enumerate() {
        frames.push(open(
            &format!("untitled:kotlin-secondary-negative-{i}"),
            "kotlin",
            text,
        ));
    }
    finish(&mut frames);
    let replies = exchange(&["--stdio"], frames);
    for (i, text) in cases.iter().enumerate() {
        let uri = format!("untitled:kotlin-secondary-{i}");
        let pubs = publications(&replies, &uri);
        assert_eq!(pubs.len(), 3, "{text}: {pubs:?}");
        let at = text[..text.rfind("x:").unwrap()].encode_utf16().count();
        for index in [0, 2] {
            let d = pubs[index]["diagnostics"].as_array().unwrap();
            assert_eq!(d.len(), 1, "{text}: {d:?}");
            assert_eq!(d[0]["message"], "Duplicate formal parameter 'x'.");
            assert_eq!(
                d[0]["range"],
                json!({"start":{"line":0,"character":at},"end":{"line":0,"character":at+1}})
            );
        }
        assert_eq!(pubs[1]["diagnostics"], json!([]));
    }
    for (i, text) in negatives.iter().enumerate() {
        let pubs = publications(&replies, &format!("untitled:kotlin-secondary-negative-{i}"));
        assert_eq!(pubs[0]["diagnostics"], json!([]), "{text}: {pubs:?}");
    }
}
