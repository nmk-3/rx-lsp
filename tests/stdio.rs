use serde_json::{json, Value};
use std::io::{BufRead, Read, Write};
use std::process::{Command, Stdio};

fn exchange(messages: &[Value]) -> Vec<Value> {
    exchange_with(&["--stdio"], messages)
}

fn exchange_with(args: &[&str], messages: &[Value]) -> Vec<Value> {
    let mut server = Command::new(env!("CARGO_BIN_EXE_rx-lsp"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = server.stdin.take().unwrap();
    // Drain stdout while sending frames so neither pipe can block the other.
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

    let mut frames = output.stdout.as_slice();
    let mut replies = Vec::new();
    while !frames.is_empty() {
        let mut length = None;
        loop {
            let mut header = String::new();
            assert_ne!(frames.read_line(&mut header).unwrap(), 0);
            if header == "\r\n" {
                break;
            }
            let (name, value) = header.split_once(':').unwrap();
            if name.eq_ignore_ascii_case("content-length") {
                length = Some(value.trim().parse::<usize>().unwrap());
            }
        }
        let mut body = vec![0; length.unwrap()];
        frames.read_exact(&mut body).unwrap();
        let message: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(message["jsonrpc"], "2.0");
        replies.push(message);
    }
    replies
}

#[test]
fn diagnostics_and_hover_follow_document_lifecycle() {
    let uri = "file:///sample.js";
    let prefix = "const emoji = '🌱'; const x = /";
    let column = prefix.encode_utf16().count();
    let hover = |id, character| {
        json!({
            "jsonrpc":"2.0", "id":id, "method":"textDocument/hover",
            "params":{"textDocument":{"uri":uri},"position":{"line":1,"character":character}}
        })
    };

    let replies = exchange(&[
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"processId":null,"rootUri":null,"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
            "textDocument":{"uri":uri,"languageId":"javascript","version":1,"text":format!("// 植物\r\n{prefix}(/;")}
        }}),
        json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
            "textDocument":{"uri":uri,"version":2},"contentChanges":[{"text":format!("// 植物\r\n{prefix}\\d+/g;")}]
        }}),
        hover(2, column),
        hover(3, 0),
        json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":uri}}}),
        hover(4, column),
        json!({"jsonrpc":"2.0","id":5,"method":"shutdown","params":null}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);

    let result = |id: u64| {
        let response = replies.iter().find(|m| m["id"] == id).unwrap();
        response
            .get("result")
            .unwrap_or_else(|| panic!("request failed: {response}"))
    };
    assert_eq!(result(1)["capabilities"]["hoverProvider"], true);
    let diagnostics: Vec<_> = replies
        .iter()
        .filter(|m| m["method"] == "textDocument/publishDiagnostics")
        .map(|m| {
            assert_eq!(m["params"]["uri"], uri);
            &m["params"]["diagnostics"]
        })
        .collect();
    assert_eq!(diagnostics.len(), 3);
    assert_eq!(diagnostics[0].as_array().unwrap().len(), 1);
    assert_eq!(
        diagnostics[0][0]["range"],
        json!({
            "start":{"line":1,"character":column},
            "end":{"line":1,"character":column+1}
        })
    );
    assert_eq!(diagnostics[1], &json!([]));
    assert_eq!(diagnostics[2], &json!([]));
    assert!(!result(2)["contents"].is_null());
    assert!(result(3).is_null());
    assert!(result(4).is_null());
    assert!(result(5).is_null());
}

#[test]
fn diagnostics_across_languages() {
    let samples = [
        ("typescript", "const r = /[abc/;"),
        ("python", r#"re.search(r"(?<id>.)", text)"#),
        ("rust", r#"Regex::new(r"(?=a)")"#),
        ("java", r#"Pattern.compile("[z-a]")"#),
        ("go", "regexp.MustCompile(`(?=a)`)"),
        ("regex", "a{5,1}"),
    ];
    let mut frames = vec![
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
    ];
    for (lang, text) in samples {
        frames.push(json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
            "textDocument":{"uri":format!("file:///{lang}"),"languageId":lang,"version":1,"text":text}
        }}));
    }
    frames.push(json!({"jsonrpc":"2.0","id":2,"method":"shutdown"}));
    frames.push(json!({"jsonrpc":"2.0","method":"exit"}));
    let replies = exchange(&frames);
    for (lang, _) in samples {
        let diag = replies
            .iter()
            .find(|m| m["params"]["uri"] == format!("file:///{lang}"))
            .unwrap();
        assert_eq!(
            diag["params"]["diagnostics"].as_array().unwrap().len(),
            1,
            "{lang}"
        );
    }
}

