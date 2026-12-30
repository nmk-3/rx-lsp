//! End-to-end LSP formatting contracts, independent of the formatter internals.
use serde_json::{json, Value};
use std::io::{BufRead, Read, Write};
use std::process::{Command, Stdio};

fn exchange(args: &[&str], messages: &[Value]) -> Vec<Value> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_rx-lsp"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let output = std::thread::scope(|scope| {
        scope.spawn(move || {
            for message in messages {
                let body = message.to_string();
                write!(input, "Content-Length: {}\r\n\r\n{}", body.len(), body).unwrap();
            }
        });
        child.wait_with_output().unwrap()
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

fn request(id: u64, method: &str, params: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
}

fn initialize() -> Value {
    request(0, "initialize", json!({"capabilities":{}}))
}

fn open(uri: &str, lang: &str, text: &str) -> Value {
    json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
        "textDocument":{"uri":uri,"languageId":lang,"version":1,"text":text}
    }})
}

fn change(uri: &str, version: u64, changes: Value) -> Value {
    json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
        "textDocument":{"uri":uri,"version":version},"contentChanges":changes
    }})
}

fn format_params(uri: &str) -> Value {
    json!({"textDocument":{"uri":uri},"options":{"tabSize":2,"insertSpaces":true}})
}

fn formatting(id: u64, uri: &str) -> Value {
    request(id, "textDocument/formatting", format_params(uri))
}

fn finish(frames: &mut Vec<Value>) {
    frames.push(request(900, "shutdown", Value::Null));
    frames.push(json!({"jsonrpc":"2.0","method":"exit"}));
}

fn reply(replies: &[Value], id: u64) -> &Value {
    replies.iter().find(|m| m["id"] == id).unwrap()
}

#[test]
fn full_document_edit_uses_the_original_utf16_range_and_does_not_change_server_text() {
    // Non-ASCII on the final line distinguishes UTF-16 columns from byte
    // offsets. Duplicate JSON keys must not disappear during formatting.
    let uri = "untitled:format-unicode";
    let source = r#"{"x":"🌱","x":"日本語"}"#;
    let crlf = "{\r\n\"x\":\"🌱\",\"y\":2\r\n}\r\n";
    let mut frames = vec![
        initialize(),
        open(uri, "json", source),
        formatting(1, uri),
        formatting(2, uri),
        change(uri, 2, json!([{"text":crlf}])),
        formatting(3, uri),
        json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":uri}}}),
        formatting(4, uri),
    ];
    finish(&mut frames);
    let replies = exchange(&["--stdio"], &frames);
    let capabilities = &reply(&replies, 0)["result"]["capabilities"];
    assert_eq!(capabilities["documentFormattingProvider"], true);
    assert_eq!(capabilities["documentRangeFormattingProvider"], true);
    assert!(capabilities["documentOnTypeFormattingProvider"].is_null());
    let edits = reply(&replies, 1)["result"].as_array().unwrap();
    assert_eq!(edits.len(), 1);
    assert_eq!(
        edits[0]["range"],
        json!({
            "start":{"line":0,"character":0},
            "end":{"line":0,"character":source.encode_utf16().count()}
        })
    );
    let edited = edits[0]["newText"].as_str().unwrap();
    assert_ne!(edited, source);
    assert!(edited.contains("🌱"));
    assert_eq!(edited.matches("\"x\"").count(), 2);
    assert_eq!(
        serde_json::from_str::<Value>(edited).unwrap(),
        serde_json::from_str::<Value>(source).unwrap()
    );
    // A request only proposes an edit. Repeating it before didChange must
    // see the original text, not a locally modified or indexed version.
    assert_eq!(reply(&replies, 1)["result"], reply(&replies, 2)["result"]);
    let edits = reply(&replies, 3)["result"].as_array().unwrap();
    assert_eq!(edits.len(), 1);
    assert_eq!(edits[0]["range"]["end"], json!({"line":3,"character":0}));
    let edited = edits[0]["newText"].as_str().unwrap();
    assert!(edited.contains("\r\n"));
    assert!(!edited.replace("\r\n", "").contains('\n'));
    assert_eq!(reply(&replies, 4)["result"], json!([]));
}

