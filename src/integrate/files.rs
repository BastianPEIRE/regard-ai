//! Lecture et écriture des fichiers de configuration du dépôt.

use std::{
    fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};

use crate::git::Repo;

/// Racine du worktree. Aucun fichier n'est lu ni écrit en dehors, même par un lien.
#[derive(Debug)]
pub struct Root(PathBuf);

/// Nouveau contenu d'un fichier. `None` : le fichier n'existe pas, ou doit être supprimé.
#[derive(Debug)]
pub struct Edit {
    /// Relatif à la racine.
    pub path: String,
    real: PathBuf,
    pub before: Option<String>,
    pub after: Option<String>,
}

/// Chemins touchés, relatifs à la racine.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Applied {
    pub created: Vec<String>,
    pub modified: Vec<String>,
    pub removed: Vec<String>,
}

impl Root {
    pub fn new(repo: &Repo) -> Result<Self> {
        Ok(Self(repo.root.canonicalize().context("racine du dépôt illisible")?))
    }

    pub fn exists(&self, path: &str) -> bool {
        self.0.join(path).exists()
    }

    pub fn same_file(&self, a: &str, b: &str) -> bool {
        let real = |path: &str| self.0.join(path).canonicalize().ok();
        real(a).is_some_and(|a| Some(a) == real(b))
    }

    /// Prépare la modification d'un fichier, qui peut ne pas exister encore.
    pub fn open(&self, path: &str) -> Result<Edit> {
        let real = self.resolve(path)?;
        let before = match fs::read(&real) {
            Ok(bytes) => Some(
                String::from_utf8(bytes)
                    .ok()
                    .with_context(|| format!("{path} n'est pas en UTF-8, je n'y touche pas"))?,
            ),
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            Err(e) => return Err(e).with_context(|| format!("impossible de lire {path}")),
        };
        Ok(Edit { path: path.to_owned(), real, after: before.clone(), before })
    }

    /// Suit les liens. Un lien vers la configuration globale, par exemple, est refusé.
    fn resolve(&self, path: &str) -> Result<PathBuf> {
        let full = self.0.join(path);
        // Partie existante du chemin, puis ce qui reste à créer.
        let mut existing = full.as_path();
        while fs::symlink_metadata(existing).is_err() {
            existing = existing.parent().context("chemin hors du dépôt")?;
        }
        let real = existing
            .canonicalize()
            .with_context(|| format!("{} est un lien cassé", existing.display()))?;
        if !real.starts_with(&self.0) {
            bail!("{path} mène à {}, hors du dépôt : je n'y touche pas", real.display());
        }
        let rest = full.strip_prefix(existing)?;
        // `join` d'un chemin vide ajouterait un `/` final.
        Ok(if rest.as_os_str().is_empty() { real } else { real.join(rest) })
    }
}

impl Edit {
    pub fn is_change(&self) -> bool {
        self.before != self.after
    }

    fn write(&self) -> Result<()> {
        let dir = self.real.parent().context("chemin sans dossier")?;
        let Some(after) = &self.after else {
            fs::remove_file(&self.real)?;
            remove_empty_dirs(dir, &self.path);
            return Ok(());
        };
        if self.before.is_none() {
            fs::create_dir_all(dir)?;
            // `create_new` : ne remplace pas un fichier apparu entre-temps.
            let mut file = fs::File::options().write(true).create_new(true).open(&self.real)?;
            return Ok(file.write_all(after.as_bytes())?);
        }
        // Écrit à côté puis renommé : une interruption ne laisse pas un fichier tronqué.
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        file.write_all(after.as_bytes())?;
        file.as_file().set_permissions(fs::metadata(&self.real)?.permissions())?;
        file.persist(&self.real)?;
        Ok(())
    }
}

/// Supprime les dossiers vides laissés par la suppression de `path`, sauf la racine.
fn remove_empty_dirs(dir: &Path, path: &str) {
    let depth = Path::new(path).components().count() - 1;
    for dir in dir.ancestors().take(depth) {
        // Échoue sur un dossier non vide.
        if fs::remove_dir(dir).is_err() {
            break;
        }
    }
}

pub fn apply(edits: &[Edit]) -> Result<Applied> {
    let mut applied = Applied::default();
    for edit in edits {
        edit.write().with_context(|| format!("impossible d'écrire {}", edit.path))?;
        let list = match (&edit.before, &edit.after) {
            (None, _) => &mut applied.created,
            (_, None) => &mut applied.removed,
            _ => &mut applied.modified,
        };
        list.push(edit.path.clone());
    }
    Ok(applied)
}
