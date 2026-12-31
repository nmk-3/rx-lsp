//! Exact primitive scalar diagnostics through the public LSP entry point.
//! Go argument type diagnostics still require the existing Linux package proof.
use serde_json::{json, Value};
use std::{
    io::{BufRead, Read, Write},
    process::{Command, Stdio},
};

fn exchange(messages: Vec<Value>) -> Vec<Value> {
    let mut server = Command::new(env!("CARGO_BIN_EXE_rx-lsp"))
        .args(["--stdio"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = server.stdin.take().unwrap();
    let output = std::thread::scope(|scope| {
        scope.spawn(move || {
            for m in messages {
                let b = m.to_string();
                write!(input, "Content-Length: {}\r\n\r\n{}", b.len(), b).unwrap();
            }
        });
        server.wait_with_output().unwrap()
    });
    assert!(output.status.success());
    let mut bytes = output.stdout.as_slice();
    let mut replies = vec![];
    while !bytes.is_empty() {
        let mut length = None;
        loop {
            let mut line = String::new();
            assert_ne!(bytes.read_line(&mut line).unwrap(), 0);
            if line == "\r\n" {
                break;
            }
            let (name, value) = line.split_once(':').unwrap();
            if name.eq_ignore_ascii_case("content-length") {
                length = Some(value.trim().parse::<usize>().unwrap());
            }
        }
        let mut body = vec![0; length.unwrap()];
        bytes.read_exact(&mut body).unwrap();
        let v: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["jsonrpc"], "2.0");
        replies.push(v);
    }
    replies
}
fn initialized(root: Option<&str>) -> Vec<Value> {
    vec![
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":root,"capabilities":{"textDocument":{"diagnostic":{}}}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
    ]
}
fn open(uri: &str, lang: &str, text: &str) -> Value {
    json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"version":1,"languageId":lang,"text":text}}})
}
fn pull(uri: &str, id: usize) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":"textDocument/diagnostic","params":{"textDocument":{"uri":uri}}})
}
fn close(uri: &str) -> Value {
    json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":uri}}})
}
fn finish(frames: &mut Vec<Value>) {
    frames.extend([
        json!({"jsonrpc":"2.0","id":999,"method":"shutdown","params":null}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ])
}
fn items(replies: &[Value], id: usize) -> &Vec<Value> {
    replies.iter().find(|v| v["id"] == id).unwrap()["result"]["items"]
        .as_array()
        .unwrap()
}
fn extract<'a>(src: &'a str, d: &Value) -> &'a str {
    let row = d["range"]["start"]["line"].as_u64().unwrap() as usize;
    assert_eq!(d["range"]["end"]["line"], row);
    let line = src.lines().nth(row).unwrap();
    let utf8 = |col: u64| -> usize {
        let mut seen = 0;
        for (i, c) in line.char_indices() {
            if seen == col {
                return i;
            }
            seen += c.len_utf16() as u64;
        }
        assert_eq!(seen, col);
        line.len()
    };
    &line[utf8(d["range"]["start"]["character"].as_u64().unwrap())
        ..utf8(d["range"]["end"]["character"].as_u64().unwrap())]
}

