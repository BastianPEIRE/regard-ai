//! Lecture et écriture des analyses dans SQLite.

use std::collections::BTreeMap;

use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::{
    extract::{Kind, Symbol},
    fallow::{Finding, Findings, Report, Status},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Analysis {
    pub id: i64,
    pub created_at: String,
    pub extractor_version: i64,
    pub head_commit: Option<String>,
    pub snapshot_tree: String,
    pub agent: Option<String>,
    pub session: Option<String>,
    pub worktree: String,
    pub fallow_version: Option<String>,
    pub fallow_status: Status,
    pub fallow_message: Option<String>,
}

pub struct NewAnalysis<'a> {
    pub extractor_version: i64,
    pub project_version: Option<&'a str>,
    pub worktree: &'a str,
    pub head_commit: Option<&'a str>,
    pub snapshot_commit: &'a str,
    pub snapshot_tree: &'a str,
    pub agent: Option<&'a str>,
    pub session: Option<&'a str>,
    pub fallow: &'a Report,
}

/// État d'un fichier dans une analyse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileState {
    /// Contenu réel du snapshot.
    pub blob_oid: String,
    /// Dernier état valide. `None` si le fichier n'a jamais pu être analysé.
    pub file_version_id: Option<i64>,
    pub parse_error: Option<String>,
}

pub type Files = BTreeMap<String, FileState>;

const ANALYSIS_COLUMNS: &str =
    "id, created_at, extractor_version, head_commit, snapshot_tree, agent, session,
     worktree, fallow_version, fallow_status, fallow_message";

fn read_analysis(row: &Row) -> rusqlite::Result<Analysis> {
    let status: String = row.get(9)?;
    Ok(Analysis {
        id: row.get(0)?,
        created_at: row.get(1)?,
        extractor_version: row.get(2)?,
        head_commit: row.get(3)?,
        snapshot_tree: row.get(4)?,
        agent: row.get(5)?,
        session: row.get(6)?,
        worktree: row.get(7)?,
        fallow_version: row.get(8)?,
        // La contrainte CHECK du schéma garantit une valeur connue.
        fallow_status: Status::parse(&status).unwrap_or(Status::Error),
        fallow_message: row.get(10)?,
    })
}

/// Dernière analyse de ce worktree.
pub fn latest(conn: &Connection, worktree: &str) -> Result<Option<Analysis>> {
    let sql = format!(
        "SELECT {ANALYSIS_COLUMNS} FROM analyses WHERE worktree = ? ORDER BY id DESC LIMIT 1"
    );
    Ok(conn.query_row(&sql, [worktree], read_analysis).optional()?)
}

/// Analyse qui précède `analysis` dans le même worktree.
pub fn previous(conn: &Connection, analysis: &Analysis) -> Result<Option<Analysis>> {
    let sql = format!(
        "SELECT {ANALYSIS_COLUMNS} FROM analyses
         WHERE worktree = ? AND id < ? ORDER BY id DESC LIMIT 1"
    );
    Ok(conn.query_row(&sql, params![analysis.worktree, analysis.id], read_analysis).optional()?)
}

/// Dernière analyse du même worktree, avant `analysis`, où Fallow a donné des résultats.
pub fn previous_with_findings(conn: &Connection, analysis: &Analysis) -> Result<Option<Analysis>> {
    let sql = format!(
        "SELECT {ANALYSIS_COLUMNS} FROM analyses
         WHERE worktree = ? AND id < ? AND fallow_status IN ('ok', 'degraded')
         ORDER BY id DESC LIMIT 1"
    );
    Ok(conn.query_row(&sql, params![analysis.worktree, analysis.id], read_analysis).optional()?)
}

