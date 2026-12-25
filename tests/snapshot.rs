//! Étape 2 : snapshot Git.

mod common;

use std::{
    fs::{self, File, FileTimes},
    path::Path,
};

use common::{TestRepo, git_in};
use regardcode::{
    git::Repo,
    snapshot::{self, BlobReader},
};

fn repo(path: &Path) -> Repo {
    Repo::discover(path).unwrap()
}

fn paths(repo: &Repo) -> Vec<String> {
    let tree = snapshot::write_tree(repo).unwrap();
    snapshot::list_files(repo, &tree).unwrap().into_iter().map(|e| e.path).collect()
}

fn content(repo: &Repo, path: &str) -> String {
    let tree = snapshot::write_tree(repo).unwrap();
    let files = snapshot::list_files(repo, &tree).unwrap();
    let entry = files.iter().find(|e| e.path == path).unwrap();
    String::from_utf8(BlobReader::new(repo).unwrap().read(&entry.blob_oid).unwrap()).unwrap()
}

#[test]
fn leaves_branch_index_and_status_untouched() {
    let test = TestRepo::new();
    test.write("a.ts", "1");
    test.write("deleted.ts", "1");
    test.commit_all("init");
    test.write("a.ts", "staged");
    test.git(&["add", "a.ts"]);
    test.write("a.ts", "disque");
    test.write("new.ts", "1");
    fs::remove_file(test.root.join("deleted.ts")).unwrap();

    let state = || {
        (
            test.git(&["status", "--porcelain"]),
            test.git(&["diff", "--cached"]),
            test.git(&["rev-parse", "HEAD"]),
            test.git(&["symbolic-ref", "HEAD"]),
        )
    };
    let before = state();
    let index_before = fs::read(test.root.join(".git/index")).unwrap();

    let repo = repo(&test.root);
    let tree = snapshot::write_tree(&repo).unwrap();
    let head = snapshot::head_commit(&repo).unwrap();
    let commit = snapshot::commit_tree(&repo, &tree, head.as_deref()).unwrap();
    snapshot::create_ref(&repo, 1, &commit).unwrap();

    assert_eq!(fs::read(test.root.join(".git/index")).unwrap(), index_before);
    assert_eq!(state(), before);
    assert_eq!(test.git(&["rev-parse", "refs/regardcode/1^{tree}"]).trim(), tree);
    assert_eq!(test.git(&["rev-parse", "refs/regardcode/1^"]).trim(), head.unwrap());
    assert_eq!(paths(&repo), ["a.ts", "new.ts"]);
    assert_eq!(content(&repo, "a.ts"), "disque");
    // Rien ne traîne après l'index temporaire.
    assert_eq!(fs::read_dir(test.root.join(".git/regardcode")).unwrap().count(), 0);
}

#[test]
fn skips_ignored_files_node_modules_and_next() {
    let test = TestRepo::new();
    test.write("tracked.log", "suivi puis ignoré");
    test.write("pkg/node_modules/suivi.js", "suivi par erreur");
    test.commit_all("init");
    test.write(".gitignore", "*.log\n");
    test.write("ignored.log", "1");
    test.write("node_modules/x/index.js", "1");
    test.write("pkg/node_modules/y.js", "1");
    test.write(".next/build.js", "1");
    test.write("src/node_modules.ts", "1");
    let repo = repo(&test.root);
    let expected = [".gitignore", "src/node_modules.ts", "tracked.log"];
    assert_eq!(paths(&repo), expected);

    // Les exclusions ne doivent pas gêner Git quand ces dossiers sont aussi ignorés.
    test.write(".gitignore", "*.log\nnode_modules\n.next\n");
    assert_eq!(paths(&repo), expected);
}