#[test]
fn applies_incremental_edits_in_order_and_rejects_stale_versions() {
    let uri = "file:///edit.js";
    let prefix = "const e = '🌱'; const r = /";
    let col = prefix.encode_utf16().count();
    let edit = |start: usize, end: usize, text: &str| {
        json!({
            "range":{"start":{"line":0,"character":start},"end":{"line":0,"character":end}},
            "text":text
        })
    };
    let change = |version, changes: Vec<Value>| {
        json!({
            "jsonrpc":"2.0","method":"textDocument/didChange","params":{
                "textDocument":{"uri":uri,"version":version},"contentChanges":changes
            }
        })
    };
    let replies = exchange(&[
        json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
            "textDocument":{"uri":uri,"languageId":"javascript","version":1,"text":format!("{prefix}x/;")}
        }}),
        change(
            3,
            vec![edit(col, col + 1, "(abc"), edit(col + 4, col + 4, ")")],
        ),
        change(2, vec![json!({"text":"gone"})]),
        change(3, vec![json!({"text":"gone"})]),
        change(4, vec![edit(col + 4, col + 5, "")]),
        json!({"jsonrpc":"2.0","id":1,"method":"shutdown"}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let caps = &replies[0]["result"]["capabilities"];
    assert_eq!(caps["textDocumentSync"]["change"], 2);
    assert_eq!(caps["positionEncoding"], "utf-16");
    assert_eq!(replies.len(), 5);
    for (reply, version) in replies[1..4].iter().zip([1, 3, 4]) {
        assert_eq!(reply["params"]["version"], version);
    }
    assert_eq!(replies[2]["params"]["diagnostics"], json!([]));
    assert_eq!(
        replies[3]["params"]["diagnostics"][0]["range"]["start"]["character"],
        col
    );
}

#[test]
fn lifecycle_errors_and_unknown_languages() {
    let replies = exchange(&[
        json!({"jsonrpc":"2.0","id":"early","method":"shutdown"}),
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}}),
        json!({"jsonrpc":"2.0","id":2,"method":"initialize","params":{}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","method":"unknown"}),
        json!({"jsonrpc":"2.0","id":3,"method":"unknown"}),
        json!({"jsonrpc":"2.0","id":4,"method":"textDocument/hover","params":{}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
            "textDocument":{"uri":"file:///example.txt","languageId":"plaintext","text":"(","version":2}
        }}),
        json!({"jsonrpc":"2.0","id":5,"method":"shutdown"}),
        json!({"jsonrpc":"2.0","id":6,"method":"unknown"}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    assert_eq!(replies.len(), 8);
    assert_eq!(replies[0]["id"], "early");
    assert_eq!(replies[0]["error"]["code"], -32002);
    assert_eq!(replies[2]["error"]["code"], -32600);
    assert_eq!(replies[3]["error"]["code"], -32601);
    assert_eq!(replies[4]["error"]["code"], -32602);
    assert_eq!(replies[5]["params"]["diagnostics"], json!([]));
    assert_eq!(replies[7]["error"]["code"], -32600);
}

#[test]
fn cli_flags_and_early_exit() {
    for arg in ["--help", "--version"] {
        let out = Command::new(env!("CARGO_BIN_EXE_rx-lsp"))
            .arg(arg)
            .output()
            .unwrap();
        assert!(out.status.success());
        assert!(out.stdout.starts_with(b"rx-lsp"));
    }
    let mut child = Command::new(env!("CARGO_BIN_EXE_rx-lsp"))
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let exit = r#"{"jsonrpc":"2.0","method":"exit"}"#;
    write!(
        child.stdin.take().unwrap(),
        "Content-Length: {}\r\n\r\n{}",
        exit.len(),
        exit
    )
    .unwrap();
    assert_eq!(child.wait().unwrap().code(), Some(1));
}

#[test]
fn editor_registration_covers_the_18_formats_and_aliases() {
    let config: Value = serde_json::from_str(include_str!("../editors/rx-lsp.json")).unwrap();
    let samples: Value = serde_json::from_str(include_str!("languages.json")).unwrap();
    let ids = config["languages"].as_array().unwrap();
    let aliases = config["aliases"].as_object().unwrap();
    assert_eq!(ids.len(), 18);
    assert_eq!(samples.as_object().unwrap().len(), ids.len());
    let mut supported = std::collections::BTreeMap::new();
    for id in ids {
        let id = id.as_str().unwrap();
        assert!(supported.insert(id, id).is_none());
    }
    for (alias, id) in aliases {
        supported.insert(alias, id.as_str().unwrap());
    }
    let mut frames = vec![
        json!({"jsonrpc":"2.0","id":"start","method":"initialize","params":{"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
    ];
    for (&id, &lang) in &supported {
        let uri = format!("file:///examples/{id}");
        let input = samples[lang][0].as_str().unwrap();
        let col = input.rfind('(').unwrap();
        frames.extend([
            json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
                "textDocument":{"uri":uri,"languageId":id,"text":input,"version":1}
            }}),
            json!({"jsonrpc":"2.0","id":id,"method":"textDocument/hover","params":{
                "textDocument":{"uri":uri},"position":{"line":0,"character":col}
            }}),
            json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
                "textDocument":{"uri":uri,"version":2},"contentChanges":[{"text":samples[lang][1]}]
            }}),
            json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":uri}}}),
        ]);
    }
    frames.push(json!({"jsonrpc":"2.0","method":"shutdown","id":"stop"}));
    frames.push(json!({"jsonrpc":"2.0","method":"exit"}));
    let replies = exchange(&frames);
    assert_eq!(replies.len(), supported.len() * 4 + 2);
    for ((id, lang), messages) in supported.into_iter().zip(replies[1..].as_chunks::<4>().0) {
        let errors = messages[0]["params"]["diagnostics"].as_array().unwrap();
        assert_eq!(errors.len(), 1, "{id} on {}", samples[lang][0]);
        assert_eq!(
            errors[0]["range"]["start"]["character"],
            samples[lang][0].as_str().unwrap().rfind('(').unwrap(),
            "{id}"
        );
        assert_eq!(messages[1]["id"], id);
        assert!(
            messages[1]["result"]["contents"]["value"].is_string(),
            "{id}"
        );
        for message in &messages[2..] {
            assert_eq!(
                message["params"]["diagnostics"],
                json!([]),
                "{id} {message}"
            );
        }
    }
}

