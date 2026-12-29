//! Snapshot de l'état du disque dans Git, sans toucher à la branche ni au staging.

use std::{
    fs::{self, File, FileTimes},
    io::{BufRead, BufReader, ErrorKind, Read, Write},
    path::Path,
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
};

use anyhow::{Context, Result, bail};

use crate::git::{Repo, run, run_bytes};

const REF_PREFIX: &str = "refs/regardcode/";
const SYMLINK_MODE: &str = "120000";
const SUBMODULE_MODE: &str = "160000";
const IGNORED_DIRS: [&str; 2] = ["node_modules", ".next"];
/// Identité fixe : le snapshot doit marcher sans `user.name` configuré.
const NAME: &str = "regardcode";
const EMAIL: &str = "regardcode@localhost";

/// Fichier d'un snapshot. Les sous-modules n'en font pas partie.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Chemin relatif à la racine du dépôt.
    pub path: String,
    pub blob_oid: String,
    pub is_symlink: bool,
}

/// Écrit l'état du disque dans un tree Git et renvoie son identifiant.
pub fn write_tree(repo: &Repo) -> Result<String> {
    let tmp = tempfile::Builder::new().prefix("index-").tempdir_in(repo.data_dir()?)?;
    let index = tmp.path().join("index");
    copy_index(repo, &index)?;
    let git = || {
        let mut cmd = repo.command();
        cmd.env("GIT_INDEX_FILE", &index);
        cmd
    };
    add_all(git())?;
    run(git().arg("write-tree"))
}

/// Liste les fichiers du disque comme le ferait un snapshot, sans rien écrire dans `.git`.
pub fn current_files(repo: &Repo) -> Result<Vec<Entry>> {
    let tmp = tempfile::tempdir()?;
    let index = tmp.path().join("index");
    let objects = tmp.path().join("objects");
    copy_index(repo, &index)?;
    fs::create_dir(&objects)?;
    // Même pour lire un index, Git peut mettre à jour la date d'objets qu'il retrouve dans le
    // dépôt. Il ne voit donc qu'un dossier temporaire, où sont copiés ceux dont il a besoin.
    let git = || {
        let mut cmd = repo.command();
        cmd.env("GIT_INDEX_FILE", &index).env("GIT_OBJECT_DIRECTORY", &objects);
        // Hooks, index partagé et Git LFS écriraient dans `.git`.
        cmd.args(["-c", "core.hooksPath=/dev/null", "-c", "core.splitIndex=false"]);
        cmd.args(["-c", "core.fsmonitor=false", "-c"]);
        cmd.arg(format!("lfs.storage={}", tmp.path().join("lfs").display()));
        cmd
    };
    let trees = sparse_trees(repo, &run_bytes(git().args(["ls-files", "--sparse", "-s", "-z"]))?)?;
    copy_objects(repo, "tree", &trees, &tmp.path().join("trees"), git())?;
    let modified = run_bytes(git().args(["diff-files", "--raw", "-z"]))?;
    let blobs = old_blobs(&modified);
    copy_objects(repo, "blob", &blobs, &tmp.path().join("blobs"), git())?;

    add_all(git())?;
    let out = run_bytes(git().args(["ls-files", "--stage", "-z"]))?;
    // "<mode> <oid> <stage>\t<chemin>"
    entries(&out, |mode, oid, _stage| (mode, oid))
}

/// Trees d'un index partiel, où un dossier entier tient en une ligne. Git les lit pour le
/// déplier. `index` est la sortie de `git ls-files --sparse -s -z`.
fn sparse_trees(repo: &Repo, index: &[u8]) -> Result<Vec<String>> {
    let mut trees = Vec::new();
    for record in index.split(|&b| b == 0) {
        let record = String::from_utf8_lossy(record);
        let Some(tree) = record.strip_prefix("040000 ").and_then(|r| r.split(' ').next()) else {
            continue;
        };
        trees.push(tree.to_owned());
        let nested = run(repo.command().args(["ls-tree", "-r", "-d", "--object-only", tree]))?;
        trees.extend(nested.lines().map(str::to_owned));
    }
    Ok(trees)
}

/// Ancien contenu des fichiers modifiés. Git le lit pour choisir les fins de ligne. `modified`
/// est la sortie de `git diff-files --raw -z`.
fn old_blobs(modified: &[u8]) -> Vec<String> {
    // Alternance de ":<mode> <mode> <oid> <oid> <état>" et de "<chemin>".
    let records = modified.split(|&b| b == 0).step_by(2).map(String::from_utf8_lossy);
    records
        .filter_map(|record| match record.split(' ').collect::<Vec<_>>()[..] {
            [mode, _, oid, _, "M"] if !mode.ends_with(SUBMODULE_MODE) => Some(oid.to_owned()),
            _ => None,
        })
        .collect()
}