#[test]
fn malformed_options_are_errors_and_missing_or_unsynchronized_buffers_produce_no_edits() {
    let uri = "untitled:format-sync";
    let source = r#"{"x":"🌱"}"#;
    let mut frames = vec![initialize(), formatting(1, uri), open(uri, "json", source)];
    for (i, options) in [
        Value::Null,
        json!([]),
        json!({"tabSize":2}),
        json!({"tabSize":0,"insertSpaces":true}),
        json!({"tabSize":17,"insertSpaces":true}),
        json!({"tabSize":-1,"insertSpaces":true}),
        json!({"tabSize":2.5,"insertSpaces":true}),
        json!({"tabSize":true,"insertSpaces":true}),
        json!({"tabSize":2,"insertSpaces":"yes"}),
        json!({"tabSize":2,"insertSpaces":true,"insertFinalNewline":null}),
        json!({"tabSize":2,"insertSpaces":true,"trimTrailingWhitespace":"yes"}),
        json!({"tabSize":2,"insertSpaces":true,"trimFinalNewlines":1}),
        json!({"tabSize":2,"insertSpaces":true,"custom":{"nested":false}}),
        json!({"tabSize":2,"insertSpaces":true,"custom":1.5}),
    ]
    .into_iter()
    .enumerate()
    {
        frames.push(request(
            10 + i as u64,
            "textDocument/formatting",
            json!({"textDocument":{"uri":uri},"options":options}),
        ));
    }
    frames.push(request(
        30,
        "textDocument/formatting",
        json!({"options":{"tabSize":2,"insertSpaces":true}}),
    ));
    let mut custom = format_params(uri);
    custom["options"]["custom"] = json!("client-specific");
    frames.push(request(31, "textDocument/formatting", custom));
    // Split a UTF-16 surrogate pair, making synchronization unavailable.
    let midway = source.find('🌱').unwrap() + 1;
    frames.push(change(
        uri,
        2,
        json!([{
            "range":{
                "start":{"line":0,"character":midway},
                "end":{"line":0,"character":midway}
            },"text":"!"
        }]),
    ));
    frames.push(formatting(32, uri));
    frames.push(change(uri, 3, json!([{"text":source}])));
    frames.push(formatting(33, uri));
    finish(&mut frames);
    let replies = exchange(&["--stdio"], &frames);
    assert_eq!(reply(&replies, 1)["result"], json!([]));
    for id in 10..=23 {
        assert_eq!(reply(&replies, id)["error"]["code"], -32602, "id {id}");
    }
    assert_eq!(reply(&replies, 30)["error"]["code"], -32602);
    assert_eq!(reply(&replies, 31)["result"].as_array().unwrap().len(), 1);
    assert_eq!(reply(&replies, 32)["result"], json!([]));
    assert_eq!(reply(&replies, 33)["result"].as_array().unwrap().len(), 1);
}

#[test]
fn unsupported_invalid_large_and_unchanged_documents_are_no_ops() {
    let cases = [
        ("untitled:regex", "regex", "[a-z]".to_owned()),
        ("untitled:bad-json", "json", "{\"x\":".to_owned()),
        ("untitled:empty", "json", String::new()),
        (
            "untitled:large",
            "json",
            format!("[\"{}\"]", "a".repeat(1024 * 1024)),
        ),
    ];
    let mut frames = vec![initialize()];
    for (i, (uri, lang, text)) in cases.iter().enumerate() {
        frames.extend([open(uri, lang, text), formatting(1 + i as u64, uri)]);
    }
    finish(&mut frames);
    let replies = exchange(&["--stdio"], &frames);
    for id in 1..=4 {
        assert_eq!(reply(&replies, id)["result"], json!([]), "id {id}");
    }

    let uri = "untitled:format-repeat";
    let mut frames = vec![
        initialize(),
        open(uri, "json", "{\"x\":1}"),
        formatting(1, uri),
    ];
    finish(&mut frames);
    let replies = exchange(&["--stdio"], &frames);
    let formatted = reply(&replies, 1)["result"][0]["newText"].as_str().unwrap();
    let mut frames = vec![
        initialize(),
        open(uri, "json", formatted),
        formatting(1, uri),
    ];
    finish(&mut frames);
    assert_eq!(
        reply(&exchange(&["--stdio"], &frames), 1)["result"],
        json!([])
    );
}

#[test]
fn regex_only_mode_omits_capability_and_rejects_the_method() {
    let uri = "untitled:regex-mode";
    let mut frames = vec![
        initialize(),
        open(uri, "json", "{\"x\":1}"),
        formatting(1, uri),
        range_formatting(2, uri, (0, 0), (0, 7)),
    ];
    finish(&mut frames);
    let replies = exchange(&["--regex-only"], &frames);
    assert!(reply(&replies, 0)["result"]["capabilities"]["documentFormattingProvider"].is_null());
    assert!(
        reply(&replies, 0)["result"]["capabilities"]["documentRangeFormattingProvider"].is_null()
    );
    assert_eq!(reply(&replies, 1)["error"]["code"], -32601);
    assert_eq!(reply(&replies, 2)["error"]["code"], -32601);
}