fn file_uri(path: &std::path::Path) -> String {
    let path = path.to_str().unwrap().replace('\\', "/");
    format!("file:///{}", path.trim_start_matches('/'))
}

#[test]
fn code_features_span_the_workspace() {
    let root = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("workspace");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("util")).unwrap();
    std::fs::create_dir_all(root.join("node_modules/util")).unwrap();
    let library =
        "package util\n\n// Area of a square.\nfunc Area(side int) int { return side * side }\n";
    std::fs::write(root.join("util/area.go"), library).unwrap();
    std::fs::write(root.join("node_modules/util/area.go"), library).unwrap();
    let text = "package main\nimport \"m/util\"\nfunc main() { util.Area(3) }\n";
    let (main, area) = (
        file_uri(&root.join("main.go")),
        file_uri(&root.join("util/area.go")),
    );
    let ask = |id: &str, method: &str, extra: Value| {
        let mut params = json!({
            "textDocument":{"uri":main},"position":{"line":2,"character":20}
        });
        for (k, v) in extra.as_object().unwrap() {
            params[k] = v.clone();
        }
        json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
    };
    let open = json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
        "textDocument":{"uri":main,"languageId":"go","version":1,"text":text}
    }});
    let start = json!({"jsonrpc":"2.0","id":"init","method":"initialize","params":{
        "rootUri":file_uri(&root),"capabilities":{}
    }});
    let end = [
        json!({"jsonrpc":"2.0","id":"end","method":"shutdown"}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ];
    let mut frames = vec![
        start.clone(),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        open.clone(),
        ask("definition", "textDocument/definition", json!({})),
        ask(
            "references",
            "textDocument/references",
            json!({"context":{"includeDeclaration":true}}),
        ),
        ask("rename", "textDocument/rename", json!({"newName":"Square"})),
        ask("hover", "textDocument/hover", json!({})),
        ask("symbols", "workspace/symbol", json!({"query":"area"})),
        ask("none", "textDocument/rangeFormatting", json!({})),
        json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
            "textDocument":{"uri":main,"version":2},"contentChanges":[{"text":"package main\nfunc main() {"}]
        }}),
    ];
    frames.extend(end.clone());
    let replies = exchange(&frames);
    let reply = |id: &str| replies.iter().find(|m| m["id"] == id).unwrap();
    let capabilities = &reply("init")["result"]["capabilities"];
    assert_eq!(capabilities["definitionProvider"], true);
    let definition = reply("definition")["result"].as_array().unwrap();
    assert_eq!(definition.len(), 1, "{definition:?}");
    assert_eq!(
        definition[0]["range"]["start"],
        json!({"line":3,"character":5})
    );
    assert_eq!(reply("references")["result"].as_array().unwrap().len(), 2);
    let changes = reply("rename")["result"]["changes"].as_object().unwrap();
    assert_eq!(changes.len(), 2, "{changes:?}");
    assert_eq!(changes[&main][0]["newText"], "Square");
    let hover = reply("hover")["result"]["contents"]["value"]
        .as_str()
        .unwrap();
    assert!(hover.contains("func Area(side int) int"), "{hover}");
    assert!(hover.contains("Area of a square."), "{hover}");
    assert_eq!(reply("symbols")["result"].as_array().unwrap().len(), 1);
    assert_eq!(capabilities["documentRangeFormattingProvider"], true);
    // Range formatting is now advertised. A missing document/range is
    // invalid parameters, rather than a method that does not exist.
    assert_eq!(reply("none")["error"]["code"], -32602);
    let last = replies
        .iter()
        .rfind(|m| m["method"] == "textDocument/publishDiagnostics")
        .unwrap();
    assert_eq!(last["params"]["diagnostics"].as_array().unwrap().len(), 1);
    assert!(area.ends_with("/util/area.go"));

    // Next to another server, only regular expressions are our business.
    let mut frames = vec![
        start,
        open,
        ask("definition", "textDocument/definition", json!({})),
    ];
    frames.extend(end);
    let replies = exchange_with(&["--regex-only"], &frames);
    assert!(replies[0]["result"]["capabilities"]["definitionProvider"].is_null());
    let definition = replies.iter().find(|m| m["id"] == "definition").unwrap();
    assert_eq!(definition["error"]["code"], -32601);
}