/// Copie des objets du dépôt dans le dossier d'objets de `git`.
fn copy_objects(
    repo: &Repo,
    kind: &str,
    oids: &[String],
    dir: &Path,
    mut git: Command,
) -> Result<()> {
    if oids.is_empty() {
        return Ok(());
    }
    fs::create_dir(dir)?;
    let mut reader = BlobReader::offline(repo)?;
    let mut paths = String::new();
    for oid in oids {
        // Un clone partiel n'a pas forcément tous les objets.
        let Ok(content) = reader.read_object(kind, oid) else { continue };
        let path = dir.join(oid);
        fs::write(&path, content)?;
        paths += &format!("{}\n", path.to_str().context("chemin temporaire non UTF-8")?);
    }
    let list = dir.join("list");
    fs::write(&list, paths)?;
    git.args(["hash-object", "-w", "-t", kind, "--no-filters", "--stdin-paths"]);
    run(git.stdin(File::open(&list)?))?;
    Ok(())
}

/// Ajoute tout le disque à l'index choisi par `git`.
fn add_all(mut git: Command) -> Result<()> {
    let excludes = IGNORED_DIRS.map(|dir| format!(":(exclude,glob)**/{dir}/**"));
    run(git.args(["-c", "core.fsmonitor=false", "add", "-A", "--", "."]).args(excludes))
        .context("le snapshot Git a échoué")?;
    Ok(())
}

/// Copie sans les droits : la copie d'un fichier en lecture seule doit rester modifiable.
pub(crate) fn copy_content(source: &Path, dest: &Path) -> std::io::Result<()> {
    std::io::copy(&mut File::open(source)?, &mut File::create(dest)?)?;
    Ok(())
}

/// Part de l'index réel : un index vide perdrait les fichiers suivis mais listés
/// dans `.gitignore`, et obligerait Git à relire tous les fichiers.
fn copy_index(repo: &Repo, dest: &Path) -> Result<()> {
    let source = repo.git_dir.join("index");
    // Date lue avant la copie. Git s'en sert pour repérer les fichiers modifiés juste après
    // l'écriture de l'index : une copie datée de maintenant lui ferait rater ces changements.
    let modified = match fs::metadata(&source) {
        Ok(meta) => meta.modified()?,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e).context("impossible de lire l'index Git"),
    };
    copy_content(&source, dest).context("impossible de copier l'index Git")?;
    File::options().write(true).open(dest)?.set_times(FileTimes::new().set_modified(modified))?;
    Ok(())
}

/// Fichiers non suivis dont le nom évoque un secret : la prochaine analyse les copiera.
pub fn untracked_secrets(repo: &Repo) -> Result<Vec<String>> {
    let args = ["ls-files", "--others", "--exclude-standard", "-z"];
    let out = run_bytes(repo.command().args(args))?;
    let paths = out.split(|&b| b == 0).map(String::from_utf8_lossy);
    Ok(paths.filter(|path| looks_secret(path)).map(|path| path.into_owned()).collect())
}

fn looks_secret(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    let example = [".example", ".sample", ".template"].iter().any(|end| name.ends_with(end));
    let env = name == ".env" || name.starts_with(".env.");
    let known = [".npmrc", ".netrc", "credentials.json", "id_rsa", "id_ed25519", "id_ecdsa"];
    let key = [".pem", ".key", ".p12", ".pfx"].iter().any(|end| name.ends_with(end));
    (env && !example) || known.contains(&name) || key
}

