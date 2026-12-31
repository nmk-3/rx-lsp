//! Modern call-origin navigation through the public LSP transport.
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

fn probe(files: &[(&str, &str, &str)], selected: usize) -> Vec<Value> {
    let mut frames = init();
    let mut point = None;
    for (i, (uri, lang, marked)) in files.iter().enumerate() {
        let at = marked.find('§');
        let text = marked.replace('§', "");
        if i == selected {
            point = Some((uri, position(&text, at.unwrap())));
        }
        frames.push(open(uri, lang, &text));
    }
    let (uri, pos) = point.unwrap();
    for (id, method) in [
        (10, "definition"),
        (11, "completion"),
        (12, "hover"),
        (13, "prepareRename"),
        (14, "typeDefinition"),
    ] {
        frames.push(ask(uri, id, method, &pos));
    }
    frames.push(rename(uri, 15, &pos));
    finish(&mut frames);
    exchange(frames)
}

fn empty_locations(value: &Value) -> bool {
    value.is_null() || value.as_array().is_some_and(Vec::is_empty)
}

fn label_present(value: &Value, name: &str) -> bool {
    value["items"]
        .as_array()
        .is_some_and(|items| items.iter().any(|i| i["label"] == name))
}

fn assert_no_derived_navigation(replies: &[Value], name: &str, case: &str) {
    assert!(
        empty_locations(result(replies, 10)),
        "definition {case}: {}",
        result(replies, 10)
    );
    assert!(
        !label_present(result(replies, 11), name),
        "completion {case}: {}",
        result(replies, 11)
    );
    assert!(
        result(replies, 12).is_null(),
        "hover {case}: {}",
        result(replies, 12)
    );
    assert!(
        result(replies, 13).is_null(),
        "prepareRename {case}: {}",
        result(replies, 13)
    );
    assert!(
        empty_locations(result(replies, 14)),
        "typeDefinition {case}: {}",
        result(replies, 14)
    );
    assert!(
        response(replies, 15).get("error").is_some(),
        "rename {case}: {}",
        response(replies, 15)
    );
}

