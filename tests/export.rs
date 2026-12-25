//! Commande `export` : formats, fraîcheur, code mort, et absence d'écriture.

mod common;

use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::SystemTime,
};

use common::{TestRepo, git_in, regardcode, stderr};
use rusqlite::Connection;
use serde_json::{Value, json};

const HEADER: &str = "C classe, F fonction, M méthode, K constante. nom:début-fin {contenu}\n";

fn run(dir: &Path, args: &[&str]) -> (String, String) {
    let out = regardcode(dir, args);
    assert!(out.status.success(), "{args:?} : {}", stderr(&out));
    (String::from_utf8(out.stdout.clone()).unwrap(), stderr(&out))
}

fn md(test: &TestRepo, args: &[&str]) -> String {
    run(&test.root, &[&["export", "--format", "md"], args].concat()).0
}

fn json(test: &TestRepo, args: &[&str]) -> Value {
    let text = run(&test.root, &[&["export", "--format", "json"], args].concat()).0;
    assert_eq!(text.lines().count(), 1);
    serde_json::from_str(&text).unwrap()
}

fn failure(test: &TestRepo, args: &[&str]) -> String {
    let out = regardcode(&test.root, &[&["export", "--format", "md"], args].concat());
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());
    stderr(&out)
}

/// Tout ce qui suit la légende.
fn body(text: &str) -> &str {
    &text[text.find(HEADER).unwrap() + HEADER.len()..]
}

fn analyze(test: &TestRepo) {
    run(&test.root, &["analyze"]);
}

fn sample() -> TestRepo {
    let test = TestRepo::new();
    test.write("package.json", "{}");
    test.write(
        "lib/a.ts",
        "export const LIMIT = 1;\nexport class A {\n  get x() {\n    return 1;\n  }\n}\n",
    );
    test.write("lib/b.ts", "export function b() {\n  function inner() {}\n}\n");
    test.write("lib/style.css", "a {}");
    test.write("lib/ui/c.tsx", "export const api = { url: 1, list() {} };\n");
    test
}

fn fake_findings(test: &TestRepo, names: &[(&str, &str, Option<&str>)], diagnostics: Value) {
    let finding = |(rule, path, name): &(&str, &str, Option<&str>)| {
        json!({
            "rule": rule, "finding_id": format!("{rule}:{path}:{name:?}"),
            "location": { "path": path, "line": 1 }, "details": { "export_name": name },
        })
    };
    let findings: Vec<_> = names.iter().map(finding).collect();
    let output =
        json!({ "kind": "dead-code", "findings": findings, "workspace_diagnostics": diagnostics });
    test.fake("output", &output.to_string());
}

// --- Formats ---

#[test]
fn renders_compact_markdown() {
    let test = sample();
    analyze(&test);
    let text = md(&test, &[]);
    assert!(text.starts_with("# repo · analyse #1 · 20"), "{text}");
    assert!(text.lines().nth(1) == Some("À jour avec le disque."), "{text}");
    assert_eq!(
        body(&text),
        "\n## ./\nsans symbole : package.json\n\
         \n## lib/\n\
         a.ts  K LIMIT:1 · C A:2-6 {M get x:3-5}\n\
         b.ts  F b:1-3 {F inner:2}\n\
         sans symbole : style.css\n\
         \n## lib/ui/\n\
         c.tsx  K api:1 {M list:1}\n"
    );
}

#[test]
fn renders_versioned_json() {
    let test = sample();
    analyze(&test);
    let all = json(&test, &["lib/a.ts"]);
    let keys: Vec<_> = all.as_object().unwrap().keys().map(String::as_str).collect();
    let mut expected = vec![
        "format_version",
        "analysis",
        "previous_analysis",
        "filters",
        "up_to_date",
        "stale_files",
        "files",
        "dead_code",
    ];
    expected.sort();
    assert_eq!(
        {
            let mut k = keys;
            k.sort();
            k
        },
        expected
    );
    assert_eq!(all["format_version"], 1);
    assert_eq!(all["analysis"]["id"], 1);
    assert_eq!(all["up_to_date"], true);
    assert_eq!(all["dead_code"], Value::Null);
    assert_eq!(all["filters"], json!(["lib/a.ts"]));
    assert_eq!(
        all["files"],
        json!([{
            "path": "lib/a.ts", "stale": false, "parse_error": null,
            "symbols": [
                { "kind": "constant", "name": "LIMIT", "start_line": 1, "end_line": 1,
                  "children": [] },
                { "kind": "class", "name": "A", "start_line": 2, "end_line": 6, "children": [
                    { "kind": "method", "name": "A.get x", "start_line": 3, "end_line": 5,
                      "children": [] }
                ] }
            ]
        }])
    );
}

