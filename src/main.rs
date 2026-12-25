use std::{
    io::{self, ErrorKind, Write},
    path::Path,
    time::Duration,
};

use anyhow::Result;
use clap::{Args, Parser, Subcommand};
use regardcode::{
    analyze::{self, Options, Outcome},
    db,
    fallow::{DEFAULT_TIMEOUT_SECS, Fallow},
    git::Repo,
    lock::Lock,
    report,
};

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
            let repo = Repo::discover(Path::new("."))?;
            let data = repo.data_dir()?;
            let _lock = Lock::acquire(&data.join("lock"), Duration::from_secs(lock.lock_timeout))?;
            let mut conn = db::open(&data.join("regardcode.db"))?;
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
    }
}

/// Un lecteur qui ferme tôt, comme `head`, n'est pas une erreur.
fn print(text: &str) -> Result<()> {
    match io::stdout().write_all(text.as_bytes()) {
        Err(e) if e.kind() != ErrorKind::BrokenPipe => Err(e.into()),
        _ => Ok(()),
    }
}