#[test]
fn code_navigation_uses_native_parsers_for_all_languages() {
    // Actual stdio, not a direct invocation of the parser. Marks identify the
    // declaration and cursor before their removal, in UTF-16 coordinates.
    let cases = [
        (
            "rust",
            "rs",
            "fn main() { let ¤value = 1; let _ = §value; }",
        ),
        (
            "python",
            "py",
            "def f():\n    ¤value = 1\n    return §value\n",
        ),
        (
            "javascript",
            "js",
            "function f() { const ¤value = 1; return §value; }",
        ),
        (
            "typescript",
            "ts",
            "function f(): number { const ¤value: number = 1; return §value; }",
        ),
        ("c", "c", "int f(void) { int ¤value = 1; return §value; }"),
        ("cpp", "cpp", "int f() { int ¤value = 1; return §value; }"),
        (
            "go",
            "go",
            "package x\nfunc f() int { ¤value := 1; return §value }",
        ),
        (
            "java",
            "java",
            "class C { int f() { int ¤$value = 1; int value = 2; return §$value; } }",
        ),
        (
            "csharp",
            "cs",
            "class C { int F() { int ¤value = 1; return §value; } }",
        ),
        (
            "php",
            "php",
            "<?php function f() { $¤value = 1; return $§value; }",
        ),
        ("ruby", "rb", "def f\n  ¤value = 1\n  §value\nend\n"),
        (
            "swift",
            "swift",
            "func f() -> Int { let ¤value = 1; return §value }",
        ),
        (
            "kotlin",
            "kt",
            "fun f(): Int { val ¤value = 1; return §value }",
        ),
        ("bash", "sh", "f() { local ¤value=1; echo \"$§value\"; }"),
        (
            "lua",
            "lua",
            "local function f()\n local ¤value = 1\n return §value\nend",
        ),
        (
            "html",
            "html",
            "<div id=\"main\"></div><script>const ¤value = 1; §value</script>",
        ),
        (
            "css",
            "css",
            ":root { ¤--value: 1; } .x { width: var(§--value); }",
        ),
        ("json", "json", "{\"value\": 1, \"nested\": {\"key\": 2}}"),
    ];
    for (lang, ext, marked) in cases {
        let mut text = String::new();
        let mut expected = None;
        let mut cursor = None;
        for c in marked.chars() {
            let point = || {
                let line = text.matches('\n').count();
                let column = text
                    .rsplit('\n')
                    .next()
                    .unwrap_or("")
                    .encode_utf16()
                    .count();
                json!({"line":line,"character":column})
            };
            match c {
                '¤' => expected = Some(point()),
                '§' => cursor = Some(point()),
                _ => text.push(c),
            }
        }
        let uri = format!("file:///rx-lsp-stdio-native-{lang}.{ext}");
        let mut frames = vec![
            json!({"jsonrpc":"2.0","id":"init","method":"initialize","params":{"capabilities":{}}}),
            json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
            json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
                "textDocument":{"uri":uri,"languageId":lang,"version":1,"text":text}
            }}),
            json!({"jsonrpc":"2.0","id":"outline","method":"textDocument/documentSymbol","params":{"textDocument":{"uri":uri}}}),
        ];
        if let Some(point) = cursor.as_ref() {
            for (id, method) in [
                ("def", "definition"),
                ("refs", "references"),
                ("hover", "hover"),
            ] {
                frames.push(json!({"jsonrpc":"2.0","id":id,"method":format!("textDocument/{method}"),"params":{"textDocument":{"uri":uri},"position":point,"context":{"includeDeclaration":true}}}));
            }
            let new = match lang {
                "java" => "$other",
                "css" => "--other",
                _ => "other",
            };
            frames.push(json!({"jsonrpc":"2.0","id":"rename","method":"textDocument/rename","params":{"textDocument":{"uri":uri},"position":point,"newName":new}}));
        }
        frames.push(json!({"jsonrpc":"2.0","id":"end","method":"shutdown"}));
        frames.push(json!({"jsonrpc":"2.0","method":"exit"}));
        let replies = exchange(&frames);
        let reply = |id: &str| replies.iter().find(|m| m["id"] == id).unwrap();
        assert!(
            reply("outline")["result"]
                .as_array()
                .is_some_and(|v| !v.is_empty()),
            "{lang}: {}",
            reply("outline")
        );
        let diag = replies
            .iter()
            .find(|m| m["method"] == "textDocument/publishDiagnostics")
            .unwrap();
        assert_eq!(diag["params"]["diagnostics"], json!([]), "{lang}: {diag}");
        if let Some(expected) = expected {
            let def = reply("def");
            assert!(
                def["result"].as_array().is_some_and(|v| v
                    .iter()
                    .any(|d| d["uri"] == uri && d["range"]["start"] == expected)),
                "{lang}: {def}; expected {expected}"
            );
            let refs = reply("refs");
            assert!(
                refs["result"].as_array().is_some_and(|v| v.len() >= 2),
                "{lang}: {refs}"
            );
            assert!(
                !reply("hover")["result"].is_null(),
                "{lang}: {}",
                reply("hover")
            );
            let rename = reply("rename");
            assert!(
                rename["result"]["changes"][&uri]
                    .as_array()
                    .is_some_and(|v| v.len() >= 2),
                "{lang}: {rename}"
            );
        }
    }
}

