//! Export en JSON, sur une ligne.

use anyhow::Result;
use serde::Serialize;

use super::{Content, DeadCode, Export};
use crate::{
    diff::{Change, SymbolChange},
    extract::Symbol,
    store::Analysis,
};

/// À augmenter si un champ est supprimé, renommé ou change de sens. Un ajout ne compte pas.
pub const FORMAT_VERSION: u32 = 1;

#[derive(Serialize)]
struct Root<'a> {
    format_version: u32,
    analysis: AnalysisJson<'a>,
    previous_analysis: Option<AnalysisJson<'a>>,
    filters: &'a [String],
    up_to_date: bool,
    stale_files: Vec<StaleJson<'a>>,
    files: Vec<FileJson<'a>>,
    /// `null` sans `--dead-code`.
    dead_code: Option<DeadCodeJson<'a>>,
}

#[derive(Serialize)]
struct AnalysisJson<'a> {
    id: i64,
    created_at: &'a str,
    commit: Option<&'a str>,
    agent: Option<&'a str>,
    session: Option<&'a str>,
}

#[derive(Serialize)]
struct StaleJson<'a> {
    path: &'a str,
    change: &'static str,
}

#[derive(Serialize)]
struct FileJson<'a> {
    path: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    change: Option<&'static str>,
    stale: bool,
    parse_error: Option<&'a str>,
    symbols: Vec<SymbolJson<'a>>,
}

#[derive(Serialize)]
struct SymbolJson<'a> {
    kind: &'static str,
    /// Nom complet, parents compris.
    name: &'a str,
    #[serde(flatten)]
    change: Option<SymbolChangeJson>,
    /// `null` pour un symbole supprimé.
    start_line: Option<u32>,
    end_line: Option<u32>,
    /// Absent avec `--changes`, où la liste est à plat.
    #[serde(skip_serializing_if = "Option::is_none")]
    children: Option<Vec<SymbolJson<'a>>>,
}

#[derive(Serialize)]
struct SymbolChangeJson {
    change: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    signature_changed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    body_changed: Option<bool>,
}

#[derive(Serialize)]
struct DeadCodeJson<'a> {
    status: &'static str,
    fallow_version: Option<&'a str>,
    message: Option<&'a str>,
    /// `null` si Fallow n'a rien pu vérifier.
    findings: Option<Vec<FindingJson<'a>>>,
    /// Analyse de comparaison avec `--changes`, ou dernière qui avait des résultats.
    reference: Option<ReferenceJson>,
}

#[derive(Serialize)]
struct FindingJson<'a> {
    rule: &'a str,
    path: &'a str,
    name: Option<&'a str>,
    line: Option<u32>,
    stale: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    change: Option<&'static str>,
}

#[derive(Serialize)]
struct ReferenceJson {
    analysis_id: i64,
    status: &'static str,
    findings_count: usize,
}

pub fn render(export: &Export) -> Result<String> {
    let files = export.files.iter().map(|file| {
        let (change, symbols) = match &file.content {
            Content::Symbols(symbols) => (None, tree(symbols, None)),
            Content::Changes(change, symbols) => {
                (Some(label(*change)), symbols.iter().map(symbol_change).collect())
            }
        };
        FileJson {
            path: &file.path,
            change,
            stale: export.stale.contains_key(&file.path),
            parse_error: file.parse_error.as_deref(),
            symbols,
        }
    });
    let stale = export.stale.iter().map(|(path, c)| StaleJson { path, change: label(*c) });
    let root = Root {
        format_version: FORMAT_VERSION,
        analysis: analysis(&export.analysis),
        previous_analysis: export.previous.as_ref().map(analysis),
        filters: &export.filters,
        up_to_date: export.stale.is_empty(),
        stale_files: stale.collect(),
        files: files.collect(),
        dead_code: export.dead_code.as_ref().map(|dead_code| dead_code_json(export, dead_code)),
    };
    Ok(serde_json::to_string(&root)? + "\n")
}

fn label(change: Change) -> &'static str {
    match change {
        Change::Added => "added",
        Change::Removed => "removed",
        Change::Modified => "modified",
    }
}

fn analysis(analysis: &Analysis) -> AnalysisJson<'_> {
    AnalysisJson {
        id: analysis.id,
        created_at: &analysis.created_at,
        commit: analysis.head_commit.as_deref(),
        agent: analysis.agent.as_deref(),
        session: analysis.session.as_deref(),
    }
}

fn tree(symbols: &[Symbol], parent: Option<usize>) -> Vec<SymbolJson<'_>> {
    let children = symbols.iter().enumerate().filter(|(_, symbol)| symbol.parent == parent);
    children
        .map(|(index, symbol)| SymbolJson {
            kind: symbol.kind.as_str(),
            name: &symbol.qualified_name,
            change: None,
            start_line: Some(symbol.start_line),
            end_line: Some(symbol.end_line),
            children: Some(tree(symbols, Some(index))),
        })
        .collect()
}

fn symbol_change(change: &SymbolChange) -> SymbolJson<'_> {
    let modified = change.change == Change::Modified;
    let present = change.change != Change::Removed;
    SymbolJson {
        kind: change.symbol.kind.as_str(),
        name: &change.symbol.qualified_name,
        change: Some(SymbolChangeJson {
            change: label(change.change),
            signature_changed: modified.then_some(change.signature),
            body_changed: modified.then_some(change.body),
        }),
        start_line: present.then_some(change.symbol.start_line),
        end_line: present.then_some(change.symbol.end_line),
        children: None,
    }
}

fn dead_code_json<'a>(export: &Export, dead_code: &'a DeadCode) -> DeadCodeJson<'a> {
    let findings = dead_code.findings.as_ref().map(|findings| {
        let findings = findings.iter().map(|f| FindingJson {
            rule: &f.finding.rule,
            path: &f.finding.path,
            name: f.finding.name.as_deref(),
            line: f.finding.line.filter(|_| f.change != Some(Change::Removed)),
            stale: export.stale.contains_key(&f.finding.path),
            change: f.change.map(label),
        });
        findings.collect()
    });
    DeadCodeJson {
        status: dead_code.status.as_str(),
        fallow_version: dead_code.fallow_version.as_deref(),
        message: dead_code.message.as_deref(),
        findings,
        reference: dead_code.reference.as_ref().map(|reference| ReferenceJson {
            analysis_id: reference.analysis.id,
            status: reference.analysis.fallow_status.as_str(),
            findings_count: reference.findings,
        }),
    }
}
