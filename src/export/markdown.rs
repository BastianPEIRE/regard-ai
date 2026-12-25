//! Export en Markdown compact : une ligne par fichier, groupées par dossier.

use std::collections::BTreeMap;

use super::{Content, DeadCode, DeadCodeFinding, Export, File, split};
use crate::{
    diff::{Change, SymbolChange},
    extract::{Kind, Symbol},
    fallow::Status,
    report::{date, plural},
    store::Analysis,
};

/// Au-delà, les fichiers périmés absents de la vue sont seulement comptés.
const MAX_STALE_LISTED: usize = 20;
const SEPARATOR: &str = " · ";

pub fn render(export: &Export) -> String {
    let mut out = format!("# {} · {}\n", export.project, header(&export.analysis));
    match stale_warning(export) {
        Some(warning) => {
            out += &format!("{warning}\n");
            out += &stale_elsewhere(export);
        }
        None => out += "À jour avec le disque.\n",
    }
    if let Some(previous) = &export.previous {
        let id = previous.id;
        out += &format!("Changements depuis l'analyse #{id}. + ajouté, - supprimé, ~ modifié\n");
    }
    out += "C classe, F fonction, M méthode, K constante. nom:début-fin {contenu}\n";
    if export.files.iter().any(|file| file.parse_error.is_some()) {
        out += "[erreur de syntaxe] : symboles et lignes du dernier état valide.\n";
    }
    if export.files.is_empty() && export.previous.is_some() {
        out += "\nAucun fichier n'a changé entre ces deux analyses.\n";
    }

    let mut files = export.files.iter().peekable();
    while let Some(first) = files.peek() {
        let dir = split(&first.path).0;
        out += &format!("\n## {}/\n", if dir.is_empty() { "." } else { dir });
        let mut without_symbols = Vec::new();
        while let Some(file) = files.next_if(|file| split(&file.path).0 == dir) {
            let name = format!("{}{}", split(&file.path).1, marks(export, file));
            match &file.content {
                Content::Symbols(symbols) if symbols.is_empty() => without_symbols.push(name),
                Content::Symbols(symbols) => out += &format!("{name}  {}\n", tree(symbols)),
                Content::Changes(change, symbols) => {
                    let symbols: Vec<_> = symbols.iter().map(symbol_change).collect();
                    let line = format!("{} {name}  {}", change.sign(), symbols.join(SEPARATOR));
                    out += &format!("{}\n", line.trim_end());
                }
            }
        }
        if !without_symbols.is_empty() {
            out += &format!("sans symbole : {}\n", without_symbols.join(", "));
        }
    }
    if let Some(dead_code) = &export.dead_code {
        out += &render_dead_code(export, dead_code);
    }
    out
}

/// Avertissement si le disque a changé depuis l'analyse.
pub fn stale_warning(export: &Export) -> Option<String> {
    if export.stale.is_empty() {
        return None;
    }
    let count = |wanted| export.stale.values().filter(|change| **change == wanted).count();
    let parts: Vec<_> = [
        (count(Change::Modified), "modifié"),
        (count(Change::Removed), "supprimé"),
        (count(Change::Added), "créé"),
    ]
    .into_iter()
    .filter(|(count, _)| *count > 0)
    .map(|(count, label)| plural(count, label))
    .collect();
    Some(format!(
        "ATTENTION : le disque a changé depuis l'analyse ({}). Les fichiers [périmé] peuvent \
         avoir des lignes fausses. Relance `regardcode analyze`.",
        parts.join(", ")
    ))
}

fn stale_elsewhere(export: &Export) -> String {
    let all: Vec<_> = export
        .stale_elsewhere()
        .map(|(path, change)| {
            let label = match change {
                Change::Added => "créé",
                Change::Removed => "supprimé",
                Change::Modified => "modifié",
            };
            format!("{path} ({label})")
        })
        .collect();
    if all.is_empty() {
        return String::new();
    }
    let listed = all.len().min(MAX_STALE_LISTED);
    let more = match all.len() - listed {
        0 => String::new(),
        n => format!(" et {n} de plus"),
    };
    format!("Périmés absents de cette vue : {}{more}\n", all[..listed].join(", "))
}

fn header(analysis: &Analysis) -> String {
    let seconds = date(&analysis.created_at);
    // "2026-12-25 10:00:00 UTC" sans les secondes.
    let minutes = seconds.get(..16).map_or(seconds.clone(), |short| format!("{short} UTC"));
    let mut parts = vec![format!("analyse #{}", analysis.id), minutes];
    let commit = analysis.head_commit.as_ref();
    parts.extend(commit.map(|commit| format!("commit {}", commit.get(..7).unwrap_or(commit))));
    parts.extend(analysis.agent.as_ref().map(|agent| format!("agent {agent}")));
    parts.join(SEPARATOR)
}

fn marks(export: &Export, file: &File) -> String {
    let mut marks = match export.stale.get(&file.path) {
        None => String::new(),
        Some(Change::Removed) => " [périmé : supprimé]".to_owned(),
        Some(_) => " [périmé]".to_owned(),
    };
    if file.parse_error.is_some() {
        marks += " [erreur de syntaxe]";
    }
    marks
}

fn letter(kind: Kind) -> char {
    match kind {
        Kind::Class => 'C',
        Kind::Function => 'F',
        Kind::Method => 'M',
        Kind::Constant => 'K',
    }
}

fn lines(symbol: &Symbol) -> String {
    match symbol.start_line == symbol.end_line {
        true => symbol.start_line.to_string(),
        false => format!("{}-{}", symbol.start_line, symbol.end_line),
    }
}