#[test]
fn optional_preferences_and_tab_indentation_are_respected_for_safe_json() {
    let uri = "untitled:format-options";
    let mut params = format_params(uri);
    params["options"] = json!({
        "tabSize":4,"insertSpaces":false,"trimTrailingWhitespace":true,
        "insertFinalNewline":true,"trimFinalNewlines":true
    });
    let mut frames = vec![
        initialize(),
        open(uri, "json", "{\"x\":1,\"y\":[2,3]}"),
        request(1, "textDocument/formatting", params.clone()),
        change(uri, 2, json!([{"text":"{\"x\":1,\"y\":[2,3]} \r\n\r\n"}])),
        request(2, "textDocument/formatting", params),
    ];
    finish(&mut frames);
    let replies = exchange(&["--stdio"], &frames);
    for (id, eol) in [(1, "\n"), (2, "\r\n")] {
        let edits = reply(&replies, id)["result"].as_array().unwrap();
        assert_eq!(edits.len(), 1, "id {id}");
        let text = edits[0]["newText"].as_str().unwrap();
        assert!(text.contains(&format!("{eol}\t\"x\"")));
        assert!(text.ends_with(&format!("}}{eol}")));
        assert!(!text.split(eol).any(|line| line.ends_with([' ', '\t'])));
        assert_eq!(
            serde_json::from_str::<Value>(text).unwrap(),
            json!({"x":1,"y":[2,3]})
        );
    }
}

#[test]
fn css_document_formatting_is_a_bounded_preserving_subset() {
    let uri = "untitled:format-css";
    let source = "a .b{color:red;margin:0 1rem}";
    let formatted = "a .b {\n  color: red;\n  margin: 0 1rem\n}";
    let mut frames = vec![
        initialize(),
        open(uri, "css", source),
        formatting(1, uri),
        change(uri, 2, json!([{"text":formatted}])),
        formatting(2, uri),
    ];
    let refused = [
        "a{--custom: red; color:red}",
        "a{/*comment*/ color:red}",
        "@media screen{a{color:red}}",
        "a:hover(){color:red}",
        "a[href=]{color:red}",
        "a{color:red\nblue}",
        "a{color:}",
    ];
    for (i, source) in refused.iter().enumerate() {
        frames.push(change(uri, i as u64 + 3, json!([{"text":source}])));
        frames.push(formatting(i as u64 + 3, uri));
    }
    let attribute = "a[href]{color:red}";
    let attr_id = refused.len() as u64 + 3;
    frames.push(change(uri, attr_id, json!([{"text":attribute}])));
    frames.push(formatting(attr_id, uri));
    frames.push(range_formatting(
        attr_id + 1,
        uri,
        (0, 0),
        (0, attribute.len() as u64),
    ));
    finish(&mut frames);
    let replies = exchange(&["--stdio"], &frames);
    let edits = reply(&replies, 1)["result"].as_array().unwrap();
    assert_eq!(edits.len(), 1, "{edits:?}");
    assert_eq!(edits[0]["newText"], formatted);
    for id in [attr_id, attr_id + 1] {
        assert_eq!(
            reply(&replies, id)["result"][0]["newText"],
            "a[href] {\n  color: red\n}"
        );
    }
    assert_eq!(
        edits[0]["range"],
        json!({
            "start":{"line":0,"character":0},
            "end":{"line":0,"character":source.encode_utf16().count()}
        })
    );
    assert_eq!(reply(&replies, 2)["result"], json!([]));
    for id in 3..=(refused.len() as u64 + 2) {
        assert_eq!(reply(&replies, id)["result"], json!([]), "id {id}");
    }
}

#[test]
fn css_simple_pseudo_selectors_preserve_selector_spelling_and_range() {
    let uri = "untitled:css-pseudo-selector";
    let source = "a:Hover, input:checked::before{color:red}";
    let expected = "a:Hover, input:checked::before {\n  color: red\n}";
    let mut frames = vec![
        initialize(),
        open(uri, "css", source),
        formatting(1, uri),
        range_formatting(2, uri, (0, 0), (0, source.len() as u64)),
        change(uri, 2, json!([{"text":expected}])),
        formatting(3, uri),
    ];
    for (i, s) in [
        "a:hover(){color:red}",
        "a:not(){color:red}",
        "a::before:hover{color:red}",
        "a[href]:hover{color:red}",
    ]
    .iter()
    .enumerate()
    {
        frames.push(change(uri, i as u64 + 3, json!([{"text":s}])));
        frames.push(formatting(i as u64 + 4, uri));
    }
    finish(&mut frames);
    let replies = exchange(&["--stdio"], &frames);
    for id in [1, 2] {
        assert_eq!(reply(&replies, id)["result"][0]["newText"], expected);
    }
    for id in 3..=6 {
        assert_eq!(reply(&replies, id)["result"], json!([]), "id {id}");
    }
    assert_eq!(
        reply(&replies, 7)["result"][0]["newText"],
        "a[href]:hover {\n  color: red\n}"
    );
}