#[test]
fn rust_structural_named_scalar_and_exact_numeric_diagnostics() {
    let cases=[
        ("fn f(x:i32){let pair:(bool,i32)=(x,1);}",Some(("x","Expected boolean element, found integer value."))),
        ("fn f(x:bool){let items:[i32;2]=[x,1];}",Some(("x","Expected integer element, found boolean value."))),
        ("fn f(){let x=true; let items:[i32;1]=[x];}",Some(("x","Expected integer element, found boolean value."))),
        ("fn f(x:i32){let pair:(i32,bool)=(x,true);}",None),
        ("fn f(x:&i32){let pair:(&i32,bool)=(x,true);}",None),
        ("fn f(x:i32){let x=true; let pair:(bool,i32)=(x,1);}",None),
        ("fn f(x:i32){let pair:(bool,i32)=(unknown(x),1);}",None),
        ("fn f(x:i32){let y:u32=x;}",Some(("x","Expected \u{60}u32\u{60}, but \u{60}i32\u{60} is a different numeric primitive type."))),
        ("fn f(){let x:u8=1u16;}",Some(("1u16","Expected \u{60}u8\u{60}, but \u{60}u16\u{60} is a different numeric primitive type."))),
        ("fn f()->u32{1i32}",Some(("1i32","Expected \u{60}u32\u{60}, but \u{60}i32\u{60} is a different numeric primitive type."))),
        ("fn f(){let x:u8=1;}",None),
        ("fn f(){let x:u8=1u8;}",None),
        ("fn f(){let x:u16=0xf32;}",None),
        ("fn f(x:i32){let y:u32=x as u32;}",None),
        ("fn f<T>(x:T){let y:u32=x;}",None),
        ("type i32=u32; fn f(x:i32){let y:u32=x;}",None),
        ("fn f(x:i32){let x=1u32; let y:u32=x;}",None),
    ];
    let mut frames = initialized(None);
    for (n, (src, _)) in cases.iter().enumerate() {
        let uri = format!("untitled:rust-direct-scalar-{n}");
        frames.extend([open(&uri, "rust", src), pull(&uri, n + 10), close(&uri)]);
    }
    finish(&mut frames);
    let replies = exchange(frames);
    for (n, (src, want)) in cases.iter().enumerate() {
        let got = items(&replies, n + 10);
        if let Some((text, message)) = want {
            assert_eq!(got.len(), 1, "{src}: {got:?}");
            assert_eq!(got[0]["message"], *message, "{src}");
            assert_eq!(extract(src, &got[0]), *text, "{src}");
        } else {
            assert!(got.is_empty(), "{src}: {got:?}");
        }
    }
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[test]
fn go_direct_scalar_arguments_require_same_verified_current_package() {
    use std::{
        fs,
        path::{Path, PathBuf},
    };
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "stage-six-go-scalar-args-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    assert!(!root.exists(), "unexpected existing temporary fixture");
    fs::create_dir_all(&root).unwrap();
    let root = fs::canonicalize(root).unwrap();
    let uri = |p: &Path| format!("file://{}", p.to_str().unwrap());
    let caller = uri(&root.join("caller.go"));
    let target = uri(&root.join("target.go"));
    let target_text = "package p\nfunc take(x bool){}";
    let initial = "package p\nfunc run(x int){take(x)}";
    fs::write(root.join("caller.go"), initial).unwrap();
    fs::write(root.join("target.go"), target_text).unwrap();
    let variants=[
        (initial,Some(("x","Function 'take' argument 1 expects \u{60}bool\u{60}, found an incompatible numeric value."))),
        ("package p\nfunc run(){var s string=\"a\";take(s)}",Some(("s","Function 'take' argument 1 expects \u{60}bool\u{60}, found an incompatible string value."))),
        ("package p\nfunc run(x bool){take(x)}",None),
        ("package p\nfunc run(x int){{x:=true;take(x)}}",None),
        ("package p\nfunc run(x int){take(x+1)}",None),
        ("package p\nfunc run(){x:=1;take(x)}",None),
        ("package p\ntype B=bool\nfunc run(x B){take(x)}",None),
    ];
    let mut frames = initialized(Some(&uri(&root)));
    frames.extend([
        open(&caller, "go", initial),
        open(&target, "go", target_text),
        json!({"jsonrpc":"2.0","id":8,"method":"workspace/symbol","params":{"query":"take"}}),
    ]);
    for (n, (src, _)) in variants.iter().enumerate() {
        if n > 0 {
            frames.push(
                json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
                    "textDocument":{"uri":caller,"version":n+1},"contentChanges":[{"text":src}]
                }}),
            );
        }
        frames.push(pull(&caller, n + 10));
    }
    frames.extend([close(&caller), close(&target)]);
    finish(&mut frames);
    let replies = exchange(frames);
    fs::remove_dir_all(&root).unwrap();
    for (n, (src, want)) in variants.iter().enumerate() {
        let got = items(&replies, n + 10);
        if let Some((text, message)) = want {
            assert_eq!(got.len(), 1, "{src}: {got:?}");
            assert_eq!(got[0]["message"], *message, "{src}");
            assert_eq!(extract(src, &got[0]), *text, "{src}");
        } else {
            assert!(got.is_empty(), "{src}: {got:?}");
        }
    }
}
