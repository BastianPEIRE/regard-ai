//! Étape 4 : analyse complète, incrémentale, et enregistrement atomique.

mod common;

use std::{fs, path::Path};

use common::{TestRepo, regardcode, stderr};
use regardcode::{
    analyze::{self, Options, Outcome, Recorded},
    db,
    git::Repo,
    store,
};
use rusqlite::Connection;

fn open(dir: &Path) -> (Repo, Connection) {
    let repo = Repo::discover(dir).unwrap();
    let conn = db::open(&repo.data_dir().unwrap().join("regardcode.db")).unwrap();
    (repo, conn)
}

fn run(dir: &Path, options: &Options) -> anyhow::Result<Outcome> {
    let (repo, mut conn) = open(dir);
    analyze::run(&repo, &mut conn, options)
}

fn recorded(dir: &Path) -> Recorded {
    match run(dir, &Options::default()).unwrap() {
        Outcome::Recorded(recorded) => recorded,
        other => panic!("{other:?}"),
    }
}

fn forced() -> Options {
    Options { force: true, ..Options::default() }
}

fn count(conn: &Connection, table: &str) -> i64 {
    conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0)).unwrap()
}

fn refs(test: &TestRepo) -> Vec<String> {
    let out = test.git(&["for-each-ref", "--format=%(refname)", "refs/regardcode"]);
    out.lines().map(str::to_owned).collect()
}

fn text(conn: &Connection, column: &str, id: i64) -> Option<String> {
    conn.query_row(&format!("SELECT {column} FROM analyses WHERE id = ?"), [id], |r| r.get(0))
        .unwrap()
}