/// Symboles imbriqués, chacun nommé par rapport à son parent.
fn tree(symbols: &[Symbol]) -> String {
    let mut children: BTreeMap<Option<usize>, Vec<usize>> = BTreeMap::new();
    for (index, symbol) in symbols.iter().enumerate() {
        children.entry(symbol.parent).or_default().push(index);
    }
    level(symbols, &children, None)
}

fn level(
    symbols: &[Symbol],
    children: &BTreeMap<Option<usize>, Vec<usize>>,
    parent: Option<usize>,
) -> String {
    let prefix = parent.map(|index| format!("{}.", symbols[index].qualified_name));
    let render = |&index: &usize| {
        let symbol = &symbols[index];
        let name = prefix.as_ref().and_then(|p| symbol.qualified_name.strip_prefix(p.as_str()));
        let name = name.unwrap_or(&symbol.qualified_name);
        let nested = match children.contains_key(&Some(index)) {
            true => format!(" {{{}}}", level(symbols, children, Some(index))),
            false => String::new(),
        };
        format!("{} {name}:{}{nested}", letter(symbol.kind), lines(symbol))
    };
    let all: Vec<_> = children.get(&parent).into_iter().flatten().map(render).collect();
    all.join(SEPARATOR)
}

fn symbol_change(change: &SymbolChange) -> String {
    let symbol = &change.symbol;
    let lines = match change.change {
        // Les lignes d'un symbole supprimé n'existent plus.
        Change::Removed => String::new(),
        _ => format!(":{}", lines(symbol)),
    };
    let detail = change.detail().map(|detail| format!(" ({detail})")).unwrap_or_default();
    let (sign, letter) = (change.change.sign(), letter(symbol.kind));
    format!("{sign}{letter} {}{lines}{detail}", symbol.qualified_name)
}

fn render_dead_code(export: &Export, dead_code: &DeadCode) -> String {
    let mut out = String::from("\n# Code mort");
    if let Some(version) = &dead_code.fallow_version {
        out += &format!(" (Fallow {version})");
    }
    let scope = if export.filters.is_empty() { "" } else { " dans ce filtre" };
    match &dead_code.findings {
        None => out += " : NON VÉRIFIÉ, ce n'est pas zéro\n",
        Some(findings) => match (&export.previous, &dead_code.reference) {
            (Some(_), Some(_)) => {
                let count = |wanted| findings.iter().filter(|f| f.change == Some(wanted)).count();
                let (added, removed) = (count(Change::Added), count(Change::Removed));
                out += &format!(" : +{added} apparus, -{removed} disparus{scope}\n");
            }
            _ => out += &format!(" : {}{scope}\n", plural(findings.len(), "problème")),
        },
    }

    let problem = match dead_code.status {
        Status::Ok => None,
        Status::Degraded => Some("ATTENTION : Fallow en mode dégradé, résultats à confirmer."),
        Status::Unavailable => Some("Fallow n'était pas disponible pendant l'analyse."),
        Status::Error => Some("Fallow a échoué pendant l'analyse."),
    };
    if let Some(problem) = problem {
        out += &format!("{problem}\n");
        for line in dead_code.message.iter().flat_map(|message| message.lines()) {
            out += &format!("{line}\n");
        }
    }
    match (&dead_code.reference, &dead_code.findings, &export.previous) {
        (Some(reference), None, _) => {
            let (count, id) = (plural(reference.findings, "problème"), reference.analysis.id);
            out += &format!("Dernier résultat connu : {count}{scope} dans l'analyse #{id}.\n");
        }
        (Some(reference), Some(_), Some(previous)) => {
            let id = reference.analysis.id;
            if id != previous.id {
                out += &format!("Comparé à l'analyse #{id}, la dernière avec des résultats.\n");
            }
            if reference.analysis.fallow_status == Status::Degraded {
                out += &format!("ATTENTION : mode dégradé dans l'analyse #{id}, à confirmer.\n");
            }
        }
        (None, Some(_), Some(_)) => {
            out += "Aucun résultat antérieur à comparer : liste complète.\n";
        }
        _ => {}
    }

    let mut rules: BTreeMap<(&str, Option<char>), Vec<&DeadCodeFinding>> = BTreeMap::new();
    for finding in dead_code.findings.iter().flatten() {
        let sign = finding.change.map(Change::sign);
        rules.entry((&finding.finding.rule, sign)).or_default().push(finding);
    }
    for ((rule, sign), findings) in rules {
        let sign = sign.map(|sign| format!("{sign} ")).unwrap_or_default();
        out += &format!("\n## {sign}{rule} ({})\n", findings.len());
        out += &findings_by_path(export, &findings);
    }
    out
}

/// Findings d'une même règle. Ceux qui portent sur un fichier entier sont groupés par dossier.
fn findings_by_path(export: &Export, findings: &[&DeadCodeFinding]) -> String {
    let mut named: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    let mut whole: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    let mark = |path: &str| if export.stale.contains_key(path) { " [périmé]" } else { "" };
    for DeadCodeFinding { change, finding } in findings.iter().copied() {
        let path = finding.path.as_str();
        match &finding.name {
            Some(name) => {
                let line = finding.line.filter(|_| *change != Some(Change::Removed));
                let line = line.map(|line| format!(":{line}")).unwrap_or_default();
                named.entry(path).or_default().push(format!("{name}{line}"));
            }
            None => {
                let (dir, file) = split(path);
                whole.entry(dir).or_default().push(format!("{file}{}", mark(path)));
            }
        }
    }
    let mut out = String::new();
    for (path, names) in named {
        out += &format!("{path}{}  {}\n", mark(path), names.join(SEPARATOR));
    }
    for (dir, files) in whole {
        let dir = if dir.is_empty() { "." } else { dir };
        out += &format!("{dir}/  {}\n", files.join(SEPARATOR));
    }
    out
}
