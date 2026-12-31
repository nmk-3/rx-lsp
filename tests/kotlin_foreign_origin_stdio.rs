//! Exact synchronized foreign Kotlin return witnesses through public stdio.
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

fn rename(uri: &str, id: u32, pos: &Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":"textDocument/rename","params":{"textDocument":{"uri":uri},"position":pos,"newName":"renamed"}})
}

use std::{
    fs,
    path::{Path, PathBuf},
};

struct Workspace(PathBuf);
impl Workspace {
    fn new() -> Self {
        static NEXT_WORKSPACE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let parent = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
        fs::create_dir_all(&parent).unwrap();
        loop {
            let nonce = NEXT_WORKSPACE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let root = parent.join(format!(
                "kotlin-foreign-witness-{}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos(),
                nonce
            ));
            match fs::create_dir(&root) {
                Ok(()) => return Self(root),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("create isolated Kotlin test workspace: {e}"),
            }
        }
    }
    fn file(&self, name: &str, text: &str) -> String {
        let p = self.0.join(name);
        fs::write(&p, text).unwrap();
        uri(&p)
    }
    fn frames(&self) -> Vec<Value> {
        let mut f = init();
        f[0]["params"]["rootUri"] = uri(&self.0).into();
        f
    }
}
impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn uri(path: &Path) -> String {
    let path = path.to_str().unwrap().replace('\\', "/");
    let encoded = path
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || matches!(b, b'/' | b':' | b'-' | b'_' | b'.' | b'~') {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect::<String>();
    format!("file:///{}", encoded.trim_start_matches('/'))
}
fn wait_for_index(frames: &mut Vec<Value>) {
    frames.push(
        json!({"jsonrpc":"2.0","id":8,"method":"workspace/symbol","params":{"query":"make"}}),
    );
}
fn change(uri: &str, version: u32, text: &str) -> Value {
    json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{"textDocument":{"uri":uri,"version":version},"contentChanges":[{"text":text}]}})
}
fn labels(value: &Value) -> Vec<&str> {
    value["items"].as_array().map_or_else(Vec::new, |a| {
        a.iter().filter_map(|it| it["label"].as_str()).collect()
    })
}
fn empty(value: &Value) -> bool {
    value.is_null() || value.as_array().is_some_and(Vec::is_empty)
}

