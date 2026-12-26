//! `docs/COMMANDS.md` 2 章（画面と機能ごとのコマンド）と、API のルート・引数を組み立てる関数の照合。
//! 失敗したら、どちらが正しいかを決めて直す（文書が古いのか、実装が仕様から外れたのか）。

use std::collections::BTreeSet;

const DOC: &str = include_str!("../../../docs/COMMANDS.md");
const ROUTER: &str = include_str!("../src/lib.rs");
const BUILDERS: &str = include_str!("../../wslc-commands/src/lib.rs");

const METHODS: [&str; 5] = ["get", "post", "put", "patch", "delete"];

/// 2 章の表の行を、列に分けたもの。
fn rows() -> Vec<Vec<&'static str>> {
    let chapter = DOC.split("\n## ").find(|c| c.starts_with("2. ")).expect("2 章");
    chapter
        .lines()
        .filter(|l| l.starts_with("| ") && !l.starts_with("| 表示・操作"))
        .map(|l| l.trim_matches('|').split('|').map(str::trim).collect())
        .collect()
}

fn quoted(cell: &str) -> impl Iterator<Item = &str> {
    cell.split('`').skip(1).step_by(2)
}

/// `router` の `.route("…", get(…).post(…))` → `GET /…`。
fn routes() -> BTreeSet<String> {
    let api = ROUTER.split("let api = Router::new()").nth(1).and_then(|r| r.split("Router::new()\n").next()).expect("api のルート");
    let mut out = BTreeSet::new();
    for r in api.split(".route(\"").skip(1) {
        let (path, handlers) = r.split_once('"').unwrap();
        for m in METHODS.iter().filter(|m| handlers.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').any(|w| w == **m)) {
            // `map::get` のような関数名を、メソッドと取り違えない
            if [format!(" {m}("), format!(".{m}("), format!("::{m}(")].iter().any(|p| handlers.contains(p.as_str())) {
                out.insert(format!("{} {path}", m.to_uppercase()));
            }
        }
    }
    out
}

#[test]
fn every_route_is_in_the_document() {
    let code = routes();
    assert!(code.len() > 80, "ルートを読み取れていません: {}", code.len());
    let doc: BTreeSet<String> = rows().iter().flat_map(|r| quoted(r[1])).map(String::from).collect();
    let only = |a: &BTreeSet<String>, b: &BTreeSet<String>| a.difference(b).cloned().collect::<Vec<_>>();
    assert_eq!((only(&code, &doc), only(&doc, &code)), (vec![], vec![]), "左：文書に無いルート、右：コードに無いルート");
}

#[test]
fn named_builders_exist() {
    for r in rows() {
        for name in quoted(r[2]).filter(|n| n.contains('_') || *n == "version") {
            assert!(BUILDERS.contains(&format!("\npub fn {name}(")), "wslc-commands に {name} がありません（{}）", r[0]);
        }
    }
}
