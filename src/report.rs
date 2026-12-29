//! Affichage texte d'une analyse.

use std::{collections::BTreeMap, fmt::Write};

use anyhow::Result;
use rusqlite::Connection;

use crate::{
    analyze::Recorded,
    clean::Cleaned,
    diff::{self, Change, FileChange, SymbolChange},
    extract::Kind,
    fallow::{Finding, Findings, Report, Status},
    hook::Phase,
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
    out.push('\n');
    out.push_str(&dead_code(conn, &analysis, previous)?);
    out.push_str(&warnings(&files));
    Ok(out)
}

/// Symboles nommés pour chaque fichier d'un résumé.
const SUMMARY_SYMBOLS: usize = 5;
const SUMMARY_WIDTH: usize = 160;

/// Résumé de quelques lignes pour un hook, ou `None` si rien d'utile n'a changé.
pub fn summary(
    conn: &Connection,
    recorded: &Recorded,
    phase: Phase,
    max_files: usize,
) -> Result<Option<String>> {
    let Some(previous) = recorded.previous else {
        return Ok(Some(format!("première analyse, #{}", recorded.id)));
    };
    let files = diff::analyses(conn, previous, recorded.id)?;
    let dead_code = dead_code_totals(conn, recorded.id)?;
    if files.is_empty() && dead_code.is_none() {
        return Ok(None);
    }
    let title = match phase {
        Phase::Before => "changements faits avant ce travail, ",
        Phase::Interrupted => "travail interrompu, ",
        Phase::After => "",
    };
    let mut lines = vec![format!("{title}analyse #{} : {}", recorded.id, file_totals(&files))];
    // Le détail de ses propres modifications n'apprend rien à l'utilisateur.
    if phase != Phase::Before {
        lines.extend(files.iter().take(max_files).map(summary_file));
        if files.len() > max_files {
            lines.push(format!("… et encore {}", plural(files.len() - max_files, "fichier")));
        }
        lines.extend(dead_code);
        lines.push("Détails : regardcode export --format md --changes".to_owned());
    }
    Ok(Some(lines.iter().map(|line| clip(line)).collect::<Vec<_>>().join("\n")))
}

/// "2 fichiers modifiés, 1 ajouté", sans les totaux nuls.
fn file_totals(files: &[FileChange]) -> String {
    let count = |change| files.iter().filter(|file| file.change == change).count();
    let totals = [
        (count(Change::Modified), "modifié"),
        (count(Change::Added), "ajouté"),
        (count(Change::Removed), "supprimé"),
    ];
    let mut out = String::new();
    for (count, verb) in totals.into_iter().filter(|(count, _)| *count > 0) {
        let s = if count > 1 { "s" } else { "" };
        out += &match out.is_empty() {
            true => format!("{count} fichier{s} {verb}{s}"),
            false => format!(", {count} {verb}{s}"),
        };
    }
    if out.is_empty() { "aucun fichier changé".to_owned() } else { out }
}

fn summary_file(file: &FileChange) -> String {
    let mut out = format!("{} {}", file.change.sign(), file.path);
    if file.parse_error.is_some() {
        out += " (ne parse pas)";
    }
    let mut symbols: Vec<_> = file
        .symbols
        .iter()
        .take(SUMMARY_SYMBOLS)
        .map(|s| {
            let name = &s.symbol.qualified_name;
            format!("{} {} {name}", s.change.sign(), kind_name(s.symbol.kind))
        })
        .collect();
    if file.symbols.len() > SUMMARY_SYMBOLS {
        symbols.push(format!("… {} de plus", file.symbols.len() - SUMMARY_SYMBOLS));
    }
    if !symbols.is_empty() {
        out += &format!(" : {}", symbols.join(", "));
    }
    out
}

