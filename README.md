# rx-lsp 0.2.0

Rust製の軽量なスタンドアロンLSPサーバー。18言語・形式のソースを独自の字句解析・宣言解析で読み、コードナビゲーションと正規表現の構文検査を1プロセスで提供します。外部の言語サーバーや対象言語のランタイムは起動せず、コード・正規表現を実行せず、ネットワーク通信もしません。型検査やコンパイラの代替ではありません。

## コード解析（開発版・0.2.0）

- 宣言一覧（アウトライン）、定義・型定義への移動、実装候補、参照・ハイライト
- 名前変更（候補が曖昧、索引が不完全、またはファイルが変わった場合は安全側に拒否）
- 補完、ホバー、引数ヒント、折りたたみ、選択範囲、括弧の対応診断
- Rust、Python、JavaScript、TypeScript（JSX/TSX含む）、C、C++、Go、Java、C#、PHP、Ruby、Swift、Kotlin、Bash、Lua、HTML、CSS、JSON。HTMLの埋め込みコード、CSSのセレクタ・変数、JSONのキーと構造など、形式ごとに意味のある機能を提供します。すべての言語で全機能が同じ精度で使えるわけではありません。
- ワークスペースの対象ファイルをバックグラウンドで索引化し、開いているバッファの内容を優先します。依存・ビルドディレクトリやシンボリックリンクを追跡せず、ファイル数・サイズ・索引量・探索深さを制限しています。
- 正規表現の従来の検査・ホバーは残っています。別の言語サーバーと併用する場合は `--regex-only` で正規表現だけにできます。

### 対応範囲

| 言語・形式 | コード解析の主な対象 | 名前変更 |
|---|---|---|
| Rust、Go、Swift、Kotlin | 宣言・ローカルスコープ・型／メンバー候補・中括弧構造 | 静的に確認できる範囲 |
| C、C++、Java、C# | 宣言・関数・型／メンバー候補・スコープ | 静的に確認できる範囲。同名オーバーロードは一括扱いの場合あり |
| Python、JavaScript、TypeScript、PHP、Ruby、Bash、Lua | 宣言・ローカルスコープ・関数・静的な参照候補 | 動的な名前・不確定なスコープ等は拒否 |
| HTML | 要素、明示的なアンカーと相対リンク、対応する埋め込みコード | 埋め込みコードの確認できる範囲。アンカーの名前変更は対象外 |
| CSS | セレクタ、変数、構造 | DOMや別ファイル等への影響が確認できない場合は拒否 |
| JSON | キーのアウトライン、折りたたみ、構造 | 対象外（重複キーの診断や完全なJSON Schema意味検査も対象外） |

定義・参照・補完・ホバー・引数ヒントは、言語と構文ごとに対象範囲が異なります。誤った参照の候補が出る可能性があるため、名前変更の適用前にエディター側でも変更箇所と対象バッファの現状態を確認してください。

## すぐに使う

このリポジトリはソース配布用です。ビルドにはRustのstableツールチェーンとCargoが必要です。対象言語のランタイム、外部LSP、Python、Neovimはサーバーの実行には必要ありません。

```sh
cargo build --locked --release
```

Linux・macOSでは `target/release/rx-lsp --version`、WindowsではPowerShellから `.	arget
elease
x-lsp.exe --version` で確認できます。PATH上にインストールする場合は以下を実行します。

```sh
cargo install --locked --path .
rx-lsp --version
```

起動引数は `--stdio` です。引数を省略しても標準入出力で待ち受けます。既存の言語サーバーと併用して正規表現検査だけを使用する場合は `--stdio --regex-only` を指定してください。

### 動作確認状況

| OS・CPU | 開発時のネイティブ検証 |
|---|---|
| Linux x86-64 | 実行、18形式の実stdioテスト、Rustテスト、Clippy |
| macOS Apple Silicon | 実行、18形式の実stdioテスト、Rustテスト、Clippy |
| Windows x86-64 | この統合版の実機検証は未実施 |
| macOS Intel | この統合版の実機検証は未実施 |
| Linux ARM64 | この統合版の実機検証は未実施 |