#[test]
fn filters_by_path() {
    let test = sample();
    test.write("lib2/d.ts", "");
    analyze(&test);
    let paths = |dir: &Path, args: &[&str]| -> Vec<String> {
        let args = [&["export", "--format", "json"], args].concat();
        let json: Value = serde_json::from_str(&run(dir, &args).0).unwrap();
        let files = json["files"].as_array().unwrap();
        files.iter().map(|f| f["path"].as_str().unwrap().to_owned()).collect()
    };
    let lib = ["lib/a.ts", "lib/b.ts", "lib/style.css", "lib/ui/c.tsx"];
    for filter in ["lib", "lib/", "./lib", "lib2/../lib"] {
        assert_eq!(paths(&test.root, &[filter]), lib, "{filter}");
    }
    assert_eq!(paths(&test.root, &["lib/ui", "lib/b.ts"]), ["lib/b.ts", "lib/ui/c.tsx"]);
    assert_eq!(paths(&test.root, &["."]).len(), 6);
    // Relatif au dossier courant, comme Git.
    assert_eq!(paths(&test.root.join("lib"), &["ui"]), ["lib/ui/c.tsx"]);
    assert_eq!(paths(&test.root.join("lib"), &["../lib2"]), ["lib2/d.ts"]);
    // Sans filtre, tout le dépôt, même depuis un sous-dossier.
    assert_eq!(paths(&test.root.join("lib"), &[]).len(), 6);

    assert!(failure(&test, &["li"]).contains("aucun fichier connu dans li"));
    assert!(failure(&test, &["../ailleurs"]).contains("hors du dépôt"));
}

#[test]
fn exports_only_changes() {
    let test = sample();
    analyze(&test);
    assert!(failure(&test, &["--changes"]).contains("n'a rien à comparer"));

    test.write("lib/b.ts", "export function b() {\n  return 1;\n}\nexport const N = 1;\n");
    fs::remove_file(test.root.join("lib/ui/c.tsx")).unwrap();
    test.write("lib/style.css", "b {}");
    analyze(&test);
    let text = md(&test, &["--changes"]);
    assert!(text.contains("Changements depuis l'analyse #1. "), "{text}");
    assert_eq!(
        body(&text),
        "\n## lib/\n\
         ~ b.ts  ~F b:1-3 (corps) · +K N:4 · -F b.inner\n\
         ~ style.css\n\
         \n## lib/ui/\n\
         - c.tsx  -K api · -M api.list\n"
    );

    let all = json(&test, &["--changes", "lib/b.ts"]);
    assert_eq!(all["previous_analysis"]["id"], 1);
    let file = &all["files"][0];
    assert_eq!(file["change"], "modified");
    assert_eq!(
        file["symbols"],
        json!([
            { "kind": "function", "name": "b", "change": "modified", "signature_changed": false,
              "body_changed": true, "start_line": 1, "end_line": 3 },
            { "kind": "constant", "name": "N", "change": "added", "start_line": 4, "end_line": 4 },
            { "kind": "function", "name": "b.inner", "change": "removed", "start_line": null,
              "end_line": null },
        ])
    );
    // Un fichier supprimé reste un filtre valable.
    assert!(md(&test, &["--changes", "lib/ui"]).contains("- c.tsx"));

    run(&test.root, &["analyze", "--force"]);
    assert!(md(&test, &["--changes"]).contains("Aucun fichier n'a changé"));
}

#[test]
fn marks_broken_files() {
    let test = sample();
    analyze(&test);
    test.write("lib/b.ts", "\n\nexport function (");
    test.write("lib/new.ts", "class {");
    analyze(&test);
    let text = md(&test, &[]);
    assert!(text.contains("b.ts [erreur de syntaxe]  F b:1-3 {F inner:2}"), "{text}");
    assert!(text.contains("sans symbole : new.ts [erreur de syntaxe], style.css"), "{text}");
    assert!(text.contains("lignes du dernier état valide"), "{text}");
    assert!(json(&test, &["lib/b.ts"])["files"][0]["parse_error"].is_string());
}

