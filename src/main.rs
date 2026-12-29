use std::{
    io::{self, BufReader, ErrorKind, IsTerminal, Write},
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::Result;
use clap::{Args, Parser, Subcommand, ValueEnum};
use regardcode::{
    analyze::{self, Options, Outcome},
    clean,
    db::{self, Migrated, SCHEMA_VERSION},
    export,
    fallow::{DEFAULT_TIMEOUT_SECS, Fallow},
    git::Repo,
    hook::{self, Hook},
    init::{self, Terminal},
    integrate::Tool,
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
    /// Suit le travail de Claude Code ou d'OpenCode dans ce dépôt, et lance une analyse.
    ///
    /// Peut être relancé sans risque. Sans `--tools`, pose la question, ou prend le choix par
    /// défaut s'il n'y a pas de terminal interactif.
    Init {
        #[arg(long, value_enum, value_delimiter = ',', value_name = "OUTILS")]
        tools: Option<Vec<Tool>>,
        #[command(flatten)]
        lock: LockArgs,
    },
    /// Retire de ce dépôt ce que `init` a ajouté.
    Deinit {
        /// Seulement ces outils. Tous par défaut.
        #[arg(long, value_enum, value_delimiter = ',', value_name = "OUTILS")]
        tools: Option<Vec<Tool>>,
        /// Supprime aussi toutes les analyses : base, copies et refs.
        #[arg(long, conflicts_with = "tools")]
        data: bool,
        /// Avec `--data` : ne demande pas de confirmation.
        #[arg(long, requires = "data")]
        yes: bool,
        #[command(flatten)]
        lock: LockArgs,
    },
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
        /// Lancé par un hook de cet outil : résumé court, rien s'il n'y a pas de changement,
        /// et jamais d'échec.
        #[arg(long, value_enum, value_name = "OUTIL")]
        hook: Option<Tool>,
        /// Avec `--hook` : l'agent n'a pas encore travaillé.
        #[arg(long, requires = "hook")]
        before: bool,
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
    /// Décrit le dépôt pour un LLM, d'après la dernière analyse. N'écrit rien.
    Export {
        #[arg(long, value_enum)]
        format: Format,
        /// Fichiers ou dossiers à décrire. Tout le dépôt par défaut.
        paths: Vec<PathBuf>,
        /// Seulement ce qui a changé depuis l'analyse précédente.
        #[arg(long)]
        changes: bool,
        /// Ajoute le code mort trouvé par Fallow.
        #[arg(long)]
        dead_code: bool,
        #[command(flatten)]
        lock: LockArgs,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum Format {
    /// Compact, pour être lu par un LLM.
    Md,
    /// Sur une ligne, pour un programme.
    Json,
}

#[derive(Args)]
struct LockArgs {
    /// Attente maximale, en secondes, si une autre commande est en cours.
    #[arg(long, default_value_t = 60, value_name = "SECONDES")]
    lock_timeout: u64,
}

impl LockArgs {
    fn timeout(&self) -> Duration {
        Duration::from_secs(self.lock_timeout)
    }
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Commands::Init { tools, lock } => {
            let repo = Repo::discover(Path::new("."))?;
            let tools = with_terminal(|terminal| init::choose(tools, terminal))?;
            let notice = |text: &str| {
                let _ = print(text);
            };
            print(&init::init(&repo, &tools, &Options::default(), lock.timeout(), notice)?)
        }
        Commands::Deinit { tools, data, yes, lock } => {
            let repo = Repo::discover(Path::new("."))?;
            if data && !with_terminal(|terminal| init::confirm_data_removal(yes, terminal))? {
                return print("Annulé, rien n'a été modifié.\n");
            }
            print(&init::deinit(&repo, tools.as_deref().unwrap_or(&Tool::ALL))?)?;
            if data {
                print(&init::remove_data(&repo, lock.timeout())?)?;
            }
            Ok(())
        }
        Commands::Analyze { force, agent, session, fallow_timeout, hook, before, lock } => {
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
            if let Some(tool) = hook {
                let turn = match (tool, before) {
                    (Tool::Claude, true) => hook::claude_turn(),
                    _ => None,
                };
                let hook = Hook { tool, before, turn, lock_timeout: lock.timeout() };
                // Hors d'un dépôt, il n'y a rien à suivre.
                let Ok(repo) = Repo::discover(Path::new(".")) else { return Ok(()) };
                return print(&hook::run(&repo, &hook, options));
            }
            let (repo, _lock, mut conn) = open(&lock)?;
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
        Commands::Export { format, paths, changes, dead_code, lock } => {
            let repo = Repo::discover(Path::new("."))?;
            let options =
                export::Options { paths, changes, dead_code, lock_timeout: lock.timeout() };
            let export = export::load(&repo, &options)?;
            if let Some(warning) = export::markdown::stale_warning(&export) {
                eprintln!("{warning}");
            }
            print(&match format {
                Format::Md => export::markdown::render(&export),
                Format::Json => export::json::render(&export)?,
            })
        }
    }
}

/// Les questions vont sur stderr : stdout peut être redirigé.
fn with_terminal<T>(ask: impl FnOnce(Terminal) -> Result<T>) -> Result<T> {
    let (stdin, mut stderr) = (io::stdin(), io::stderr());
    match stdin.is_terminal() && stderr.is_terminal() {
        true => ask(Some((&mut BufReader::new(stdin), &mut stderr))),
        false => ask(None),
    }
}

/// Ouvre le dépôt courant et sa base, en prenant d'abord le verrou.
fn open(args: &LockArgs) -> Result<(Repo, Lock, Connection)> {
    let repo = Repo::discover(Path::new("."))?;
    let (lock, conn, migrated) = db::open_repo(&repo, args.timeout())?;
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
