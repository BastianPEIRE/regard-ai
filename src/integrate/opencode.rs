//! Plugin OpenCode V2, dans `.opencode/plugins/regardcode/`.
//!
//! `index.js` lance les analyses dans le serveur, `tui.js` les affiche dans le terminal.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use anyhow::{Result, bail};

use super::files::{Edit, Root};

const FILES: [(&str, &str); 3] = [
    (".opencode/plugins/regardcode/index.js", include_str!("opencode/index.js")),
    (".opencode/plugins/regardcode/rpc.js", include_str!("opencode/rpc.js")),
    (".opencode/plugins/regardcode/tui.js", include_str!("opencode/tui.js")),
];
/// Première ligne de tous nos fichiers.
const MARK: &str = "// Généré par `regardcode init`";

pub fn install(root: &Root) -> Result<Vec<Edit>> {
    let edit = |(path, content): (&str, &str)| {
        let mut edit = root.open(path)?;
        if edit.before.as_deref().is_some_and(|text| !text.starts_with(MARK)) {
            bail!("{path} existe déjà et ne vient pas de regardcode, je n'y touche pas");
        }
        edit.after = Some(content.to_owned());
        Ok(edit)
    };
    FILES.into_iter().map(edit).collect()
}

/// Un fichier qui ne vient pas de nous est gardé.
pub fn remove(root: &Root) -> Result<Vec<Edit>> {
    let mut edits = Vec::new();
    for (path, _) in FILES {
        let mut edit = root.open(path)?;
        if is_ours(&edit) {
            edit.after = None;
            edits.push(edit);
        }
    }
    Ok(edits)
}

pub fn installed(root: &Root) -> bool {
    FILES.iter().any(|(path, _)| root.open(path).is_ok_and(|edit| is_ours(&edit)))
}

/// Le seul code du dossier `.opencode` est notre plugin, qui n'importe rien du projet.
pub(crate) fn is_only_plugin(root: &Path) -> bool {
    fn only_ours(dir: &Path, ours: &[PathBuf]) -> io::Result<bool> {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                if !path.ends_with("node_modules") && !only_ours(&path, ours)? {
                    return Ok(false);
                }
                continue;
            }
            let extension = path.extension().and_then(|e| e.to_str()).unwrap_or_default();
            let source = !matches!(extension, "" | "json" | "jsonc" | "md" | "lock" | "txt");
            if source && !ours.contains(&path) {
                return Ok(false);
            }
        }
        Ok(true)
    }
    let ours = FILES.map(|(path, _)| root.join(path));
    ours.iter().any(|path| path.exists())
        && only_ours(&root.join(".opencode"), &ours).unwrap_or(false)
}

fn is_ours(edit: &Edit) -> bool {
    edit.before.as_deref().is_some_and(|text| text.starts_with(MARK))
}
