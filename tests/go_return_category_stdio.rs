//! Exact ordinary Go literal return diagnostics through negotiated pulls.
#![cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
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

#[test]
fn literal_return_requires_current_whole_package_and_keeps_push_unchanged() {
    use std::fs;
    let root = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("go-return-type-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let root = fs::canonicalize(root).unwrap();
    let caller = root.join("main.go");
    let peer = root.join("peer.go");
    let text = "package p\nfunc f() bool { return 1 }\nfunc g() int { return \"🌱\" }";
    let other = "package p\n";
    fs::write(&caller, text).unwrap();
    fs::write(&peer, other).unwrap();
    let uri = format!("file://{}", caller.to_str().unwrap());
    let peer_uri = format!("file://{}", peer.to_str().unwrap());
    let root_uri = format!("file://{}", root.to_str().unwrap());
    let open = |uri: &str, text: &str| json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"languageId":"go","version":1,"text":text}}});
    let pull = |id| json!({"jsonrpc":"2.0","id":id,"method":"textDocument/diagnostic","params":{"textDocument":{"uri":uri}}});
    let replace = |version, text: &str| json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{"textDocument":{"uri":peer_uri,"version":version},"contentChanges":[{"text":text}]}});
    let init = |caps| json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":root_uri,"capabilities":caps}});
    let initialized = json!({"jsonrpc":"2.0","method":"initialized","params":{}});
    let finish = || {
        [
            json!({"jsonrpc":"2.0","id":2,"method":"shutdown","params":null}),
            json!({"jsonrpc":"2.0","method":"exit"}),
        ]
    };
    let wait = json!({"jsonrpc":"2.0","id":8,"method":"workspace/symbol","params":{"query":"f"}});
    let mut frames = vec![
        init(json!({"textDocument":{"diagnostic":{}}})),
        initialized.clone(),
        open(&uri, text),
        open(&peer_uri, other),
        wait.clone(),
        pull(10),
        replace(2, "package p\ntype bool int"),
        pull(11),
        replace(3, other),
        pull(12),
    ];
    frames.extend(finish());
    let replies = exchange(&["--stdio"], frames);
    let items = |id| {
        replies.iter().find(|m| m["id"] == id).unwrap()["result"]["items"]
            .as_array()
            .unwrap()
    };
    let d = items(10);
    assert_eq!(d.len(), 2, "{d:?}");
    assert_eq!(
        d[0]["message"],
        "Return expects `bool`, found an incompatible numeric literal."
    );
    assert_eq!(
        d[0]["range"],
        json!({"start":{"line":1,"character":23},"end":{"line":1,"character":24}})
    );
    assert_eq!(
        d[1]["message"],
        "Return expects `int`, found an incompatible string literal."
    );
    assert_eq!(
        d[1]["range"],
        json!({"start":{"line":2,"character":22},"end":{"line":2,"character":26}})
    );
    // A shadowed primitive must never be diagnosed. The package proof may
    // conservatively suppress other findings as well.
    assert!(!items(11)
        .iter()
        .any(|d| d["message"] == "Return expects `bool`, found an incompatible numeric literal."));
    assert_eq!(items(12), d);
    let mut push = vec![
        init(json!({})),
        initialized,
        open(&uri, text),
        open(&peer_uri, other),
        wait,
    ];
    push.extend(finish());
    let replies = exchange(&["--stdio"], push);
    assert!(!replies
        .iter()
        .any(|m| m["method"] == "textDocument/publishDiagnostics"
            && m["params"]["uri"] == uri
            && m["params"]["diagnostics"].as_array().is_some_and(|d| d
                .iter()
                .any(|d| d["message"]
                    .as_str()
                    .is_some_and(|s| s.starts_with("Return expects"))))));
    fs::remove_dir_all(root).unwrap();
}
