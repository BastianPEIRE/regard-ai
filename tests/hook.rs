//! `analyze --hook` : résumé, origine des changements, et aucun effet sur l'agent.

mod common;

use std::fs;

use common::{TestRepo, regardcode, regardcode_with, stderr, stdout};
use rusqlite::Connection;

fn sample() -> TestRepo {
    let test = TestRepo::new();
    test.write("a.ts", "export function a() { return 1; }");
    test.commit_all("init");
    assert!(regardcode(&test.root, &["analyze"]).status.success());
    test
}

/// Hook de Claude Code. Renvoie le message montré à l'utilisateur, vide s'il n'y en a pas.
fn claude(test: &TestRepo, session: &str, before: Option<&str>) -> String {
    let mut args = vec!["analyze", "--hook", "claude", "--session", session];
    args.extend(before.map(|_| "--before"));
    let input = before.map(|turn| format!(r#"{{"prompt_id":"{turn}","prompt":"x"}}"#));
    let out = regardcode_with(&test.root, &args, &input.unwrap_or_default());
    assert!(out.status.success(), "{}", stderr(&out));
    message(&stdout(&out))
}

fn message(stdout: &str) -> String {
    if stdout.is_empty() {
        return String::new();
    }
    let json: serde_json::Value = serde_json::from_str(stdout).unwrap();
    // Tout autre champ pourrait bloquer Claude ou entrer dans son contexte.
    assert_eq!(json.as_object().unwrap().len(), 1);
    json["systemMessage"].as_str().unwrap().to_owned()
}

/// "agent/session" de chaque analyse.
fn origins(test: &TestRepo) -> Vec<String> {
    let conn = Connection::open(test.root.join(".git/regardcode/regardcode.db")).unwrap();
    let mut stmt = conn
        .prepare("SELECT coalesce(agent, '') || '/' || coalesce(session, '') FROM analyses")
        .unwrap();
    stmt.query_map([], |row| row.get(0)).unwrap().map(Result::unwrap).collect()
}

#[test]
fn shows_what_the_agent_changed() {
    let test = sample();
    assert_eq!(claude(&test, "s1", Some("t1")), "");
    test.write("a.ts", "export function a() { return 2; }\nexport const B = 1;");
    test.write("c.ts", "export function c() {}");
    assert_eq!(
        claude(&test, "s1", None),
        "RegardCode · analyse #2 : 1 fichier modifié, 1 ajouté\n\
         ~ a.ts : ~ fonction a, + constante B\n\
         + c.ts : + fonction c\n\
         Détails : regardcode export --format md --changes"
    );
    assert_eq!(claude(&test, "s1", None), "");
    assert_eq!(origins(&test), ["/", "claude-code/s1"]);
}

#[test]
fn separates_the_changes_made_before_the_agent() {
    let test = sample();
    claude(&test, "s1", Some("t1"));
    claude(&test, "s1", None);
    test.write("a.ts", "export function a() { return 2; }");
    assert_eq!(
        claude(&test, "s1", Some("t2")),
        "RegardCode · changements faits avant ce travail, analyse #2 : 1 fichier modifié"
    );
    test.write("a.ts", "export function a() { return 3; }");
    claude(&test, "s1", None);
    assert_eq!(origins(&test), ["/", "claude-code (avant)/s1", "claude-code/s1"]);
}

/// Échap ou erreur API : pas d'analyse finale, le prompt suivant récupère les changements.
#[test]
fn marks_interrupted_work() {
    let test = sample();
    claude(&test, "s1", Some("t1"));
    test.write("a.ts", "export function a() { return 2; }");
    assert_eq!(
        claude(&test, "s1", Some("t2")),
        "RegardCode · travail interrompu, analyse #2 : 1 fichier modifié\n\
         ~ a.ts : ~ fonction a\n\
         Détails : regardcode export --format md --changes"
    );
    // Deux interruptions de suite, puis un travail complet.
    test.write("a.ts", "export function a() { return 3; }");
    claude(&test, "s1", Some("t3"));
    test.write("a.ts", "export function a() { return 4; }");
    claude(&test, "s1", None);
    test.write("a.ts", "export function a() { return 5; }");
    claude(&test, "s1", Some("t4"));
    assert_eq!(
        origins(&test),
        [
            "/",
            "claude-code (interrompu)/s1",
            "claude-code (interrompu)/s1",
            "claude-code/s1",
            "claude-code (avant)/s1",
        ]
    );
}

#[test]
fn interruption_only_concerns_the_same_session_and_agent() {
    let test = sample();
    claude(&test, "s1", Some("t1"));
    test.write("a.ts", "export function a() { return 2; }");
    claude(&test, "s2", Some("t2"));
    test.write("a.ts", "export function a() { return 3; }");
    let args = ["analyze", "--hook", "opencode", "--before", "--session", "s1"];
    let out = regardcode(&test.root, &args);
    assert_eq!(stdout(&out), "changements faits avant ce travail, analyse #3 : 1 fichier modifié");
    assert_eq!(origins(&test), ["/", "claude-code (avant)/s2", "opencode (avant)/s1"]);
}

/// Claude Code relance le hook pour un message envoyé pendant le travail, avec le même tour.
#[test]
fn ignores_a_message_sent_during_the_work() {
    let test = sample();
    claude(&test, "s1", Some("t1"));
    test.write("a.ts", "export function a() { return 2; }");
    assert_eq!(claude(&test, "s1", Some("t1")), "");
    claude(&test, "s1", None);
    assert_eq!(origins(&test), ["/", "claude-code/s1"]);
}

/// Une analyse finale en échec laisse le travail ouvert.
#[test]
fn failure_is_one_line_and_keeps_the_work_open() {
    let test = sample();
    claude(&test, "s1", Some("t1"));
    test.write("a.ts", "export function a() { return 2; }");
    let lock = fs::File::open(test.root.join(".git/regardcode/lock")).unwrap();
    lock.lock().unwrap();
    let args = ["analyze", "--hook", "claude", "--session", "s1", "--lock-timeout", "0"];
    let out = regardcode(&test.root, &args);
    assert!(out.status.success());
    assert_eq!(
        message(&stdout(&out)),
        "RegardCode · Analyse impossible : une autre commande regardcode est déjà en cours sur \
         ce dépôt"
    );
    drop(lock);
    claude(&test, "s1", Some("t2"));
    assert_eq!(origins(&test), ["/", "claude-code (interrompu)/s1"]);
}

#[test]
fn does_nothing_in_a_clone_never_analyzed() {
    let test = TestRepo::new();
    test.write(".env", "SECRET=1");
    assert_eq!(claude(&test, "s1", Some("t1")), "");
    assert_eq!(claude(&test, "s1", None), "");
    assert!(!test.root.join(".git/regardcode").exists());
    let outside = test.root.parent().unwrap();
    let out = regardcode(outside, &["analyze", "--hook", "claude"]);
    assert!(out.status.success() && out.stdout.is_empty());
}

#[test]
fn summary_stays_short() {
    let test = sample();
    for i in 0..30 {
        let functions: Vec<_> = (0..20).map(|f| format!("function f{f}() {{}}")).collect();
        test.write(&format!("src/{i:02}.ts"), &functions.join("\n"));
    }
    test.write(&format!("src/{}.ts", "z".repeat(200)), "");
    let text = claude(&test, "s1", None);
    assert!(text.contains("fonction f4, … 15 de plus"), "{text}");
    assert!(text.contains("… et encore 11 fichiers"), "{text}");
    assert!(text.chars().count() < 4000);
    test.git(&["rm", "-rfq", "--ignore-unmatch", "src"]);
    fs::remove_dir_all(test.root.join("src")).unwrap();
    let out = regardcode(&test.root, &["analyze", "--hook", "opencode", "--session", "s1"]);
    assert_eq!(stdout(&out).lines().count(), 9, "{}", stdout(&out));
}

#[test]
fn shows_dead_code_changes_only() {
    let test = sample();
    let output = |findings: &str| {
        format!(r#"{{"kind":"dead-code","findings":[{findings}],"workspace_diagnostics":[]}}"#)
    };
    test.fake(
        "output",
        &output(
            r#"{"rule":"unused-export","finding_id":"x","location":{"path":"a.ts","line":1},
                "details":{"export_name":"a"}}"#,
        ),
    );
    test.write("a.ts", "export function a() { return 2; }");
    let text = claude(&test, "s1", None);
    assert!(text.contains("Code mort : +1 apparus, -0 disparus"), "{text}");

    // Toujours le même problème : rien à dire.
    test.write("a.ts", "export function a() { return 3; }");
    let text = claude(&test, "s1", None);
    assert!(!text.contains("Code mort"), "{text}");

    test.fake("exit", "2");
    test.write("a.ts", "export function a() { return 4; }");
    let text = claude(&test, "s1", None);
    assert!(text.contains("Code mort : non vérifié, Fallow a échoué"), "{text}");
}

/// Un nouveau message arrive pendant l'analyse finale : le travail n'a pas été interrompu.
#[test]
fn waits_for_the_final_analysis_of_the_previous_work() {
    let test = sample();
    claude(&test, "s1", Some("t1"));
    let lock = fs::File::open(test.root.join(".git/regardcode/lock")).unwrap();
    lock.lock().unwrap();
    let working = test.root.join(".git/regardcode/working");
    let work = fs::read_dir(&working).unwrap().next().unwrap().unwrap().path();
    std::thread::scope(|scope| {
        let next = scope.spawn(|| claude(&test, "s1", Some("t2")));
        std::thread::sleep(std::time::Duration::from_millis(300));
        // Fin de l'analyse finale, puis une modification de l'utilisateur.
        fs::remove_file(&work).unwrap();
        test.write("a.ts", "export function a() { return 2; }");
        drop(lock);
        assert!(next.join().unwrap().contains("changements faits avant ce travail"));
    });
}
