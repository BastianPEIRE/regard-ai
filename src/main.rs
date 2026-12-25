use std::{
    io::{self, ErrorKind, Write},
    path::Path,
    time::Duration,
};

use anyhow::Result;
use clap::{Args, Parser, Subcommand};
use regardcode::{
    analyze::{self, Options, Outcome},
    clean,
    db::{self, Migrated, SCHEMA_VERSION},
    fallow::{DEFAULT_TIMEOUT_SECS, Fallow},
    git::Repo,
    lock::Lock,
    report,
};

use rusqlite::Connection;

/// Suit les modifications faites par un LLM dans un dépôt Git.
#[derive(Parser)]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Analyse le dépôt courant et affiche les changements depuis la dernière analyse.
    Analyze {
        /// Analyse même si rien n'a changé.
        #[arg(long)]
        force: bool,
        /// Agent à l'origine des modifications.
        #[arg(long, env = "REGARDCODE_AGENT")]
        agent: Option<String>,
        /// Session de l'agent.
        #[arg(long, env = "REGARDCODE_SESSION")]
        session: Option<String>,
        /// Temps maximal accordé à Fallow, en secondes.
        #[arg(long, default_value_t = DEFAULT_TIMEOUT_SECS, value_name = "SECONDES")]
        fallow_timeout: u64,
        #[command(flatten)]
        lock: LockArgs,
    },
    /// Supprime les anciennes analyses et leurs refs, dans tous les worktrees.
    ///
    /// La dernière analyse où Fallow a donné des résultats est toujours gardée, pour pouvoir
    /// comparer le code mort.
    Clean {
        /// Nombre d'analyses à garder par worktree.
        #[arg(long, default_value_t = 1, value_name = "N",
              value_parser = clap::value_parser!(u32).range(1..))]
        keep: u32,
        #[command(flatten)]
        lock: LockArgs,
    },
}

#[derive(Args)]
struct LockArgs {
    /// Attente maximale, en secondes, si une autre commande est en cours.
    #[arg(long, default_value_t = 60, value_name = "SECONDES")]
    lock_timeout: u64,
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Commands::Analyze { force, agent, session, fallow_timeout, lock } => {
            let (repo, _lock, mut conn) = open(&lock)?;
            let not_empty = |text: &String| !text.is_empty();
            let options = Options {
                force,
                agent: agent.filter(not_empty),
                session: session.filter(not_empty),
                fallow: Fallow {
                    timeout: Duration::from_secs(fallow_timeout),
                    ..Fallow::default()
                },
            };
            let text = match analyze::run(&repo, &mut conn, &options)? {
                Outcome::Unchanged { previous, fallow } => {
                    report::unchanged(previous, fallow.as_ref())
                }
                Outcome::Recorded(recorded) => {
                    report::render(&conn, recorded.id, recorded.previous)?
                }
            };
            print(&text)
        }
        Commands::Clean { keep, lock } => {
            let (repo, _lock, mut conn) = open(&lock)?;
            print(&report::cleaned(&clean::run(&repo, &mut conn, keep)?))
        }
    }
}

/// Ouvre le dépôt courant et sa base, en prenant d'abord le verrou.
fn open(args: &LockArgs) -> Result<(Repo, Lock, Connection)> {
    let repo = Repo::discover(Path::new("."))?;
    let data = repo.data_dir()?;
    let lock = Lock::acquire(&data.join("lock"), Duration::from_secs(args.lock_timeout))?;
    let (conn, migrated) = db::open(&data.join("regardcode.db"))?;
    if let Some(Migrated { from, backup }) = migrated {
        eprintln!(
            "Base mise à jour du schéma {from} au schéma {SCHEMA_VERSION}. Copie de l'ancienne : {}",
            backup.display()
        );
    }
    Ok((repo, lock, conn))
}

/// Un lecteur qui ferme tôt, comme `head`, n'est pas une erreur.
fn print(text: &str) -> Result<()> {
    match io::stdout().write_all(text.as_bytes()) {
        Err(e) if e.kind() != ErrorKind::BrokenPipe => Err(e.into()),
        _ => Ok(()),
    }
}