#[test]
fn html_fragment_definitions_are_scoped_and_unambiguous() {
    let root = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("html-anchors");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("sub")).unwrap();
    std::fs::create_dir_all(root.join("other")).unwrap();
    let page = root.join("index.html");
    let target = root.join("sub/next page.html");
    let other = root.join("other/next page.html");
    let target_text = "<h1 id=\"top\">Next</h1><p id=\"日本\">日本</p>";
    std::fs::write(&target, target_text).unwrap();
    std::fs::write(&other, "<h1 id=\"top\">Other</h1>").unwrap();
    let uri = file_uri(&page);
    let target_uri = file_uri(&target).replace(' ', "%20");
    let text = "<style>top {color:red} #top {color:blue}</style>\n<h1 id=\"top\">This</h1>\n<p id=\"日本\">Japanese heading</p>\n<p id=\"dupe\"></p><p id=\"dupe\"></p>\n<a href=\"#top\">Local</a>\n<a href=\"#%E6%97%A5%E6%9C%AC\">Encoded</a>\n<a href=\"sub/next%20page.html#top\">Next</a>\n<a href=\"sub/next%20page.html#%E6%97%A5%E6%9C%AC\">Next encoded</a>\n<a href=\"#dupe\">Duplicate</a>\n<a href=\"#missing\">Missing</a>\n<a href=\"#bad%ZZ\">Invalid</a>\n<a href=\"https://example.invalid/#top\">External</a>\n<a href=\"/next%20page.html#top\">Ambiguous rooted target</a>\n<a href=\"sub/next page.html#top\">Old path navigation</a>";
    let mut frames = vec![
        json!({"jsonrpc":"2.0","id":"init","method":"initialize","params":{"rootUri":file_uri(&root),"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"languageId":"html","version":1,"text":text}}}),
    ];
    for (n, line) in text.lines().enumerate().skip(4) {
        let pos = if n == 13 {
            line.find("sub/").unwrap()
        } else {
            line.find('#').unwrap() + 1
        };
        let character = line[..pos].encode_utf16().count();
        frames.push(json!({"jsonrpc":"2.0","id":n,"method":"textDocument/definition","params":{"textDocument":{"uri":uri},"position":{"line":n,"character":character}}}));
    }
    frames.extend([
        json!({"jsonrpc":"2.0","id":"end","method":"shutdown"}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let replies = exchange(&frames);
    let result = |n: usize| &replies.iter().find(|r| r["id"] == n).unwrap()["result"];
    let check = |n: usize, expected: &str, line: u32, character: u32| {
        let definitions = result(n).as_array().unwrap();
        assert_eq!(definitions.len(), 1, "{n}: {definitions:?}");
        assert_eq!(definitions[0]["uri"], expected, "{n}");
        assert_eq!(
            definitions[0]["range"]["start"],
            json!({"line":line,"character":character}),
            "{n}"
        );
    };
    check(4, &uri, 1, 8);
    check(5, &uri, 2, 7);
    check(6, &target_uri, 0, 8);
    check(7, &target_uri, 0, target_text.find("日本").unwrap() as u32);
    for n in 8..=12 {
        assert!(
            result(n).is_null() || *result(n) == json!([]),
            "{n}: {}",
            result(n)
        );
    }
    check(13, &target_uri, 0, 0);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn ruby_native_attribute_navigation_and_safe_rename() {
    let uri = "file:///ruby-attribute-fixture.rb";
    let text = "class C\n attr_reader :radius\n attr_writer :height\n attr_accessor :width, \"color\"\n def initialize(r)\n  @radius = r\n end\nend\nc=C.new(1)\nc.radius\nc.height = 2\nc.width = 3\nc.\n";
    let ask = |id, method, line, character, extra: Value| {
        let mut params =
            json!({"textDocument":{"uri":uri},"position":{"line":line,"character":character}});
        for (k, v) in extra.as_object().unwrap() {
            params[k] = v.clone();
        }
        json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
    };
    let frames = [
        json!({"jsonrpc":"2.0","id":"init","method":"initialize","params":{"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"languageId":"ruby","version":1,"text":text}}}),
        ask("reader", "textDocument/definition", 9, 3, json!({})),
        ask("writer", "textDocument/definition", 10, 3, json!({})),
        ask("accessor", "textDocument/definition", 11, 3, json!({})),
        ask("completion", "textDocument/completion", 12, 2, json!({})),
        ask(
            "rename",
            "textDocument/rename",
            9,
            3,
            json!({"newName":"other"}),
        ),
        ask("ivar", "textDocument/prepareRename", 5, 3, json!({})),
        json!({"jsonrpc":"2.0","id":"shutdown","method":"shutdown"}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ];
    let replies = exchange(&frames);
    let get = |id: &str| replies.iter().find(|r| r["id"] == id).unwrap();
    for (id, line, character) in [("reader", 1, 14), ("writer", 2, 14), ("accessor", 3, 16)] {
        let result = get(id)["result"].as_array().unwrap();
        assert_eq!(result.len(), 1, "{id}: {result:?}");
        assert_eq!(result[0]["uri"], uri);
        assert_eq!(
            result[0]["range"]["start"],
            json!({"line":line,"character":character}),
            "{id}"
        );
    }
    let labels = get("completion")["result"]["items"].as_array().unwrap();
    for name in ["radius", "height=", "width", "width=", "color", "color="] {
        assert!(
            labels.iter().any(|x| x["label"] == name),
            "{name}: {labels:?}"
        );
    }
    assert!(!labels
        .iter()
        .any(|x| x["label"] == "radius=" || x["label"] == "height"));
    assert_eq!(get("rename")["error"]["code"], -32803);
    assert!(get("ivar")["result"].is_null());
}

#[test]
fn bash_implicit_variable_names_are_not_rename_destinations() {
    let uri = "file:///reserved.sh";
    let mut frames = vec![
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":null,"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"languageId":"shellscript","version":1,"text":"value=1\necho \"$value\"\n"}}}),
    ];
    for (i, new) in [
        "PATH", "IFS", "REPLY", "RANDOM", "SECONDS", "LINENO", "other",
    ]
    .iter()
    .enumerate()
    {
        frames.push(json!({"jsonrpc":"2.0","id":i+2,"method":"textDocument/rename","params":{"textDocument":{"uri":uri},"position":{"line":0,"character":1},"newName":new}}));
    }
    frames.push(json!({"jsonrpc":"2.0","id":9,"method":"shutdown"}));
    frames.push(json!({"jsonrpc":"2.0","method":"exit"}));
    let replies = exchange(&frames);
    for id in 2..8 {
        let reply = replies.iter().find(|m| m["id"] == id).unwrap();
        assert!(reply.get("error").is_some(), "{reply}");
    }
    let ordinary = replies.iter().find(|m| m["id"] == 8).unwrap();
    let edits = ordinary["result"]["changes"][uri].as_array().unwrap();
    assert_eq!(edits.len(), 2);
    assert!(edits.iter().all(|e| e["newText"] == "other"));
}

#[test]
fn character_class_escapes_are_whole_dialect_specific_range_atoms() {
    let cases = [
        ("python", r"[\000-\010]", false),
        ("python", r"[\010-\000]", true),
        ("python", r"[\000-\b]", false),
        ("python", r"[\b-\000]", true),
        ("python", r"[\08-\010]", true),
        ("python", r"[\400-\401]", true),
        ("python", r"[\7-\10]", false),
        ("python", r"[\d-\010]", true),
        ("python", r"[\000-\d]", true),
        ("java", r"[\000-\010]", false),
        ("java", r"[\010-\000]", true),
        ("java", r"[\0-\010]", true),
        ("java", r"[\01-\010]", false),
        ("java", r"[\0400-\0777]", false),
        ("java", r"[\040-\077]", false),
        ("java", r"[\000-\b]", true),
        ("java", r"[\000-\d]", true),
        ("java", r"[\1-\010]", true),
        ("java", r"[\08-\010]", true),
        ("ruby", r"[\u{180b}-\u{180d}]", false),
        ("ruby", r"[\u{180d}-\u{180b}]", true),
        ("ruby", r"[\000-\b]", false),
        ("ruby", r"[\b-\000]", true),
        ("ruby", r"[\u{61 62}-c]", false),
        ("ruby", r"[c-\u{61 62}]", true),
        ("ruby", r"[\u{61 62}]", false),
        ("ruby", r"[\u{}]", true),
        ("ruby", r"[\u{110000}]", true),
        ("ruby", r"[\u{d800}]", true),
        ("ruby", r"[\400-\401]", true),
        ("ruby", r"[\7-\10]", false),
        ("ruby", r"[\8-\9]", false),
        ("python", r"[\a-\010]", false),
        ("python", r"[\010-\a]", true),
        ("python", r"[\a-\b]", false),
        ("python", r"[\b-\a]", true),
        ("python", r"[\e-\040]", true),
        ("java", r"[\a-\010]", false),
        ("java", r"[\010-\a]", true),
        ("java", r"[\e-\033]", false),
        ("java", r"[\033-\e]", false),
        ("java", r"[\e-\034]", false),
        ("java", r"[\034-\e]", true),
        ("ruby", r"[\a-\010]", false),
        ("ruby", r"[\010-\a]", true),
        ("ruby", r"[\a-\u{8}]", false),
        ("ruby", r"[\u{8}-\a]", true),
        ("ruby", r"[\e-\033]", false),
        ("ruby", r"[\033-\e]", false),
        ("ruby", r"[\e-\034]", false),
        ("ruby", r"[\034-\e]", true),
        ("ruby", r"[\e-\u{1C}]", false),
        ("ruby", r"[\u{1C}-\e]", true),
    ];
    let mut messages = vec![
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"processId":null,"rootUri":null,"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
    ];
    for (i, (lang, pattern, _)) in cases.iter().enumerate() {
        let source = match *lang {
            "python" => format!("import re\nre.compile(r\"{pattern}\")"),
            "java" => format!("Pattern.compile(\"{}\");", pattern.replace('\\', "\\\\")),
            "ruby" => format!("rx = /{pattern}/"),
            _ => unreachable!(),
        };
        let ext = match *lang {
            "python" => "py",
            "java" => "java",
            "ruby" => "rb",
            _ => unreachable!(),
        };
        messages.push(json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
            "textDocument":{"uri":format!("file:///class-escape-{i}.{ext}"),"languageId":lang,"version":1,"text":source}
        }}));
    }
    messages.push(json!({"jsonrpc":"2.0","id":2,"method":"shutdown","params":null}));
    messages.push(json!({"jsonrpc":"2.0","method":"exit"}));
    let replies = exchange(&messages);
    let diagnostics: Vec<_> = replies
        .iter()
        .filter(|m| m["method"] == "textDocument/publishDiagnostics")
        .collect();
    assert_eq!(diagnostics.len(), cases.len());
    for ((lang, pattern, invalid), message) in cases.iter().zip(diagnostics) {
        let items = message["params"]["diagnostics"].as_array().unwrap();
        assert_eq!(!items.is_empty(), *invalid, "{lang} {pattern}: {message}");
    }
}

#[test]
fn completion_prefers_exact_then_prefix_then_fuzzy_in_same_scope() {
    let uri = "file:///ranked-completion.js";
    let text = "function work() {\n  const a_l_p_h = 1;\n  const alphabet = 2;\n  const AlphaBeta = 3;\n  const alph = 4;\n  return alph;\n}\n";
    let replies = exchange(&[
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"languageId":"javascript","version":1,"text":text}}}),
        json!({"jsonrpc":"2.0","id":2,"method":"textDocument/completion","params":{"textDocument":{"uri":uri},"position":{"line":5,"character":13}}}),
        json!({"jsonrpc":"2.0","id":3,"method":"shutdown"}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let items = replies.iter().find(|r| r["id"] == 2).unwrap()["result"]["items"]
        .as_array()
        .unwrap();
    let selected = ["alph", "alphabet", "AlphaBeta", "a_l_p_h"];
    let mut ranks = selected
        .iter()
        .map(|name| {
            let item = items
                .iter()
                .find(|i| i["label"] == *name)
                .unwrap_or_else(|| panic!("missing {name}: {items:?}"));
            (item["sortText"].as_str().unwrap(), *name)
        })
        .collect::<Vec<_>>();
    ranks.sort_unstable();
    assert_eq!(
        ranks.into_iter().map(|(_, name)| name).collect::<Vec<_>>(),
        selected
    );
    let returned = items
        .iter()
        .filter_map(|item| item["label"].as_str())
        .filter(|name| selected.contains(name))
        .collect::<Vec<_>>();
    assert_eq!(returned, selected);
}

#[test]
fn completion_insert_replace_negotiation_and_utf16_positions() {
    let uri = "file:///completion-edit.js";
    let prefix = "const value = '🦀' + alph";
    let text = format!("const alphabet = 1;\r\n{prefix}x;\r\n");
    let col = prefix.encode_utf16().count();
    let start = col - 4;
    let range = |a, b| json!({"start":{"line":1,"character":a},"end":{"line":1,"character":b}});
    for negotiated in [false, true] {
        let request = |id, line, character| json!({"jsonrpc":"2.0","id":id,"method":"textDocument/completion","params":{"textDocument":{"uri":uri},"position":{"line":line,"character":character}}});
        let replies = exchange(&[
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{"textDocument":{"completion":{"completionItem":{"insertReplaceSupport":negotiated}}}}}}),
            json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
            json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"languageId":"javascript","version":1,"text":text}}}),
            request(2, 1, col),
            request(3, 1, 16), // second half of the crab's UTF-16 surrogate pair
            request(4, 1, col + 50),
            request(5, 100, 0),
            json!({"jsonrpc":"2.0","id":6,"method":"shutdown"}),
            json!({"jsonrpc":"2.0","method":"exit"}),
        ]);
        let result = |id| replies.iter().find(|r| r["id"] == id).unwrap();
        let items = result(2)["result"]["items"].as_array().unwrap();
        let item = items
            .iter()
            .find(|item| item["label"] == "alphabet")
            .unwrap();
        let expected = if negotiated {
            json!({"newText":"alphabet","insert":range(start,col),"replace":range(start,col+1)})
        } else {
            json!({"newText":"alphabet","range":range(start,col)})
        };
        assert_eq!(item["textEdit"], expected);
        for id in 3..=5 {
            assert_eq!(result(id)["error"]["code"], -32602, "{}", result(id));
        }
    }
}

