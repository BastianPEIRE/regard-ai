//! Hooks de Claude Code, dans `.claude/settings.json`.

use anyhow::{Context, Result, bail};
use serde::Serialize;
use serde_json::{Map, Value, json, ser::PrettyFormatter};

use super::files::{Edit, Root};

const PATH: &str = ".claude/settings.json";
/// Présent dans toutes nos commandes, et seulement dans elles.
const MARK: &str = "regardcode analyze --hook claude";

/// Événement et hook. `|| true` : un code 2 bloquerait le prompt, ou empêcherait Claude de
/// s'arrêter. Ces hooks ne sont pas asynchrones : leur message irait à Claude, pas à
/// l'utilisateur.
fn handlers() -> [(&'static str, Value); 2] {
    let command = |options: &str| {
        format!(
            "{MARK}{options} --session \"$CLAUDE_CODE_SESSION_ID\" --lock-timeout 5 \
             2>/dev/null || true"
        )
    };
    [
        (
            "UserPromptSubmit",
            json!({
                "type": "command",
                "command": command(" --before --agent claude-code --fallow-timeout 10"),
                "timeout": 20,
                "statusMessage": "RegardCode : état avant le travail",
            }),
        ),
        (
            "Stop",
            json!({
                "type": "command",
                "command": command(" --agent claude-code --fallow-timeout 20"),
                "timeout": 30,
                "statusMessage": "RegardCode : analyse des changements",
            }),
        ),
    ]
}

pub fn install(root: &Root) -> Result<Edit> {
    let mut edit = root.open(PATH)?;
    let old = parse(&edit)?;
    let mut settings = old.clone();
    let handlers = handlers();
    let hooks = settings
        .entry("hooks")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .with_context(|| unexpected("hooks"))?;
    remove_ours(hooks, |event| handlers.iter().any(|(name, _)| *name == event));
    for (event, handler) in handlers {
        let groups = hooks
            .entry(event)
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .with_context(|| unexpected(event))?;
        place(groups, handler);
    }
    finish(&mut edit, &old, &settings)?;
    Ok(edit)
}

pub fn remove(root: &Root) -> Result<Edit> {
    let mut edit = root.open(PATH)?;
    let old = parse(&edit)?;
    let mut settings = old.clone();
    if let Some(hooks) = settings.get_mut("hooks").and_then(Value::as_object_mut)
        && remove_ours(hooks, |_| false)
        && hooks.is_empty()
    {
        settings.shift_remove("hooks");
    }
    finish(&mut edit, &old, &settings)?;
    // Il ne contenait que nos hooks.
    if settings.is_empty() && !old.is_empty() {
        edit.after = None;
    }
    Ok(edit)
}

/// Un fichier illisible ou invalide n'a pas pu être écrit par nous.
pub fn installed(root: &Root) -> bool {
    let settings = root.open(PATH).and_then(|edit| parse(&edit)).unwrap_or_default();
    let hooks = settings.get("hooks").and_then(Value::as_object);
    hooks.is_some_and(|hooks| remove_ours(&mut hooks.clone(), |_| false))
}

fn parse(edit: &Edit) -> Result<Map<String, Value>> {
    let text = edit.before.as_deref().unwrap_or_default();
    if text.trim().is_empty() {
        return Ok(Map::new());
    }
    match serde_json::from_str(text) {
        Ok(Value::Object(settings)) => Ok(settings),
        Ok(_) => bail!("{PATH} n'est pas un objet JSON, je n'y touche pas"),
        Err(e) => bail!("{PATH} n'est pas un JSON valide, je n'y touche pas : {e}"),
    }
}

fn unexpected(key: &str) -> String {
    format!("{PATH} : la valeur de « {key} » a un format inattendu, je n'y touche pas")
}

fn is_ours(handler: &Value) -> bool {
    handler.get("command").and_then(Value::as_str).is_some_and(|text| text.contains(MARK))
}

fn group_handlers(group: &mut Value) -> Option<&mut Vec<Value>> {
    group.get_mut("hooks")?.as_array_mut()
}

/// Retire nos hooks, sauf des événements à garder. Renvoie vrai s'il y en avait. Ne supprime
/// que les groupes et les listes que ce retrait a vidés.
fn remove_ours(hooks: &mut Map<String, Value>, keep: impl Fn(&str) -> bool) -> bool {
    let mut found = false;
    hooks.retain(|event, groups| {
        let Some(groups) = groups.as_array_mut().filter(|_| !keep(event)) else { return true };
        let mut emptied = false;
        groups.retain_mut(|group| {
            let Some(handlers) = group_handlers(group) else { return true };
            let count = handlers.len();
            handlers.retain(|handler| !is_ours(handler));
            let removed = handlers.len() < count;
            found |= removed;
            emptied |= removed && handlers.is_empty();
            !(removed && handlers.is_empty())
        });
        !(emptied && groups.is_empty())
    });
    found
}

/// Remplace notre hook là où il est, ou l'ajoute à la fin. Les doublons sont retirés.
fn place(groups: &mut Vec<Value>, handler: Value) {
    let mut placed = false;
    groups.retain_mut(|group| {
        let Some(handlers) = group_handlers(group) else { return true };
        let count = handlers.len();
        handlers.retain_mut(|old| {
            if !is_ours(old) {
                return true;
            }
            if !placed {
                *old = handler.clone();
            }
            !std::mem::replace(&mut placed, true)
        });
        handlers.len() == count || !handlers.is_empty()
    });
    if !placed {
        groups.push(json!({ "hooks": [handler] }));
    }
}

/// Sans changement, le texte reste celui de l'utilisateur, au caractère près.
fn finish(edit: &mut Edit, old: &Map<String, Value>, new: &Map<String, Value>) -> Result<()> {
    if old == new {
        return Ok(());
    }
    let before = edit.before.as_deref().unwrap_or_default();
    let indent = before
        .lines()
        .find_map(|line| {
            let text = line.trim_start_matches([' ', '\t']);
            (!text.is_empty() && text.len() < line.len()).then(|| &line[..line.len() - text.len()])
        })
        .unwrap_or("  ");
    let mut out = Vec::new();
    let formatter = PrettyFormatter::with_indent(indent.as_bytes());
    new.serialize(&mut serde_json::Serializer::with_formatter(&mut out, formatter))?;
    let mut text = String::from_utf8(out)?;
    if before.is_empty() || before.ends_with('\n') {
        text.push('\n');
    }
    edit.after = Some(text);
    Ok(())
}
