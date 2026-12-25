//! Ouverture de la base SQLite et gestion de la version du schéma.

use std::{path::Path, time::Duration};

use anyhow::{Context, Result, bail};
use rusqlite::{Connection, TransactionBehavior};

pub const SCHEMA_VERSION: i64 = 1;
const SCHEMA: &str = include_str!("schema.sql");

/// Ouvre la base, en la créant si besoin.
pub fn open(path: &Path) -> Result<Connection> {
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
    conn.pragma_update(None, "foreign_keys", true)?;

    if version == 0 {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        // Relue dans la transaction : un autre processus a pu créer le schéma entre-temps.
        if schema_version(&tx)? == 0 {
            tx.execute_batch(SCHEMA)?;
            tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        tx.commit()?;
    }
    Ok(conn)
}

fn schema_version(conn: &Connection) -> Result<i64> {
    Ok(conn.query_row("PRAGMA user_version", [], |row| row.get(0))?)
}