開発時のLinux/macOS検証は、オフライン環境で利用可能だった未使用derive系の一部の依存バージョンを含む一時的なロックで行いました。リポジトリには元の `Cargo.lock` を保持しています。元のロックでのビルドとCIは公開後に確認する必要があります。最小Rustバージョンは未確定です。

### エディターの設定

[editors/rx-lsp.json](editors/rx-lsp.json) はエディター組み込み用の設定例です。インストール済みなら `command` を `rx-lsp` とし、それ以外はビルドした実行ファイルの絶対パスを指定してください。`args` は `["--stdio"]` です。エディターが使用する設定形式に読み替えてください。

- `languages` と `aliases` を利用して対象言語を判定します。JSX・TSXでは元の言語ID（`javascriptreact`、`typescriptreact` 等）を `didOpen` に渡してください。
- 診断はサーバーとURIの組で管理し、複数LSPの診断がある場合はエディター側で統合してください。
- Neovim 0.11以降では [editors/neovim.lua](editors/neovim.lua) を読み込んでください。実行ファイルをPATHに置くか、設定の `cmd` を絶対パスに変更します。

Pythonの `re.compile(r"[abc")` で診断が表示され、`re.compile(r"[abc]")` に直すと消えます。JavaScriptの `/\d+/gi` ではエスケープやフラグの説明をホバーで確認できます。

## 解析対象

| 言語・形式 | 主な検出例と検査範囲 |
|---|---|
| Rust | `Regex::new(r"\d+")`。regex-syntaxのASTパーサーを使用 |
| Python | `re.compile`、`re.search`、`re.sub` など。名前付きグループ、後方参照、詳細モード |
| JavaScript | `/foo/gi`、`new RegExp("foo", "gi")`。フラグ重複、Unicode集合 |
| TypeScript | JavaScriptと同じ構文。JSX・TSX内の式にも対応 |
| C | `regcomp` の第2引数。既知のオプションからPOSIX BREとEREを判別 |
| C++ | `std::regex re(R"([a-z]+)")`、`std::wregex`。既定のECMAScript、basic、extendedなど |
| Go | `regexp.MustCompile`、`regexp.MatchString` など。先読み・後読み、後方参照、反復上限 |
| Java | `Pattern.compile`、`String.matches`、`replaceAll` など。入れ子の文字クラス |
| C# | `new Regex`、`Regex.IsMatch`、`GeneratedRegex` など。逐語的文字列も認識 |
| PHP | `preg_match`、`preg_replace` など。PCREの区切り文字と修飾子 |
| Ruby | スラッシュ形式、`%r{...}`、`Regexp.new`、`Regexp.compile` |
| Swift | 正規表現リテラル、`Regex`、`NSRegularExpression(pattern:)` |
| Kotlin | `Regex`、`.toRegex()`。JVMの構文を想定 |
| Bash | `[[ $x =~ ^[a-z]+$ ]]` の引用・変数展開のない右辺 |
| Lua | `string.match`、`s:gsub` など。Lua固有の `%b`、`%f`、キャプチャ参照 |
| HTML | `<input pattern="...">` のUnicode集合、JavaScriptのscript要素 |
| CSS | `@-moz-document regexp("...")`、明示的な `/* regex */ "..."`。通常の宣言値は除外 |
| JSON | JSON Schemaの `pattern` の値と `patternProperties` のキー。JSONC・JSON5の一部にも対応 |

`regex` と `regexp` の言語IDでは、各行を区切り文字なしの独立した式として共通構文を検査できます。

## 精度と制約

