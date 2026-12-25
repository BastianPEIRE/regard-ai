//! Verrou exclusif entre processus, partagé par tous les worktrees d'un dépôt.
//!
//! Il couvre toute la commande (snapshot, analyse, Fallow, écriture), y compris
//! l'ouverture de la base. Le noyau le libère si le processus est tué.

use std::{
    fs::{File, TryLockError},
    path::Path,
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};

const POLL: Duration = Duration::from_millis(50);

/// Le verrou est tenu tant que cette valeur existe.
#[derive(Debug)]
pub struct Lock {
    _file: File,
}

impl Lock {
    /// Prend le verrou, en attendant au plus `timeout`.
    pub fn acquire(path: &Path, timeout: Duration) -> Result<Self> {
        let file = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path)
            .with_context(|| format!("impossible d'ouvrir le verrou {}", path.display()))?;
        let start = Instant::now();
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Self { _file: file }),
                Err(TryLockError::WouldBlock) => {
                    let left = timeout.saturating_sub(start.elapsed());
                    if left.is_zero() {
                        bail!("une autre commande regardcode est déjà en cours sur ce dépôt");
                    }
                    thread::sleep(POLL.min(left));
                }
                Err(TryLockError::Error(e)) => {
                    return Err(e).context("impossible de prendre le verrou");
                }
            }
        }
    }
}