#[test]
fn css_flat_functional_pseudos_preserve_full_and_range_bytes() {
    let uri = "untitled:css-flat-functional-pseudo";
    let source = "a:not(.x, [hidden]):nth-child(2n+1){color:red}";
    let expected = "a:not(.x, [hidden]):nth-child(2n+1) {\n  color: red\n}";
    let mut frames = vec![
        initialize(),
        open(uri, "css", source),
        formatting(1, uri),
        range_formatting(2, uri, (0, 0), (0, source.len() as u64)),
        change(uri, 2, json!([{"text":expected}])),
        formatting(3, uri),
    ];
    for (i, src) in [
        "a:not(.x,){color:red}",
        "a:is(:not(.x)){color:red}",
        "a:nth-child(2n+){color:red}",
        "a:nth-child(2n of .x){color:red}",
    ]
    .iter()
    .enumerate()
    {
        frames.push(change(uri, i as u64 + 3, json!([{"text":src}])));
        frames.push(formatting(i as u64 + 4, uri));
    }
    finish(&mut frames);
    let replies = exchange(&["--stdio"], &frames);
    for id in [1, 2] {
        assert_eq!(reply(&replies, id)["result"][0]["newText"], expected);
    }
    for id in 3..=7 {
        assert_eq!(reply(&replies, id)["result"], json!([]), "id {id}");
    }
}

#[test]
fn line_comments_are_opaque_and_swift_regex_is_not_rewritten() {
    let uri = "untitled:format-rust-comment";
    let source = "fn f(){ // keep\nlet x=1;\n}";
    let formatted = "fn f() { // keep\n    let x = 1;\n}";
    let mut options = format_params(uri);
    options["options"]["tabSize"] = json!(4);
    let mut trim = options.clone();
    trim["options"]["trimTrailingWhitespace"] = true.into();
    let swift = "untitled:format-swift-regex";
    let mut frames = vec![
        initialize(),
        open(uri, "rust", source),
        request(1, "textDocument/formatting", options.clone()),
        change(uri, 2, json!([{"text":formatted}])),
        request(2, "textDocument/formatting", options.clone()),
        change(uri, 3, json!([{"text":"fn f(){ // keep  \nlet x=1;\n}"}])),
        request(3, "textDocument/formatting", trim),
        open(swift, "swift", "let p=/a  b/\n"),
        formatting(4, swift),
    ];
    finish(&mut frames);
    let replies = exchange(&["--stdio"], &frames);
    assert_eq!(reply(&replies, 1)["result"][0]["newText"], formatted);
    for id in 2..=4 {
        assert_eq!(reply(&replies, id)["result"], json!([]), "id {id}");
    }
}

#[test]
fn html_formatting_preserves_content_and_opaque_attribute_values() {
    let uri = "untitled:html-format";
    let source = "<div  id = \"x\"   class='a'>A <span  title = \">\"> B </span> C</div>";
    let expected = "<div id=\"x\" class='a'>A <span title=\">\"> B </span> C</div>";
    let refused = [
        "<div  id=x></div>",
        "<div id=\"a\" id=\"b\"></div>",
        "<svg  viewBox=\"0 0 1 1\"></svg>",
        "<div  id=\"x\">",
        "<div  id=\"{{x}}\"></div>",
    ];
    let mut frames = vec![
        initialize(),
        open(uri, "html", source),
        formatting(1, uri),
        change(uri, 2, json!([{"text":expected}])),
        formatting(2, uri),
    ];
    for (i, source) in refused.iter().enumerate() {
        frames.push(change(uri, i as u64 + 3, json!([{"text":source}])));
        frames.push(formatting(i as u64 + 3, uri));
    }
    finish(&mut frames);
    let replies = exchange(&["--stdio"], &frames);
    assert_eq!(reply(&replies, 1)["result"][0]["newText"], expected);
    for id in 2..=(refused.len() as u64 + 2) {
        assert_eq!(reply(&replies, id)["result"], json!([]), "id {id}");
    }
}