- 正規表現本体が1行に収まる静的なリテラルを主な対象としています。動的に組み立てる式、複数行に分かれたフラグ、別名インポートなどは検出できないことがあります。
- 各言語の構文検査は部分的です。RustはAST生成後の意味検査を行いません。他の言語は括弧・文字クラス・量指定子などを軽量な専用処理で検査します。言語やバージョン固有の拡張、Unicode名、後読みの固定長制約などは完全に検証できません。
- ホスト言語の型情報は使用しません。Javaの同名メソッド、JSの除算や編集中の不完全な式、特殊な文字列エスケープ、深い入れ子などで誤診断・見逃しが起こり得ます。JSONではスキーマ宣言がなくても対象キーを検査し、コンテナの文脈は32階層まで追跡します。
- 標準入出力、UTF-16位置、差分同期と全文置換、診断通知、ホバーに対応します。開いている文書、診断、字句解析状態とコード解析結果、ワークスペースの宣言索引を保持します。文書を閉じるとバッファを破棄し、索引は必要に応じてファイルから更新します。
- 検査は1式64 KiBまで、診断は1式につき最初の1件・1文書最大100件、ホバー表示は式の先頭256文字までです。受信メッセージと単一文書の上限は各32 MiB、開いている文書は256件・原文合計64 MiB、URIは16 KiBです。

### コード解析の制約

コード解析は型情報・ビルド設定・依存ライブラリを完全には追わない軽量な推定です。複雑なジェネリクス、マクロ、条件付きコンパイル、動的スコープ、名前の衝突などは見逃す場合があります。外部SDKやパッケージの型検査は行いません。完全な型推論や言語仕様準拠の診断、コンパイラ相当の自動リファクタリングは対象外です。曖昧な定義・参照を推測する場合があるため、名前変更の適用前にはエディター側でも編集内容と対象バッファの現状態を確認してください。

コード解析の対象は1ファイル1 MiBまでです。大きい文書（256 KiB超）は要求時までコード解析を遅延し、古い索引結果を返さないようにします。ワークスペース索引は最大20,000ファイル、索引対象の元テキスト量64 MiB、宣言・メタデータ25万件、探索深さ32階層、索引のURIペイロードは32 MiBが上限です。完全性が確認できないワークスペースで全体の名前変更は行いません。アウトライン最大10,000項目、階層64段、補完300項目、ワークスペースシンボル500項目、参照・名前変更10,000候補、折りたたみ10,000項目、選択範囲64箇所・親64段を上限とします。これらは入力・件数の上限であり、OS上の物理メモリ上限ではありません。

## ソースからの導入と検証

この開発版は既存のRustツールチェーンで検証しています。ソース版のプロジェクトルートで実行します。

```sh
cargo install --locked --path .
rx-lsp --version
```

開発時の検証手順です。PythonとNeovimは各テストを実行する場合にのみ必要です。

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
cargo build --locked --release
python3 scripts/benchmark.py target/release/rx-lsp
python3 scripts/code_smoke.py target/release/rx-lsp
PATH="$PWD/target/release:$PATH" nvim --headless -u NONE -l tests/neovim.lua
```

[計測スクリプト](scripts/benchmark.py) はまず18種類の診断・ホバー・修正・クローズをテストします。その後は各言語のサンプルを1万行に複製し、中央の行で空白と改行をそれぞれ60回交互に挿入・削除します。時間は通知の送信から診断受信までの中央値、ピークRSSはLinuxのプロセス単位です。通信テストだけなら `--smoke-only` を実行ファイルの前に指定します。

配布用アーカイブの組み立て補助は [scripts/package.py](scripts/package.py) です。5ターゲットの個別ビルド・対象OSでの検証・依存ライセンス通知・プロジェクトのMITライセンス通知を含める必要があります。現時点ではこのリポジトリから自動でリリースを公開しません。

## ライセンス、依存関係

このプロジェクトは [MIT License](LICENSE) で公開します。直接依存は `serde_json` と `regex-syntax`（それぞれMITまたはApache-2.0）で、依存バージョンは `Cargo.lock` で固定しています。依存コードやビルド成果物はリポジトリに同梱していません。配布物を公開する前に、対象の依存およびツールチェーンのライセンス通知を確認してください。