/// `None` si le code mort n'a pas changé. Une analyse sans résultat n'est signalée que pour
/// une erreur : l'absence de Fallow est déjà dite par `init` et `analyze`.
fn dead_code_totals(conn: &Connection, id: i64) -> Result<Option<String>> {
    let analysis = store::analysis(conn, id)?;
    if !analysis.fallow_status.has_findings() {
        let failed = analysis.fallow_status == Status::Error;
        return Ok(failed.then(|| "Code mort : non vérifié, Fallow a échoué".to_owned()));
    }
    let Some(base) = store::previous_with_findings(conn, &analysis)? else { return Ok(None) };
    let (before, current) = (store::findings(conn, base.id)?, store::findings(conn, id)?);
    let appeared = diff::missing_findings(&current, &before).len();
    let gone = diff::missing_findings(&before, &current).len();
    Ok((appeared + gone > 0).then(|| format!("Code mort : +{appeared} apparus, -{gone} disparus")))
}

/// Une ligne courte, sans caractère de contrôle venu d'un nom de fichier.
pub(crate) fn clip(line: &str) -> String {
    let mut chars = line.chars().map(|c| if c.is_control() { ' ' } else { c });
    let mut out: String = chars.by_ref().take(SUMMARY_WIDTH).collect();
    if chars.next().is_some() {
        out.push('…');
    }
    out
}

/// Rien n'a été enregistré. `fallow` est le nouveau rapport, si Fallow a été relancé.
pub fn unchanged(previous: i64, fallow: Option<&Report>) -> String {
    let problem = fallow.map(|f| fallow_problem(f.status, f.message.as_deref()));
    format!("Aucun changement depuis l'analyse #{previous}.\n{}", problem.unwrap_or_default())
}