pub fn findings(conn: &Connection, analysis_id: i64) -> Result<Findings> {
    let mut stmt = conn.prepare_cached(
        "SELECT finding_id, rule, path, name, line, details FROM dead_code WHERE analysis_id = ?",
    )?;
    let rows = stmt.query_map([analysis_id], |row| {
        let finding = Finding {
            rule: row.get(1)?,
            path: row.get(2)?,
            name: row.get(3)?,
            line: row.get(4)?,
            details: row.get(5)?,
        };
        Ok((row.get(0)?, finding))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn analysis(conn: &Connection, id: i64) -> Result<Analysis> {
    let sql = format!("SELECT {ANALYSIS_COLUMNS} FROM analyses WHERE id = ?");
    conn.query_row(&sql, [id], read_analysis).with_context(|| format!("analyse #{id} introuvable"))
}

pub fn exists(conn: &Connection, id: i64) -> Result<bool> {
    Ok(conn.prepare_cached("SELECT 1 FROM analyses WHERE id = ?")?.exists([id])?)
}

pub fn files(conn: &Connection, analysis_id: i64) -> Result<Files> {
    let mut stmt = conn.prepare_cached(
        "SELECT path, blob_oid, file_version_id, parse_error
         FROM analysis_files WHERE analysis_id = ?",
    )?;
    let rows = stmt.query_map([analysis_id], |row| {
        let state = FileState {
            blob_oid: row.get(1)?,
            file_version_id: row.get(2)?,
            parse_error: row.get(3)?,
        };
        Ok((row.get(0)?, state))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn file_version(
    conn: &Connection,
    path: &str,
    blob_oid: &str,
    extractor_version: i64,
) -> Result<Option<i64>> {
    Ok(conn
        .prepare_cached(
            "SELECT id FROM file_versions
             WHERE path = ? AND blob_oid = ? AND extractor_version = ?",
        )?
        .query_row(params![path, blob_oid, extractor_version], |row| row.get(0))
        .optional()?)
}

pub fn symbols(conn: &Connection, file_version_id: i64) -> Result<Vec<Symbol>> {
    // Un parent est toujours inséré avant ses enfants.
    let mut stmt = conn.prepare_cached(
        "SELECT id, parent_id, kind, qualified_name, ordinal, start_line, end_line,
                signature_hash, body_hash, own_hash
         FROM symbols WHERE file_version_id = ? ORDER BY id",
    )?;
    let mut rows = stmt.query([file_version_id])?;
    let mut ids: Vec<i64> = Vec::new();
    let mut symbols = Vec::new();
    while let Some(row) = rows.next()? {
        let parent: Option<i64> = row.get(1)?;
        let kind: String = row.get(2)?;
        symbols.push(Symbol {
            parent: parent
                .map(|id| ids.binary_search(&id).ok().context("symbole parent introuvable"))
                .transpose()?,
            kind: Kind::parse(&kind).with_context(|| format!("nature inconnue : {kind}"))?,
            qualified_name: row.get(3)?,
            ordinal: row.get(4)?,
            start_line: row.get(5)?,
            end_line: row.get(6)?,
            signature_hash: row.get(7)?,
            body_hash: row.get(8)?,
            own_hash: row.get(9)?,
        });
        ids.push(row.get(0)?);
    }
    Ok(symbols)
}

pub fn insert_analysis(conn: &Connection, new: &NewAnalysis) -> Result<i64> {
    conn.execute(
        "INSERT INTO analyses (created_at, tool_version, extractor_version, project_version,
                               worktree, head_commit, snapshot_commit, snapshot_tree,
                               agent, session, fallow_version, fallow_status,
                               fallow_message)
         VALUES (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'),
                 ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        params![
            env!("CARGO_PKG_VERSION"),
            new.extractor_version,
            new.project_version,
            new.worktree,
            new.head_commit,
            new.snapshot_commit,
            new.snapshot_tree,
            new.agent,
            new.session,
            new.fallow.version,
            new.fallow.status.as_str(),
            new.fallow.message,
        ],
    )?;
    let id = conn.last_insert_rowid();
    let mut stmt = conn.prepare_cached(
        "INSERT INTO dead_code (analysis_id, finding_id, rule, path, name, line, details)
         VALUES (?, ?, ?, ?, ?, ?, ?)",
    )?;
    for (finding_id, f) in &new.fallow.findings {
        stmt.execute(params![id, finding_id, f.rule, f.path, f.name, f.line, f.details])?;
    }
    Ok(id)
}

pub fn insert_file_version(
    conn: &Connection,
    path: &str,
    blob_oid: &str,
    extractor_version: i64,
    symbols: &[Symbol],
) -> Result<i64> {
    conn.prepare_cached(
        "INSERT INTO file_versions (path, blob_oid, extractor_version) VALUES (?, ?, ?)",
    )?
    .execute(params![path, blob_oid, extractor_version])?;
    let version_id = conn.last_insert_rowid();
    insert_symbols(conn, version_id, symbols)?;
    Ok(version_id)
}

fn insert_symbols(conn: &Connection, version_id: i64, symbols: &[Symbol]) -> Result<()> {
    let mut stmt = conn.prepare_cached(
        "INSERT INTO symbols (file_version_id, parent_id, kind, qualified_name, ordinal,
                              start_line, end_line, signature_hash, body_hash, own_hash)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )?;
    let mut ids: Vec<i64> = Vec::with_capacity(symbols.len());
    for symbol in symbols {
        stmt.execute(params![
            version_id,
            symbol.parent.map(|index| ids[index]),
            symbol.kind.as_str(),
            symbol.qualified_name,
            symbol.ordinal,
            symbol.start_line,
            symbol.end_line,
            symbol.signature_hash,
            symbol.body_hash,
            symbol.own_hash,
        ])?;
        ids.push(conn.last_insert_rowid());
    }
    Ok(())
}

/// Version de fichier extraite par une autre version de l'extracteur.
pub struct OutdatedFileVersion {
    pub id: i64,
    pub path: String,
    pub blob_oid: String,
}

pub fn outdated_file_versions(
    conn: &Connection,
    extractor_version: i64,
) -> Result<Vec<OutdatedFileVersion>> {
    let mut stmt =
        conn.prepare("SELECT id, path, blob_oid FROM file_versions WHERE extractor_version <> ?")?;
    let rows = stmt.query_map([extractor_version], |row| {
        Ok(OutdatedFileVersion { id: row.get(0)?, path: row.get(1)?, blob_oid: row.get(2)? })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Remplace les symboles d'une ancienne version, dans toutes les analyses qui l'utilisent.
pub fn upgrade_file_version(
    conn: &Connection,
    old: &OutdatedFileVersion,
    extractor_version: i64,
    symbols: &[Symbol],
) -> Result<()> {
    // Le même contenu a pu être déjà analysé par le nouvel extracteur.
    if let Some(current) = file_version(conn, &old.path, &old.blob_oid, extractor_version)? {
        conn.execute(
            "UPDATE analysis_files SET file_version_id = ? WHERE file_version_id = ?",
            [current, old.id],
        )?;
        conn.execute("DELETE FROM file_versions WHERE id = ?", [old.id])?;
        return Ok(());
    }
    conn.prepare_cached("DELETE FROM symbols WHERE file_version_id = ?")?.execute([old.id])?;
    conn.prepare_cached("UPDATE file_versions SET extractor_version = ? WHERE id = ?")?
        .execute([extractor_version, old.id])?;
    insert_symbols(conn, old.id, symbols)
}

pub fn extractor_version(conn: &Connection, file_version_id: i64) -> Result<i64> {
    let sql = "SELECT extractor_version FROM file_versions WHERE id = ?";
    Ok(conn.prepare_cached(sql)?.query_row([file_version_id], |row| row.get(0))?)
}

pub fn insert_file(
    conn: &Connection,
    analysis_id: i64,
    path: &str,
    state: &FileState,
) -> Result<()> {
    conn.prepare_cached(
        "INSERT INTO analysis_files (analysis_id, path, blob_oid, file_version_id, parse_error)
         VALUES (?, ?, ?, ?, ?)",
    )?
    .execute(params![
        analysis_id,
        path,
        state.blob_oid,
        state.file_version_id,
        state.parse_error
    ])?;
    Ok(())
}

/// Place d'une analyse dans l'historique de son worktree.
pub struct Ranked {
    pub id: i64,
    /// 1 pour la plus récente.
    pub position: i64,
    /// Dernière analyse du worktree où Fallow a donné des résultats.
    pub last_with_findings: bool,
}

pub fn rank(conn: &Connection) -> Result<Vec<Ranked>> {
    let mut stmt = conn.prepare(
        "SELECT id,
                row_number() OVER (PARTITION BY worktree ORDER BY id DESC),
                id IS max(CASE WHEN fallow_status IN ('ok', 'degraded') THEN id END)
                      OVER (PARTITION BY worktree)
         FROM analyses ORDER BY id",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok(Ranked { id: row.get(0)?, position: row.get(1)?, last_with_findings: row.get(2)? })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Supprime aussi les fichiers et le code mort de l'analyse, par cascade.
pub fn delete_analysis(conn: &Connection, id: i64) -> Result<()> {
    conn.prepare_cached("DELETE FROM analyses WHERE id = ?")?.execute([id])?;
    Ok(())
}

/// Supprime les versions de fichiers, et leurs symboles, qu'aucune analyse n'utilise plus.
pub fn delete_unused_file_versions(conn: &Connection) -> Result<()> {
    conn.execute(
        "DELETE FROM file_versions WHERE NOT EXISTS
         (SELECT 1 FROM analysis_files WHERE file_version_id = file_versions.id)",
        [],
    )?;
    Ok(())
}
