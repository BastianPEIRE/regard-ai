//! Détection du code mort par la commande `fallow`, en version figée.

use std::{
    collections::BTreeMap,
    fs::File,
    io::{ErrorKind, Read, Seek},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use serde_json::Value;

use crate::{git::INHERITED_ENV, integrate::opencode};

/// Seule version acceptée : le format de sortie change d'une version majeure à l'autre.
pub const FALLOW_VERSION: &str = "4.0.1";
/// Inférieur à l'attente du verrou, pour qu'une commande concurrente puisse passer ensuite.
pub const DEFAULT_TIMEOUT_SECS: u64 = 30;

const POLL: Duration = Duration::from_millis(5);

#[derive(Debug, Clone)]
pub struct Fallow {
    pub program: PathBuf,
    /// Durée totale accordée à Fallow, vérification de version comprise.
    pub timeout: Duration,
}

impl Default for Fallow {
    fn default() -> Self {
        Self { program: "fallow".into(), timeout: Duration::from_secs(DEFAULT_TIMEOUT_SECS) }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Ok,
    /// Des résultats existent, mais Fallow signale qu'ils peuvent être faux.
    Degraded,
    Unavailable,
    Error,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Degraded => "degraded",
            Self::Unavailable => "unavailable",
            Self::Error => "error",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        [Self::Ok, Self::Degraded, Self::Unavailable, Self::Error]
            .into_iter()
            .find(|status| status.as_str() == text)
    }

    /// Les findings de l'analyse peuvent être comparés.
    pub fn has_findings(self) -> bool {
        matches!(self, Self::Ok | Self::Degraded)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub rule: String,
    pub path: String,
    pub name: Option<String>,
    pub line: Option<u32>,
    /// JSON brut de Fallow.
    pub details: String,
}

/// Findings par `finding_id`, stable quand les lignes bougent.
pub type Findings = BTreeMap<String, Finding>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub version: Option<String>,
    pub status: Status,
    /// Causes du problème et corrections, une par ligne.
    pub message: Option<String>,
    pub findings: Findings,
}

impl Report {
    fn failure(status: Status, version: Option<String>, cause: String, fix: &str) -> Self {
        let message = Some(format!("{cause}\nÀ faire : {fix}"));
        Self { version, status, message, findings: Findings::new() }
    }
}

/// Version de Fallow installée, avant l'analyse.
pub struct Probe {
    pub version: Option<String>,
    /// Raison pour laquelle Fallow ne peut pas être utilisé.
    problem: Option<Report>,
    deadline: Instant,
}

impl Fallow {
    /// Vérifie que la version attendue est installée. Le temps accordé commence ici.
    pub fn probe(&self, root: &Path) -> Probe {
        let deadline = Instant::now() + self.timeout;
        let mut command = Command::new(&self.program);
        // À la racine : un gestionnaire de versions peut choisir Fallow selon le dossier.
        command.arg("--version").current_dir(root);
        let install = format!(
            "installe-le avec `cargo install fallow-cli --version {FALLOW_VERSION} --locked` \
             ou `npm install -g fallow@{FALLOW_VERSION}`"
        );
        let (version, cause) = match run(&mut command, deadline) {
            Ok(Finished::Exited(output)) if output.status.success() => {
                let version = output.stdout.trim().trim_start_matches("fallow ").to_owned();
                if version == FALLOW_VERSION {
                    return Probe { version: Some(version), problem: None, deadline };
                }
                let cause = format!(
                    "la version {version} de Fallow est installée, regardcode a besoin de la \
                     {FALLOW_VERSION}."
                );
                (Some(version), cause)
            }
            Ok(Finished::Exited(output)) => {
                (None, format!("`fallow --version` a échoué : {}", output.explain()))
            }
            Ok(Finished::TimedOut) => (None, "`fallow --version` ne répond pas.".to_owned()),
            Err(error) if is_not_found(&error) => {
                (None, "Fallow n'est pas installé, ou absent du PATH.".to_owned())
            }
            Err(error) => (None, format!("impossible de lancer Fallow : {error:#}")),
        };
        let problem = Report::failure(Status::Unavailable, version.clone(), cause, &install);
        Probe { version, problem: Some(problem), deadline }
    }

    /// Analyse le code mort du projet. Un problème de Fallow n'est jamais une erreur de
    /// regardcode : il est décrit dans le rapport.
    pub fn analyze(&self, root: &Path, probe: Probe) -> Report {
        let Probe { version, problem, deadline } = probe;
        if let Some(problem) = problem {
            return problem;
        }
        let error =
            |cause: String, fix: &str| Report::failure(Status::Error, version.clone(), cause, fix);
        let mut command = Command::new(&self.program);
        command.args(["dead-code", "--format", "json", "--quiet"]).current_dir(root);
        let output = match run(&mut command, deadline) {
            Ok(Finished::Exited(output)) => output,
            Ok(Finished::TimedOut) => {
                return error(
                    format!(
                        "Fallow a dépassé la limite de {} s et a été arrêté.",
                        self.timeout.as_secs_f32()
                    ),
                    "relance avec une limite plus longue, par exemple `--fallow-timeout 120`",
                );
            }
            Err(e) => {
                return error(
                    format!("impossible de lancer Fallow : {e:#}"),
                    "vérifie que `fallow dead-code` fonctionne dans ce dossier",
                );
            }
        };

        let json: Option<Value> = serde_json::from_str(&output.stdout).ok();
        // 0 : aucun finding. 1 : des findings. Le reste est un échec.
        if !matches!(output.status.code(), Some(0 | 1)) {
            let message = json.as_ref().and_then(|json| json.get("message")?.as_str());
            let cause = message.map_or_else(|| output.explain(), str::to_owned);
            return error(
                format!("Fallow a échoué : {cause}"),
                "corrige l'erreur, puis vérifie avec `fallow dead-code`",
            );
        }
        match json.as_ref().and_then(|json| read_report(json, root)) {
            Some((findings, causes)) => Report {
                version,
                status: if causes.is_empty() { Status::Ok } else { Status::Degraded },
                message: (!causes.is_empty()).then(|| causes.join("\n")),
                findings,
            },
            None => error(
                "la sortie de Fallow n'a pas le format attendu.".to_owned(),
                "vérifie avec `fallow dead-code --format json --quiet`",
            ),
        }
    }
}

/// Lit les findings et les causes de dégradation. `None` si le format est inattendu.
fn read_report(json: &Value, root: &Path) -> Option<(Findings, Vec<String>)> {
    if json.get("kind")?.as_str()? != "dead-code" {
        return None;
    }
    let mut findings = Findings::new();
    for finding in json.get("findings")?.as_array()? {
        let id = finding.get("finding_id")?.as_str()?.to_owned();
        findings.insert(id, read_finding(finding)?);
    }
    let causes = json
        .get("workspace_diagnostics")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|diagnostic| diagnostic["degrades_analysis"] == true)
        // Notre plugin ne doit pas rendre douteux le code mort du projet.
        .filter(|diagnostic| {
            let skipped =
                diagnostic["kind"] == "skipped-source-dotdir" && diagnostic["path"] == ".opencode";
            !(skipped && opencode::is_only_plugin(root))
        })
        .map(explain_degradation)
        .collect();
    Some((findings, causes))
}

