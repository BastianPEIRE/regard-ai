//! Étape 1 : découverte du dépôt, base et verrou.

mod common;

use std::{thread, time::Duration};

use common::{TestRepo, regardcode, stderr};
use regardcode::{db, git::Repo, lock::Lock};
use rusqlite::Connection;

fn pragma<T: rusqlite::types::FromSql>(conn: &Connection, name: &str) -> T {
    conn.query_row(&format!("PRAGMA {name}"), [], |r| r.get(0))
        .unwrap()
}

#[test]
fn creates_the_database_with_wal_and_schema_version() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("t.db");
    for _ in 0..2 {
        let conn = db::open(&path).unwrap();
        assert_eq!(pragma::<String>(&conn, "journal_mode"), "wal");
        assert_eq!(pragma::<i64>(&conn, "user_version"), db::SCHEMA_VERSION);
        assert_eq!(pragma::<i64>(&conn, "foreign_keys"), 1);
        conn.prepare("SELECT project_version, extractor_version FROM analyses")
            .unwrap();
    }
}

#[test]
fn refuses_a_newer_schema() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("t.db");
    Connection::open(&path)
        .unwrap()
        .pragma_update(None, "user_version", 99)
        .unwrap();
    let err = db::open(&path).unwrap_err().to_string();
    assert!(err.contains("schéma 99"), "{err}");
}

#[test]
fn refuses_a_directory_outside_git() {
    let tmp = tempfile::tempdir().unwrap();
    let out = regardcode(tmp.path(), &["analyze"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("dépôt Git"), "{}", stderr(&out));
}

#[test]
fn worktrees_share_the_data_dir() {
    let test = TestRepo::new();
    test.write("a.ts", "export {}");
    test.commit_all("init");
    let linked_path = test.add_worktree("linked");

    let main = Repo::discover(&test.root).unwrap();
    let linked = Repo::discover(&linked_path).unwrap();
    assert_eq!(main.worktree(), "");
    assert_eq!(linked.worktree(), "linked");
    assert_eq!(linked.root, linked_path);
    assert_eq!(main.data_dir().unwrap(), test.root.join(".git/regardcode"));
    assert_eq!(main.data_dir().unwrap(), linked.data_dir().unwrap());
}

#[test]
fn finds_the_root_from_a_subdirectory() {
    let test = TestRepo::new();
    test.write("src/a.ts", "export {}");
    assert_eq!(
        Repo::discover(&test.root.join("src")).unwrap().root,
        test.root
    );
}

/// Le verrou est tenu par ce test, et la commande est lancée depuis un autre worktree.
#[test]
fn a_second_analyze_is_refused_while_the_first_runs() {
    let test = TestRepo::new();
    test.write("a.ts", "export {}");
    test.commit_all("init");
    let linked = test.add_worktree("linked");
    let lock_path = Repo::discover(&test.root)
        .unwrap()
        .data_dir()
        .unwrap()
        .join("lock");

    let held = Lock::acquire(&lock_path, Duration::ZERO).unwrap();
    let out = regardcode(&linked, &["analyze", "--lock-timeout", "0"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("déjà en cours"), "{}", stderr(&out));

    drop(held);
    let out = regardcode(&linked, &["analyze", "--lock-timeout", "0"]);
    assert!(!stderr(&out).contains("déjà en cours"), "{}", stderr(&out));
}

#[test]
fn waits_for_the_lock_to_be_released() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("lock");
    let held = Lock::acquire(&path, Duration::ZERO).unwrap();
    let waiter = {
        let path = path.clone();
        thread::spawn(move || Lock::acquire(&path, Duration::from_secs(30)).is_ok())
    };
    thread::sleep(Duration::from_millis(150));
    assert!(!waiter.is_finished());
    drop(held);
    assert!(waiter.join().unwrap());
}
