//! Étape 7 : suppression des anciennes analyses.

mod common;

use std::{fs, path::Path};

use common::{TestRepo, options, regardcode, stderr};
use regardcode::{
    analyze::{self, Options, Outcome},
    clean::{self, Cleaned},
    db,
    fallow::Fallow,
    git::Repo,
    report, store,
};
use rusqlite::Connection;

fn open(dir: &Path) -> (Repo, Connection) {
    let repo = Repo::discover(dir).unwrap();
    let (conn, _) = db::open(&repo.data_dir().unwrap().join("regardcode.db")).unwrap();
    (repo, conn)
}

fn record(dir: &Path, with_fallow: bool) -> i64 {
    let mut options = Options { force: true, ..options() };
    if !with_fallow {
        options.fallow = Fallow { program: "/nulle/part/fallow".into(), ..Fallow::default() };
    }
    let (repo, mut conn) = open(dir);
    match analyze::run(&repo, &mut conn, &options).unwrap() {
        Outcome::Recorded(recorded) => recorded.id,
        other => panic!("{other:?}"),
    }
}

fn clean(dir: &Path, keep: u32) -> Cleaned {
    let (repo, mut conn) = open(dir);
    clean::run(&repo, &mut conn, keep).unwrap()
}

fn refs(test: &TestRepo) -> Vec<i64> {
    let out = test.git(&["for-each-ref", "--format=%(refname:lstrip=2)", "refs/regardcode"]);
    let mut ids: Vec<i64> = out.lines().map(|id| id.parse().unwrap()).collect();
    ids.sort();
    ids
}

fn count(conn: &Connection, table: &str) -> i64 {
    conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0)).unwrap()
}

fn sample() -> TestRepo {
    let test = TestRepo::new();
    test.write("a.ts", "export function a() {}");
    test.write("same.ts", "export function same() {}");
    test.commit_all("init");
    test
}

#[test]
fn keeps_the_last_analyses_and_their_refs() {
    let test = sample();
    for _ in 0..5 {
        record(&test.root, true);
    }
    let expected = Cleaned { removed: 2, kept: vec![3, 4, 5], kept_for_dead_code: vec![] };
    assert_eq!(clean(&test.root, 3), expected);
    assert_eq!(refs(&test), [3, 4, 5]);
    let expected = Cleaned { removed: 2, kept: vec![5], kept_for_dead_code: vec![] };
    assert_eq!(clean(&test.root, 1), expected);
    assert_eq!(refs(&test), [5]);
    assert_eq!(clean(&test.root, 1).removed, 0);
    // Un identifiant supprimé n'est jamais réutilisé.
    assert_eq!(record(&test.root, true), 6);
}

#[test]
fn keeps_the_last_analysis_with_fallow_results() {
    let test = sample();
    for with_fallow in [true, true, false, false, false] {
        record(&test.root, with_fallow);
    }
    // Dans la limite de --keep, elle ne compte pas en plus.
    let expected = Cleaned { removed: 1, kept: vec![2, 3, 4, 5], kept_for_dead_code: vec![] };
    assert_eq!(clean(&test.root, 4), expected);
    let expected = Cleaned { removed: 1, kept: vec![2, 4, 5], kept_for_dead_code: vec![2] };
    assert_eq!(clean(&test.root, 2), expected);
    let expected = Cleaned { removed: 1, kept: vec![2, 5], kept_for_dead_code: vec![2] };
    assert_eq!(clean(&test.root, 1), expected);
    assert_eq!(refs(&test), [2, 5]);

    // Elle sert bien de base à la comparaison suivante, puis n'est plus utile.
    let id = record(&test.root, true);
    let text = report::render(&open(&test.root).1, id, Some(5)).unwrap();
    assert!(text.contains("Comparé à l'analyse #2"), "{text}");
    assert_eq!(clean(&test.root, 1).kept, [6]);
}

#[test]
fn removes_unused_data_but_not_the_last_valid_state() {
    let test = sample();
    record(&test.root, true);
    test.write("a.ts", "export function a() { return 2; }");
    record(&test.root, true);
    test.write("a.ts", "export function (");
    record(&test.root, true);
    let (_, conn) = open(&test.root);
    assert_eq!(count(&conn, "file_versions"), 3);

    clean(&test.root, 1);
    // `same.ts`, et le dernier état valide de `a.ts` devenu cassé.
    assert_eq!(count(&conn, "file_versions"), 2);
    assert_eq!(count(&conn, "symbols"), 2);
    assert_eq!(count(&conn, "analysis_files"), 2);
    let version = store::files(&conn, 3).unwrap()["a.ts"].file_version_id.unwrap();
    assert_eq!(store::symbols(&conn, version).unwrap()[0].qualified_name, "a");
}

#[test]
fn keeps_analyses_of_every_worktree() {
    let test = sample();
    let linked = test.add_worktree("linked");
    for dir in [&test.root, &linked, &test.root, &linked, &test.root] {
        record(dir, true);
    }
    assert_eq!(clean(&linked, 1).kept, [4, 5]);
    assert_eq!(refs(&test), [4, 5]);
}

/// État laissé par un arrêt brutal entre le commit SQLite et la suppression des refs.
#[test]
fn removes_orphan_refs_only() {
    let test = sample();
    record(&test.root, true);
    test.git(&["update-ref", "refs/regardcode/99", "HEAD"]);
    test.git(&["update-ref", "refs/regardcode/autre", "HEAD"]);
    test.git(&["tag", "v1"]);
    assert_eq!(clean(&test.root, 1).removed, 0);
    let all = test.git(&["for-each-ref", "--format=%(refname)"]);
    let expected = "refs/heads/main\nrefs/regardcode/1\nrefs/regardcode/autre\nrefs/tags/v1\n";
    assert_eq!(all, expected);
}

#[test]
fn works_from_the_command_line() {
    let test = sample();
    let run = |args: &[&str]| {
        let out = regardcode(&test.root, args);
        assert!(out.status.success(), "{}", stderr(&out));
        String::from_utf8(out.stdout).unwrap()
    };
    assert_eq!(run(&["clean"]), "Aucune analyse à supprimer.\n");
    for _ in 0..3 {
        run(&["analyze", "--force"]);
    }
    fs::write(test.root.join("new.ts"), "").unwrap();
    test.git(&["add", "new.ts"]);
    let state = || (test.git(&["status", "--porcelain"]), test.git(&["rev-parse", "HEAD"]));
    let before = state();
    assert_eq!(run(&["clean", "--keep", "2"]), "1 analyse supprimée.\nConservées : #2, #3\n");
    assert_eq!(run(&["clean"]), "1 analyse supprimée.\nConservées : #3\n");
    assert_eq!(state(), before);
    assert!(!regardcode(&test.root, &["clean", "--keep", "0"]).status.success());
}
