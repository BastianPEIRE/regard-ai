//! Bloc d'instructions dans `CLAUDE.md` et `AGENTS.md`.
//!
//! Claude Code ne lit `AGENTS.md` que sans `CLAUDE.md` ni `CLAUDE.local.md`, et OpenCode ne lit
//! `CLAUDE.md` que sans `AGENTS.md`. Créer l'un à côté de l'autre cacherait donc le fichier de
//! l'utilisateur : un fichier n'est créé que si l'outil n'en lit encore aucun.

use anyhow::{Result, bail};

use super::{
    Tool,
    files::{Edit, Root},
};

const AGENTS: &str = "AGENTS.md";
const CLAUDE: &str = "CLAUDE.md";
const NESTED_CLAUDE: &str = ".claude/CLAUDE.md";
const LOCAL_CLAUDE: &str = "CLAUDE.local.md";

const START: &str = "<!-- regardcode:start -->";
const END: &str = "<!-- regardcode:end -->";
const TEXT: &str = "\
## RegardCode

Avant d'ouvrir des fichiers TypeScript, lance `regardcode export --format md [chemins]` : il
liste les symboles et leurs lignes. Ouvre ensuite seulement les passages utiles.
`--changes` montre les derniers changements. Si l'export signale des fichiers périmés, leurs
lignes peuvent être fausses. Si la commande est absente, continue sans elle.
";

/// Met le bloc là où les outils intégrés le lisent, et le retire d'ailleurs.
pub fn sync(root: &Root, integrated: &[Tool]) -> Result<Vec<Edit>> {
    let targets = targets(root, integrated)?;
    let mut edits = Vec::new();
    for path in [CLAUDE, NESTED_CLAUDE, AGENTS] {
        let wanted = targets.contains(&path);
        if !wanted && !root.exists(path) {
            continue;
        }
        let mut edit = match root.open(path) {
            // Illisible, ou lien hors du dépôt : notre bloc n'a pas pu y être écrit.
            Err(_) if !wanted => continue,
            edit => edit?,
        };
        // Un lien entre les deux fichiers : déjà traité sous son autre nom.
        if !wanted && targets.iter().any(|target| root.same_file(path, target)) {
            continue;
        }
        let before = edit.before.as_deref().unwrap_or_default();
        let (without, position) = strip(path, before)?;
        if wanted {
            edit.after = Some(insert(&without, position));
        } else if position.is_some() {
            // Il ne contenait que notre bloc.
            edit.after = (!without.trim().is_empty()).then_some(without);
        }
        edits.push(edit);
    }
    Ok(edits)
}

fn targets(root: &Root, integrated: &[Tool]) -> Result<Vec<&'static str>> {
    let (claude, opencode) =
        (integrated.contains(&Tool::Claude), integrated.contains(&Tool::Opencode));
    let agents_exists = root.exists(AGENTS);
    let mut targets = Vec::new();
    if claude {
        let own = [CLAUDE, NESTED_CLAUDE].into_iter().find(|path| root.exists(path));
        targets.push(match own {
            Some(path) if agents_exists && reads_agents(root, path)? => AGENTS,
            Some(path) => path,
            None if root.exists(LOCAL_CLAUDE) => CLAUDE,
            None if agents_exists || opencode => AGENTS,
            None => CLAUDE,
        });
    }
    if opencode {
        targets.push(if !agents_exists && root.exists(CLAUDE) { CLAUDE } else { AGENTS });
    }
    targets.dedup();
    Ok(targets)
}

/// `path` est un lien vers `AGENTS.md`, ou l'importe.
fn reads_agents(root: &Root, path: &str) -> Result<bool> {
    let imports: &[&str] = match path {
        NESTED_CLAUDE => &["@../AGENTS.md"],
        _ => &["@AGENTS.md", "@./AGENTS.md"],
    };
    let content = root.open(path)?.before.unwrap_or_default();
    let imported = content.split_whitespace().any(|word| imports.contains(&word));
    Ok(imported || root.same_file(path, AGENTS))
}

/// Retire nos blocs, avec la ligne vide qui les précède. Renvoie la position du premier.
fn strip(path: &str, content: &str) -> Result<(String, Option<usize>)> {
    let mut out = String::new();
    let mut position = None;
    let mut inside = false;
    for line in content.split_inclusive('\n') {
        match line.trim() {
            START if !inside => {
                inside = true;
                position.get_or_insert(out.len());
            }
            END if inside => inside = false,
            START | END => bail!("{path} : marqueurs regardcode incohérents, corrige-les d'abord"),
            _ if !inside => out.push_str(line),
            _ => {}
        }
    }
    if inside {
        bail!("{path} : le marqueur {END} manque, ajoute-le d'abord");
    }
    // Ligne vide ajoutée par `insert`.
    if let Some(position) = &mut position
        && *position == out.len()
        && let Some(blank) = ["\n\r\n", "\n\n"].into_iter().find(|end| out.ends_with(end))
    {
        out.truncate(out.len() - blank.len() + 1);
        *position = out.len();
    }
    Ok((out, position))
}

/// Remet le bloc à sa place, ou l'ajoute à la fin.
fn insert(content: &str, position: Option<usize>) -> String {
    let (before, after) = content.split_at(position.unwrap_or(content.len()));
    let newline = if content.contains("\r\n") { "\r\n" } else { "\n" };
    let mut out = before.to_owned();
    if after.is_empty() && !before.is_empty() {
        if !before.ends_with('\n') {
            out += newline;
        }
        out += newline;
    }
    out += &format!("{START}\n{TEXT}{END}\n").replace('\n', newline);
    out + after
}
