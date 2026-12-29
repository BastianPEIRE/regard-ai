//! Commandes `init` et `deinit`.

use std::{
    env, fs,
    io::{BufRead, Write},
    time::Duration,
};

use anyhow::{Context, Result, bail};

use crate::{
    analyze::{self, Options, Outcome},
    db,
    git::Repo,
    integrate::{self, Applied, Tool},
    report, snapshot, store,
    user_config::UserConfig,
};

const CHOICES: [(&str, &[Tool]); 3] =
    [("Claude Code", &[Tool::Claude]), ("OpenCode", &[Tool::Opencode]), ("Les deux", &Tool::ALL)];

/// Pose des questions à l'utilisateur, ou `None` sans terminal interactif.
pub type Terminal<'a> = Option<(&'a mut dyn BufRead, &'a mut dyn Write)>;

/// Outils à intégrer : `--tools`, sinon la réponse de l'utilisateur, sinon son choix par
/// défaut. Une réponse devient le nouveau choix par défaut.
pub fn choose(tools: Option<Vec<Tool>>, terminal: Terminal) -> Result<Vec<Tool>> {
    if let Some(tools) = tools {
        return Ok(tools);
    }
    let path = UserConfig::path()?;
    let mut config = UserConfig::load(&path)?;
    let Some((input, output)) = terminal else {
        if config.tools.is_empty() {
            bail!(
                "aucun outil choisi, et pas de choix par défaut ; relance avec \
                 `regardcode init --tools claude,opencode`, ou un seul des deux"
            );
        }
        return Ok(config.tools);
    };
    let tools = ask(input, output, &config.tools)?;
    if tools != config.tools {
        config.tools = tools.clone();
        config.save(&path)?;
        writeln!(output, "Choix par défaut enregistré dans {}.", path.display())?;
    }
    Ok(tools)
}

/// Répète la question jusqu'à une réponse valide. Une ligne vide choisit `default`.
pub fn ask(input: &mut dyn BufRead, output: &mut dyn Write, default: &[Tool]) -> Result<Vec<Tool>> {
    writeln!(output, "Quels outils utiliser avec RegardCode dans ce dépôt ?")?;
    for (i, (name, _)) in CHOICES.iter().enumerate() {
        writeln!(output, "  {}. {name}", i + 1)?;
    }
    let same = |tools: &[Tool]| {
        tools.len() == default.len() && tools.iter().all(|tool| default.contains(tool))
    };
    let default = CHOICES.iter().position(|(_, tools)| same(tools));
    loop {
        match default {
            Some(default) => write!(output, "Choix [{}] : ", default + 1)?,
            None => write!(output, "Choix : ")?,
        }
        output.flush()?;
        let mut line = String::new();
        if input.read_line(&mut line)? == 0 {
            bail!("aucun choix, rien n'a été modifié");
        }
        let index = match line.trim() {
            "" => default,
            text => text.parse::<usize>().ok().and_then(|n| n.checked_sub(1)),
        };
        if let Some((_, tools)) = index.and_then(|index| CHOICES.get(index)) {
            return Ok(tools.to_vec());
        }
        writeln!(output, "Réponds 1, 2 ou 3.")?;
    }
}