// --- Fraîcheur ---

#[test]
fn reports_modified_deleted_and_created_files() {
    let test = sample();
    test.commit_all("init");
    analyze(&test);
    test.write("lib/a.ts", "// décale tout\nexport const LIMIT = 1;\n");
    fs::remove_file(test.root.join("lib/b.ts")).unwrap();
    test.write("lib/created.ts", "export const z = 1;");
    test.write("ignored.log", "");
    test.write(".gitignore", "*.log\n");

    let (text, warning) = run(&test.root, &["export", "--format", "md"]);
    let expected = "ATTENTION : le disque a changé depuis l'analyse \
                    (1 modifié, 1 supprimé, 2 créés).";
    assert!(text.lines().nth(1).unwrap().starts_with(expected), "{text}");
    assert!(warning.starts_with(expected), "{warning}");
    assert!(!text.contains("À jour"), "{text}");
    assert!(text.contains("\na.ts [périmé]  K LIMIT:1"), "{text}");
    assert!(text.contains("\nb.ts [périmé : supprimé]  F b:1-3"), "{text}");
    let elsewhere = "Périmés absents de cette vue : .gitignore (créé), lib/created.ts (créé)\n";
    assert!(text.contains(elsewhere), "{text}");
    assert!(!text.contains("ignored.log"), "{text}");

    let all = json(&test, &["lib/ui"]);
    assert_eq!(all["up_to_date"], false);
    assert_eq!(
        all["stale_files"],
        json!([
            { "path": ".gitignore", "change": "added" },
            { "path": "lib/a.ts", "change": "modified" },
            { "path": "lib/b.ts", "change": "removed" },
            { "path": "lib/created.ts", "change": "added" },
        ])
    );
    assert_eq!(all["files"][0]["stale"], false);
    // Un fichier créé est connu, même sans symboles.
    assert!(md(&test, &["lib/created.ts"]).contains("lib/created.ts (créé)"));

    // Un commit ne rend rien périmé, et une nouvelle analyse remet tout à jour.
    analyze(&test);
    test.commit_all("suite");
    assert_eq!(json(&test, &[])["up_to_date"], true);
}

/// Dans ces deux cas, Git a besoin d'objets du dépôt pour ajouter un fichier.
#[test]
fn reports_no_false_change_with_crlf_or_a_sparse_index() {
    let test = TestRepo::new();
    test.write("a.ts", "export const a = 1;\r\n");
    test.commit_all("init");
    test.git(&["config", "core.autocrlf", "true"]);
    test.write("a.ts", "export const a = 2;\r\n");
    analyze(&test);
    assert_eq!(json(&test, &[])["stale_files"], json!([]));

    let test = sample();
    test.write("other/deep/d.ts", "export const d = 1;");
    test.commit_all("init");
    test.git(&["sparse-checkout", "set", "--cone", "--sparse-index", "lib"]);
    assert!(test.git(&["ls-files", "--sparse"]).contains("other/"));
    analyze(&test);
    let before = state(&test.root);
    assert_eq!(json(&test, &[])["stale_files"], json!([]));
    assert_same_state(&test.root, &before);
}

// --- Code mort ---

#[test]
fn exports_dead_code() {
    let test = sample();
    fake_findings(
        &test,
        &[
            ("unused-export", "lib/a.ts", Some("LIMIT")),
            ("unused-export", "lib/a.ts", Some("A")),
            ("unused-file", "lib/b.ts", None),
            ("unused-file", "lib/ui/c.tsx", None),
        ],
        json!([]),
    );
    analyze(&test);
    assert!(!md(&test, &[]).contains("Code mort"));
    let text = md(&test, &["--dead-code"]);
    assert_eq!(
        &text[text.find("# Code mort").unwrap()..],
        "# Code mort (Fallow 4.0.1) : 4 problèmes\n\
         \n## unused-export (2)\nlib/a.ts  A:1 · LIMIT:1\n\
         \n## unused-file (2)\nlib/  b.ts\nlib/ui/  c.tsx\n"
    );
    let text = md(&test, &["--dead-code", "lib/ui"]);
    assert!(text.contains("(Fallow 4.0.1) : 1 problème dans ce filtre\n"), "{text}");

    let dead_code = json(&test, &["--dead-code", "lib/b.ts"])["dead_code"].clone();
    assert_eq!(
        dead_code,
        json!({
            "status": "ok", "fallow_version": "4.0.1", "message": null, "reference": null,
            "findings": [{ "rule": "unused-file", "path": "lib/b.ts", "name": null, "line": 1,
                           "stale": false }]
        })
    );

    // Zéro n'est affiché que si Fallow a vraiment vérifié.
    fake_findings(&test, &[], json!([]));
    run(&test.root, &["analyze", "--force"]);
    assert!(md(&test, &["--dead-code"]).ends_with("# Code mort (Fallow 4.0.1) : 0 problème\n"));
    assert_eq!(json(&test, &["--dead-code"])["dead_code"]["findings"], json!([]));
}

