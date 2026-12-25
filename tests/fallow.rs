//! Étape 6 : code mort avec Fallow.

mod common;

use std::{
    fs,
    time::{Duration, Instant},
};

use common::{TestRepo, options, regardcode, stderr};
use regardcode::{
    analyze::{self, Options, Outcome},
    db,
    fallow::{FALLOW_VERSION, Fallow, Report, Status},
    git::Repo,
    report, store,
};
use rusqlite::Connection;
use serde_json::{Value, json};

const RUN: &str = "dead-code --format json --quiet";

fn finding(name: &str) -> Value {
    json!({
        "rule": "unused-export",
        "finding_id": format!("dc1:{name}"),
        "location": { "path": "a.ts", "line": 3, "col": 1 },
        "details": { "export_name": name },
    })
}

fn output(names: &[&str], diagnostics: Value) -> String {
    let findings: Vec<_> = names.iter().map(|name| finding(name)).collect();
    json!({ "kind": "dead-code", "findings": findings, "workspace_diagnostics": diagnostics })
        .to_string()
}

fn ok(names: &[&str]) -> String {
    // Un diagnostic sans `degrades_analysis` est une simple information.
    output(names, json!([{ "path": ".", "kind": "boundaries-not-configured", "message": "x" }]))
}

fn degraded(names: &[&str]) -> String {
    let kind = "node-modules-missing";
    output(names, json!([{ "path": "node_modules", "kind": kind, "degrades_analysis": true }]))
}

fn sample() -> TestRepo {
    let test = TestRepo::new();
    test.write("a.ts", "export const a = 1;\n");
    test
}

fn open(test: &TestRepo) -> (Repo, Connection) {
    let repo = Repo::discover(&test.root).unwrap();
    let (conn, _) = db::open(&repo.data_dir().unwrap().join("regardcode.db")).unwrap();
    (repo, conn)
}

fn run_with(test: &TestRepo, options: &Options) -> Outcome {
    let (repo, mut conn) = open(test);
    analyze::run(&repo, &mut conn, options).unwrap()
}

fn run(test: &TestRepo) -> Outcome {
    run_with(test, &options())
}

fn missing() -> Options {
    let fallow = Fallow { program: "/nulle/part/fallow".into(), ..Fallow::default() };
    Options { fallow, ..Options::default() }
}

/// Identifiant de l'analyse enregistrée, et texte affiché.
fn recorded(test: &TestRepo, outcome: Outcome) -> (i64, String) {
    match outcome {
        Outcome::Recorded(r) => (r.id, report::render(&open(test).1, r.id, r.previous).unwrap()),
        other => panic!("{other:?}"),
    }
}

fn unchanged(outcome: Outcome) -> (i64, Option<Report>) {
    match outcome {
        Outcome::Unchanged { previous, fallow } => (previous, fallow),
        other => panic!("{other:?}"),
    }
}

fn count(test: &TestRepo) -> i64 {
    let sql = "SELECT count(*) FROM analyses";
    open(test).1.query_row(sql, [], |row| row.get(0)).unwrap()
}

fn direct(test: &TestRepo, fallow: &Fallow) -> Report {
    fallow.analyze(&test.root, fallow.probe(&test.root))
}

// --- Règle d'enregistrement quand le snapshot est identique ---

#[test]
fn does_not_rerun_fallow_when_the_last_result_is_ok() {
    let test = sample();
    test.fake("output", &ok(&["a"]));
    recorded(&test, run(&test));
    assert_eq!(test.fallow_calls(), ["--version", RUN]);
    assert_eq!(unchanged(run(&test)), (1, None));
    assert_eq!(test.fallow_calls(), ["--version"]);
}

#[test]
fn reruns_only_fallow_and_records_nothing_without_news() {
    let test = sample();
    test.fake("output", &degraded(&["a"]));
    recorded(&test, run(&test));
    test.fallow_calls();

    // Autre ligne et autre cause : ni le statut, ni la version, ni les identifiants ne changent.
    let mut moved: Value = serde_json::from_str(&degraded(&["a"])).unwrap();
    moved["findings"][0]["location"]["line"] = json!(99);
    moved["workspace_diagnostics"][0]["kind"] = json!("source-parse-degraded");
    test.fake("output", &moved.to_string());
    let (previous, report) = unchanged(run(&test));
    assert_eq!((previous, report.unwrap().status), (1, Status::Degraded));
    assert_eq!(test.fallow_calls(), ["--version", RUN]);
    assert_eq!(count(&test), 1);
    assert_eq!(test.git(&["for-each-ref", "refs/regardcode"]).lines().count(), 1);
}

