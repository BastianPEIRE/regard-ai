//! Commande `analyze` : snapshot, extraction incrémentale et enregistrement.

use anyhow::{Context, Result};
use rusqlite::{Connection, TransactionBehavior};

use crate::{
    extract::{self, EXTRACTOR_VERSION, Symbol},
    fallow::{Fallow, Report, Status},
    git::Repo,
    snapshot::{self, BlobReader, Entry},
    store::{self, FileState, Files, NewAnalysis},
};

#[derive(Debug, Default)]
pub struct Options {
    pub force: bool,
    pub agent: Option<String>,
    pub session: Option<String>,
    pub fallow: Fallow,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// `fallow` est rempli si Fallow a été relancé, sans rien de nouveau.
    Unchanged {
        previous: i64,
        fallow: Option<Report>,
    },
    Recorded(Recorded),
}

#[derive(Debug, PartialEq, Eq)]
pub struct Recorded {
    pub id: i64,
    pub previous: Option<i64>,
    /// Nombre de fichiers réellement analysés par Oxc.
    pub parsed: usize,
}

/// Résultat de l'examen d'un fichier, avant toute écriture en base.
enum Prepared {
    /// Rien à insérer dans `file_versions`.
    Known(FileState),
    New {
        blob_oid: String,
        symbols: Vec<Symbol>,
    },
}

/// À appeler en tenant le verrou du dépôt.
pub fn run(repo: &Repo, conn: &mut Connection, options: &Options) -> Result<Outcome> {
    remove_orphan_refs(repo, conn)?;

    let worktree = repo.worktree();
    let previous = store::latest(conn, &worktree)?;
    let tree = snapshot::write_tree(repo)?;
    let mut fallow = None;
    if let Some(previous) = &previous
        && !options.force
        && previous.snapshot_tree == tree
        && previous.extractor_version == EXTRACTOR_VERSION
    {
        // Même contenu : seul Fallow peut encore apporter du nouveau.
        let probe = options.fallow.probe(&repo.root);
        if previous.fallow_status == Status::Ok && previous.fallow_version == probe.version {
            return Ok(Outcome::Unchanged { previous: previous.id, fallow: None });
        }
        let report = options.fallow.analyze(&repo.root, probe);
        if same_fallow(conn, previous, &report)? {
            return Ok(Outcome::Unchanged { previous: previous.id, fallow: Some(report) });
        }
        fallow = Some(report);
    }

    let mut blobs = BlobReader::new(repo)?;
    // Après `write_tree` : les blobs des fichiers inchangés existent forcément.
    if previous.as_ref().is_some_and(|p| p.extractor_version != EXTRACTOR_VERSION) {
        upgrade_symbols(conn, &mut blobs).context("la mise à jour des symboles a échoué")?;
    }

    let entries = snapshot::list_files(repo, &tree)?;
    let previous_files = match &previous {
        Some(previous) => store::files(conn, previous.id)?,
        None => Files::new(),
    };
    let project_version = project_version(&entries, &mut blobs)?;
    // Une erreur de syntaxe déjà connue n'est réutilisable qu'avec le même extracteur.
    let same_extractor =
        previous.as_ref().is_some_and(|p| p.extractor_version == EXTRACTOR_VERSION);
    let mut parsed = 0;
    let prepared = entries
        .iter()
        .map(|entry| {
            let before = previous_files.get(&entry.path);
            prepare(conn, entry, before, same_extractor, &mut blobs, &mut parsed)
                .with_context(|| format!("échec de l'analyse de {}", entry.path))
        })
        .collect::<Result<Vec<_>>>()?;

    let fallow = fallow
        .unwrap_or_else(|| options.fallow.analyze(&repo.root, options.fallow.probe(&repo.root)));

    let head = snapshot::head_commit(repo)?;
    let commit = snapshot::commit_tree(repo, &tree, head.as_deref())?;
    let new = NewAnalysis {
        extractor_version: EXTRACTOR_VERSION,
        project_version: project_version.as_deref(),
        worktree: &worktree,
        head_commit: head.as_deref(),
        snapshot_commit: &commit,
        snapshot_tree: &tree,
        agent: options.agent.as_deref(),
        session: options.session.as_deref(),
        fallow: &fallow,
    };
    let id = record(repo, conn, &new, &entries, prepared)
        .context("l'analyse n'a pas été enregistrée")?;
    Ok(Outcome::Recorded(Recorded { id, previous: previous.map(|p| p.id), parsed }))
}