#[test]
fn php_formatting_is_limited_to_pure_script_and_preserves_data() {
    let uri = "untitled:php-format";
    let source = "<?php\nfunction add($a,$b){\nreturn $a+$b;\n}";
    let expected = "<?php\nfunction add($a, $b) {\n    return $a + $b;\n}";
    let mut params = format_params(uri);
    params["options"]["tabSize"] = json!(4);
    let mut frames = vec![
        initialize(),
        open(uri, "php", source),
        request(1, "textDocument/formatting", params.clone()),
        change(uri, 2, json!([{"text":expected}])),
        request(2, "textDocument/formatting", params.clone()),
    ];
    for (i, s) in [
        "<?php\n// ?> output\n$x=1;",
        "<?php\n__halt_compiler();\n$x=1;",
        "<?php\n$x=\"$name\";",
        "<p><?php\n$x=1;",
    ]
    .iter()
    .enumerate()
    {
        frames.push(change(uri, i as u64 + 3, json!([{"text":s}])));
        frames.push(request(
            i as u64 + 3,
            "textDocument/formatting",
            params.clone(),
        ));
    }
    finish(&mut frames);
    let replies = exchange(&["--stdio"], &frames);
    assert_eq!(reply(&replies, 1)["result"][0]["newText"], expected);
    for id in 2..=6 {
        assert_eq!(reply(&replies, id)["result"], json!([]), "id {id}");
    }
}

#[test]
fn bash_formatting_indents_static_blocks_without_changing_commands_or_expansions() {
    let uri = "untitled:bash-format";
    let source = "#!/bin/bash\nif true; then\nx=1\necho  hello\n  else\n x=2\n fi\n";
    let expected = "#!/bin/bash\nif true; then\n  x=1\necho  hello\nelse\n  x=2\nfi\n";
    let mut frames = vec![
        initialize(),
        open(uri, "shellscript", source),
        formatting(1, uri),
        change(uri, 2, json!([{"text":expected}])),
        formatting(2, uri),
    ];
    for (i, s) in [
        "if true; then\nx=$value\nfi\n",
        "if true; then\necho \"a b\"\nfi\n",
        "if true; then\nx=1\n",
        "if true; then\r\nx=1\r\nfi\r\n",
        "if true; then\ncat <<EOF\ntext\nEOF\nfi\n",
    ]
    .iter()
    .enumerate()
    {
        frames.push(change(uri, i as u64 + 3, json!([{"text":s}])));
        frames.push(formatting(i as u64 + 3, uri));
    }
    finish(&mut frames);
    let replies = exchange(&["--stdio"], &frames);
    assert_eq!(reply(&replies, 1)["result"][0]["newText"], expected);
    for id in 2..=7 {
        assert_eq!(reply(&replies, id)["result"], json!([]), "id {id}");
    }
}

#[test]
fn dedicated_block_comments_are_preserved_byte_for_byte() {
    let uri = "untitled:rust-block-comment";
    let source = "fn f(){\n  /* outer\n   /* nested } */\n  still comment\n */\nlet x=1;\n}\n";
    let expected =
        "fn f() {\n  /* outer\n   /* nested } */\n  still comment\n */\n  let x = 1;\n}\n";
    let mut frames = vec![
        initialize(),
        open(uri, "rust", source),
        formatting(1, uri),
        change(uri, 2, json!([{"text":expected}])),
        formatting(2, uri),
    ];
    for (i, s) in [
        "fn f(){ /* inline */ let x=1; }",
        "fn f(){\n/* unclosed\nlet x=1;\n}",
        "fn f(){\n/* format: off */\nlet x=1;\n}",
        "fn f(){\n/* comment */ let x=1;\n}",
    ]
    .iter()
    .enumerate()
    {
        frames.push(change(uri, i as u64 + 3, json!([{"text":s}])));
        frames.push(formatting(i as u64 + 3, uri));
    }
    finish(&mut frames);
    let replies = exchange(&["--stdio"], &frames);
    assert_eq!(reply(&replies, 1)["result"][0]["newText"], expected);
    for id in 2..=6 {
        assert_eq!(reply(&replies, id)["result"], json!([]), "id {id}");
    }
}

#[test]
fn css_function_and_quoted_value_interiors_are_opaque() {
    let uri = "untitled:css-values";
    let source = r#"a{color:rgb(255 0 0 / .5);width:calc(100% - var(--gap, 1px));content:"a; }"}"#;
    let expected="a {\n  color: rgb(255 0 0 / .5);\n  width: calc(100% - var(--gap, 1px));\n  content: \"a; }\"\n}";
    let mut frames = vec![
        initialize(),
        open(uri, "css", source),
        formatting(1, uri),
        change(uri, 2, json!([{"text":expected}])),
        formatting(2, uri),
    ];
    for (i, s) in [
        "a{width:calc(1px + 2px}",
        "a{color:rgb(1\n2 3)}",
        "a{background:url(a b)}",
        "a{width:calc(1px /* keep */ + 2px)}",
        "a{content:\"unfinished}",
        "a{--custom:rgb(1 2 3)}",
    ]
    .iter()
    .enumerate()
    {
        frames.push(change(uri, i as u64 + 3, json!([{"text":s}])));
        frames.push(formatting(i as u64 + 3, uri));
    }
    finish(&mut frames);
    let replies = exchange(&["--stdio"], &frames);
    assert_eq!(reply(&replies, 1)["result"][0]["newText"], expected);
    for id in 2..=8 {
        assert_eq!(reply(&replies, id)["result"], json!([]), "id {id}");
    }
}

