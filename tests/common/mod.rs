#![allow(dead_code)]

use std::{
    fs,
    io::{Seek, Write},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

use regardcode::{analyze::Options, fallow::Fallow};
use tempfile::TempDir;

/// Dépôt Git temporaire, isolé de la configuration Git de la machine.
pub struct TestRepo {
    _tmp: TempDir,
    pub root: PathBuf,
}

impl TestRepo {
    pub fn new() -> Self {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().canonicalize().unwrap().join("repo");
        fs::create_dir(&root).unwrap();
        let repo = Self { _tmp: tmp, root };
        repo.git(&["init", "-q", "-b", "main"]);
        repo
    }

    pub fn write(&self, path: &str, content: &str) {
        let path = self.root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    pub fn git(&self, args: &[&str]) -> String {
        git_in(&self.root, args)
    }

    pub fn commit_all(&self, message: &str) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", message]);
    }

    /// Règle le comportement du faux Fallow (voir `tests/fixtures/fallow`).
    pub fn fake(&self, setting: &str, value: &str) {
        let dir = self.root.with_file_name("fake");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(setting), value).unwrap();
    }

    /// Commandes reçues par le faux Fallow depuis le dernier appel.
    pub fn fallow_calls(&self) -> Vec<String> {
        let path = self.root.with_file_name("fake").join("calls");
        let calls = fs::read_to_string(&path).unwrap_or_default();
        let _ = fs::remove_file(path);
        calls.lines().map(str::to_owned).collect()
    }

    /// Ajoute un worktree à côté du dépôt et renvoie son chemin.
    pub fn add_worktree(&self, name: &str) -> PathBuf {
        let path = self.root.with_file_name(name);
        self.git(&["worktree", "add", "-q", "-b", name, path.to_str().unwrap()]);
        path
    }
}

pub fn git_in(dir: &Path, args: &[&str]) -> String {
    let out = isolated(Command::new("git").current_dir(dir).args(args)).output().unwrap();
    assert!(out.status.success(), "git {args:?} : {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap()
}

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

/// Options par défaut, avec le faux Fallow.
pub fn options() -> Options {
    let fallow = Fallow { program: fixtures().join("fallow"), ..Fallow::default() };
    Options { fallow, ..Options::default() }
}

pub fn regardcode(dir: &Path, args: &[&str]) -> Output {
    command(dir, args).output().unwrap()
}

/// `HOME` est un dossier vide, voisin du dépôt : les tests ne lisent ni n'écrivent la
/// configuration de la machine.
pub fn command(dir: &Path, args: &[&str]) -> Command {
    let path = format!("{}:{}", fixtures().display(), std::env::var("PATH").unwrap());
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_regardcode"));
    isolated(cmd.current_dir(dir).args(args).env("PATH", path))
        .env("HOME", dir.with_file_name("home"))
        .env_remove("XDG_CONFIG_HOME")
        .stdin(Stdio::null());
    cmd
}

/// Comme [`regardcode`], avec `input` sur stdin.
pub fn regardcode_with(dir: &Path, args: &[&str], input: &str) -> Output {
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(input.as_bytes()).unwrap();
    file.rewind().unwrap();
    command(dir, args).stdin(file).output().unwrap()
}

pub fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

pub fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn isolated(cmd: &mut Command) -> &mut Command {
    cmd.env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "test")
        .env("GIT_AUTHOR_EMAIL", "test@localhost")
        .env("GIT_COMMITTER_NAME", "test")
        .env("GIT_COMMITTER_EMAIL", "test@localhost")
}