#[test]
fn records_when_the_findings_change() {
    let test = sample();
    test.fake("output", &degraded(&["a"]));
    recorded(&test, run(&test));
    test.fake("output", &degraded(&["b"]));
    match run(&test) {
        Outcome::Recorded(r) => assert_eq!((r.id, r.previous, r.parsed), (2, Some(1), 0)),
        other => panic!("{other:?}"),
    }
}

#[test]
fn records_when_the_status_changes() {
    let test = sample();
    assert_eq!(recorded(&test, run_with(&test, &missing())).0, 1);
    let (previous, report) = unchanged(run_with(&test, &missing()));
    assert_eq!((previous, report.unwrap().status), (1, Status::Unavailable));
    // Mêmes findings, aucun, mais le statut passe à "ok".
    assert_eq!(recorded(&test, run(&test)).0, 2);
    assert_eq!(unchanged(run(&test)), (2, None));
}

#[test]
fn records_when_the_version_changes() {
    let test = sample();
    recorded(&test, run(&test));
    // Un "ok" ne suffit pas si la version de Fallow n'est plus la même.
    test.fake("version", "4.1.0");
    recorded(&test, run(&test));
    unchanged(run(&test));
    // Toujours indisponible, mais une autre version.
    test.fake("version", "4.2.0");
    assert_eq!(recorded(&test, run(&test)).0, 3);
    let version = store::analysis(&open(&test).1, 3).unwrap().fallow_version;
    assert_eq!(version.as_deref(), Some("4.2.0"));
}

#[test]
fn force_always_records() {
    let test = sample();
    for expected in 1..=3 {
        let outcome = run_with(&test, &Options { force: true, ..options() });
        assert_eq!(recorded(&test, outcome).0, expected);
    }
}

// --- Lecture de Fallow ---

#[test]
fn reads_findings_whatever_the_success_code() {
    let test = sample();
    test.fake("output", &ok(&["a", "b"]));
    test.fake("exit", "1");
    recorded(&test, run(&test));
    let (_, conn) = open(&test);
    assert_eq!(store::analysis(&conn, 1).unwrap().fallow_status, Status::Ok);
    let findings = store::findings(&conn, 1).unwrap();
    assert_eq!(findings.keys().collect::<Vec<_>>(), ["dc1:a", "dc1:b"]);
    let a = &findings["dc1:a"];
    assert_eq!((a.path.as_str(), a.line, a.name.as_deref()), ("a.ts", Some(3), Some("a")));
}