#[test]
fn php_single_quoted_literals_keep_exact_contents_and_escapes() {
    let uri = "untitled:php-quoted";
    let source = "<?php\n$x='plain  text';\n$y='literal $name \\' quoted \\\\ path';\n";
    let expected = "<?php\n$x = 'plain  text';\n$y = 'literal $name \\' quoted \\\\ path';\n";
    let mut frames = vec![
        initialize(),
        open(uri, "php", source),
        formatting(1, uri),
        change(uri, 2, json!([{"text":expected}])),
        formatting(2, uri),
    ];
    for (i, s) in [
        "<?php\n$x=\"literal $name\";",
        "<?php\n$x='multi\nline';",
        "<?php\n$x='unclosed;",
        "<?php\n$x=b'prefix';",
        "<?php\n$x='?>';",
    ]
    .iter()
    .enumerate()
    {
        frames.push(change(uri, i as u64 + 3, json!([{"text":s}])));
        frames.push(formatting(i as u64 + 3, uri));
    }
    finish(&mut frames);
    let replies = exchange(&["--stdio"], &frames);
    assert_eq!(reply(&replies, 1)["result"][0]["newText"], expected);
    for id in 2..=7 {
        assert_eq!(reply(&replies, id)["result"], json!([]), "id {id}");
    }
}

#[test]
fn php_plain_double_quote_formatting_keeps_contents_and_refuses_dynamic_strings() {
    let uri = "untitled:php-plain-double";
    let source = "<?php\r\n$x=\"日本語  🌱\";\r\n";
    let expected = "<?php\r\n$x = \"日本語  🌱\";\r\n";
    let mut frames = vec![
        initialize(),
        open(uri, "php", source),
        formatting(1, uri),
        change(uri, 2, json!([{"text":expected}])),
        formatting(2, uri),
    ];
    for (i, s) in [
        "<?php\n$x=\"$value\";",
        "<?php\n$x=\"{$value}\";",
        "<?php\n$x=\"line\\nnext\";",
        "<?php\n$x=\"line\nnext\";",
        "<?php\n$x=b\"prefix\";",
        "<?php\n$x=\"?>\";",
    ]
    .iter()
    .enumerate()
    {
        frames.push(change(uri, i as u64 + 3, json!([{"text":s}])));
        frames.push(formatting(i as u64 + 3, uri));
    }
    finish(&mut frames);
    let replies = exchange(&["--stdio"], &frames);
    assert_eq!(reply(&replies, 1)["result"][0]["newText"], expected);
    for id in 2..=8 {
        assert_eq!(reply(&replies, id)["result"], json!([]), "id {id}");
    }
}

#[test]
fn html_raw_text_islands_preserve_body_and_only_normalize_outer_attributes() {
    let uri = "untitled:html-island";
    let source = "<script  type = 'module'>const s='> <div>'; if (x < y) f();</ScRiPt >";
    let expected = "<script type='module'>const s='> <div>'; if (x < y) f();</ScRiPt >";
    let document="<html><head><title  id = 't'>A <b> &amp;</title><style  media = 'screen'>a{color:red}</style></head><body><textarea  name = 'x'> one <b> two </textarea></body></html>";
    let formatted="<html><head><title id='t'>A <b> &amp;</title><style media='screen'>a{color:red}</style></head><body><textarea name='x'> one <b> two </textarea></body></html>";
    let mut frames = vec![
        initialize(),
        open(uri, "html", source),
        formatting(1, uri),
        change(uri, 2, json!([{"text":expected}])),
        formatting(2, uri),
        change(uri, 3, json!([{"text":document}])),
        formatting(3, uri),
    ];
    for (i, s) in [
        "<script  type='module'><!-- x --></script>",
        "<script  type='module'>x <script y</script>",
        "<script  type='module'>x",
        "<select><textarea  name='x'>y</textarea></select>",
        "<table><style  media='screen'>a{color:red}</style></table>",
        "<script  type='module'>x</script/>",
    ]
    .iter()
    .enumerate()
    {
        frames.push(change(uri, i as u64 + 4, json!([{"text":s}])));
        frames.push(formatting(i as u64 + 4, uri));
    }
    finish(&mut frames);
    let replies = exchange(&["--stdio"], &frames);
    assert_eq!(reply(&replies, 1)["result"][0]["newText"], expected);
    assert_eq!(reply(&replies, 2)["result"], json!([]));
    assert_eq!(reply(&replies, 3)["result"][0]["newText"], formatted);
    for id in 4..=9 {
        assert_eq!(reply(&replies, id)["result"], json!([]), "id {id}");
    }
}