/// Réextrait les anciennes versions de fichiers avec l'extracteur actuel, pour que la
/// comparaison suivante ne prenne pas ses nouveautés pour des changements du projet.
pub(crate) fn upgrade_symbols(conn: &mut Connection, blobs: &mut BlobReader) -> Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    for old in store::outdated_file_versions(&tx, EXTRACTOR_VERSION)? {
        let symbols = if extract::is_supported(&old.path) {
            // Blob supprimé par `git gc`, ou refusé par le nouvel analyseur : l'ancienne
            // version est gardée, et `diff` en tient compte.
            let Ok(content) = blobs.read(&old.blob_oid) else { continue };
            let Ok(symbols) = extract::extract(&old.path, &content) else { continue };
            symbols
        } else {
            Vec::new()
        };
        store::upgrade_file_version(&tx, &old, EXTRACTOR_VERSION, &symbols)?;
    }
    tx.commit()?;
    Ok(())
}

/// Même statut, même version et mêmes findings que l'analyse précédente. Les messages et les
/// numéros de ligne ne comptent pas.
fn same_fallow(conn: &Connection, previous: &store::Analysis, report: &Report) -> Result<bool> {
    Ok(previous.fallow_status == report.status
        && previous.fallow_version == report.version
        && store::findings(conn, previous.id)?.keys().eq(report.findings.keys()))
}

fn prepare(
    conn: &Connection,
    entry: &Entry,
    before: Option<&FileState>,
    same_extractor: bool,
    blobs: &mut BlobReader,
    parsed: &mut usize,
) -> Result<Prepared> {
    let blob_oid = entry.blob_oid.clone();
    // Couvre les fichiers inchangés et ceux revenus à un contenu déjà vu.
    if let Some(id) = store::file_version(conn, &entry.path, &blob_oid, EXTRACTOR_VERSION)? {
        let state = FileState { blob_oid, file_version_id: Some(id), parse_error: None };
        return Ok(Prepared::Known(state));
    }
    if entry.is_symlink || !extract::is_supported(&entry.path) {
        return Ok(Prepared::New { blob_oid, symbols: Vec::new() });
    }
    if let Some(before) = before
        && same_extractor
        && before.blob_oid == blob_oid
        && before.parse_error.is_some()
    {
        return Ok(Prepared::Known(before.clone()));
    }

    *parsed += 1;
    Ok(match extract::extract(&entry.path, &blobs.read(&blob_oid)?) {
        Ok(symbols) => Prepared::New { blob_oid, symbols },
        Err(error) => Prepared::Known(FileState {
            blob_oid,
            file_version_id: before.and_then(|b| b.file_version_id),
            parse_error: Some(error.to_string()),
        }),
    })
}

/// Enregistre l'analyse et sa ref : soit les deux existent à la fin, soit aucune.
fn record(
    repo: &Repo,
    conn: &mut Connection,
    new: &NewAnalysis,
    entries: &[Entry],
    prepared: Vec<Prepared>,
) -> Result<i64> {
    // Toute sortie par `?` annule la transaction.
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let id = store::insert_analysis(&tx, new)?;
    for (entry, prepared) in entries.iter().zip(prepared) {
        let state = match prepared {
            Prepared::Known(state) => state,
            Prepared::New { blob_oid, symbols } => {
                let version = store::insert_file_version(
                    &tx,
                    &entry.path,
                    &blob_oid,
                    new.extractor_version,
                    &symbols,
                )?;
                FileState { blob_oid, file_version_id: Some(version), parse_error: None }
            }
        };
        store::insert_file(&tx, id, &entry.path, &state)?;
    }

    // La ref vient en dernier : seul le commit SQLite peut encore échouer après elle.
    snapshot::create_ref(repo, id, new.snapshot_commit)?;
    if let Err(error) = tx.commit() {
        snapshot::delete_ref(repo, id)
            .with_context(|| format!("ref {id} non supprimée après l'erreur : {error}"))?;
        return Err(error.into());
    }
    Ok(id)
}

/// Supprime les refs sans analyse, laissées par un processus tué entre la création de la ref
/// et le commit SQLite. Sans cela, l'identifiant réutilisé bloquerait l'analyse suivante.
pub(crate) fn remove_orphan_refs(repo: &Repo, conn: &Connection) -> Result<()> {
    for id in snapshot::list_refs(repo)? {
        if !store::exists(conn, id)? {
            snapshot::delete_ref(repo, id)?;
        }
    }
    Ok(())
}

/// Version du `package.json` à la racine. Un fichier absent ou invalide n'est pas une erreur.
fn project_version(entries: &[Entry], blobs: &mut BlobReader) -> Result<Option<String>> {
    let Some(entry) = entries.iter().find(|e| e.path == "package.json" && !e.is_symlink) else {
        return Ok(None);
    };
    let json: Option<serde_json::Value> =
        serde_json::from_slice(&blobs.read(&entry.blob_oid)?).ok();
    Ok(json.and_then(|json| Some(json.get("version")?.as_str()?.to_owned())))
}