fn sample() -> TestRepo {
    let test = TestRepo::new();
    test.write("package.json", r#"{"name":"x","version":"1.2.3"}"#);
    test.write("a.ts", "export function a() { return 1; }");
    test.write("b.ts", "export class B { m() {} }");
    test.commit_all("init");
    test
}

#[test]
fn records_a_complete_first_analysis() {
    let test = sample();
    let options =
        Options { agent: Some("claude".into()), session: Some("s1".into()), ..Options::default() };
    let outcome = run(&test.root, &options).unwrap();
    assert_eq!(outcome, Outcome::Recorded(Recorded { id: 1, previous: None, parsed: 2 }));

    let (_, conn) = open(&test.root);
    assert_eq!(count(&conn, "analysis_files"), 3);
    assert_eq!(count(&conn, "symbols"), 3);
    let head = test.git(&["rev-parse", "HEAD"]).trim().to_owned();
    assert_eq!(text(&conn, "head_commit", 1), Some(head));
    assert_eq!(text(&conn, "project_version", 1).as_deref(), Some("1.2.3"));
    assert_eq!(text(&conn, "tool_version", 1).as_deref(), Some(env!("CARGO_PKG_VERSION")));
    assert_eq!(text(&conn, "agent", 1).as_deref(), Some("claude"));
    assert_eq!(text(&conn, "session", 1).as_deref(), Some("s1"));
    let commit = test.git(&["rev-parse", "refs/regardcode/1"]).trim().to_owned();
    assert_eq!(text(&conn, "snapshot_commit", 1), Some(commit));
}

#[test]
fn project_version_is_optional() {
    for package in [None, Some("{oups"), Some("{}"), Some(r#"{"version":3}"#), Some("[]")] {
        let test = TestRepo::new();
        test.write("a.ts", "");
        if let Some(package) = package {
            test.write("package.json", package);
        }
        let id = recorded(&test.root).id;
        assert_eq!(text(&open(&test.root).1, "project_version", id), None, "{package:?}");
    }
}

#[test]
fn records_nothing_when_nothing_changed() {
    let test = sample();
    recorded(&test.root);
    // Un commit seul ne change pas le contenu.
    test.git(&["commit", "-q", "--allow-empty", "-m", "vide"]);
    let outcome = run(&test.root, &Options::default()).unwrap();
    assert_eq!(outcome, Outcome::Unchanged { previous: 1 });
    assert_eq!(count(&open(&test.root).1, "analyses"), 1);
    assert_eq!(refs(&test), ["refs/regardcode/1"]);
}

#[test]
fn force_and_a_new_extractor_bypass_the_shortcut() {
    let test = sample();
    recorded(&test.root);
    let outcome = run(&test.root, &forced()).unwrap();
    assert_eq!(outcome, Outcome::Recorded(Recorded { id: 2, previous: Some(1), parsed: 0 }));

    let (_, conn) = open(&test.root);
    conn.execute_batch(
        "UPDATE analyses SET extractor_version = 0; UPDATE file_versions SET extractor_version = 0",
    )
    .unwrap();
    drop(conn);
    assert_eq!(recorded(&test.root), Recorded { id: 3, previous: Some(2), parsed: 2 });
}

#[test]
fn parses_only_changed_files() {
    let test = sample();
    recorded(&test.root);
    test.write("a.ts", "export function a() { return 2; }");
    test.write("c.ts", "export const c = () => 1;");
    fs::remove_file(test.root.join("b.ts")).unwrap();
    assert_eq!(recorded(&test.root), Recorded { id: 2, previous: Some(1), parsed: 2 });

    let (_, conn) = open(&test.root);
    let files = store::files(&conn, 2).unwrap();
    assert_eq!(files.keys().collect::<Vec<_>>(), ["a.ts", "c.ts", "package.json"]);
    // Le fichier inchangé partage la même version.
    assert_eq!(files["package.json"], store::files(&conn, 1).unwrap()["package.json"]);

    // Retour à un contenu déjà vu : rien à relire.
    test.write("a.ts", "export function a() { return 1; }");
    assert_eq!(recorded(&test.root).parsed, 0);
}

#[test]
fn keeps_symbols_and_parents_through_the_database() {
    let source = "class K { a = () => 1; m() { function x() {} } }\nfunction f() {}";
    let test = TestRepo::new();
    test.write("k.ts", source);
    recorded(&test.root);
    let (_, conn) = open(&test.root);
    let version = store::files(&conn, 1).unwrap()["k.ts"].file_version_id.unwrap();
    let expected = regardcode::extract::extract("k.ts", source.as_bytes()).unwrap();
    assert_eq!(store::symbols(&conn, version).unwrap(), expected);
}

#[test]
fn a_broken_file_keeps_its_last_valid_state() {
    let test = sample();
    recorded(&test.root);
    let state = |id, path: &str| store::files(&open(&test.root).1, id).unwrap()[path].clone();
    let valid = state(1, "a.ts");

    test.write("a.ts", "export function a( {");
    test.write("new.ts", "class {");
    assert_eq!(recorded(&test.root).parsed, 2);
    let broken = state(2, "a.ts");
    assert_eq!(broken.file_version_id, valid.file_version_id);
    assert_ne!(broken.blob_oid, valid.blob_oid);
    assert!(broken.parse_error.is_some());
    assert_eq!(state(2, "new.ts").file_version_id, None);

    // Toujours cassé et inchangé : l'état et l'erreur sont repris sans nouvelle lecture.
    test.write("b.ts", "");
    assert_eq!(recorded(&test.root).parsed, 1);
    assert_eq!(state(3, "a.ts"), broken);

    test.write("a.ts", "export function a() { return 3; }");
    assert_eq!(recorded(&test.root).parsed, 1);
    let fixed = state(4, "a.ts");
    assert_eq!(fixed.parse_error, None);
    assert_ne!(fixed.file_version_id, valid.file_version_id);
}

#[test]
fn compares_each_worktree_with_itself() {
    let test = sample();
    let linked = test.add_worktree("linked");
    assert_eq!(recorded(&test.root), Recorded { id: 1, previous: None, parsed: 2 });
    // Contenu identique : première analyse de ce worktree, mais rien à relire.
    assert_eq!(recorded(&linked), Recorded { id: 2, previous: None, parsed: 0 });
    fs::write(linked.join("a.ts"), "").unwrap();
    assert_eq!(recorded(&linked), Recorded { id: 3, previous: Some(2), parsed: 1 });
    assert_eq!(run(&test.root, &Options::default()).unwrap(), Outcome::Unchanged { previous: 1 });
    assert!(!linked.join(".git/regardcode").exists());
}

/// Lance une analyse vouée à l'échec, puis vérifie qu'elle n'a rien laissé.
fn assert_leaves_nothing(test: &TestRepo, sabotage: &str, repair: &str) {
    recorded(&test.root);
    test.write("a.ts", "export function changed() {}");
    let (_, conn) = open(&test.root);
    let tables = ["analyses", "file_versions", "symbols", "analysis_files"];
    let counts = || tables.map(|table| count(&conn, table));
    let before = counts();

    conn.execute_batch(sabotage).unwrap();
    let error = run(&test.root, &Options::default()).unwrap_err();
    assert!(format!("{error:#}").contains("pas été enregistrée"), "{error:#}");
    assert_eq!(counts(), before);
    assert_eq!(refs(test), ["refs/regardcode/1"]);

    // L'analyse suivante réussit avec le même identifiant.
    conn.execute_batch(repair).unwrap();
    assert_eq!(recorded(&test.root).id, 2);
    assert_eq!(refs(test), ["refs/regardcode/1", "refs/regardcode/2"]);
}

#[test]
fn a_failure_while_writing_leaves_nothing() {
    assert_leaves_nothing(
        &sample(),
        "CREATE TRIGGER t BEFORE INSERT ON analysis_files WHEN NEW.path = 'package.json'
         BEGIN SELECT RAISE(ABORT, 'panne'); END",
        "DROP TRIGGER t",
    );
}

/// La clé étrangère différée n'est vérifiée qu'au COMMIT, donc après la création de la ref.
#[test]
fn a_failure_at_commit_removes_the_ref() {
    assert_leaves_nothing(
        &sample(),
        "CREATE TABLE late (id INTEGER REFERENCES analyses(id) DEFERRABLE INITIALLY DEFERRED);
         CREATE TRIGGER t AFTER INSERT ON analyses BEGIN INSERT INTO late VALUES (-1); END",
        "DROP TRIGGER t; DROP TABLE late",
    );
}

#[test]
fn a_failure_while_creating_the_ref_leaves_nothing() {
    let test = sample();
    // Un verrou Git abandonné empêche la création de la ref.
    let lock = test.root.join(".git/refs/regardcode/1.lock");
    fs::create_dir_all(lock.parent().unwrap()).unwrap();
    fs::write(&lock, "").unwrap();
    assert!(run(&test.root, &Options::default()).is_err());
    let (_, conn) = open(&test.root);
    assert_eq!(count(&conn, "analyses"), 0);
    assert_eq!(count(&conn, "file_versions"), 0);
    assert!(refs(&test).is_empty());

    fs::remove_file(&lock).unwrap();
    assert_eq!(recorded(&test.root).id, 1);
}

/// Vrai arrêt brutal : un hook Git tue regardcode juste après la création de la ref.
#[test]
fn recovers_after_being_killed_before_the_commit() {
    use std::os::unix::fs::PermissionsExt;
    let test = sample();
    let hook = test.root.join(".git/hooks/reference-transaction");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(
        &hook,
        "#!/bin/sh\n[ \"$1\" = committed ] || exit 0\n\
         grep -q refs/regardcode/ || exit 0\n\
         kill -9 \"$(ps -o ppid= -p $PPID | tr -d ' ')\"\n",
    )
    .unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    let out = regardcode(&test.root, &["analyze"]);
    assert_eq!(out.status.code(), None, "tué par un signal : {}", stderr(&out));
    fs::remove_file(&hook).unwrap();

    assert_eq!(refs(&test), ["refs/regardcode/1"]);
    assert_eq!(count(&open(&test.root).1, "analyses"), 0);

    test.write("a.ts", "export function other() {}");
    let out = regardcode(&test.root, &["analyze"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let (_, conn) = open(&test.root);
    let commit = test.git(&["rev-parse", "refs/regardcode/1"]).trim().to_owned();
    assert_eq!(text(&conn, "snapshot_commit", 1), Some(commit));
}

#[test]
fn simultaneous_commands_record_one_analysis() {
    let test = sample();
    let outputs: Vec<_> = std::thread::scope(|scope| {
        let threads: Vec<_> =
            (0..6).map(|_| scope.spawn(|| regardcode(&test.root, &["analyze"]))).collect();
        threads.into_iter().map(|t| t.join().unwrap()).collect()
    });
    for out in &outputs {
        assert!(out.status.success(), "{}", stderr(out));
    }
    assert_eq!(count(&open(&test.root).1, "analyses"), 1);
    assert_eq!(refs(&test), ["refs/regardcode/1"]);
}
