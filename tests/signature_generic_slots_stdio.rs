//! Ordinary nested generic call argument-slot presentation, public stdio only.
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
fn proven_flat_generic_inner_calls_only_count_outer_commas() {
    let rust = "fn g<A,B>()->i32{1} fn f(a:i32,b:i32,c:i32){} fn main(){";
    for (suffix, active) in [
        ("f(g::<i32,i32>(), §1,2);}", 1),
        ("f(g::<i32,i32>()§,1,2);}", 0),
        ("f(g::<i32,i32>(), g::<bool,u64>(), §2);}", 2),
    ] {
        expect(
            "file:///sample.rs",
            "rust",
            &format!("{rust}{suffix}"),
            &["a:i32", "b:i32", "c:i32"],
            active,
        );
    }
    let ts = "function g<A,B>():number {return 1;} function f(a:number,b:number,c?:number){} ";
    for (suffix, active) in [
        ("f(g<number,string>(), §1,2);", 1),
        ("f(g<number,string>()§,1,2);", 0),
        ("f(g<number,string>(), g<boolean,number>(), §2);", 2),
    ] {
        expect(
            "file:///sample.ts",
            "typescript",
            &format!("{ts}{suffix}"),
            &["a:number", "b:number", "c?:number"],
            active,
        );
    }
}

#[test]
fn comparisons_plain_nested_calls_and_prior_rest_stay_ordinary() {
    expect(
        "file:///sample.ts",
        "typescript",
        "function f(a:boolean,b:boolean,c:number){} const n=1,m=2,p=3; f(n < m, m > (p), §3);",
        &["a:boolean", "b:boolean", "c:number"],
        2,
    );
    expect(
        "file:///sample.js",
        "javascript",
        "function f(a,b,c){} let n=1,m=2,p=3; f(n<m,m>(p),§3);",
        &["a", "b", "c"],
        2,
    );
    expect(
        "file:///sample.js",
        "javascript",
        "function f(a,b){} function g(a,b){} f(g(1,2),§3);",
        &["a", "b"],
        1,
    );
    expect(
        "file:///sample.rs",
        "rust",
        "fn g(a:i32,b:i32)->i32{a+b} fn f(a:i32,b:i32){} fn main(){f(g(1,2),§3);}",
        &["a:i32", "b:i32"],
        1,
    );
    expect("file:///sample.ts","typescript",
        "function g<A,B>():number {return 1;} function f(prefix:number,...args:number[]){} f(g<number,string>(),1,2,§3);",
        &["prefix:number","...args:number[]"],1);
    expect("file:///sample.ts","typescript",
        "function g<A,B>():number {return 1;} class C {f(this:C, a:number,b:number){}} const c=new C(); c.f(g<number,string>(),§1);",
        &["a:number","b:number"],1);
}
