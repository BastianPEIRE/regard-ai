//! `analyze --hook` : analyse lancée par Claude Code ou OpenCode, avant et après le travail.
//!
//! Rien ici ne doit gêner l'agent : une erreur devient une ligne d'affichage.

use std::{
    fs,
    io::{self, ErrorKind, IsTerminal, Read},
    path::PathBuf,
    time::Duration,
};

use anyhow::{Context, Result};

use crate::{
    analyze::{self, Options, Outcome},
    db::{self, DB_FILE},
    git::Repo,
    integrate::Tool,
    report,
};

/// Ce que l'analyse capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Changements faits depuis la fin du dernier travail, en général par l'utilisateur.
    Before,
    /// Changements d'un travail de la même session qui n'a pas eu d'analyse finale.
    Interrupted,
    After,
}

impl Phase {
    fn agent(self, agent: &str) -> String {
        match self {
            Self::Before => format!("{agent} (avant)"),
            Self::Interrupted => format!("{agent} (interrompu)"),
            Self::After => agent.to_owned(),
        }
    }
}

#[derive(Debug)]
pub struct Hook {
    pub tool: Tool,
    pub before: bool,
    /// Tour en cours, s'il est connu. Un message envoyé pendant le travail garde le même.
    pub turn: Option<String>,
    pub lock_timeout: Duration,
}

/// Lance l'analyse et renvoie le texte à écrire sur stdout, vide s'il n'y a rien à montrer.
pub fn run(repo: &Repo, hook: &Hook, options: Options) -> String {
    let text = match analyze(repo, hook, options) {
        Ok(text) => text,
        Err(error) => Some(report::clip(&format!("Analyse impossible : {error:#}"))),
    };
    match (text, hook.tool) {
        (None, _) => String::new(),
        // Du texte brut entrerait dans le contexte de Claude. `systemMessage` n'est montré
        // qu'à l'utilisateur.
        (Some(text), Tool::Claude) => {
            serde_json::json!({ "systemMessage": format!("RegardCode · {text}") }).to_string()
        }
        (Some(text), Tool::Opencode) => text,
    }
}

fn analyze(repo: &Repo, hook: &Hook, mut options: Options) -> Result<Option<String>> {
    // La configuration peut venir d'un collègue : sans analyse lancée exprès dans ce clone,
    // rien n'est copié dans Git.
    let base = repo.data_path().join(DB_FILE);
    if !base.exists() {
        return Ok(None);
    }
    let agent = options.agent.take().unwrap_or_else(|| hook.tool.agent().to_owned());
    // Le verrou vient d'abord : l'analyse finale du travail précédent peut être en cours.
    let opened = db::open_repo(repo, hook.lock_timeout);
    let work = options.session.as_ref().map(|session| Work::new(repo, &agent, session));
    let phase = match &work {
        _ if !hook.before => Phase::After,
        None => Phase::Before,
        Some(work) => {
            let phase = match work.turn()? {
                None => Phase::Before,
                // Message envoyé pendant le travail : ses changements sont ceux de l'agent.
                Some(turn) if !turn.is_empty() && Some(&turn) == hook.turn.as_ref() => {
                    return Ok(None);
                }
                Some(_) => Phase::Interrupted,
            };
            // Même si l'analyse échoue, le travail commence.
            work.start(hook.turn.as_deref())?;
            phase
        }
    };
    options.agent = Some(phase.agent(&agent));

    let (_lock, mut conn, _) = opened?;
    let outcome = analyze::run(repo, &mut conn, &options)?;
    if let (Phase::After, Some(work)) = (phase, &work) {
        work.finish()?;
    }
    match outcome {
        Outcome::Unchanged { .. } => Ok(None),
        Outcome::Recorded(recorded) => {
            let max_files = match hook.tool {
                Tool::Claude => 20,
                // La notification du terminal est étroite.
                Tool::Opencode => 6,
            };
            report::summary(&conn, &recorded, phase, max_files)
        }
    }
}

/// Fichier présent tant qu'un travail commencé n'a pas eu d'analyse finale. Il contient le
/// tour en cours, ou rien s'il est inconnu.
struct Work {
    path: PathBuf,
}

impl Work {
    fn new(repo: &Repo, agent: &str, session: &str) -> Self {
        // Une session peut passer d'un worktree à l'autre, et son nom n'est pas forcément un
        // nom de fichier valide.
        let key = blake3::hash(format!("{}\0{agent}\0{session}", repo.worktree()).as_bytes());
        Self { path: repo.data_path().join("working").join(key.to_hex().as_str()) }
    }

    fn turn(&self) -> Result<Option<String>> {
        match fs::read_to_string(&self.path) {
            Ok(turn) => Ok(Some(turn)),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).context("impossible de lire l'état du travail"),
        }
    }

    fn start(&self, turn: Option<&str>) -> Result<()> {
        fs::create_dir_all(self.path.parent().context("chemin sans dossier")?)
            .and_then(|()| fs::write(&self.path, turn.unwrap_or_default()))
            .context("impossible de noter le début du travail")
    }

    fn finish(&self) -> Result<()> {
        match fs::remove_file(&self.path) {
            Err(e) if e.kind() != ErrorKind::NotFound => {
                Err(e).context("impossible de noter la fin du travail")
            }
            _ => Ok(()),
        }
    }
}

/// `prompt_id` du JSON que Claude Code envoie sur stdin.
pub fn claude_turn() -> Option<String> {
    let mut stdin = io::stdin();
    if stdin.is_terminal() {
        return None;
    }
    let mut input = String::new();
    stdin.read_to_string(&mut input).ok()?;
    let json: serde_json::Value = serde_json::from_str(&input).ok()?;
    Some(json.get("prompt_id")?.as_str()?.to_owned())
}
