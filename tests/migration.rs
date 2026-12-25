//! Passage du schéma 1 au schéma 2, et des extracteurs 1 et 2 à l'extracteur actuel.
//!
//! Les bases de `fixtures/v1` et `fixtures/extractor2` ont été créées par de vrais binaires de
//! ces versions, avec les scripts `generate.sh`.

mod common;

use std::{
    fs,
    path::{Path, PathBuf},
};

use common::{TestRepo, regardcode, stderr};
use regardcode::{db, extract::extract, store};
use rusqlite::{Connection, types::Value};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/v1").join(name)
}

/// Copie de la base version 1 dans un dossier temporaire.
fn v1_database() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("regardcode.db");
    fs::copy(fixture("regardcode.db"), &path).unwrap();
    (tmp, path)
}

/// Tout le contenu d'une base, table par table.
fn dump(conn: &Connection) -> Vec<(String, Vec<Vec<Value>>)> {
    let tables =
        ["analyses", "file_versions", "symbols", "analysis_files", "dead_code", "sqlite_sequence"];
    let rows = |table: &str| {
        let mut stmt = conn.prepare(&format!("SELECT * FROM {table} ORDER BY 1, 2")).unwrap();
        let columns = stmt.column_count();
        let rows =
            stmt.query_map([], |row| (0..columns).map(|i| row.get(i)).collect::<Result<_, _>>());
        rows.unwrap().collect::<Result<_, _>>().unwrap()
    };
    tables.iter().map(|table| (table.to_string(), rows(table))).collect()
}

fn version(conn: &Connection) -> i64 {
    conn.query_row("PRAGMA user_version", [], |row| row.get(0)).unwrap()
}

/// Définition des tables et index, sans commentaires, guillemets ni mise en forme.
fn schema(conn: &Connection) -> Vec<String> {
    let mut stmt = conn
        .prepare("SELECT sql FROM sqlite_master WHERE sql IS NOT NULL AND name NOT LIKE 'sqlite_%'")
        .unwrap();
    let rows = stmt.query_map([], |row| row.get::<_, String>(0)).unwrap();
    let clean = |sql: String| {
        let lines = sql.lines().map(|line| line.split("--").next().unwrap());
        lines.collect::<String>().replace('"', "").split_whitespace().collect::<String>()
    };
    let mut all: Vec<_> = rows.map(|sql| clean(sql.unwrap())).collect();
    all.sort();
    all
}

#[test]
fn migrates_a_real_v1_database_without_losing_anything() {
    let (_tmp, path) = v1_database();
    let before = Connection::open(&path).unwrap();
    assert_eq!(version(&before), 1);
    let content = dump(&before);
    assert!(content.iter().all(|(table, rows)| !rows.is_empty() || panic!("{table} vide")));
    drop(before);

    let (conn, migrated) = db::open(&path).unwrap();
    let migrated = migrated.unwrap();
    assert_eq!(version(&conn), 2);
    assert_eq!(dump(&conn), content);
    let foreign_keys: i64 = conn.query_row("PRAGMA foreign_keys", [], |r| r.get(0)).unwrap();
    assert_eq!(foreign_keys, 1);

    // Même schéma qu'une base neuve.
    let fresh_dir = tempfile::tempdir().unwrap();
    let (fresh, none) = db::open(&fresh_dir.path().join("new.db")).unwrap();
    assert_eq!(none, None);
    assert_eq!(schema(&conn), schema(&fresh));

    // La copie est une base version 1 complète.
    assert_eq!((migrated.from, &migrated.backup), (1, &path.with_file_name("regardcode.v1.db")));
    let backup = Connection::open(&migrated.backup).unwrap();
    assert_eq!(version(&backup), 1);
    assert_eq!(dump(&backup), content);
    let check: String = backup.query_row("PRAGMA integrity_check", [], |r| r.get(0)).unwrap();
    assert_eq!(check, "ok");

    // Une seule migration.
    drop(conn);
    assert_eq!(db::open(&path).unwrap().1, None);
}