#[test]
fn completion_cap_keeps_late_exact_and_prefix_in_same_scope() {
    let uri = "file:///rank-cap.js";
    let mut text = String::from("function work() {\n");
    for i in 0..320 {
        text.push_str(&format!("  const a_l_p_h_{i:03} = 1;\n"));
    }
    text.push_str("  const alphabet = 2;\n  const alph = 3;\n  return alph;\n}\n");
    let replies = exchange(&[
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"languageId":"javascript","version":1,"text":text}}}),
        json!({"jsonrpc":"2.0","id":2,"method":"textDocument/completion","params":{"textDocument":{"uri":uri},"position":{"line":323,"character":13}}}),
        json!({"jsonrpc":"2.0","id":3,"method":"shutdown"}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let result = &replies.iter().find(|r| r["id"] == 2).unwrap()["result"];
    assert_eq!(result["isIncomplete"], true);
    let items = result["items"].as_array().unwrap();
    assert_eq!(items.len(), 300);
    assert_eq!(items[0]["label"], "alph");
    assert_eq!(items[1]["label"], "alphabet");
    assert_eq!(items[2]["label"], "a_l_p_h_000");
    assert_eq!(items[299]["label"], "a_l_p_h_297");
    for pair in items.windows(2) {
        assert!(pair[0]["sortText"].as_str() < pair[1]["sortText"].as_str());
    }
}