#[test]
fn exports_dead_code_changes() {
    let test = sample();
    fake_findings(&test, &[("unused-export", "lib/a.ts", Some("old"))], json!([]));
    analyze(&test);
    fake_findings(&test, &[("unused-export", "lib/a.ts", Some("new"))], json!([]));
    run(&test.root, &["analyze", "--force"]);
    let text = md(&test, &["--dead-code", "--changes"]);
    assert_eq!(
        &text[text.find("# Code mort").unwrap()..],
        "# Code mort (Fallow 4.0.1) : +1 apparus, -1 disparus\n\
         \n## + unused-export (1)\nlib/a.ts  new:1\n\
         \n## - unused-export (1)\nlib/a.ts  old\n"
    );
    let dead_code = json(&test, &["--dead-code", "--changes"])["dead_code"].clone();
    assert_eq!(dead_code["findings"][1]["change"], "removed");
    assert_eq!(dead_code["findings"][1]["line"], Value::Null);
    assert_eq!(
        dead_code["reference"],
        json!({ "analysis_id": 1, "status": "ok", "findings_count": 1 })
    );
}

#[test]
fn never_shows_zero_when_fallow_was_unavailable() {
    let test = sample();
    fake_findings(&test, &[("unused-file", "lib/b.ts", None)], json!([]));
    analyze(&test);
    test.fake("version", "9.9.9");
    run(&test.root, &["analyze", "--force"]);
    for args in [&["--dead-code"][..], &["--dead-code", "--changes"]] {
        let text = md(&test, args);
        let section = &text[text.find("# Code mort").unwrap()..];
        assert!(section.contains(" : NON VÉRIFIÉ, ce n'est pas zéro\n"), "{section}");
        assert!(section.contains("la version 9.9.9 de Fallow est installée"), "{section}");
        assert!(section.contains("À faire : installe-le"), "{section}");
        assert!(section.contains("1 problème dans l'analyse #1."), "{section}");
        assert!(!section.contains("disparus") && !section.contains("0 problème"), "{section}");
        let dead_code = json(&test, args)["dead_code"].clone();
        assert_eq!(dead_code["status"], "unavailable");
        assert_eq!(dead_code["findings"], Value::Null);
        assert_eq!(dead_code["reference"]["analysis_id"], 1);
    }
}

#[test]
fn says_when_fallow_was_degraded_or_failed() {
    let test = sample();
    let diagnostics = json!([{ "path": "node_modules", "kind": "node-modules-missing", "degrades_analysis": true }]);
    fake_findings(&test, &[], diagnostics);
    analyze(&test);
    let text = md(&test, &["--dead-code"]);
    assert!(text.contains("ATTENTION : Fallow en mode dégradé"), "{text}");
    assert!(text.contains("À faire : lance `npm install`"), "{text}");
    assert_eq!(json(&test, &["--dead-code"])["dead_code"]["status"], "degraded");

    test.fake("exit", "2");
    run(&test.root, &["analyze", "--force"]);
    let text = md(&test, &["--dead-code"]);
    assert!(text.contains("NON VÉRIFIÉ") && text.contains("Fallow a échoué"), "{text}");
}

// --- Aucune écriture ---

/// Contenu et date de tous les fichiers et dossiers.
fn state(dir: &Path) -> BTreeMap<PathBuf, (Vec<u8>, SystemTime)> {
    let mut all = BTreeMap::new();
    let mut pending = vec![dir.to_owned()];
    while let Some(path) = pending.pop() {
        let meta = fs::symlink_metadata(&path).unwrap();
        let content = if meta.is_file() { fs::read(&path).unwrap() } else { Vec::new() };
        if meta.is_dir() {
            pending.extend(fs::read_dir(&path).unwrap().map(|entry| entry.unwrap().path()));
        }
        all.insert(path, (content, meta.modified().unwrap()));
    }
    all
}

