//! Commande `clean` : supprime les anciennes analyses et leurs refs.

use anyhow::Result;
use rusqlite::{Connection, TransactionBehavior};

use crate::{analyze::remove_orphan_refs, git::Repo, store};

#[derive(Debug, PartialEq, Eq)]
pub struct Cleaned {
    pub removed: usize,
    /// Analyses restantes, tous worktrees confondus.
    pub kept: Vec<i64>,
    /// Parmi elles, celles gardées seulement pour comparer le code mort.
    pub kept_for_dead_code: Vec<i64>,
}

/// Garde les `keep` dernières analyses de chaque worktree, et toujours la dernière où Fallow
/// a donné des résultats. À appeler en tenant le verrou du dépôt.
pub fn run(repo: &Repo, conn: &mut Connection, keep: u32) -> Result<Cleaned> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let (mut kept, mut kept_for_dead_code, mut removed) = (Vec::new(), Vec::new(), 0);
    for ranked in store::rank(&tx)? {
        if ranked.position <= i64::from(keep) {
            kept.push(ranked.id);
        } else if ranked.last_with_findings {
            kept.push(ranked.id);
            kept_for_dead_code.push(ranked.id);
        } else {
            store::delete_analysis(&tx, ranked.id)?;
            removed += 1;
        }
    }
    store::delete_unused_file_versions(&tx)?;
    tx.commit()?;
    // Après le commit : une interruption ici ne laisse que des refs orphelines, supprimées
    // par la commande suivante. L'inverse laisserait des analyses sans snapshot.
    remove_orphan_refs(repo, conn)?;
    Ok(Cleaned { removed, kept, kept_for_dead_code })
}