#[test]
fn completion_cap_keeps_scope_priority_and_shadowed_name_metadata() {
    let uri = "file:///rank-scope.ts";
    let mut text = String::from("const alph: string = 'outer';\nfunction work() {\n");
    for i in 0..320 {
        text.push_str(&format!("  const a_l_p_h_{i:03} = 1;\n"));
    }
    text.push_str("  const alphabet = 2;\n  const alph: number = 3;\n  return alph;\n}\n");
    let replies = exchange(&[
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"languageId":"typescript","version":1,"text":text}}}),
        json!({"jsonrpc":"2.0","id":2,"method":"textDocument/completion","params":{"textDocument":{"uri":uri},"position":{"line":324,"character":13}}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{"textDocument":{"uri":uri,"version":2},"contentChanges":[{"text":text.replace("  const alph: number = 3;\n","")}]}}),
        json!({"jsonrpc":"2.0","id":3,"method":"textDocument/completion","params":{"textDocument":{"uri":uri},"position":{"line":323,"character":13}}}),
        json!({"jsonrpc":"2.0","id":4,"method":"shutdown"}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let result = |id| &replies.iter().find(|r| r["id"] == id).unwrap()["result"];
    let items = result(2)["items"].as_array().unwrap();
    assert_eq!(items.len(), 300);
    let exact: Vec<_> = items.iter().filter(|c| c["label"] == "alph").collect();
    assert_eq!(exact.len(), 1);
    assert_eq!(exact[0]["detail"], "number");
    let items = result(3)["items"].as_array().unwrap();
    assert_eq!(items.len(), 300);
    assert_eq!(items[0]["label"], "alphabet");
    assert!(
        !items.iter().any(|c| c["label"] == "alph"),
        "outer exact match must not displace visible local candidates"
    );
}

