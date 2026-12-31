//! Ordinary PHP 8 late-static return provenance via the public LSP transport.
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

const URI: &str = "file:///php_late_static.php";

fn probe(src: &str, point: usize, declaration: Option<usize>) -> Vec<Value> {
    let mut frames = init();
    frames.push(open(URI, "php", src));
    let pos = position(src, point);
    for (id, method) in [
        (10, "definition"),
        (11, "completion"),
        (12, "hover"),
        (13, "prepareRename"),
    ] {
        frames.push(ask(URI, id, method, &pos));
    }
    frames.push(rename(URI, 14, &pos));
    if let Some(decl) = declaration {
        frames.push(rename(URI, 15, &position(src, decl)));
    }
    finish(&mut frames);
    exchange(frames)
}

fn labels(r: &Value) -> Vec<&str> {
    r["items"].as_array().map_or_else(Vec::new, |v| {
        v.iter().filter_map(|i| i["label"].as_str()).collect()
    })
}

fn expect_definition(src: &str, replies: &[Value], at: usize) {
    let d = result(replies, 10).as_array().unwrap();
    assert_eq!(d.len(), 1, "{src}: {d:?}");
    assert_eq!(d[0]["uri"], URI);
    assert_eq!(d[0]["range"]["start"], position(src, at), "{src}");
}