/// Intègre `tools`, puis lance une analyse. Renvoie le texte à afficher. `notice` reçoit ce
/// qui doit être dit même si l'analyse échoue.
pub fn init(
    repo: &Repo,
    tools: &[Tool],
    options: &Options,
    lock_timeout: Duration,
    mut notice: impl FnMut(&str),
) -> Result<String> {
    let edits = integrate::install(repo, tools)?;
    let applied = integrate::apply(&edits)?;
    notice(&match edits.is_empty() {
        true => "Configuration déjà à jour, aucun fichier modifié.\n".to_owned(),
        false => files(&applied),
    });

    let secrets = snapshot::untracked_secrets(repo)?;
    let (_lock, mut conn, _) = db::open_repo(repo, lock_timeout)?;
    let mut out = match analyze::run(repo, &mut conn, options)
        .context("la configuration est en place, mais la première analyse a échoué")?
    {
        Outcome::Unchanged { previous, .. } => format!("Analyse #{previous} déjà à jour.\n"),
        Outcome::Recorded(recorded) => format!("Analyse #{} enregistrée.\n", recorded.id),
    };
    if let Some(analysis) = store::latest(&conn, &repo.worktree())? {
        out += &report::fallow_problem(analysis.fallow_status, analysis.fallow_message.as_deref());
    }
    if !secrets.is_empty() {
        out += &format!(
            "\nAttention : ces fichiers non suivis ressemblent à des secrets, et chaque analyse \
             les copie dans .git :\n    {}\n    Ajoute-les à .gitignore, puis lance \
             `regardcode analyze` et `regardcode clean`.\n",
            secrets.join("\n    ")
        );
    }
    if !in_path() {
        out += "\nAttention : regardcode n'est pas dans le PATH, l'intégration ne fera rien. \
                Lance `cargo install --path .` depuis son dépôt.\n";
    }
    let names: Vec<_> = tools.iter().map(|tool| tool.title()).collect();
    out += &format!(
        "\nDécrire le dépôt pour un LLM : regardcode export --format md [chemins]\n\
         Tout retirer : regardcode deinit\n\
         Ouvre une nouvelle session de {} pour tout prendre en compte.\n",
        names.join(" et de ")
    );
    Ok(out)
}

/// Retire `tools` du dépôt.
pub fn deinit(repo: &Repo, tools: &[Tool]) -> Result<String> {
    let edits = integrate::remove(repo, tools)?;
    let applied = integrate::apply(&edits)?;
    Ok(match edits.is_empty() {
        true => "Aucune configuration à retirer.\n".to_owned(),
        false => files(&applied),
    })
}

/// Demande confirmation avant de supprimer les données. Une erreur ou un refus : rien n'a
/// encore été touché.
pub fn confirm_data_removal(yes: bool, terminal: Terminal) -> Result<bool> {
    if yes {
        return Ok(true);
    }
    let Some((input, output)) = terminal else {
        bail!("`--data` supprime toutes les analyses ; sans terminal, confirme avec `--yes`");
    };
    write!(output, "Supprimer toutes les analyses de ce dépôt, dans tous ses worktrees ? [o/N] ")?;
    output.flush()?;
    let mut line = String::new();
    input.read_line(&mut line)?;
    Ok(matches!(line.trim().to_lowercase().as_str(), "o" | "oui"))
}

/// Supprime la base, ses copies et toutes les refs.
pub fn remove_data(repo: &Repo, lock_timeout: Duration) -> Result<String> {
    let data = repo.data_path();
    // Le verrou évite de supprimer la base pendant une analyse.
    let lock = match data.exists() {
        true => Some(crate::lock::Lock::acquire(&data.join("lock"), lock_timeout)?),
        false => None,
    };
    let refs = snapshot::delete_all_refs(repo)?;
    if lock.is_none() && refs == 0 {
        return Ok("Aucune analyse à supprimer.\n".to_owned());
    }
    if lock.is_some() {
        fs::remove_dir_all(&data)
            .with_context(|| format!("impossible de supprimer {}", data.display()))?;
    }
    Ok(format!(
        "Supprimés : la base, ses copies et {}.\n\
         Les objets Git des snapshots restent dans .git jusqu'à leur suppression par `git gc`,\n\
         qui garde par défaut les objets de moins de deux semaines. Pour les supprimer tout de\n\
         suite, avec tous les autres objets inutilisés du dépôt : git gc --prune=now\n",
        report::plural(refs, "snapshot")
    ))
}

fn files(applied: &Applied) -> String {
    let line = |title: &str, paths: &[String]| match paths.is_empty() {
        true => String::new(),
        false => format!("{title} : {}\n", paths.join(", ")),
    };
    line("Modifiés ", &applied.modified)
        + &line("Créés    ", &applied.created)
        + &line("Supprimés", &applied.removed)
}

fn in_path() -> bool {
    env::var_os("PATH")
        .is_some_and(|path| env::split_paths(&path).any(|dir| dir.join("regardcode").is_file()))
}