/// Des écritures encore dans le WAL doivent être dans la copie.
#[test]
fn the_backup_includes_the_wal() {
    let (_tmp, path) = v1_database();
    let writer = Connection::open(&path).unwrap();
    let mode: String = writer.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0)).unwrap();
    assert_eq!(mode, "wal");
    writer.execute("UPDATE analyses SET agent = 'wal' WHERE id = 2", []).unwrap();
    assert!(path.with_file_name("regardcode.db-wal").metadata().unwrap().len() > 0);

    let backup = Connection::open(db::open(&path).unwrap().1.unwrap().backup).unwrap();
    let sql = "SELECT agent FROM analyses WHERE id = 2";
    assert_eq!(backup.query_row(sql, [], |r| r.get::<_, String>(0)).unwrap(), "wal");
}

#[test]
fn a_failed_migration_changes_nothing() {
    let (_tmp, path) = v1_database();
    let conn = Connection::open(&path).unwrap();
    // Symbole sans fichier : la vérification finale refuse la migration.
    conn.execute_batch(
        "PRAGMA foreign_keys = OFF;
         INSERT INTO symbols SELECT 999, 999, NULL, kind, qualified_name, ordinal, start_line,
             end_line, signature_hash, body_hash, own_hash FROM symbols LIMIT 1",
    )
    .unwrap();
    let (content, tables) = (dump(&conn), schema(&conn));

    let error = format!("{:#}", db::open(&path).unwrap_err());
    assert!(error.contains("elle reste au schéma 1"), "{error}");
    assert!(error.contains("symbols"), "{error}");
    assert_eq!(version(&conn), 1);
    assert_eq!(dump(&conn), content);
    assert_eq!(schema(&conn), tables);
    assert!(path.with_file_name("regardcode.v1.db").exists());

    // Une fois la base réparée, la migration repasse.
    conn.execute("DELETE FROM symbols WHERE id = 999", []).unwrap();
    assert!(db::open(&path).unwrap().1.is_some());
}

// --- Première analyse après la mise à jour, de bout en bout ---

fn copy_state(test: &TestRepo, state: &str) {
    for path in ["package.json", "src/config.ts", "src/api.ts", "src/broken.ts"] {
        test.write(path, &fs::read_to_string(fixture(state).join(path)).unwrap());
    }
}

/// Dépôt dans l'état de la dernière analyse version 1. Avec `history`, les blobs des états
/// précédents existent, comme dans un dépôt réel.
fn upgraded_repo(history: bool) -> TestRepo {
    let test = TestRepo::new();
    if history {
        copy_state(&test, "first");
        test.git(&["add", "-A"]);
    }
    copy_state(&test, "second");
    if history {
        test.git(&["add", "-A"]);
    }
    let data = test.root.join(".git/regardcode");
    fs::create_dir_all(&data).unwrap();
    fs::copy(fixture("regardcode.db"), data.join("regardcode.db")).unwrap();
    test
}

fn analyze(test: &TestRepo) -> (String, String) {
    let out = regardcode(&test.root, &["analyze"]);
    assert!(out.status.success(), "{}", stderr(&out));
    (String::from_utf8(out.stdout.clone()).unwrap(), stderr(&out))
}

fn replace(test: &TestRepo, path: &str, from: &str, to: &str) {
    let content = fs::read_to_string(test.root.join(path)).unwrap();
    assert!(content.contains(from));
    test.write(path, &content.replace(from, to));
}

#[test]
fn an_unchanged_project_reports_no_constant() {
    let test = upgraded_repo(true);
    let (text, messages) = analyze(&test);
    assert!(messages.contains("du schéma 1 au schéma 2"), "{messages}");
    assert!(messages.contains("regardcode.v1.db"), "{messages}");
    assert!(text.starts_with("Analyse #3"), "{text}");
    assert!(text.contains("Comparée à l'analyse #2"), "{text}");
    assert!(text.contains("Aucun contenu de fichier n'a changé."), "{text}");
    assert!(!text.contains("constante"), "{text}");

    let (text, messages) = analyze(&test);
    assert_eq!((text.as_str(), messages.as_str()), ("Aucun changement depuis l'analyse #3.\n", ""));
}

#[test]
fn a_modified_file_reports_only_real_changes() {
    let test = upgraded_repo(true);
    replace(&test, "src/config.ts", "LIMIT = 10;", "LIMIT = 20;\nexport const EXTRA = 1;");
    replace(&test, "src/api.ts", "createHandlers(source)", "createHandlers(other)");
    // Cassé dans l'analyse 2 : comparé à son dernier état valide, celui de l'analyse 1.
    test.write(
        "src/broken.ts",
        "export const BEFORE = 2;\n\nexport function fragile() {\n  return BEFORE;\n}\n",
    );
    let (text, _) = analyze(&test);
    let changes = &text[text.find("~ src/api.ts").unwrap()..text.find("Fichiers").unwrap()];
    assert_eq!(
        changes,
        "~ src/api.ts\n    ~ constante GET (valeur)  l. 1\n\n\
         ~ src/broken.ts\n    ~ constante BEFORE (valeur)  l. 1\n\n\
         ~ src/config.ts\n    ~ constante LIMIT (valeur)  l. 1\n    + constante EXTRA  l. 2\n\n"
    );
}