#[test]
fn php_called_class_and_relative_self_are_distinguished() {
    let base="class Base { static function make(): static {return new static;} function name() {} function baseOnly() {} }";
    let child = "final class Child extends Base { function name() {} function childOnly() {} }";
    for tail in [
        "Child::make()->name();",
        "(Child::make())->name();",
        "$v=Child::make(); $v->name();",
    ] {
        let src = format!("<?php\n{base}\n{child}\n{tail}");
        let target = src.rfind("function name").unwrap() + "function ".len();
        let point = src.rfind("name()").unwrap() + 2;
        let replies = probe(&src, point, None);
        expect_definition(&src, &replies, target);
        assert!(labels(result(&replies, 11)).contains(&"name"));
        let doc = result(&replies, 12)["contents"]["value"].as_str().unwrap();
        assert!(doc.contains("Child") && doc.contains("名前変更"));
        assert!(result(&replies, 13).is_null());
        assert!(response(&replies, 14).get("error").is_some());
    }
    let src = format!("<?php\n{base}\n{child}\nChild::make()->childOnly();");
    let target = src.find("function childOnly").unwrap() + "function ".len();
    let point = src.rfind("childOnly()").unwrap() + 2;
    let replies = probe(&src, point, Some(target));
    expect_definition(&src, &replies, target);
    assert!(response(&replies, 14).get("error").is_some());
    assert!(
        response(&replies, 15).get("error").is_some(),
        "declaration-side partial rename"
    );
    // A non-final class's own ordinary call retains its declared static
    // type as read-only information, not a runtime override guarantee.
    let src = format!("<?php\n{base}\nBase::make()->name();");
    let target = src.find("function name").unwrap() + "function ".len();
    let replies = probe(&src, src.rfind("name()").unwrap() + 2, None);
    expect_definition(&src, &replies, target);
    assert!(response(&replies, 14).get("error").is_some());

    // self remains the declaring class even for a final subclass call.
    // An unrelated same-spelling static factory must not suppress the
    // ordinary grouped nominal-return path for another known class.
    let src = format!(
        "<?php
{base}
class Other {{static function make(): Other {{return new Other;}} function onlyOther(){{}}}}
(Other::make())->onlyOther();"
    );
    let target = src.find("function onlyOther").unwrap() + "function ".len();
    let replies = probe(&src, src.rfind("onlyOther()").unwrap() + 2, None);
    expect_definition(&src, &replies, target);
    let ordinary = base.replace(": static {return new static;}", ": self {return new self;}");
    for tail in ["Child::make()->name();", "$v=Child::make(); $v->name();"] {
        let src = format!("<?php\n{ordinary}\n{child}\n{tail}");
        let target = src.find("function name").unwrap() + "function ".len();
        let replies = probe(&src, src.rfind("name()").unwrap() + 2, None);
        expect_definition(&src, &replies, target);
        assert!(result(&replies, 12)["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("Base"));
    }
}

#[test]
fn unproved_php_relative_static_never_falls_back_to_names() {
    let base =
        "class Base { static function make(): static {return new static;} function name() {} }";
    let child = "final class Child extends Base { function name() {} function childOnly(){} }";
    for (label,base,child,tail) in [
        ("nonfinal inherited",base, "class Child extends Base {function name(){}}", "Child::make()->name();"),
        ("unproven later use",base,child,"$v=Child::make(); echo 1; $v->name();"),
        ("conditional first assignment",base,child,"if ($cond) $v=Child::make(); $v->name();"),
        ("alternative conditional assignment",base,child,"if ($cond): echo 1; $v=Child::make(); $v->name(); endif;"),
        ("conditional block",base,child,"if ($cond) { $v=Child::make(); $v->name(); }"),
        ("conditional previous value",base,child,"$v=new Base(); if ($cond) $v=Child::make(); $v->name();"),
        ("prior extraction",base,child,"extract([]); $v=Child::make(); $v->name();"),
        ("nontrivial grouping",base,child,"($cond ? Child::make() : new Base())->name();"),
        ("dynamic grouped class",base,child,"$kind=Child::class; ($kind::make())->name();"),
        ("copied binding",base,child,"$v=Child::make(); $copy=$v; $copy->name();"),
        ("dynamic class",base,child,"$kind=Child::class; $kind::make()->name();"),
        ("dynamic assigned class",base,child,"$kind=Child::class; $v=$kind::make(); $v->name();"),
        ("ambiguous edited declaration",base,"final class Child extends Base {function name(){}} final class Child extends Base {function name(){}}","Child::make()->name();"),
        ("composite return","class Base {static function make(): ?static {return new static;} function name(){}}",child,"Child::make()->name();"),
        ("indirect inherited","class Grand {static function make(): static {return new static;} function name(){}} class Base extends Grand {}",child,"Child::make()->name();"),
        ("traits",base,"trait T {function other(){}} final class Child extends Base {use T; function name(){}}","Child::make()->name();"),
    ] {
        let src=format!("<?php\n{base}\n{child}\n{tail}");
        let point=src.rfind("name()").unwrap()+2;
        let replies=probe(&src,point,None);
        let def=result(&replies,10);
        assert!(def.is_null() || def.as_array().is_some_and(Vec::is_empty),"{label}: {def}");
        assert!(!labels(result(&replies,11)).contains(&"name"),"{label}");
        assert!(result(&replies,12).is_null(),"{label}: {}",result(&replies,12));
        assert!(result(&replies,13).is_null(),"{label}");
        assert!(response(&replies,14).get("error").is_some(),"{label}");
    }
}

#[test]
fn php_case_variant_use_cannot_be_silently_omitted_from_rename() {
    let base = "class Base {static function make(): static {return new static;}}";
    for (decl, usage) in [("childOnly", "CHILDONLY"), ("ChildOnly", "childonly")] {
        let src=format!("<?php\n{base}\nfinal class Child extends Base {{function {decl}(){{}}}}\nChild::make()->{usage}();");
        let point = src.rfind(usage).unwrap();
        let declaration = src.find(decl).unwrap();
        let replies = probe(&src, point, Some(declaration));
        // No case-insensitive resolver expansion is authorized by this patch;
        // the variant can be omitted from navigation, but never silently
        // omitted from an edit initiated at its declaration.
        assert!(response(&replies, 14).get("error").is_some());
        assert!(
            response(&replies, 15)["error"]["message"]
                .as_str()
                .unwrap_or("")
                .contains("全体を確認できない"),
            "{src}: {}",
            response(&replies, 15)
        );
    }
    let ordinary = "<?php class C {function exactMethod(){} function f(){ $this->exactMethod(); }}";
    let at = ordinary.find("exactMethod").unwrap();
    let replies = probe(ordinary, at, None);
    let edits = result(&replies, 14)["changes"][URI].as_array().unwrap();
    assert_eq!(
        edits.len(),
        2,
        "ordinary exact-case rename remains available"
    );
    // PHP variables, unlike methods, remain genuinely case-sensitive.
    let src = "<?php function f() { $item=1; $ITEM=2; return $item+$ITEM; }";
    let at = src.find("$item").unwrap() + 1;
    let replies = probe(src, at, None);
    let changed = &result(&replies, 14)["changes"][URI];
    assert_eq!(changed.as_array().unwrap().len(), 2);
    assert_eq!(changed[0]["range"]["start"], position(src, at));
    assert_eq!(
        changed[1]["range"]["start"],
        position(src, src.rfind("$item").unwrap() + 1)
    );
}

#[test]
fn closed_php_case_variant_calls_also_veto_declaration_rename() {
    use std::{
        fs,
        path::{Path, PathBuf},
        sync::atomic::{AtomicU64, Ordering},
    };
    static NEXT: AtomicU64 = AtomicU64::new(0);
    struct Root(PathBuf);
    impl Drop for Root {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn uri(p: &Path) -> String {
        let s = p.to_str().unwrap().replace('\\', "/");
        let encoded = s
            .bytes()
            .map(|b| {
                if b.is_ascii_alphanumeric() || b"/:._~-".contains(&b) {
                    (b as char).to_string()
                } else {
                    format!("%{b:02X}")
                }
            })
            .collect::<String>();
        format!("file:///{}", encoded.trim_start_matches('/'))
    }
    let parent = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    fs::create_dir_all(&parent).unwrap();
    let root = loop {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = parent.join(format!("php-static-rename-{}-{n}", std::process::id()));
        match fs::create_dir(&path) {
            Ok(()) => break Root(path),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => panic!("{e}"),
        }
    };
    let src="<?php class Base {static function make(): static {return new static;}} final class Child extends Base { function childOnly(){} }";
    let file = root.0.join("A.php");
    fs::write(&file, src).unwrap();
    fs::write(root.0.join("B.php"), "<?php Child::make()->CHILDONLY();").unwrap();
    let a = uri(&file);
    let mut frames = init();
    frames[0]["params"]["rootUri"] = uri(&root.0).into();
    frames.push(open(&a, "php", src));
    frames.push(
        json!({"jsonrpc":"2.0","id":8,"method":"workspace/symbol","params":{"query":"Child"}}),
    );
    frames.push(rename(
        &a,
        15,
        &position(src, src.find("childOnly").unwrap()),
    ));
    finish(&mut frames);
    let replies = exchange(frames);
    assert!(
        response(&replies, 15)["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("全体を確認できない"),
        "case-folded closed-file use must not be omitted: {}",
        response(&replies, 15)
    );
}