#[test]
fn describes_failures() {
    let test = sample();
    let check = |status: Status, parts: &[&str]| {
        let report = direct(&test, &options().fallow);
        let message = report.message.unwrap();
        assert_eq!(report.status, status, "{message}");
        assert!(report.findings.is_empty());
        for part in parts.iter().chain(&["À faire : "]) {
            assert!(message.contains(part), "{part} absent de : {message}");
        }
    };
    test.fake("exit", "2");
    test.fake("output", r#"{"error":true,"message":"config invalide","exit_code":2}"#);
    check(Status::Error, &["config invalide"]);
    test.fake("output", "");
    check(Status::Error, &["exit status: 2"]);
    test.fake("exit", "0");
    check(Status::Error, &["format attendu"]);
    test.fake("output", r#"{"kind":"health","findings":[]}"#);
    check(Status::Error, &["format attendu"]);
    let report = direct(&test, &missing().fallow);
    assert_eq!((report.status, report.version), (Status::Unavailable, None));
    assert!(report.message.unwrap().contains("cargo install fallow-cli --version 4.0.1"));
}

/// Le délai arrête aussi les descendants, puis le verrou est libéré.
#[test]
fn a_blocked_fallow_is_stopped_and_releases_the_lock() {
    let test = sample();
    test.fake("sleep", "");
    let start = Instant::now();
    let out = regardcode(&test.root, &["analyze", "--fallow-timeout", "1"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(start.elapsed() < Duration::from_secs(20));
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("Code mort : non vérifié."), "{text}");
    assert!(text.contains("limite de 1 s"), "{text}");
    assert!(text.contains("--fallow-timeout"), "{text}");

    let fake = test.root.with_file_name("fake");
    let pid = fs::read_to_string(fake.join("pid")).unwrap();
    let alive = || {
        // Un zombie ("Z") est mort, mais pas encore récupéré par son nouveau parent.
        fs::read_to_string(format!("/proc/{}/stat", pid.trim()))
            .is_ok_and(|stat| !stat.contains(") Z"))
    };
    while alive() {
        assert!(start.elapsed() < Duration::from_secs(20), "le descendant tourne encore");
        std::thread::sleep(Duration::from_millis(20));
    }

    fs::remove_file(fake.join("sleep")).unwrap();
    let out = regardcode(&test.root, &["analyze", "--lock-timeout", "0"]);
    assert!(out.status.success(), "{}", stderr(&out));
}

// --- Affichage ---

fn dead_code(text: &str) -> &str {
    &text[text.find("Code mort").unwrap()..]
}

#[test]
fn prints_what_appeared_and_disappeared() {
    let test = sample();
    test.fake("output", &ok(&["a", "b"]));
    let (_, text) = recorded(&test, run(&test));
    assert_eq!(dead_code(&text), "Code mort : 2 problèmes\n       2  unused-export\n");

    test.write("a.ts", "export const c = 1;\n");
    test.fake("output", &ok(&["b", "c"]));
    let (_, text) = recorded(&test, run(&test));
    assert_eq!(
        dead_code(&text),
        "Code mort : +1 apparus, -1 disparus, 2 au total\n\
         \x20   + unused-export  a.ts:3  c\n\
         \x20   - unused-export  a.ts  a\n"
    );
}

#[test]
fn never_reports_findings_as_gone_without_fallow() {
    let test = sample();
    test.fake("output", &ok(&["a", "b"]));
    recorded(&test, run(&test));

    test.write("a.ts", "");
    let (_, text) = recorded(&test, run_with(&test, &missing()));
    let section = dead_code(&text);
    assert!(section.starts_with("Code mort : non vérifié.\n"), "{section}");
    assert!(section.contains("2 problèmes dans l'analyse #1, ni confirmés ni résolus"));
    assert!(section.contains("Attention : Fallow n'est pas disponible."), "{section}");
    assert!(!section.contains("disparu") && !section.contains("- unused"), "{section}");

    // Au retour de Fallow, la comparaison reprend avec la dernière analyse utilisable.
    test.fake("output", &ok(&["b"]));
    let (id, text) = recorded(&test, run(&test));
    assert_eq!(id, 3);
    let section = dead_code(&text);
    assert!(section.contains("+0 apparus, -1 disparus, 1 au total"), "{section}");
    assert!(section.contains("Comparé à l'analyse #1, la dernière"), "{section}");
}

#[test]
fn explains_the_degraded_mode() {
    let test = sample();
    test.fake("output", &ok(&["a"]));
    recorded(&test, run(&test));
    test.write("a.ts", "export const b = 1;\n");
    let diagnostics = json!([
        { "path": "node_modules", "kind": "node-modules-missing", "degrades_analysis": true },
        { "path": "x.ts", "kind": "source-parse-degraded", "degrades_analysis": true },
        { "path": "p", "kind": "autre", "message": "Do this.", "degrades_analysis": true },
    ]);
    test.fake("output", &output(&[], diagnostics));
    let (_, text) = recorded(&test, run(&test));
    assert_eq!(
        dead_code(&text),
        "Code mort : +0 apparus, -1 disparus, 0 au total\n\
         \x20   - unused-export  a.ts  a\n\
         \x20   Différences à confirmer : mode dégradé dans #2.\n\
         \n\
         Attention : Fallow est en mode dégradé, ses résultats peuvent être faux.\n\
         \x20   le dossier node_modules est absent, les dépendances ne peuvent pas être vérifiées.\n\
         \x20   À faire : lance `npm install` (ou pnpm, yarn, bun)\n\
         \x20   x.ts contient une erreur de syntaxe, ses imports et exports sont ignorés.\n\
         \x20   À faire : corrige ce fichier\n\
         \x20   p : Do this.\n"
    );

    // L'explication reste affichée quand rien n'est enregistré.
    let out = regardcode(&test.root, &["analyze"]);
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.starts_with("Aucun changement depuis l'analyse #2.\n\nAttention"), "{text}");
}

/// Vrai Fallow : `cargo test -- --ignored`.
#[test]
#[ignore = "nécessite fallow 4.0.1 dans le PATH"]
fn works_with_the_real_fallow() {
    let test = TestRepo::new();
    test.write("package.json", r#"{"name":"x","main":"index.ts"}"#);
    test.write("index.ts", "import { used } from './a';\nused();\n");
    test.write("a.ts", "export function used() {}\nexport function dead() {}\n");
    let report = direct(&test, &Fallow::default());
    assert_eq!(report.version.as_deref(), Some(FALLOW_VERSION));
    assert!(report.status.has_findings(), "{:?}", report.message);
    let found: Vec<_> =
        report.findings.values().map(|f| (f.rule.as_str(), f.name.as_deref())).collect();
    assert!(found.contains(&("unused-export", Some("dead"))), "{found:?}");
}