fn read_finding(finding: &Value) -> Option<Finding> {
    let location = finding.get("location");
    let details = finding.get("details")?;
    let text = |key: &str| details.get(key).and_then(Value::as_str);
    let name = match (text("parent_name"), text("member_name")) {
        (Some(parent), Some(member)) => Some(format!("{parent}.{member}")),
        _ => ["export_name", "package_name", "specifier", "local_name"]
            .into_iter()
            .find_map(text)
            .map(str::to_owned),
    };
    Some(Finding {
        rule: finding.get("rule")?.as_str()?.to_owned(),
        path: location.and_then(|l| l.get("path")?.as_str()).unwrap_or_default().to_owned(),
        name,
        line: location.and_then(|l| l.get("line")?.as_u64()?.try_into().ok()),
        details: details.to_string(),
    })
}

fn explain_degradation(diagnostic: &Value) -> String {
    let text = |key: &str| diagnostic.get(key).and_then(Value::as_str).unwrap_or_default();
    match text("kind") {
        "node-modules-missing" => format!(
            "le dossier {} est absent, les dépendances ne peuvent pas être vérifiées.\n\
             À faire : lance `npm install` (ou pnpm, yarn, bun)",
            text("path")
        ),
        "source-parse-degraded" => format!(
            "{} contient une erreur de syntaxe, ses imports et exports sont ignorés.\n\
             À faire : corrige ce fichier",
            text("path")
        ),
        // Les messages de Fallow contiennent déjà la correction.
        _ => format!("{} : {}", text("path"), text("message")),
    }
}

struct Output {
    status: ExitStatus,
    stdout: String,
    stderr: String,
}

impl Output {
    fn explain(&self) -> String {
        match self.stderr.trim() {
            "" => self.status.to_string(),
            stderr => stderr.to_owned(),
        }
    }
}

enum Finished {
    Exited(Output),
    TimedOut,
}

/// Lance la commande et l'arrête, avec tous ses descendants, si `deadline` est dépassée.
fn run(command: &mut Command, deadline: Instant) -> Result<Finished> {
    // Des fichiers plutôt que des tuyaux : aucun blocage si la sortie est longue ou si un
    // descendant la garde ouverte.
    let mut stdout = tempfile::tempfile()?;
    let mut stderr = tempfile::tempfile()?;
    for var in INHERITED_ENV {
        command.env_remove(var);
    }
    let mut child = command
        .stdin(Stdio::null())
        .stdout(stdout.try_clone()?)
        .stderr(stderr.try_clone()?)
        // Le paquet npm lance Fallow dans un sous-processus : il faut pouvoir tout arrêter.
        .process_group(0)
        .spawn()?;
    loop {
        if let Some(status) = child.try_wait()? {
            let (stdout, stderr) = (read_all(&mut stdout)?, read_all(&mut stderr)?);
            return Ok(Finished::Exited(Output { status, stdout, stderr }));
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            kill_group(&mut child)?;
            return Ok(Finished::TimedOut);
        }
        thread::sleep(POLL.min(left));
    }
}

fn kill_group(child: &mut Child) -> Result<()> {
    use rustix::process::{Pid, Signal, kill_process_group};
    kill_process_group(Pid::from_child(child), Signal::KILL)
        .context("impossible d'arrêter Fallow")?;
    child.wait()?;
    Ok(())
}

fn read_all(file: &mut File) -> Result<String> {
    let mut bytes = Vec::new();
    file.rewind()?;
    file.read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn is_not_found(error: &anyhow::Error) -> bool {
    error.downcast_ref::<std::io::Error>().is_some_and(|e| e.kind() == ErrorKind::NotFound)
}