/// Commit pointé par HEAD, ou `None` si le dépôt n'a pas encore de commit.
pub fn head_commit(repo: &Repo) -> Result<Option<String>> {
    let out =
        repo.command().args(["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]).output()?;
    Ok(out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned()))
}

/// Crée le commit du snapshot. Aucune ref n'est déplacée.
pub fn commit_tree(repo: &Repo, tree: &str, parent: Option<&str>) -> Result<String> {
    let mut cmd = repo.command();
    cmd.args(["commit-tree", tree, "-m", "regardcode snapshot"])
        .env("GIT_AUTHOR_NAME", NAME)
        .env("GIT_AUTHOR_EMAIL", EMAIL)
        .env("GIT_COMMITTER_NAME", NAME)
        .env("GIT_COMMITTER_EMAIL", EMAIL);
    if let Some(parent) = parent {
        cmd.args(["-p", parent]);
    }
    run(&mut cmd)
}

/// Crée `refs/regardcode/<id>`. Échoue si la ref existe déjà.
pub fn create_ref(repo: &Repo, id: i64, commit: &str) -> Result<()> {
    run(repo.command().args(["update-ref", &format!("{REF_PREFIX}{id}"), commit, ""]))?;
    Ok(())
}

pub fn delete_ref(repo: &Repo, id: i64) -> Result<()> {
    run(repo.command().args(["update-ref", "-d", &format!("{REF_PREFIX}{id}")]))?;
    Ok(())
}

/// Supprime toutes les refs de RegardCode, même au nom inattendu. Renvoie leur nombre.
pub fn delete_all_refs(repo: &Repo) -> Result<usize> {
    let out = run(repo.command().args(["for-each-ref", "--format=%(refname)", REF_PREFIX]))?;
    for name in out.lines() {
        run(repo.command().args(["update-ref", "--no-deref", "-d", name]))?;
    }
    Ok(out.lines().count())
}

/// Identifiants des refs `refs/regardcode/<id>` existantes.
pub fn list_refs(repo: &Repo) -> Result<Vec<i64>> {
    let out = run(repo.command().args(["for-each-ref", "--format=%(refname)", REF_PREFIX]))?;
    Ok(out.lines().filter_map(|name| name.strip_prefix(REF_PREFIX)?.parse().ok()).collect())
}

/// Liste les fichiers d'un tree, sans `node_modules` ni `.next`, même s'ils sont suivis.
pub fn list_files(repo: &Repo, tree: &str) -> Result<Vec<Entry>> {
    let out = run_bytes(repo.command().args(["ls-tree", "-r", "-z", "--full-tree", tree]))?;
    // "<mode> <type> <oid>\t<chemin>"
    entries(&out, |mode, _kind, oid| (mode, oid))
}

/// Lit une liste de fichiers de Git. `fields` choisit le mode et l'identifiant parmi les trois
/// champs qui précèdent le chemin.
fn entries(
    out: &[u8],
    fields: impl for<'a> Fn(&'a str, &'a str, &'a str) -> (&'a str, &'a str),
) -> Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for record in out.split(|&b| b == 0).filter(|r| !r.is_empty()) {
        let record = String::from_utf8_lossy(record);
        let parsed = record.split_once('\t').and_then(|(meta, path)| {
            let mut meta = meta.split(' ');
            let (mode, oid) = fields(meta.next()?, meta.next()?, meta.next()?);
            Some((mode, oid, path))
        });
        let Some((mode, oid, path)) = parsed else {
            bail!("ligne inattendue de Git : {record}");
        };
        let ignored = path.split('/').any(|part| IGNORED_DIRS.contains(&part));
        if mode != SUBMODULE_MODE && !ignored {
            entries.push(Entry {
                path: path.to_owned(),
                blob_oid: oid.to_owned(),
                is_symlink: mode == SYMLINK_MODE,
            });
        }
    }
    Ok(entries)
}

/// Lit des blobs avec un seul processus `git cat-file --batch`.
pub struct BlobReader {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl BlobReader {
    pub fn new(repo: &Repo) -> Result<Self> {
        Self::start(repo.command())
    }

    /// Comme [`BlobReader::new`], mais un clone partiel ne télécharge pas les blobs absents.
    pub fn offline(repo: &Repo) -> Result<Self> {
        let mut git = repo.command();
        git.env("GIT_NO_LAZY_FETCH", "1");
        Self::start(git)
    }

    fn start(mut git: Command) -> Result<Self> {
        let mut child = git
            .args(["cat-file", "--batch"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .context("impossible de lancer git cat-file")?;
        let stdin = child.stdin.take().context("stdin de git cat-file absent")?;
        let stdout = BufReader::new(child.stdout.take().context("stdout de git cat-file absent")?);
        Ok(Self { child, stdin, stdout })
    }

    pub fn read(&mut self, oid: &str) -> Result<Vec<u8>> {
        self.read_object("blob", oid)
    }

    fn read_object(&mut self, kind: &str, oid: &str) -> Result<Vec<u8>> {
        writeln!(self.stdin, "{oid}")?;
        let mut header = String::new();
        self.stdout.read_line(&mut header)?;
        // "<oid> blob <taille>", ou "<oid> missing"
        let size: usize = match header.trim_end().split(' ').collect::<Vec<_>>()[..] {
            [_, found, size] if found == kind => size.parse()?,
            _ => bail!("{kind} {oid} illisible : {}", header.trim_end()),
        };
        // Le contenu est suivi d'un saut de ligne.
        let mut content = vec![0; size + 1];
        self.stdout.read_exact(&mut content)?;
        content.pop();
        Ok(content)
    }
}

impl Drop for BlobReader {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
