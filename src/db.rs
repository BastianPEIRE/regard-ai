//! Ouverture de la base SQLite et gestion de la version du schéma.

use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};

use crate::{git::Repo, lock::Lock};

/// Nom de la base dans le dossier de RegardCode.
pub const DB_FILE: &str = "regardcode.db";
pub const SCHEMA_VERSION: i64 = 2;
/// Schéma actuel, pour une base neuve.
const SCHEMA: &str = include_str!("schema.sql");
/// Migrations, chacune vers la version indiquée.
const MIGRATIONS: [(i64, &str); 1] = [(2, include_str!("migrations/v2.sql"))];

/// Mise à jour effectuée à l'ouverture.
#[derive(Debug, PartialEq, Eq)]
pub struct Migrated {
    pub from: i64,
    /// Copie de la base avant la migration.
    pub backup: PathBuf,
}

/// Prend le verrou du dépôt, puis ouvre sa base. Le verrou est tenu tant qu'il existe.
pub fn open_repo(repo: &Repo, timeout: Duration) -> Result<(Lock, Connection, Option<Migrated>)> {
    let data = repo.data_dir()?;
    let lock = Lock::acquire(&data.join("lock"), timeout)?;
    let (conn, migrated) = open(&data.join(DB_FILE))?;
    Ok((lock, conn, migrated))
}

/// Ouvre la base, en la créant ou en la mettant à jour si besoin.
pub fn open(path: &Path) -> Result<(Connection, Option<Migrated>)> {
    let mut conn = Connection::open(path)
        .with_context(|| format!("impossible d'ouvrir la base {}", path.display()))?;
    conn.busy_timeout(Duration::from_secs(5))?;

    // La version est vérifiée avant toute écriture : une base plus récente reste intacte.
    let version = schema_version(&conn)?;
    if version > SCHEMA_VERSION {
        bail!(
            "la base {} utilise le schéma {version}, mais cette version de regardcode \
             ne connaît que le schéma {SCHEMA_VERSION} ; mets regardcode à jour",
            path.display()
        );
    }

    let mode: String = conn.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
    if mode != "wal" {
        bail!("SQLite n'a pas pu activer le mode WAL (mode obtenu : {mode})");
    }

    let mut migrated = None;
    if version == 0 {
        create(&mut conn)?;
    } else if version < SCHEMA_VERSION {
        let backup = back_up(&conn, path, version).context("la copie de la base a échoué")?;
        migrate(&mut conn).with_context(|| {
            format!(
                "la mise à jour de la base a échoué, elle reste au schéma {version} ; copie : {}",
                backup.display()
            )
        })?;
        migrated = Some(Migrated { from: version, backup });
    }
    conn.pragma_update(None, "foreign_keys", true)?;
    Ok((conn, migrated))
}

fn create(conn: &mut Connection) -> Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    // Relue dans la transaction : un autre processus a pu créer le schéma entre-temps.
    if schema_version(&tx)? == 0 {
        tx.execute_batch(SCHEMA)?;
        tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    }
    tx.commit()?;
    Ok(())
}

/// Copie cohérente de la base, WAL compris, sous le nom `regardcode.v<version>.db`.
fn back_up(conn: &Connection, path: &Path, version: i64) -> Result<PathBuf> {
    let backup = path.with_extension(format!("v{version}.db"));
    // Le nom final n'apparaît qu'une fois la copie complète.
    let partial = path.with_extension(format!("v{version}.partial"));
    if partial.exists() {
        fs::remove_file(&partial)?;
    }
    let target = partial.to_str().context("chemin de la base non UTF-8")?;
    conn.execute("VACUUM INTO ?1", [target])?;
    File::open(&partial)?.sync_all()?;
    fs::rename(&partial, &backup)?;
    Ok(backup)
}

/// Applique toutes les migrations manquantes dans une seule transaction.
fn migrate(conn: &mut Connection) -> Result<()> {
    // Sans effet à l'intérieur d'une transaction. Actives, elles videraient les tables liées
    // à chaque DROP TABLE.
    conn.pragma_update(None, "foreign_keys", false)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version = schema_version(&tx)?;
    for (_, sql) in MIGRATIONS.iter().filter(|(target, _)| *target > version) {
        tx.execute_batch(sql)?;
    }
    let broken: Option<String> =
        tx.query_row("PRAGMA foreign_key_check", [], |row| row.get(0)).optional()?;
    if let Some(table) = broken {
        bail!("références incohérentes dans la table {table}");
    }
    tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    tx.commit()?;
    Ok(())
}

fn schema_version(conn: &Connection) -> Result<i64> {
    Ok(conn.query_row("PRAGMA user_version", [], |row| row.get(0))?)
}
