//! Choix par défaut de l'utilisateur, dans `~/.config/regardcode/config.json`.

use std::{
    env, fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::integrate::Tool;

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct UserConfig {
    /// Outils proposés par `init` dans un nouveau dépôt.
    #[serde(default)]
    pub tools: Vec<Tool>,
}

impl UserConfig {
    pub fn path() -> Result<PathBuf> {
        let absolute = |name| env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute());
        absolute("XDG_CONFIG_HOME")
            .or_else(|| absolute("HOME").map(|home| home.join(".config")))
            .map(|dir| dir.join("regardcode/config.json"))
            .context("ni XDG_CONFIG_HOME ni HOME ne sont définis")
    }

    pub fn load(path: &Path) -> Result<Self> {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => {
                return Err(e).with_context(|| format!("impossible de lire {}", path.display()));
            }
        };
        serde_json::from_str(&text)
            .with_context(|| format!("{} est invalide, corrige-le ou supprime-le", path.display()))
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let write = || -> Result<()> {
            fs::create_dir_all(path.parent().context("chemin sans dossier")?)?;
            Ok(fs::write(path, serde_json::to_string_pretty(self)? + "\n")?)
        };
        write().with_context(|| format!("impossible d'écrire {}", path.display()))
    }
}
