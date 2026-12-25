//! Différences entre deux analyses.

use std::collections::{HashMap, HashSet};

use anyhow::Result;
use rusqlite::Connection;

use crate::{
    extract::{CONSTANTS_SINCE, Kind, LOCAL_CONSTANTS_FIXED_IN, Symbol},
    fallow::{Finding, Findings},
    store::{self, FileState},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Added,
    Removed,
    Modified,
}

impl Change {
    pub fn sign(self) -> char {
        match self {
            Self::Added => '+',
            Self::Removed => '-',
            Self::Modified => '~',
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct SymbolChange {
    pub change: Change,
    /// État actuel, ou ancien état pour une suppression.
    pub symbol: Symbol,
    pub signature: bool,
    pub body: bool,
}

impl SymbolChange {
    /// Partie modifiée, ou `None` pour un ajout ou une suppression.
    pub fn detail(&self) -> Option<&'static str> {
        let constant = self.symbol.kind == Kind::Constant;
        match (self.signature, self.body) {
            (false, false) => None,
            (true, true) if constant => Some("déclaration et valeur"),
            (true, false) if constant => Some("déclaration"),
            (false, true) if constant => Some("valeur"),
            (true, true) => Some("signature et corps"),
            (true, false) => Some("signature"),
            (false, true) => Some("corps"),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct FileChange {
    pub change: Change,
    pub path: String,
    /// Le fichier actuel ne parse pas : ses symboles sont ceux du dernier état valide.
    pub parse_error: Option<String>,
    pub symbols: Vec<SymbolChange>,
}

/// Compare les analyses `old` et `new`. Les fichiers sont triés par chemin.
pub fn analyses(conn: &Connection, old: i64, new: i64) -> Result<Vec<FileChange>> {
    let old_files = store::files(conn, old)?;
    let new_files = store::files(conn, new)?;
    let load = |state: Option<&FileState>| match state.and_then(|s| s.file_version_id) {
        Some(id) => store::symbols(conn, id),
        None => Ok(Vec::new()),
    };

    let mut paths: Vec<_> = old_files.keys().chain(new_files.keys()).collect();
    paths.sort();
    paths.dedup();
    let mut changes = Vec::new();
    for path in paths {
        let (before, after) = (old_files.get(path), new_files.get(path));
        let change = match (before, after) {
            (None, _) => Change::Added,
            (_, None) => Change::Removed,
            // Le contenu fait foi : une nouvelle version de l'extracteur ne crée pas de
            // fausses modifications.
            (Some(before), Some(after)) if before.blob_oid == after.blob_oid => continue,
            _ => Change::Modified,
        };
        let mut symbols = symbols(load(before)?, load(after)?);
        // Ancien état impossible à réextraire : les défauts de son extracteur ne sont pas des
        // changements du projet.
        if let Some(id) = before.and_then(|state| state.file_version_id) {
            let version = store::extractor_version(conn, id)?;
            symbols.retain(|s| {
                let constant = s.symbol.kind == Kind::Constant;
                let unknown = version < CONSTANTS_SINCE && s.change == Change::Added;
                let false_constant = version < LOCAL_CONSTANTS_FIXED_IN
                    && s.change == Change::Removed
                    && s.symbol.parent.is_some();
                !(constant && (unknown || false_constant))
            });
        }
        let parse_error = after.and_then(|state| state.parse_error.clone());
        changes.push(FileChange { change, path: path.clone(), parse_error, symbols });
    }
    Ok(changes)
}

/// Findings de `from` absents de `other`, triés par emplacement.
pub fn missing_findings(from: &Findings, other: &Findings) -> Vec<Finding> {
    let missing = from.iter().filter(|(id, _)| !other.contains_key(*id));
    let mut findings: Vec<_> = missing.map(|(_, finding)| finding.clone()).collect();
    findings.sort_by(|a, b| (&a.path, a.line, &a.rule).cmp(&(&b.path, b.line, &b.rule)));
    findings
}

type Key = (Kind, String, u32);

fn key(symbol: &Symbol) -> Key {
    (symbol.kind, symbol.qualified_name.clone(), symbol.ordinal)
}

/// Compare les symboles de deux versions d'un fichier : d'abord ceux de la version actuelle,
/// dans l'ordre du fichier, puis les suppressions.
pub fn symbols(old: Vec<Symbol>, new: Vec<Symbol>) -> Vec<SymbolChange> {
    let old_by_key: HashMap<Key, &Symbol> = old.iter().map(|s| (key(s), s)).collect();
    let new_keys: HashSet<Key> = new.iter().map(key).collect();

    let removed: Vec<_> = old.iter().filter(|s| !new_keys.contains(&key(s))).cloned().collect();
    // Symboles dont un descendant a changé : leur corps complet diffère, sans que ce soit
    // une modification à signaler sur eux.
    let mut explained: HashSet<Key> = HashSet::new();
    for symbol in &removed {
        let mut parent = symbol.parent;
        while let Some(index) = parent {
            explained.insert(key(&old[index]));
            parent = old[index].parent;
        }
    }

    // Les enfants suivent toujours leur parent : à rebours, ils sont traités avant lui.
    let mut changes = Vec::new();
    for symbol in new.iter().rev() {
        let change = match old_by_key.get(&key(symbol)) {
            None => Some((Change::Added, false, false)),
            Some(before) => {
                let signature = before.signature_hash != symbol.signature_hash;
                // Un corps identique suffit : `own_hash` dépend aussi de l'extracteur.
                let body = before.body_hash != symbol.body_hash
                    && (before.own_hash != symbol.own_hash || !explained.contains(&key(symbol)));
                (signature || body).then_some((Change::Modified, signature, body))
            }
        };
        if let Some(parent) = symbol.parent
            && (change.is_some() || explained.contains(&key(symbol)))
        {
            explained.insert(key(&new[parent]));
        }
        if let Some((change, signature, body)) = change {
            changes.push(SymbolChange { change, symbol: symbol.clone(), signature, body });
        }
    }
    changes.reverse();
    changes.extend(removed.into_iter().map(|symbol| SymbolChange {
        change: Change::Removed,
        symbol,
        signature: false,
        body: false,
    }));
    changes
}
