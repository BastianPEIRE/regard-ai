//! Étape 5 : différences entre deux analyses et affichage.

mod common;

use std::fs;

use common::{TestRepo, regardcode, stderr};
use regardcode::{
    diff::{self, Change},
    extract::extract,
};

/// "signe nom détails" pour chaque symbole changé.
fn changes(old: &str, new: &str) -> Vec<String> {
    let parse = |source: &str| extract("a.tsx", source.as_bytes()).unwrap();
    diff::symbols(parse(old), parse(new))
        .into_iter()
        .map(|c| {
            let sign = match c.change {
                Change::Added => "+",
                Change::Removed => "-",
                Change::Modified => "~",
            };
            let signature = if c.signature { " signature" } else { "" };
            let body = if c.body { " corps" } else { "" };
            format!("{sign} {}{signature}{body}", c.symbol.qualified_name)
        })
        .collect()
}

#[test]
fn compares_symbols() {
    let old = "function a() { return 1; } function b() {} function c() {}";
    let new = "function c(x) {} function a() { return 2; } function d() {}";
    assert_eq!(changes(old, new), ["~ c signature", "~ a corps", "+ d", "- b"]);
    assert_eq!(changes(old, old), [""; 0]);
    assert_eq!(changes(old, &format!("\n\n{old}")), [""; 0]);
}

#[test]
fn reports_only_the_innermost_change() {
    let class = |body: &str| format!("class K {{\n  a = 1;\n{body}}}");
    let base = class("  m() { const x = () => { return 1; }; }\n");
    let deep = class("  m() { const x = () => { return 2; }; }\n");
    assert_eq!(changes(&base, &deep), ["~ K.m.x corps"]);
    let added = class("  m() { const x = () => { return 1; }; }\n  n() {}\n");
    assert_eq!(changes(&base, &added), ["+ K.n"]);
    assert_eq!(changes(&added, &base), ["- K.n"]);
    assert_eq!(changes(&base, &base.replace("a = 1", "a = 2")), ["~ K corps"]);
    let both = deep.replace("a = 1", "a = 2");
    assert_eq!(changes(&base, &both), ["~ K corps", "~ K.m.x corps"]);
}

/// Aucun enfant n'explique la différence du corps complet : elle est signalée.
#[test]
fn reports_reordering_and_reformatting() {
    assert_eq!(changes("class K { a() {} b() {} }", "class K { b() {} a() {} }"), ["~ K corps"]);
    assert_eq!(changes("function f() { go(); }", "function f() {\n  go();\n}"), ["~ f corps"]);
}

fn analyze(test: &TestRepo, args: &[&str]) -> String {
    let out = regardcode(&test.root, &[&["analyze"], args].concat());
    assert!(out.status.success(), "{}", stderr(&out));
    // Dates et commits changent à chaque exécution.
    let text = String::from_utf8(out.stdout).unwrap();
    let lines = text.lines().filter(|l| !l.starts_with("Analyse #") && !l.starts_with("Comparée"));
    lines.collect::<Vec<_>>().join("\n").trim().to_owned()
}

#[test]
fn prints_two_successive_analyses() {
    let test = TestRepo::new();
    test.write("src/cart.ts", "export class Cart {\n  add() {}\n  total() { return 1; }\n}\n");
    test.write("src/old.ts", "export const old = () => 1;\n");
    test.write("src/same.ts", "export function same() {}\n");
    test.write("src/table.ts", "export const users = table({ id: 1 });\n");
    test.write("style.css", "a {}");
    assert_eq!(
        analyze(&test, &[]),
        "Première analyse, rien à comparer.\n\n5 fichiers, 1 classe, 2 fonctions, 2 méthodes, 1 constante\n\n\
         Code mort : 0 problème"
    );
    assert_eq!(analyze(&test, &[]), "Aucun changement depuis l'analyse #1.");

    test.write(
        "src/cart.ts",
        "export class Cart {\n  add(id: string) {}\n  clear() {\n    return 0;\n  }\n}\n",
    );
    test.write("src/new.ts", "export function fresh() {}\n");
    fs::remove_file(test.root.join("src/old.ts")).unwrap();
    test.write("style.css", "b {}");
    test.write("src/table.ts", "export const users = table({ id: 2 });\nconst { GET } = x;\n");
    let expected = "\
~ src/cart.ts
    ~ méthode Cart.add (signature)  l. 2
    + méthode Cart.clear  l. 3-5
    - méthode Cart.total

+ src/new.ts
    + fonction fresh  l. 1

- src/old.ts
    - fonction old

~ src/table.ts
    ~ constante users (valeur)  l. 1
    + constante GET  l. 2

~ style.css

Fichiers  : +1 ajoutés, -1 supprimés, ~3 modifiés
Symboles  : +3 ajoutés, -2 supprimés, ~2 modifiés

Code mort : +0 apparus, -0 disparus, 0 au total";
    assert_eq!(analyze(&test, &[]), expected);
    assert_eq!(
        analyze(&test, &["--force"]),
        "Aucun contenu de fichier n'a changé.\n\n\
         Code mort : +0 apparus, -0 disparus, 0 au total"
    );
}

#[test]
fn warns_about_broken_files() {
    let test = TestRepo::new();
    test.write("a.ts", "export function a() {}\n");
    analyze(&test, &[]);
    test.write("a.ts", "export function a() {}\nexport function (");
    let text = analyze(&test, &[]);
    assert!(text.starts_with("~ a.ts\n\nFichiers"), "{text}");
    assert!(
        text.contains("a.ts ne parse pas, dernier état valide conservé.\n    ligne 2"),
        "{text}"
    );

    // La comparaison reprend à partir du dernier état valide.
    test.write("a.ts", "export function a() {}\nexport function b() {}\n");
    let text = analyze(&test, &[]);
    assert!(text.starts_with("~ a.ts\n    + fonction b  l. 2\n\n"), "{text}");
    assert!(!text.contains("Attention"), "{text}");
}

#[test]
fn header_shows_commit_agent_and_session() {
    let test = TestRepo::new();
    test.write("a.ts", "");
    let first = |args: &[&str]| {
        let out = regardcode(&test.root, &[&["analyze", "--force"], args].concat());
        String::from_utf8(out.stdout).unwrap().lines().next().unwrap().to_owned()
    };
    assert!(first(&[]).ends_with(" UTC · aucun commit"));
    test.commit_all("init");
    let commit = test.git(&["rev-parse", "HEAD"])[..7].to_owned();
    let line = first(&["--agent", "claude", "--session", "42"]);
    assert!(line.starts_with("Analyse #2 · "), "{line}");
    assert!(line.ends_with(&format!(" · commit {commit} · agent claude · session 42")), "{line}");
}