#[test]
fn open_foreign_kotlin_witness_follows_edit_save_close_and_reopen() {
    let w = Workspace::new();
    let before="package p\ndata class User(val name:String, private val hidden:Int){ fun title():String=name; private\n fun concealed():String=name }\ndata class Other(val name:String,val count:Int)\nfun make():User=User(\"A\",1)\nfun User.extensionName():String=name";
    let saved = before.replace(
        "fun make():User=User(\"A\",1)",
        "fun make():Other=Other(\"B\",2)",
    );
    let broken = saved.replace("fun make():Other", "fun make(:Other");
    let caller = "package p\nfun run(){val copy=make(); println(copy.name)}";
    // A's open buffer is authoritative; the later saved text is already
    // present on disk so didSave and didClose have a realistic restore path.
    let a = w.file("A.kt", &saved);
    let b = w.file("B.kt", caller);
    let at = caller.rfind("name").unwrap();
    let point = position(caller, at + 2);
    let start = position(caller, at);
    let mut f = w.frames();
    f.push(open(&a, "kotlin", before));
    f.push(open(&b, "kotlin", caller));
    wait_for_index(&mut f);
    f.push(ask(&b, 10, "definition", &point));
    f.push(ask(&b, 11, "completion", &start));
    f.push(ask(&b, 12, "hover", &point));
    f.push(ask(&b, 13, "prepareRename", &point));
    f.push(rename(&b, 14, &point));
    f.push(ask(
        &b,
        15,
        "typeDefinition",
        &position(caller, caller.rfind("copy.").unwrap() + 2),
    ));
    // Declaration-side rename must not become allowed by exact read-only
    // foreign navigation.
    f.push(rename(
        &a,
        16,
        &position(before, before.find("name:").unwrap() + 2),
    ));
    f.push(change(&a, 2, &saved));
    f.push(json!({"jsonrpc":"2.0","method":"textDocument/didSave","params":{"textDocument":{"uri":a},"text":saved}}));
    f.push(ask(&b, 20, "definition", &point));
    f.push(ask(&b, 21, "completion", &start));
    f.push(change(&a, 3, &broken));
    f.push(ask(&b, 30, "definition", &point));
    f.push(ask(&b, 31, "completion", &start));
    f.push(change(&a, 4, &saved));
    f.push(ask(&b, 40, "definition", &point));
    f.push(json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":a}}}));
    f.push(ask(&b, 50, "definition", &point));
    f.push(ask(&b, 51, "completion", &start));
    f.push(open(&a, "kotlin", &saved));
    f.push(ask(&b, 60, "definition", &point));

    // An actual local value shadows the package function. No foreign proof
    // may override it. The member's declaration-side rename still refuses
    // a potentially incomplete edit.
    let shadow="package p\nfun run(){val make:()->Other={Other(\"local\",2)};val copy=make();println(copy.name)}";
    f.push(change(&b, 2, shadow));
    let shadow_at = position(shadow, shadow.rfind("name").unwrap() + 2);
    f.push(ask(&b, 70, "definition", &shadow_at));
    f.push(rename(
        &a,
        71,
        &position(&saved, saved.rfind("name:").unwrap() + 2),
    ));
    finish(&mut f);
    let replies = exchange(f);
    for (id, src, name) in [
        (10, before, "User"),
        (20, saved.as_str(), "Other"),
        (40, saved.as_str(), "Other"),
        (60, saved.as_str(), "Other"),
    ] {
        let d = result(&replies, id).as_array().unwrap();
        assert_eq!(d.len(), 1, "id {id}: {d:?}");
        assert_eq!(d[0]["uri"], a);
        let owner = src.find(&format!("class {name}")).unwrap();
        let name_at = src[owner..].find("name:").unwrap() + owner;
        assert_eq!(d[0]["range"]["start"], position(src, name_at), "id {id}");
    }
    let names = labels(result(&replies, 11));
    assert!(
        names.contains(&"name") && names.contains(&"title"),
        "{names:?}"
    );
    assert!(
        !names.contains(&"hidden")
            && !names.contains(&"concealed")
            && !names.contains(&"count")
            && !names.contains(&"extensionName"),
        "{names:?}"
    );
    assert!(result(&replies, 12)["contents"]["value"]
        .as_str()
        .unwrap()
        .contains("User"));
    assert!(result(&replies, 13).is_null());
    assert!(response(&replies, 14).get("error").is_some());
    assert_eq!(result(&replies, 15)[0]["uri"], a);
    assert_eq!(
        result(&replies, 15)[0]["range"]["start"],
        position(before, before.find("User(").unwrap())
    );
    assert!(response(&replies, 16).get("error").is_some());
    let changed = labels(result(&replies, 21));
    assert!(
        changed.contains(&"name") && changed.contains(&"count"),
        "{changed:?}"
    );
    assert!(!changed.contains(&"title"));
    for id in [30, 50, 70] {
        assert!(
            empty(result(&replies, id)),
            "unexpected navigation {id}: {}",
            result(&replies, id)
        );
    }
    for id in [31, 51] {
        assert!(
            labels(result(&replies, id)).is_empty(),
            "stale completion {id}: {}",
            result(&replies, id)
        );
    }
    assert!(response(&replies, 71).get("error").is_some());
}

#[test]
fn kotlin_exact_alias_and_package_uniqueness_do_not_guess() {
    for (case, callee, caller, competitor, expected) in [
        (
            "same package atomic arg",
            "package p\ndata class User(val name:String)\nfun make(n:Int):User=User(\"x\")",
            "package p\nfun f(){val x=make(1);println(x.name)}",
            "package q\ndata class Other(val other:Int)\nfun make(n:Int):Other=Other(n)",
            true,
        ),
        (
            "exact alias",
            "package p\ndata class User(val name:String)\nfun make():User=User(\"x\")",
            "package q\nimport p.make as factory\nfun f(){val x=factory();println(x.name)}",
            "package r\ndata class Other(val other:Int)\nfun make():Other=Other(0)",
            true,
        ),
        (
            "exact same-spelling alias",
            "package p\ndata class User(val name:String)\nfun make():User=User(\"x\")",
            "package q\nimport p.make as make\nfun f(){val x=make();println(x.name)}",
            "package r\nclass Other",
            true,
        ),
        (
            "same-spelling alias caller package collision",
            "package p\ndata class User(val name:String)\nfun make():User=User(\"x\")",
            "package q; import p.make as make\nfun f(){val x=make();println(x.name)}",
            "package q\ndata class Other(val name:String)\nfun make():Other=Other(\"x\")",
            false,
        ),
        (
            "private qualified annotated function omitted",
            "package p\ndata class User(val name:String)\nprivate @kotlin.Deprecated(\"old\") fun make():User=User(\"x\")",
            "package p\nfun f(){val x=make();println(x.name)}",
            "package r\nclass Other",
            false,
        ),
        (
            "private qualified annotated member omitted",
            "package p\nclass User { private @kotlin.Deprecated(\"old\") val name:String=\"x\" }\nfun make():User=User()",
            "package p\nfun f(){val x=make();println(x.name)}",
            "package r\nclass Other",
            false,
        ),
        (
            "private qualified annotated nominal omitted",
            "package p\nprivate @kotlin.Deprecated(\"old\") data class User(val name:String)\nfun make():User=User(\"x\")",
            "package p\nfun f(){val x=make();println(x.name)}",
            "package r\nclass Other",
            false,
        ),
        (
            "public annotated proof deliberately omitted",
            "package p\ndata class User(val name:String)\n@kotlin.Deprecated(\"old\") fun make():User=User(\"x\")",
            "package p\nfun f(){val x=make();println(x.name)}",
            "package r\nclass Other",
            false,
        ),
        (
            "ordinary comments and strings with at markers retain witness",
            "package p\n// @annotation is documentation\ndata class User(val name:String)\nfun make():User=User(\"@x\")",
            "package p\nfun f(){val x=make();println(x.name)}",
            "package r\nclass Other",
            true,
        ),
        (
            "duplicate incomplete formal names omitted",
            "package p\ndata class User(val name:String)\nfun make(n:Int,n:Int):User=User(\"x\")",
            "package p\nfun f(){val x=make(1,2);println(x.name)}",
            "package r\nclass Other",
            false,
        ),
        (
            "competing same package overload",
            "package p\ndata class User(val name:String)\nfun make(n:Int):User=User(\"x\")",
            "package p\nfun f(){val x=make(1);println(x.name)}",
            "package p\ndata class Other(val name:String)\nfun make(s:String):Other=Other(s)",
            false,
        ),
        (
            "alias spelling collision",
            "package p\ndata class User(val name:String)\nfun make():User=User(\"x\")",
            "package q\nimport p.make as factory\nfun f(){val x=factory();println(x.name)}",
            "package q\ndata class Other(val name:String)\nfun factory(n:Int):Other=Other(\"x\")",
            false,
        ),
        (
            "same nominal spelling different package",
            "package p\ndata class User(val name:String)\nfun make():User=User(\"x\")",
            "package p\nfun f(){val x=make();println(x.name)}",
            "package q\ndata class User(val name:String)",
            false,
        ),
        (
            "unqualified other package",
            "package p\ndata class User(val name:String)\nfun make():User=User(\"x\")",
            "package q\nfun f(){val x=make();println(x.name)}",
            "package r\nclass Other",
            false,
        ),
        (
            "unaliased import omitted",
            "package p\ndata class User(val name:String)\nfun make():User=User(\"x\")",
            "package q\nimport p.make\nfun f(){val x=make();println(x.name)}",
            "package r\nclass Other",
            false,
        ),
        (
            "wildcard omitted",
            "package p\ndata class User(val name:String)\nfun make():User=User(\"x\")",
            "package q\nimport p.*\nfun f(){val x=make();println(x.name)}",
            "package r\nclass Other",
            false,
        ),
        (
            "generic return target omitted",
            "package p\ndata class User(val name:String)\nfun <T> make(x:T):User=User(\"x\")",
            "package p\nfun f(){val x=make(1);println(x.name)}",
            "package r\nclass Other",
            false,
        ),
        (
            "explicit private modifier",
            "package p\ndata class User(val name:String)\nprivate\nfun make():User=User(\"x\")",
            "package p\nfun f(){val x=make();println(x.name)}",
            "package r\nclass Other",
            false,
        ),
        (
            "local callable binding shadows foreign",
            "package p\ndata class User(val name:String)\nfun make():User=User(\"x\")",
            "package p\nfun f(){val make:()->User={User(\"local\")};val x=make();println(x.name)}",
            "package r\nclass Other",
            false,
        ),
    ] {
        let w = Workspace::new();
        let a = w.file("A.kt", callee);
        let b = w.file("B.kt", caller);
        // Closed package files still contribute negative uniqueness evidence.
        w.file("C.kt", competitor);
        let pos = position(caller, caller.rfind("name").unwrap() + 2);
        let mut f = w.frames();
        f.push(open(&a, "kotlin", callee));
        f.push(open(&b, "kotlin", caller));
        wait_for_index(&mut f);
        f.push(ask(&b, 10, "definition", &pos));
        f.push(ask(&b, 11, "completion", &pos));
        f.push(ask(&b, 12, "hover", &pos));
        f.push(rename(&b, 13, &pos));
        finish(&mut f);
        let replies = exchange(f);
        if expected {
            assert_eq!(
                result(&replies, 10)[0]["uri"],
                a,
                "{case}: {}",
                result(&replies, 10)
            );
            assert!(
                labels(result(&replies, 11)).contains(&"name"),
                "{case}: {}",
                result(&replies, 11)
            );
            assert!(
                result(&replies, 12)["contents"]["value"]
                    .as_str()
                    .unwrap_or("")
                    .contains("User"),
                "{case}"
            );
        } else {
            assert!(
                empty(result(&replies, 10)),
                "{case}: {}",
                result(&replies, 10)
            );
            assert!(!labels(result(&replies, 11)).contains(&"name"), "{case}");
            assert!(
                result(&replies, 12).is_null(),
                "{case}: {}",
                result(&replies, 12)
            );
        }
        assert!(
            response(&replies, 13).get("error").is_some(),
            "{case}: navigation must not authorize rename"
        );
    }
}