fn range_formatting(id: u64, uri: &str, start: (u64, u64), end: (u64, u64)) -> Value {
    let mut params = format_params(uri);
    params["range"] = json!({"start":{"line":start.0,"character":start.1},"end":{"line":end.0,"character":end.1}});
    request(id, "textDocument/rangeFormatting", params)
}

#[test]
fn range_formatting_returns_only_the_selected_original_range() {
    let uri = "untitled:range-rust-crlf";
    let source = "fn f(){\r\nlet a=1;\r\nlet b=\"🌱\";\r\n}\r\n";
    let selected = range_formatting(1, uri, (2, 0), (3, 0));
    let mut frames = vec![
        initialize(),
        open(uri, "rust", source),
        selected.clone(),
        range_formatting(2, uri, (2, 0), (3, 0)),
        // Only selected line changed, outside remains deliberately unformatted.
        change(
            uri,
            2,
            json!([{"text":"fn f(){\r\nlet a=1;\r\n  let b = \"🌱\";\r\n}\r\n"}]),
        ),
        range_formatting(3, uri, (2, 0), (3, 0)),
        // Partial selection misses the indentation change on this line.
        range_formatting(4, uri, (1, 4), (1, 8)),
        range_formatting(5, uri, (1, 0), (1, 0)),
    ];
    finish(&mut frames);
    let replies = exchange(&["--stdio"], &frames);
    let expected = json!([{"range":{"start":{"line":2,"character":0},"end":{"line":3,"character":0}},"newText":"  let b = \"🌱\";\r\n"}]);
    assert_eq!(reply(&replies, 1)["result"], expected);
    assert_eq!(reply(&replies, 2)["result"], expected); // request itself doesn't mutate server text
    for id in [3, 4, 5] {
        assert_eq!(reply(&replies, id)["result"], json!([]));
    }

    let uri = "untitled:range-partial";
    let mut frames = vec![
        initialize(),
        open(uri, "rust", "let n=1;"),
        range_formatting(1, uri, (0, 5), (0, 7)),
        range_formatting(2, uri, (0, 6), (0, 7)), // outside insertion at first '='
    ];
    finish(&mut frames);
    let replies = exchange(&["--stdio"], &frames);
    assert_eq!(
        reply(&replies, 1)["result"],
        json!([{"range":{"start":{"line":0,"character":5},"end":{"line":0,"character":7}},"newText":" = 1"}])
    );
    assert_eq!(reply(&replies, 2)["result"], json!([]));
}