#[test]
fn works_without_any_commit_or_identity() {
    let test = TestRepo::new();
    test.write("a.ts", "1");
    let repo = repo(&test.root);
    let tree = snapshot::write_tree(&repo).unwrap();
    assert_eq!(snapshot::head_commit(&repo).unwrap(), None);
    let commit = snapshot::commit_tree(&repo, &tree, None).unwrap();
    assert!(test.git(&["show", "-s", "--format=%an", &commit]).starts_with("regardcode"));
    assert_eq!(paths(&repo), ["a.ts"]);
}

#[test]
fn keeps_special_paths_and_marks_symlinks() {
    let test = TestRepo::new();
    test.write("src/é à.ts", "1");
    test.write("app/[slug]/(group)/page.tsx", "1");
    std::os::unix::fs::symlink("src/é à.ts", test.root.join("lien.ts")).unwrap();
    let repo = repo(&test.root);
    let tree = snapshot::write_tree(&repo).unwrap();
    let files = snapshot::list_files(&repo, &tree).unwrap();
    let found: Vec<_> = files.iter().map(|e| (e.path.as_str(), e.is_symlink)).collect();
    assert_eq!(
        found,
        [("app/[slug]/(group)/page.tsx", false), ("lien.ts", true), ("src/é à.ts", false)]
    );
}

/// Même taille et même date que l'index : Git ne voit le changement que si la copie de
/// l'index garde sa date d'origine.
#[test]
fn sees_a_same_size_change_made_right_after_git_add() {
    let test = TestRepo::new();
    let file = test.root.join("a.ts");
    test.git(&["config", "core.trustctime", "false"]);
    let set_time = |path: &Path, time| {
        let file = File::options().write(true).open(path).unwrap();
        file.set_times(FileTimes::new().set_modified(time)).unwrap();
    };
    let time = std::time::SystemTime::now() - std::time::Duration::from_secs(10);
    test.write("a.ts", "aaaa");
    set_time(&file, time);
    test.git(&["add", "a.ts"]);
    set_time(&test.root.join(".git/index"), time);
    // Réécrit sur place, sans changer ni la taille ni la date.
    test.write("a.ts", "bbbb");
    set_time(&file, time);

    assert_eq!(content(&repo(&test.root), "a.ts"), "bbbb");
}

#[test]
fn snapshots_each_worktree_separately() {
    let test = TestRepo::new();
    test.write("a.ts", "1");
    test.commit_all("init");
    let linked = test.add_worktree("linked");
    fs::write(linked.join("only-linked.ts"), "1").unwrap();
    assert_eq!(paths(&repo(&test.root)), ["a.ts"]);
    assert_eq!(paths(&repo(&linked)), ["a.ts", "only-linked.ts"]);
    assert_eq!(git_in(&linked, &["status", "--porcelain"]), "?? only-linked.ts\n");
}

#[test]
fn never_overwrites_a_ref_and_can_delete_it() {
    let test = TestRepo::new();
    test.write("a.ts", "1");
    let repo = repo(&test.root);
    let tree = snapshot::write_tree(&repo).unwrap();
    let commit = snapshot::commit_tree(&repo, &tree, None).unwrap();
    snapshot::create_ref(&repo, 1, &commit).unwrap();
    assert!(snapshot::create_ref(&repo, 1, &commit).is_err());
    snapshot::delete_ref(&repo, 1).unwrap();
    assert_eq!(test.git(&["for-each-ref", "refs/regardcode"]), "");
}

#[test]
fn reads_binary_empty_and_missing_blobs() {
    let test = TestRepo::new();
    fs::write(test.root.join("bin"), b"a\0\n\xff\n").unwrap();
    test.write("empty", "");
    let repo = repo(&test.root);
    let tree = snapshot::write_tree(&repo).unwrap();
    let files = snapshot::list_files(&repo, &tree).unwrap();
    let mut reader = BlobReader::new(&repo).unwrap();
    assert_eq!(reader.read(&files[0].blob_oid).unwrap(), b"a\0\n\xff\n");
    assert!(reader.read(&"0".repeat(40)).is_err());
    assert_eq!(reader.read(&files[1].blob_oid).unwrap(), b"");
}
