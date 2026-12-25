//! Accès au dépôt Git par la commande `git`.

use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use anyhow::{Context, Result, bail};

/// Variables héritées d'un hook Git qui feraient viser un autre dépôt ou un autre index.
pub(crate) const INHERITED_ENV: [&str; 8] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_PREFIX",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_NAMESPACE",
];

#[derive(Debug)]
pub struct Repo {
    /// Racine du worktree courant.
    pub root: PathBuf,
    /// Dossier Git partagé par tous les worktrees.
    pub common_dir: PathBuf,
    /// Dossier Git propre au worktree courant.
    pub git_dir: PathBuf,
}

impl Repo {
    /// Trouve le dépôt qui contient `dir`.
    pub fn discover(dir: &Path) -> Result<Self> {
        let path = |arg: &str| -> Result<PathBuf> {
            let out = run(git_command(dir).args(["rev-parse", "--path-format=absolute", arg]))?;
            Ok(PathBuf::from(out))
        };
        Ok(Self {
            root: path("--show-toplevel")
                .with_context(|| format!("{} n'est pas dans un dépôt Git", dir.display()))?,
            common_dir: path("--git-common-dir")?,
            git_dir: path("--git-dir")?,
        })
    }

    /// Nom du worktree : vide pour le principal.
    pub fn worktree(&self) -> String {
        if self.git_dir == self.common_dir {
            return String::new();
        }
        self.git_dir.file_name().unwrap_or_default().to_string_lossy().into_owned()
    }

    /// Dossier de RegardCode, commun à tous les worktrees. Il n'existe pas forcément.
    pub fn data_path(&self) -> PathBuf {
        self.common_dir.join("regardcode")
    }

    /// Comme [`Repo::data_path`], en créant le dossier si besoin.
    pub fn data_dir(&self) -> Result<PathBuf> {
        let dir = self.data_path();
        std::fs::create_dir_all(&dir)
            .with_context(|| format!("impossible de créer {}", dir.display()))?;
        Ok(dir)
    }

    pub fn command(&self) -> Command {
        git_command(&self.root)
    }
}

fn git_command(dir: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.current_dir(dir).stdin(Stdio::null());
    for var in INHERITED_ENV {
        cmd.env_remove(var);
    }
    cmd
}

/// Lance la commande et renvoie sa sortie brute. Tout code non nul est une erreur.
pub fn run_bytes(cmd: &mut Command) -> Result<Vec<u8>> {
    let out = cmd.output().context("impossible de lancer git")?;
    if !out.status.success() {
        let args: Vec<_> = cmd.get_args().map(|a| a.to_string_lossy()).collect();
        bail!("git {} : {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(out.stdout)
}

/// Comme [`run_bytes`], en texte et sans le saut de ligne final.
pub fn run(cmd: &mut Command) -> Result<String> {
    let mut text = String::from_utf8(run_bytes(cmd)?).context("sortie de git non UTF-8")?;
    if text.ends_with('\n') {
        text.pop();
    }
    Ok(text)
}