/// Toutes les analyses gardent leurs symboles d'origine, complétés par les constantes.
#[test]
fn old_analyses_are_extracted_again() {
    let test = upgraded_repo(true);
    analyze(&test);
    let (conn, _) = db::open(&test.root.join(".git/regardcode/regardcode.db")).unwrap();
    for (id, state) in [(1, "first"), (2, "second")] {
        let files = store::files(&conn, id).unwrap();
        for path in ["src/config.ts", "src/api.ts"] {
            let source = fs::read(fixture(state).join(path)).unwrap();
            let version = files[path].file_version_id.unwrap();
            assert_eq!(store::symbols(&conn, version).unwrap(), extract(path, &source).unwrap());
        }
    }
}

/// Anciens blobs supprimés par `git gc` : les constantes d'avant sont inconnues.
#[test]
fn missing_blobs_do_not_create_false_additions() {
    let test = upgraded_repo(false);
    replace(&test, "src/config.ts", "LIMIT = 10;", "LIMIT = 20;");
    let (text, _) = analyze(&test);
    assert!(text.contains("~ src/config.ts\n\nFichiers"), "{text}");
    assert!(!text.contains("constante"), "{text}");

    // La comparaison redevient complète dès l'analyse suivante.
    replace(&test, "src/config.ts", "LIMIT = 20;", "LIMIT = 30;");
    let (text, _) = analyze(&test);
    assert!(text.contains("~ constante LIMIT (valeur)"), "{text}");
}

// --- Extracteur 2 : fausses constantes dans les fonctions exportées ---

/// Dépôt dont la base contient de fausses constantes. Avec `history`, l'ancien contenu existe
/// dans Git.
fn extractor2_repo(history: bool) -> TestRepo {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/extractor2");
    let test = TestRepo::new();
    for path in ["src/date.tsx", "src/page.tsx"] {
        test.write(path, &fs::read_to_string(fixture.join("project").join(path)).unwrap());
    }
    if history {
        test.git(&["add", "-A"]);
    }
    let data = test.root.join(".git/regardcode");
    fs::create_dir_all(&data).unwrap();
    fs::copy(fixture.join("regardcode.db"), data.join("regardcode.db")).unwrap();
    test
}

fn false_constants(test: &TestRepo) -> i64 {
    let (conn, _) = db::open(&test.root.join(".git/regardcode/regardcode.db")).unwrap();
    let sql = "SELECT count(*) FROM symbols WHERE kind = 'constant' AND parent_id IS NOT NULL";
    conn.query_row(sql, [], |row| row.get(0)).unwrap()
}

#[test]
fn extractor_3_reports_nothing_on_unchanged_files() {
    let test = extractor2_repo(true);
    assert_eq!(false_constants(&test), 2);
    let (text, _) = analyze(&test);
    assert!(text.starts_with("Analyse #2"), "{text}");
    assert!(text.contains("Aucun contenu de fichier n'a changé."), "{text}");
    for word in ["constante", "fonction", "+ ", "- "] {
        assert!(!text.contains(word), "{word} : {text}");
    }
    assert_eq!(false_constants(&test), 0);
    assert_eq!(analyze(&test).0, "Aucun changement depuis l'analyse #2.\n");
}

/// Même résultat si l'ancien contenu a été supprimé par `git gc`.
#[test]
fn extractor_3_reports_the_function_not_its_local_constant() {
    for history in [true, false] {
        let test = extractor2_repo(history);
        replace(&test, "src/date.tsx", "new Date(input)", "new Date(Number(input))");
        let (text, _) = analyze(&test);
        let changes = &text[text.find("~ src").unwrap()..text.find("\n\nFichiers").unwrap()];
        assert_eq!(
            changes, "~ src/date.tsx\n    ~ fonction formatDate (corps)  l. 3-6",
            "historique : {history}"
        );
    }
}