#[test]
fn completion_without_query_preserves_enum_declaration_order() {
    let uri = "file:///rank-empty.cpp";
    let text = "enum class Color { Red, Green };\nColor c = Color::;\n";
    let replies = exchange(&[
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"languageId":"cpp","version":1,"text":text}}}),
        json!({"jsonrpc":"2.0","id":2,"method":"textDocument/completion","params":{"textDocument":{"uri":uri},"position":{"line":1,"character":17}}}),
        json!({"jsonrpc":"2.0","id":3,"method":"shutdown"}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let result = &replies.iter().find(|r| r["id"] == 2).unwrap()["result"];
    let items = result["items"].as_array().unwrap();
    let enum_items: Vec<_> = items
        .iter()
        .filter(|i| matches!(i["label"].as_str(), Some("Red" | "Green")))
        .collect();
    assert_eq!(
        enum_items
            .iter()
            .map(|i| i["label"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["Red", "Green"]
    );
    assert_eq!(enum_items[0]["sortText"], "1Red");
    assert_eq!(enum_items[1]["sortText"], "1Green");
}

#[test]
fn completion_cap_does_not_revive_outer_name_after_local_type_rank_inversion() {
    let uri = "file:///rank-local-class.java";
    let prefix = "class Outer {\n  void work() {\n    final String alph = \"outer\";\n    class Local {\n      int alph = 1;\n      int inner() {\n";
    let suffix = "        return alph;\n      }\n    }\n  }\n}\n";
    let plain = format!("{prefix}{suffix}");
    let mut full = prefix.to_owned();
    for i in 0..320 {
        full.push_str(&format!("        int a_l_p_h_{i:03} = 1;\n"));
    }
    full.push_str(suffix);
    let replies = exchange(&[
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}}),
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"languageId":"java","version":1,"text":plain}}}),
        json!({"jsonrpc":"2.0","id":2,"method":"textDocument/completion","params":{"textDocument":{"uri":uri},"position":{"line":6,"character":19}}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{"textDocument":{"uri":uri,"version":2},"contentChanges":[{"text":full}]}}),
        json!({"jsonrpc":"2.0","id":3,"method":"textDocument/completion","params":{"textDocument":{"uri":uri},"position":{"line":326,"character":19}}}),
        json!({"jsonrpc":"2.0","id":4,"method":"shutdown"}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let items = |id| {
        replies.iter().find(|r| r["id"] == id).unwrap()["result"]["items"]
            .as_array()
            .unwrap()
    };
    let small = items(2).iter().find(|c| c["label"] == "alph").unwrap();
    assert_eq!(small["detail"], "int");
    let large = items(3);
    assert_eq!(large.len(), 300);
    assert!(
        !large.iter().any(|c| c["label"] == "alph"),
        "dropped local field must not revive as its same-name outer value: {large:?}"
    );
}