#[test]
fn actual_local_callable_overrides_unrelated_package_function_for_navigation_only() {
    let a = "package p\ndata class User(val name: String)\nfun identity(x:User):User=x";
    let b="package p\ndata class Other(val name: String, val count: Int)\nfun run(u:User) {\n fun identity(x:User):Other=Other(x.name,1)\n val copy=identity(u)\n println(copy.na§me)\n}";
    let replies = probe(
        &[("file:///A.kt", "kotlin", a), ("file:///B.kt", "kotlin", b)],
        1,
    );
    let def = result(&replies, 10).as_array().unwrap();
    assert_eq!(def.len(), 1, "{def:?}");
    assert_eq!(def[0]["uri"], "file:///B.kt");
    assert_eq!(
        def[0]["range"]["start"],
        position(b, b.find("name:").unwrap())
    );
    let completion = result(&replies, 11);
    let item = completion["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["label"] == "name")
        .unwrap();
    assert_eq!(item["labelDetails"]["description"], "Other");
    assert!(result(&replies, 12)["contents"]["value"]
        .as_str()
        .unwrap()
        .contains("Other"));
    assert!(result(&replies, 13).is_null());
    assert!(response(&replies, 15).get("error").is_some());
    let grouped = b.replace("copy.na§me", "(copy).na§me");
    let grouped_replies = probe(
        &[
            ("file:///A.kt", "kotlin", a),
            ("file:///B.kt", "kotlin", &grouped),
        ],
        1,
    );
    assert_eq!(result(&grouped_replies, 10)[0]["uri"], "file:///B.kt");
    let decl = b
        .replace("copy.na§me", "copy.name")
        .replace("val name:", "val na§me:");
    let decl_replies = probe(
        &[
            ("file:///A.kt", "kotlin", a),
            ("file:///B.kt", "kotlin", &decl),
        ],
        1,
    );
    assert!(
        response(&decl_replies, 15).get("error").is_some(),
        "proven read-only call must still veto declaration rename"
    );
    let copy = b
        .replace("na§me", "name")
        .replace("copy.name", "co§py.name");
    let r = probe(
        &[
            ("file:///A.kt", "kotlin", a),
            ("file:///B.kt", "kotlin", &copy),
        ],
        1,
    );
    let types = result(&r, 14).as_array().unwrap();
    assert_eq!(types.len(), 1, "{types:?}");
    assert_eq!(types[0]["uri"], "file:///B.kt");
    assert_eq!(
        types[0]["range"]["start"],
        position(&copy, copy.find("Other(").unwrap())
    );
}

#[test]
fn swift_local_function_has_exact_nominal_navigation_only() {
    let a = "struct User { let name: String }\nfunc identity(_ x: User) -> User { return x }";
    let b="struct Other { let name: String; let count: Int }\nfunc run(_ u: User) {\n func identity(_ x: User) -> Other { return Other(name:x.name,count:1) }\n let copy=identity(u)\n print(copy.na§me)\n}";
    let replies = probe(
        &[
            ("file:///A.swift", "swift", a),
            ("file:///B.swift", "swift", b),
        ],
        1,
    );
    let def = result(&replies, 10).as_array().unwrap();
    assert_eq!(def.len(), 1, "{def:?}");
    assert_eq!(def[0]["uri"], "file:///B.swift");
    assert_eq!(
        def[0]["range"]["start"],
        position(b, b.find("name:").unwrap())
    );
    assert!(label_present(result(&replies, 11), "name"));
    assert!(result(&replies, 12)["contents"]["value"]
        .as_str()
        .unwrap()
        .contains("Other"));
    assert!(result(&replies, 13).is_null());
    assert!(response(&replies, 15).get("error").is_some());
}

#[test]
fn ambiguous_modern_call_markers_do_not_jump_or_edit() {
    let a="package p\ndata class Detail(val size:Int)\ndata class User(val name:Detail){ fun method():User=this; operator fun get(i:Int):User=this }\nfun identity(x:User):User=x";
    for (case,b,name) in [
        ("foreign same package","package p\nfun run(u:User){ val copy=identity(u); println(copy.na§me) }","name"),
        ("unknown lexical closure","package p\ndata class Other(val name:Detail)\nfun run(u:User){ val identity:(User)->Other={Other(it.name)}; val copy=identity(u); println(copy.na§me) }","name"),
        ("unresolved import alias","package q\nimport p.User\nimport p.identity as make\nfun run(u:User){ val copy=make(u); println(copy.na§me) }","name"),
        ("other package","package q\nfun run(u:Any){ val copy=identity(u); println(copy.na§me) }","name"),
        ("local overload","package p\ndata class Other(val name:Detail)\nfun run(u:User){ fun identity(x:User):User=x; fun identity(x:Other):Other=x; val copy=identity(u); println(copy.na§me) }","name"),
        ("untyped local","package p\nfun run(u:User){ fun identity(x:User)=x; val copy=identity(u); println(copy.na§me) }","name"),
        ("generic local","package p\nfun run(u:User){ fun <T> identity(x:T):T=x; val copy=identity(u); println(copy.na§me) }","name"),
        ("nullable result","package p\nfun run(u:User){ fun identity(x:User):User?=x; val copy=identity(u); println(copy?.na§me) }","name"),
        ("single grouping","package p\nfun run(u:User){ val copy=identity(u); println((copy).na§me) }","name"),
        ("postfix grouping","package p\nfun run(u:User){ val copy=identity(u); println(copy!!.na§me) }","name"),
        ("chained member","package p\nfun run(u:User){ val copy=identity(u); println(copy.name.si§ze) }","size"),
        ("chained call","package p\nfun run(u:User){ val copy=identity(u); println(copy.method().na§me) }","name"),
        ("grouped chain","package p\nfun run(u:User){ val copy=identity(u); println((copy.name).si§ze) }","size"),
        ("index chain","package p\nfun run(u:User){ val copy=identity(u); println(copy[0].na§me) }","name"),
    ] {
        let replies=probe(&[("file:///A.kt","kotlin",a),("file:///B.kt","kotlin",b)],1);
        assert_no_derived_navigation(&replies,name,case);
    }
    let a = "struct User { let name:String }\nfunc identity(_ x:User)->User { return x }";
    let b = "func run(_ u:User){ let copy=identity(u); print((copy).na§me) }";
    let replies = probe(
        &[
            ("file:///A.swift", "swift", a),
            ("file:///B.swift", "swift", b),
        ],
        1,
    );
    assert_no_derived_navigation(&replies, "name", "foreign Swift");
}

#[test]
fn declared_side_rename_cannot_skip_unproven_modern_receiver() {
    // No workspace root here: same-file top-level overload completeness is
    // not proven. The unresolved member must still stop a declaration edit.
    let blocked="data class User(val na§me:String)\nfun identity(x:User):User=x\nfun run(u:User){ val copy=identity(u); println(copy.name) }";
    let replies = probe(&[("file:///rename.kt", "kotlin", blocked)], 0);
    assert!(
        response(&replies, 15).get("error").is_some(),
        "partial declaration rename: {}",
        response(&replies, 15)
    );

    // The same ordinary explicit nonmarker annotation remains editable.
    let ordinary="data class User(val na§me:String)\nfun identity(x:User):User=x\nfun run(u:User){ val copy:User=u; println(copy.name) }";
    let replies = probe(&[("file:///rename.kt", "kotlin", ordinary)], 0);
    let edits = result(&replies, 15)["changes"]["file:///rename.kt"]
        .as_array()
        .unwrap_or_else(|| panic!("ordinary rename regressed: {}", response(&replies, 15)));
    assert_eq!(edits.len(), 2);

    let named="class User { fun use(va§lue:Int){ println(value) } }\nfun identity(x:User):User=x\nfun run(u:User){ val copy=identity(u); copy.use(value=1) }";
    let replies = probe(&[("file:///named.kt", "kotlin", named)], 0);
    assert!(
        response(&replies, 15).get("error").is_some(),
        "unproven derived named argument must veto parameter rename"
    );
}

/// Use the same supported temporary-workspace entry point as other protocol
/// fixtures. Only this new fixture directory is created and removed.
#[test]
fn kotlin_same_source_top_level_proof_checks_package_overloads() {
    use std::{
        fs,
        path::{Path, PathBuf},
    };
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "modern-call-origin-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    assert!(!root.exists());
    fs::create_dir_all(&root).unwrap();
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(root.clone());
    let uri = |p: &Path| {
        let path = p.to_str().unwrap().replace('\\', "/");
        let encoded = path
            .bytes()
            .map(|b| {
                if b.is_ascii_alphanumeric() || matches!(b, b'/' | b':' | b'-' | b'_' | b'.' | b'~')
                {
                    (b as char).to_string()
                } else {
                    format!("%{b:02X}")
                }
            })
            .collect::<String>();
        format!("file:///{}", encoded.trim_start_matches('/'))
    };
    let marked="package p\ndata class User(val name:String)\nfun make(x:User):User=x\nfun main(u:User){val copy=make(u); println(copy.na§me)}";
    let text = marked.replace('§', "");
    let point = position(&text, marked.find('§').unwrap());
    let first = root.join("A.kt");
    let second = root.join("B.kt");
    fs::write(&first, &text).unwrap();
    let first_uri = uri(&first);
    for (package, expected) in [("q", true), ("p", false)] {
        let other = format!(
            "package {package}\ndata class Other(val name:String)\nfun make(x:Other):Other=x"
        );
        fs::write(&second, &other).unwrap();
        let mut frames = init();
        frames[0]["params"]["rootUri"] = uri(&root).into();
        frames.push(open(&first_uri, "kotlin", &text));
        frames.push(
            json!({"jsonrpc":"2.0","id":8,"method":"workspace/symbol","params":{"query":"make"}}),
        );
        frames.push(ask(&first_uri, 10, "definition", &point));
        frames.push(ask(&first_uri, 11, "completion", &point));
        frames.push(ask(&first_uri, 12, "hover", &point));
        finish(&mut frames);
        let replies = exchange(frames);
        if expected {
            assert_eq!(
                result(&replies, 10)[0]["uri"],
                first_uri,
                "{package}: {}",
                result(&replies, 10)
            );
            assert!(label_present(result(&replies, 11), "name"));
        } else {
            assert!(
                empty_locations(result(&replies, 10)),
                "{package}: {}",
                result(&replies, 10)
            );
            assert!(!label_present(result(&replies, 11), "name"));
        }
    }
}
