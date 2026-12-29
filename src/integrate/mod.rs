//! Intégration dans Claude Code et OpenCode : fichiers ajoutés au dépôt, et leur retrait.
//!
//! Tout est lu, vérifié et calculé avant la première écriture.

mod claude;
mod files;
mod instructions;
pub(crate) mod opencode;

use anyhow::Result;
use clap::ValueEnum;
use serde::{Deserialize, Serialize};

use files::Root;
pub use files::{Applied, Edit, apply};

use crate::git::Repo;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tool {
    Claude,
    Opencode,
}

impl Tool {
    pub const ALL: [Self; 2] = [Self::Claude, Self::Opencode];

    /// Nom enregistré avec les analyses.
    pub fn agent(self) -> &'static str {
        match self {
            Self::Claude => "claude-code",
            Self::Opencode => "opencode",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Opencode => "OpenCode",
        }
    }
}

/// Modifications qui ajoutent `tools` au dépôt. Les outils déjà intégrés le restent.
pub fn install(repo: &Repo, tools: &[Tool]) -> Result<Vec<Edit>> {
    let root = Root::new(repo)?;
    let mut edits = Vec::new();
    let mut integrated = Vec::new();
    for tool in Tool::ALL {
        if tools.contains(&tool) {
            integrated.push(tool);
            edits.extend(match tool {
                Tool::Claude => vec![claude::install(&root)?],
                Tool::Opencode => opencode::install(&root)?,
            });
        } else if installed(&root, tool) {
            integrated.push(tool);
        }
    }
    edits.extend(instructions::sync(&root, &integrated)?);
    Ok(changed(edits))
}

/// Modifications qui retirent `tools` du dépôt.
pub fn remove(repo: &Repo, tools: &[Tool]) -> Result<Vec<Edit>> {
    let root = Root::new(repo)?;
    let mut edits = Vec::new();
    let mut integrated = Vec::new();
    for tool in Tool::ALL {
        if tools.contains(&tool) {
            edits.extend(match tool {
                Tool::Claude => vec![claude::remove(&root)?],
                Tool::Opencode => opencode::remove(&root)?,
            });
        } else if installed(&root, tool) {
            integrated.push(tool);
        }
    }
    edits.extend(instructions::sync(&root, &integrated)?);
    Ok(changed(edits))
}

fn installed(root: &Root, tool: Tool) -> bool {
    match tool {
        Tool::Claude => claude::installed(root),
        Tool::Opencode => opencode::installed(root),
    }
}

fn changed(edits: Vec<Edit>) -> Vec<Edit> {
    edits.into_iter().filter(Edit::is_change).collect()
}
