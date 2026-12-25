//! Commande `export` : décrit le dépôt d'après la dernière analyse, pour un LLM.
//!
//! Rien n'est écrit dans `.git` ni dans la base : tout se fait sur des copies temporaires.

pub mod json;
pub mod markdown;

use std::{
    collections::BTreeMap,
    ffi::OsString,
    path::{Component, Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use rusqlite::Connection;

use crate::{
    analyze::upgrade_symbols,
    db,
    diff::{self, Change, SymbolChange},
    extract::{EXTRACTOR_VERSION, Symbol},
    fallow::{Finding, Status},
    git::Repo,
    lock::Lock,
    snapshot::{self, BlobReader},
    store::{self, Analysis, Files},
};

const NO_ANALYSIS: &str = "aucune analyse dans ce worktree ; lance d'abord `regardcode analyze`";

#[derive(Debug, Default)]
pub struct Options {
    /// Fichiers ou dossiers, relatifs au dossier courant.
    pub paths: Vec<PathBuf>,
    pub changes: bool,
    pub dead_code: bool,
    pub lock_timeout: Duration,
}

#[derive(Debug)]
pub struct Export {
    pub project: String,
    pub analysis: Analysis,
    /// Analyse de comparaison, avec `--changes` seulement.
    pub previous: Option<Analysis>,
    /// Chemins demandés, relatifs à la racine. Vide : tout le dépôt.
    pub filters: Vec<String>,
    /// Tous les fichiers dont le contenu a changé depuis l'analyse, même hors du filtre.
    pub stale: BTreeMap<String, Change>,
    pub files: Vec<File>,
    /// Avec `--dead-code` seulement.
    pub dead_code: Option<DeadCode>,
}

#[derive(Debug)]
pub struct File {
    pub path: String,
    /// Les symboles viennent alors du dernier état valide.
    pub parse_error: Option<String>,
    pub content: Content,
}

#[derive(Debug)]
pub enum Content {
    Symbols(Vec<Symbol>),
    Changes(Change, Vec<SymbolChange>),
}

#[derive(Debug)]
pub struct DeadCode {
    pub status: Status,
    pub fallow_version: Option<String>,
    /// Causes et corrections, si Fallow n'a pas tout pu vérifier.
    pub message: Option<String>,
    /// `None` si Fallow n'a donné aucun résultat : ce n'est pas la même chose que zéro.
    pub findings: Option<Vec<DeadCodeFinding>>,
    /// Avec `--changes` : analyse de comparaison. Sans résultat : dernière qui en avait.
    pub reference: Option<Reference>,
}

#[derive(Debug)]
pub struct DeadCodeFinding {
    /// Avec `--changes`, si une comparaison est possible.
    pub change: Option<Change>,
    pub finding: Finding,
}

#[derive(Debug)]
pub struct Reference {
    pub analysis: Analysis,
    /// Nombre de findings dans le filtre.
    pub findings: usize,
}

impl Export {
    /// Changements du disque qui n'apparaissent dans aucun fichier de `files`.
    pub fn stale_elsewhere(&self) -> impl Iterator<Item = (&String, &Change)> {
        self.stale.iter().filter(|(path, _)| !self.files.iter().any(|file| &file.path == *path))
    }
}

/// Lit la dernière analyse du worktree et la compare au disque.
pub fn load(repo: &Repo, options: &Options) -> Result<Export> {
    let filters = filters(repo, &options.paths)?;
    let (_tmp, mut conn) = open_copy(repo, options.lock_timeout)?;
    let analysis = store::latest(&conn, &repo.worktree())?.context(NO_ANALYSIS)?;
    if analysis.extractor_version != EXTRACTOR_VERSION {
        // Base d'une version plus ancienne : seule la copie est mise à jour.
        upgrade_symbols(&mut conn, &mut BlobReader::offline(repo)?)?;
    }
    let previous = match options.changes {
        true => Some(store::previous(&conn, &analysis)?.with_context(|| {
            format!("aucune analyse avant la #{} : `--changes` n'a rien à comparer", analysis.id)
        })?),
        false => None,
    };

    let analyzed = store::files(&conn, analysis.id)?;
    let stale = stale(repo, &analyzed)?;
    let selected = |path: &str| matches(&filters, path);
    let mut files = match &previous {
        Some(previous) => {
            let old = store::files(&conn, previous.id)?;
            check_filters(&filters, &[&analyzed, &old], &stale)?;
            diff::analyses(&conn, previous.id, analysis.id)?
                .into_iter()
                .filter(|file| selected(&file.path))
                .map(|file| File {
                    path: file.path,
                    parse_error: file.parse_error,
                    content: Content::Changes(file.change, file.symbols),
                })
                .collect()
        }
        None => {
            check_filters(&filters, &[&analyzed], &stale)?;
            let mut files = Vec::new();
            for (path, state) in analyzed.into_iter().filter(|(path, _)| selected(path)) {
                let symbols = match state.file_version_id {
                    Some(id) => store::symbols(&conn, id)?,
                    None => Vec::new(),
                };
                let content = Content::Symbols(symbols);
                files.push(File { path, parse_error: state.parse_error, content });
            }
            files
        }
    };
    // Par dossier : les fichiers d'un dossier restent groupés avant ses sous-dossiers.
    files.sort_by(|a, b| split(&a.path).cmp(&split(&b.path)));

    let dead_code = match options.dead_code {
        true => Some(dead_code(&conn, &analysis, options.changes, &selected)?),
        false => None,
    };
    let project = repo.root.file_name().unwrap_or_default().to_string_lossy().into_owned();
    Ok(Export { project, analysis, previous, filters, stale, files, dead_code })
}

/// Sépare un chemin en dossier et nom.
fn split(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}

/// Ouvre une copie temporaire de la base. Même en lecture seule, SQLite peut créer des
/// fichiers à côté d'une base en mode WAL.
fn open_copy(repo: &Repo, timeout: Duration) -> Result<(tempfile::TempDir, Connection)> {
    let data = repo.data_path();
    let source = data.join("regardcode.db");
    if !source.exists() {
        bail!(NO_ANALYSIS);
    }
    let tmp = tempfile::tempdir()?;
    let copy = tmp.path().join("regardcode.db");
    // Le verrou garantit que la base et son WAL sont copiés dans le même état.
    let lock = Lock::acquire_shared(&data.join("lock"), timeout)?;
    snapshot::copy_content(&source, &copy).context("impossible de copier la base")?;
    let wal = |path: &Path| {
        let mut name = OsString::from(path);
        name.push("-wal");
        PathBuf::from(name)
    };
    if wal(&source).exists() {
        snapshot::copy_content(&wal(&source), &wal(&copy))
            .context("impossible de copier le WAL")?;
    }
    drop(lock);
    let (conn, _) = db::open(&copy)?;
    Ok((tmp, conn))
}

/// Fichiers modifiés, supprimés ou créés depuis l'analyse.
fn stale(repo: &Repo, analyzed: &Files) -> Result<BTreeMap<String, Change>> {
    let current: BTreeMap<String, String> =
        snapshot::current_files(repo)?.into_iter().map(|e| (e.path, e.blob_oid)).collect();
    let mut stale = BTreeMap::new();
    for (path, state) in analyzed {
        match current.get(path) {
            None => stale.insert(path.clone(), Change::Removed),
            Some(oid) if *oid != state.blob_oid => stale.insert(path.clone(), Change::Modified),
            Some(_) => None,
        };
    }
    for path in current.into_keys().filter(|path| !analyzed.contains_key(path)) {
        stale.insert(path, Change::Added);
    }
    Ok(stale)
}

/// Convertit les chemins demandés en chemins relatifs à la racine du dépôt.
fn filters(repo: &Repo, paths: &[PathBuf]) -> Result<Vec<String>> {
    let current = std::env::current_dir()?;
    let mut filters = Vec::new();
    for path in paths {
        let mut full = PathBuf::new();
        // Sans accès au disque : le fichier a pu être supprimé.
        for part in current.join(path).components() {
            match part {
                Component::CurDir => {}
                Component::ParentDir => {
                    full.pop();
                }
                part => full.push(part),
            }
        }
        let relative = full
            .strip_prefix(&repo.root)
            .with_context(|| format!("{} est hors du dépôt", path.display()))?;
        filters.push(relative.to_str().context("chemin non UTF-8")?.to_owned());
    }
    // La racine sélectionne tout.
    if filters.iter().any(String::is_empty) {
        filters.clear();
    }
    Ok(filters)
}

fn matches(filters: &[String], path: &str) -> bool {
    let inside = |filter: &String| {
        path.strip_prefix(filter.as_str())
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    };
    filters.is_empty() || filters.iter().any(inside)
}

/// Un chemin inconnu est une erreur : une sortie vide ferait croire à un dossier vide.
fn check_filters(
    filters: &[String],
    known: &[&Files],
    stale: &BTreeMap<String, Change>,
) -> Result<()> {
    for filter in filters {
        let one = std::slice::from_ref(filter);
        let mut paths = known.iter().flat_map(|files| files.keys()).chain(stale.keys());
        if !paths.any(|path| matches(one, path)) {
            bail!("aucun fichier connu dans {filter}");
        }
    }
    Ok(())
}

fn dead_code(
    conn: &Connection,
    analysis: &Analysis,
    changes: bool,
    selected: &impl Fn(&str) -> bool,
) -> Result<DeadCode> {
    let load = |id| -> Result<_> {
        let mut findings = store::findings(conn, id)?;
        findings.retain(|_, finding| selected(&finding.path));
        Ok(findings)
    };
    let checked = analysis.fallow_status.has_findings();
    let base = match changes || !checked {
        true => store::previous_with_findings(conn, analysis)?,
        false => None,
    };
    let before = base.as_ref().map(|base| load(base.id)).transpose()?;
    let findings = if checked {
        let current = load(analysis.id)?;
        let with = |change, findings: Vec<Finding>| {
            findings.into_iter().map(move |finding| DeadCodeFinding { change, finding })
        };
        Some(match &before {
            Some(before) => {
                let added = diff::missing_findings(&current, before);
                let removed = diff::missing_findings(before, &current);
                with(Some(Change::Added), added)
                    .chain(with(Some(Change::Removed), removed))
                    .collect()
            }
            None => with(None, diff::missing_findings(&current, &Default::default())).collect(),
        })
    } else {
        None
    };
    let reference = base
        .zip(before)
        .map(|(analysis, findings)| Reference { analysis, findings: findings.len() });
    Ok(DeadCode {
        status: analysis.fallow_status,
        fallow_version: analysis.fallow_version.clone(),
        message: analysis.fallow_message.clone(),
        findings,
        reference,
    })
}