fn assert_same_state(dir: &Path, before: &BTreeMap<PathBuf, (Vec<u8>, SystemTime)>) {
    let after = state(dir);
    let paths = before.keys().chain(after.keys());
    let changed: Vec<_> = paths.filter(|path| before.get(*path) != after.get(*path)).collect();
    assert!(changed.is_empty(), "modifiés : {changed:?}");
}

fn set_writable(dir: &Path, writable: bool) {
    for path in state(dir).keys() {
        let mode = fs::metadata(path).unwrap().permissions().mode();
        let mode = if writable { mode | 0o200 } else { mode & !0o222 };
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }
}

#[test]
fn writes_nothing_even_with_a_changed_worktree() {
    let test = sample();
    test.commit_all("init");
    analyze(&test);
    analyze(&test);
    run(&test.root, &["analyze", "--force"]);
    test.git(&["config", "core.splitIndex", "true"]);
    let hook = test.root.join(".git/hooks/post-index-change");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(&hook, "#!/bin/sh\ntouch \"$(git rev-parse --git-common-dir)/hook-ran\"\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    test.write("lib/a.ts", "export const changed = 1;");
    test.write("created.ts", "export const created = 1;");

    let before = state(&test.root);
    set_writable(&test.root.join(".git"), false);
    for args in [&[][..], &["--changes", "--dead-code"], &["lib"]] {
        md(&test, args);
        json(&test, args);
    }
    set_writable(&test.root.join(".git"), true);
    assert_same_state(&test.root, &before);
}

#[test]
fn creates_nothing_without_an_analysis() {
    let test = sample();
    let before = state(&test.root);
    assert!(failure(&test, &[]).contains("lance d'abord `regardcode analyze`"));
    assert_same_state(&test.root, &before);
}

/// Après un arrêt brutal, les dernières données sont encore dans le WAL.
#[test]
fn reads_data_still_in_the_wal() {
    let test = sample();
    analyze(&test);
    let database = test.root.join(".git/regardcode/regardcode.db");
    let writer = Connection::open(&database).unwrap();
    writer.execute("UPDATE analyses SET agent = 'dans-le-wal'", []).unwrap();
    assert!(database.with_file_name("regardcode.db-wal").metadata().unwrap().len() > 0);
    let before = state(&test.root);
    assert_eq!(json(&test, &[])["analysis"]["agent"], "dans-le-wal");
    assert_same_state(&test.root, &before);
}

/// Une base d'une ancienne version est convertie dans la copie seulement.
#[test]
fn reads_an_old_database_without_migrating_it() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/v1");
    let test = TestRepo::new();
    for state in ["first", "second"] {
        for path in ["package.json", "src/config.ts", "src/api.ts", "src/broken.ts"] {
            test.write(path, &fs::read_to_string(fixture.join(state).join(path)).unwrap());
        }
        test.git(&["add", "-A"]);
    }
    let data = test.root.join(".git/regardcode");
    fs::create_dir_all(&data).unwrap();
    fs::copy(fixture.join("regardcode.db"), data.join("regardcode.db")).unwrap();
    let before = state(&test.root);
    let text = md(&test, &["src/config.ts"]);
    assert!(text.contains("config.ts  K LIMIT:1 · K labels:2 · F label:4-6"), "{text}");
    assert_same_state(&test.root, &before);
}

#[test]
fn uses_the_analysis_of_the_current_worktree() {
    let test = sample();
    test.commit_all("init");
    let linked = test.add_worktree("linked");
    analyze(&test);
    let out = regardcode(&linked, &["export", "--format", "md"]);
    assert!(stderr(&out).contains("aucune analyse dans ce worktree"), "{}", stderr(&out));
    fs::write(linked.join("only.ts"), "export const only = 1;").unwrap();
    run(&linked, &["analyze"]);
    let (text, _) = run(&linked, &["export", "--format", "md"]);
    assert!(text.starts_with("# linked · analyse #2"), "{text}");
    assert!(text.contains("only.ts  K only:1"), "{text}");
    assert_eq!(git_in(&linked, &["status", "--porcelain"]), "?? only.ts\n");
}
