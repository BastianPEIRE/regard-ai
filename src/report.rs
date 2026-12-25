//! Affichage texte d'une analyse.

use std::fmt::Write;

use anyhow::Result;
use rusqlite::Connection;

use crate::{
    diff::{self, Change, FileChange, SymbolChange},
    extract::Kind,
    store::{self, Analysis, Files},
};

/// Décrit l'analyse `id`, comparée à `previous` si elle existe.
pub fn render(conn: &Connection, id: i64, previous: Option<i64>) -> Result<String> {
    let analysis = store::analysis(conn, id)?;
    let files = store::files(conn, id)?;
    let mut out = header(&analysis);
    match previous {
        None => {
            out.push_str("Première analyse, rien à comparer.\n\n");
            out.push_str(&inventory(conn, &files)?);
        }
        Some(previous) => {
            let before = store::analysis(conn, previous)?;
            writeln!(out, "Comparée à l'analyse #{previous} du {}.", date(&before.created_at))?;
            out.push('\n');
            out.push_str(&changes(&diff::analyses(conn, previous, id)?));
        }
    }
    out.push_str(&warnings(&files));
    Ok(out)
}

fn header(analysis: &Analysis) -> String {
    let mut parts = vec![format!("Analyse #{}", analysis.id), date(&analysis.created_at)];
    parts.push(match &analysis.head_commit {
        Some(commit) => format!("commit {}", commit.get(..7).unwrap_or(commit)),
        None => "aucun commit".to_owned(),
    });
    parts.extend(analysis.agent.as_ref().map(|agent| format!("agent {agent}")));
    parts.extend(analysis.session.as_ref().map(|session| format!("session {session}")));
    parts.join(" · ") + "\n"
}

/// "2026-12-25T10:00:00Z" devient "2026-12-25 10:00:00 UTC".
fn date(rfc3339: &str) -> String {
    rfc3339.replace('T', " ").replace('Z', " UTC")
}

fn inventory(conn: &Connection, files: &Files) -> Result<String> {
    let mut counts = [0; 3];
    for id in files.values().filter_map(|state| state.file_version_id) {
        for symbol in store::symbols(conn, id)? {
            counts[symbol.kind as usize] += 1;
        }
    }
    Ok(format!(
        "{}, {}, {}, {}\n",
        plural(files.len(), "fichier"),
        plural(counts[Kind::Class as usize], "classe"),
        plural(counts[Kind::Function as usize], "fonction"),
        plural(counts[Kind::Method as usize], "méthode"),
    ))
}

fn changes(files: &[FileChange]) -> String {
    if files.is_empty() {
        return "Aucun contenu de fichier n'a changé.\n".to_owned();
    }
    let mut out = String::new();
    for file in files {
        out += &format!("{} {}\n", sign(file.change), file.path);
        for symbol in &file.symbols {
            out += &symbol_line(symbol);
        }
        out.push('\n');
    }
    let symbols = || files.iter().flat_map(|file| &file.symbols);
    out += &format!("Fichiers  : {}\n", totals(files.iter().map(|file| file.change)));
    out += &format!("Symboles  : {}\n", totals(symbols().map(|symbol| symbol.change)));
    out
}

fn symbol_line(change: &SymbolChange) -> String {
    let symbol = &change.symbol;
    let kind = match symbol.kind {
        Kind::Class => "classe",
        Kind::Function => "fonction",
        Kind::Method => "méthode",
    };
    let detail = match (change.signature, change.body) {
        (true, true) => " (signature et corps)",
        (true, false) => " (signature)",
        (false, true) => " (corps)",
        (false, false) => "",
    };
    // Les lignes d'un symbole supprimé n'existent plus.
    let lines = match change.change {
        Change::Removed => String::new(),
        _ if symbol.start_line == symbol.end_line => format!("  l. {}", symbol.start_line),
        _ => format!("  l. {}-{}", symbol.start_line, symbol.end_line),
    };
    format!("    {} {kind} {}{detail}{lines}\n", sign(change.change), symbol.qualified_name)
}

fn warnings(files: &Files) -> String {
    let mut out = String::new();
    for (path, state) in files {
        if let Some(error) = &state.parse_error {
            let kept = match state.file_version_id {
                Some(_) => "dernier état valide conservé",
                None => "aucun état valide connu",
            };
            out += &format!("\nAttention : {path} ne parse pas, {kept}.\n    {error}\n");
        }
    }
    out
}

fn sign(change: Change) -> char {
    match change {
        Change::Added => '+',
        Change::Removed => '-',
        Change::Modified => '~',
    }
}

fn totals(changes: impl Iterator<Item = Change>) -> String {
    let (mut added, mut removed, mut modified) = (0, 0, 0);
    for change in changes {
        match change {
            Change::Added => added += 1,
            Change::Removed => removed += 1,
            Change::Modified => modified += 1,
        }
    }
    format!("+{added} ajoutés, -{removed} supprimés, ~{modified} modifiés")
}

fn plural(count: usize, noun: &str) -> String {
    format!("{count} {noun}{}", if count > 1 { "s" } else { "" })
}