#[test]
fn range_formatting_validates_exact_utf16_and_declines_unsupported_documents() {
    let uri = "untitled:range-validation";
    let mut final_option = range_formatting(8, uri, (0, 0), (0, 11));
    final_option["params"]["options"]["insertFinalNewline"] = true.into();
    let mut final_trim = range_formatting(9, uri, (0, 0), (0, 11));
    final_trim["params"]["options"]["trimFinalNewlines"] = true.into();
    let mut frames = vec![
        initialize(),
        open(uri, "rust", "let b=\"🌱\";\r\n"),
        range_formatting(1, uri, (0, 0), (0, 11)),
        range_formatting(2, uri, (0, 8), (0, 11)), // bisected astral surrogate
        range_formatting(3, uri, (0, 0), (0, 12)), // past EOL
        range_formatting(4, uri, (2, 0), (2, 0)),  // past document
        range_formatting(5, uri, (0, 11), (0, 0)), // reversed
        range_formatting(6, uri, (1, 0), (1, 0)),  // valid final empty line
        request(7, "textDocument/rangeFormatting", format_params(uri)), // missing range
        final_option,
        final_trim,
        change(uri, 2, json!([{"text":"let b=\"🌱\";\r\nlet c=2;\n"}])),
        range_formatting(10, uri, (0, 0), (1, 0)), // mixed EOL
        open("untitled:range-json", "json", "{\"x\":1}"),
        range_formatting(11, "untitled:range-json", (0, 0), (0, 7)),
        open("untitled:range-html", "html", "<p  id = 'x'>text</p>"),
        range_formatting(12, "untitled:range-html", (0, 0), (0, 21)),
        open("untitled:range-css", "css", "a{color:red}"),
        range_formatting(13, "untitled:range-css", (0, 0), (0, 12)),
        range_formatting(18, "untitled:range-html", (0, 0), (0, 13)),
        open(
            "untitled:range-comments",
            "rust",
            "// keep  spaces\nlet x=1;\n",
        ),
        range_formatting(14, "untitled:range-comments", (0, 0), (1, 0)),
        open("untitled:range-refused", "rust", "fn f(){\nlet x=1;\n"),
        range_formatting(15, "untitled:range-refused", (1, 0), (2, 0)), // unbalanced whole buffer
        json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":uri}}}),
        range_formatting(16, uri, (0, 0), (0, 1)),
        open("untitled:range-unsync", "rust", r#"let b="🌱";"#),
        change(
            "untitled:range-unsync",
            2,
            json!([{"range":{"start":{"line":0,"character":8},"end":{"line":0,"character":8}},"text":"!"}]),
        ),
        range_formatting(17, "untitled:range-unsync", (0, 0), (0, 11)),
    ];
    finish(&mut frames);
    let replies = exchange(&["--stdio"], &frames);
    assert_eq!(
        reply(&replies, 1)["result"],
        json!([{"range":{"start":{"line":0,"character":0},"end":{"line":0,"character":11}},"newText":"let b = \"🌱\";"}])
    );
    for id in [2, 3, 4, 5, 7] {
        assert_eq!(
            reply(&replies, id)["error"]["code"],
            -32602,
            "id {id}: {:?}",
            reply(&replies, id)
        );
    }
    // Exact root JSON object is now a supported subtree range.
    assert_eq!(
        reply(&replies, 11)["result"],
        json!([{"range":{"start":{"line":0,"character":0},"end":{"line":0,"character":7}},"newText":"{\n  \"x\": 1\n}"}])
    );
    assert_eq!(
        reply(&replies, 13)["result"],
        json!([{"range":{"start":{"line":0,"character":0},"end":{"line":0,"character":12}},"newText":"a {\n  color: red\n}"}])
    );
    assert_eq!(
        reply(&replies, 18)["result"],
        json!([{"range":{"start":{"line":0,"character":0},"end":{"line":0,"character":13}},"newText":"<p id='x'>"}])
    );
    for id in [6, 8, 9, 10, 12, 14, 15, 16, 17] {
        assert_eq!(
            reply(&replies, id)["result"],
            json!([]),
            "id {id}: {:?}",
            reply(&replies, id)
        );
    }
}

#[test]
fn bash_static_for_formatting_preserves_word_and_command_bytes() {
    let uri = "untitled:bash-for";
    let source = "  for item in one  two\tthree; do  \nX=1\n echo  hello\n  done\n";
    let expected = "for item in one  two\tthree; do  \n  X=1\n echo  hello\ndone\n";
    let mut frames = vec![
        initialize(),
        open(uri, "shellscript", source),
        formatting(1, uri),
        change(uri, 2, json!([{"text":expected}])),
        formatting(2, uri),
    ];
    for (i, s) in [
        "for x in $words; do\nX=1\ndone",
        "for x in *.txt; do\nX=1\ndone",
        "for x in 'one two'; do\nX=1\ndone",
        "for x in one; do\nX=1\nfi",
        "for x in one; do\nX=1",
    ]
    .iter()
    .enumerate()
    {
        frames.push(change(uri, i as u64 + 3, json!([{"text":s}])));
        frames.push(formatting(i as u64 + 3, uri));
    }
    finish(&mut frames);
    let replies = exchange(&["--stdio"], &frames);
    assert_eq!(reply(&replies, 1)["result"][0]["newText"], expected);
    for id in 2..=7 {
        assert_eq!(reply(&replies, id)["result"], json!([]), "id {id}");
    }
}

#[test]
fn html_custom_elements_preserve_raw_contents_and_exact_selected_tag() {
    let uri = "untitled:html-custom";
    let original = "<custom-box  id = 'a' data-label = \"日本語  🌱\"> text </custom-box>";
    let expected = "<custom-box id='a' data-label=\"日本語  🌱\"> text </custom-box>";
    let end = original.find('>').unwrap() + 1;
    let end_utf16 = original[..end].encode_utf16().count() as u64;
    let mut frames = vec![
        initialize(),
        open(uri, "html", original),
        formatting(1, uri),
        range_formatting(2, uri, (0, 0), (0, end_utf16)),
        change(uri, 2, json!([{"text":expected}])),
        formatting(3, uri),
    ];
    for (i, s) in [
        "<custom-box/>",
        "<select><custom-box id='a'></custom-box></select>",
        "<custom-box><script>let x=1;</script></custom-box>",
        "<font-face id='a'></font-face>",
    ]
    .iter()
    .enumerate()
    {
        frames.push(change(uri, i as u64 + 3, json!([{"text":s}])));
        frames.push(formatting(i as u64 + 4, uri));
    }
    finish(&mut frames);
    let r = exchange(&["--stdio"], &frames);
    assert_eq!(reply(&r, 1)["result"][0]["newText"], expected);
    assert_eq!(
        reply(&r, 2)["result"][0]["newText"],
        &expected[..expected.find('>').unwrap() + 1]
    );
    for id in 3..=7 {
        assert_eq!(reply(&r, id)["result"], json!([]), "id {id}");
    }
}