pub fn cleaned(cleaned: &Cleaned) -> String {
    let ids = |ids: &[i64]| ids.iter().map(|id| format!("#{id}")).collect::<Vec<_>>().join(", ");
    let mut out = match cleaned.removed {
        0 => "Aucune analyse à supprimer.\n".to_owned(),
        1 => "1 analyse supprimée.\n".to_owned(),
        n => format!("{n} analyses supprimées.\n"),
    };
    if !cleaned.kept.is_empty() {
        out += &format!("Conservées : {}\n", ids(&cleaned.kept));
    }
    if !cleaned.kept_for_dead_code.is_empty() {
        out +=
            &format!("Dont, pour comparer le code mort : {}\n", ids(&cleaned.kept_for_dead_code));
    }
    out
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
pub(crate) fn date(rfc3339: &str) -> String {
    rfc3339.replace('T', " ").replace('Z', " UTC")
}

fn inventory(conn: &Connection, files: &Files) -> Result<String> {
    let mut counts = [0; 4];
    for id in files.values().filter_map(|state| state.file_version_id) {
        for symbol in store::symbols(conn, id)? {
            counts[symbol.kind as usize] += 1;
        }
    }
    Ok(format!(
        "{}, {}, {}, {}, {}\n",
        plural(files.len(), "fichier"),
        plural(counts[Kind::Class as usize], "classe"),
        plural(counts[Kind::Function as usize], "fonction"),
        plural(counts[Kind::Method as usize], "méthode"),
        plural(counts[Kind::Constant as usize], "constante"),
    ))
}

fn changes(files: &[FileChange]) -> String {
    if files.is_empty() {
        return "Aucun contenu de fichier n'a changé.\n".to_owned();
    }
    let mut out = String::new();
    for file in files {
        out += &format!("{} {}\n", file.change.sign(), file.path);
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

fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Class => "classe",
        Kind::Function => "fonction",
        Kind::Method => "méthode",
        Kind::Constant => "constante",
    }
}

fn symbol_line(change: &SymbolChange) -> String {
    let symbol = &change.symbol;
    let kind = kind_name(symbol.kind);
    let detail = change.detail().map(|detail| format!(" ({detail})")).unwrap_or_default();
    // Les lignes d'un symbole supprimé n'existent plus.
    let lines = match change.change {
        Change::Removed => String::new(),
        _ if symbol.start_line == symbol.end_line => format!("  l. {}", symbol.start_line),
        _ => format!("  l. {}-{}", symbol.start_line, symbol.end_line),
    };
    format!("    {} {kind} {}{detail}{lines}\n", change.change.sign(), symbol.qualified_name)
}

fn dead_code(conn: &Connection, analysis: &Analysis, previous: Option<i64>) -> Result<String> {
    let base = store::previous_with_findings(conn, analysis)?;
    let current = store::findings(conn, analysis.id)?;
    let mut out = match base {
        _ if !analysis.fallow_status.has_findings() => not_checked(conn, base.as_ref())?,
        None => first_dead_code(&current),
        Some(base) => {
            let before = store::findings(conn, base.id)?;
            compared_dead_code(analysis, &current, &base, &before, previous)
        }
    };
    out += &fallow_problem(analysis.fallow_status, analysis.fallow_message.as_deref());
    Ok(out)
}

/// Sans résultat de Fallow, l'absence d'un finding ne veut rien dire.
fn not_checked(conn: &Connection, base: Option<&Analysis>) -> Result<String> {
    let mut out = "Code mort : non vérifié.\n".to_owned();
    if let Some(base) = base {
        let count = store::findings(conn, base.id)?.len();
        out += &format!(
            "    Dernier résultat connu : {} dans l'analyse #{}, ni confirmés ni résolus.\n",
            plural(count, "problème"),
            base.id
        );
    }
    Ok(out)
}

fn first_dead_code(current: &Findings) -> String {
    let mut rules: BTreeMap<&str, usize> = BTreeMap::new();
    for finding in current.values() {
        *rules.entry(&finding.rule).or_default() += 1;
    }
    let mut out = format!("Code mort : {}\n", plural(current.len(), "problème"));
    for (rule, count) in rules {
        out += &format!("    {count:>4}  {rule}\n");
    }
    out
}

fn compared_dead_code(
    analysis: &Analysis,
    current: &Findings,
    base: &Analysis,
    before: &Findings,
    previous: Option<i64>,
) -> String {
    let appeared = diff::missing_findings(current, before);
    let gone = diff::missing_findings(before, current);

    let mut out = format!(
        "Code mort : +{} apparus, -{} disparus, {} au total\n",
        appeared.len(),
        gone.len(),
        current.len()
    );
    for finding in &appeared {
        out += &finding_line('+', finding, true);
    }
    for finding in &gone {
        // La ligne est celle de l'ancienne analyse.
        out += &finding_line('-', finding, false);
    }
    if previous != Some(base.id) {
        out += &format!(
            "    Comparé à l'analyse #{}, la dernière où Fallow a donné des résultats.\n",
            base.id
        );
    }
    let changed = !appeared.is_empty() || !gone.is_empty();
    let degraded: Vec<_> = [base, analysis]
        .into_iter()
        .filter(|a| a.fallow_status == Status::Degraded)
        .map(|a| format!("#{}", a.id))
        .collect();
    if changed && !degraded.is_empty() {
        out += &format!(
            "    Différences à confirmer : mode dégradé dans {}.\n",
            degraded.join(" et ")
        );
    }
    if changed && base.fallow_version != analysis.fallow_version {
        out += "    Différences à confirmer : la version de Fallow a changé.\n";
    }
    out
}

fn finding_line(sign: char, finding: &Finding, with_line: bool) -> String {
    let line = finding.line.filter(|_| with_line).map(|line| format!(":{line}"));
    let name = finding.name.as_ref().map(|name| format!("  {name}"));
    format!(
        "    {sign} {}  {}{}{}\n",
        finding.rule,
        finding.path,
        line.unwrap_or_default(),
        name.unwrap_or_default()
    )
}

/// Explique pourquoi Fallow n'a pas pu tout vérifier, et comment corriger.
pub(crate) fn fallow_problem(status: Status, message: Option<&str>) -> String {
    let title = match status {
        Status::Ok => return String::new(),
        Status::Degraded => "Fallow est en mode dégradé, ses résultats peuvent être faux.",
        Status::Unavailable => "Fallow n'est pas disponible.",
        Status::Error => "Fallow a rencontré une erreur.",
    };
    let mut out = format!("\nAttention : {title}\n");
    for line in message.unwrap_or_default().lines() {
        out += &format!("    {line}\n");
    }
    out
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

pub(crate) fn plural(count: usize, noun: &str) -> String {
    format!("{count} {noun}{}", if count > 1 { "s" } else { "" })
}
