# RegardCode

Outil open source pour suivre les modifications faites par un LLM dans un dépôt et voir son
architecture. Cette première version est un CLI pour les projets TypeScript et TSX, sous Linux.

> [!WARNING]
> **Chaque analyse copie dans Git tous les fichiers non ignorés, même ceux jamais ajoutés avec
> `git add`.** Un `.env` absent de `.gitignore`, ou un `.npmrc` contenant un token, se retrouve
> donc dans le snapshot. Avant la première analyse, liste les fichiers non suivis concernés :
>
> ```sh
> git ls-files --others --exclude-standard
> ```
>
> Ajoute les fichiers sensibles à `.gitignore`. Les snapshots restent locaux : un `git push`
> normal ne les envoie pas, mais **`git push --mirror` les envoie**. Un fichier déjà copié reste
> dans `.git` jusqu'à la suppression de l'analyse par `regardcode clean`, puis le passage de
> `git gc`.

## Installation

Il faut Rust 1.98 ou plus récent, Git, et Fallow 4.0.1 pour le code mort :

```sh
cargo install --path .
cargo install fallow-cli --version 4.0.1 --locked
```

Sans Fallow, ou avec une autre version, l'analyse fonctionne mais le code mort n'est pas vérifié.

## Utilisation

```sh
regardcode init                 # suit le travail de Claude Code ou d'OpenCode dans ce dépôt
regardcode analyze              # analyse le dépôt courant et affiche les changements
regardcode export --format md   # décrit le dépôt pour un LLM
regardcode clean --keep 5       # garde les 5 dernières analyses de chaque worktree
```

`analyze` affiche les fichiers, classes, fonctions, méthodes et constantes ajoutés, supprimés ou
modifiés depuis l'analyse précédente, puis le code mort apparu et disparu. Si rien n'a changé,
rien n'est enregistré.

Les constantes suivies sont les `const` de premier niveau, exportées ou non, déstructuration
comprise. Une `const` qui contient une fonction ou une classe est suivie comme telle.

| Option de `analyze` | Effet |
|---|---|
| `--force` | Enregistre une analyse même si rien n'a changé |
| `--agent`, `--session` | Note l'origine des modifications (ou `REGARDCODE_AGENT`, `REGARDCODE_SESSION`) |
| `--fallow-timeout` | Temps maximal accordé à Fallow, 30 s par défaut |
| `--lock-timeout` | Attente maximale si une autre commande est en cours, 60 s par défaut |

### Suivre Claude Code et OpenCode

```sh
regardcode init                            # pose la question, puis lance une analyse
regardcode init --tools claude,opencode    # sans question, par exemple depuis un LLM
regardcode deinit                          # retire tout, garde les analyses
regardcode deinit --data                   # supprime aussi les analyses
```

Une analyse est ensuite lancée avant et après chaque travail de l'agent, et ses changements
s'affichent à la fin. Ils ne sont pas envoyés au modèle. Il faut Claude Code 2.1.277 ou plus
récent, ou OpenCode 2.7 ou plus récent ; les plugins d'OpenCode 1 ne sont pas compatibles.

| Fichier | Contenu ajouté |
|---|---|
| `.claude/settings.json` | Deux hooks, `UserPromptSubmit` et `Stop` |
| `.opencode/plugins/regardcode/` | Le plugin OpenCode |
| `CLAUDE.md` ou `AGENTS.md` | Quelques lignes sur `regardcode export`, là où chaque outil les lit |

- La configuration existante est gardée. `init` peut être relancé, et s'arrête sans rien écrire
  devant un fichier qu'il ne comprend pas.
- La réponse à la question devient le choix par défaut, dans `~/.config/regardcode/config.json`.
  Sans terminal ni `--tools`, `init` l'utilise, ou échoue s'il n'existe pas.
- Un échec ou l'absence de `regardcode` ne bloque pas l'agent. Dans un clone où ni `init` ni
  `analyze` n'a été lancé, les hooks ne font rien.
- Claude Code ne lance les hooks que dans un dossier approuvé.
- `deinit --data` demande confirmation, ou `--yes` sans terminal. Les objets Git restent dans
  `.git` jusqu'à leur suppression par `git gc`, qui garde par défaut ceux de moins de deux
  semaines.

L'agent enregistré avec l'analyse dit d'où viennent les changements :

| Agent | Changements |
|---|---|
| `claude-code`, `opencode` | Faits pendant le travail de l'agent |
| `… (avant)` | Faits depuis la fin de son dernier travail, en général par toi |
| `… (interrompu)` | Faits depuis le début d'un travail sans analyse finale, dans la même session |

### Exporter pour un LLM

`export` décrit les fichiers et leurs symboles, avec leurs lignes, d'après la dernière analyse.
Un LLM sait ainsi quoi lire sans parcourir tout le dépôt.

```sh
regardcode export --format md                      # tout le dépôt, compact
regardcode export --format md lib components/ui    # seulement ces fichiers ou dossiers
regardcode export --format md --changes            # ce qui a changé depuis l'analyse précédente
regardcode export --format json --dead-code        # avec le code mort, pour un programme
```

- Si des fichiers ont été modifiés, supprimés ou créés depuis l'analyse, l'export le dit et les
  marque comme périmés : leurs lignes peuvent être fausses. Relance alors `regardcode analyze`.
- Si Fallow était indisponible ou dégradé, l'export le dit. En JSON, `findings` vaut alors `null`
  s'il n'y a aucun résultat, jamais une liste vide.
- Le JSON contient `format_version`, augmenté à chaque changement incompatible.
- Rien n'est écrit dans `.git` ni dans la base.

## Données enregistrées

- La base SQLite est dans `.git/regardcode/`, commune à tous les worktrees.
- Chaque analyse a un snapshot Git, `refs/regardcode/<id>`. La branche et le staging ne sont pas
  modifiés.
- Quand une nouvelle version change le format de la base, elle est mise à jour automatiquement,
  après une copie dans `.git/regardcode/regardcode.v<version>.db`. Tu peux supprimer cette copie.
- Fallow crée un dossier `.fallow/` dans le projet. Il s'ignore lui-même dans Git.

## Limites connues

- Avec Claude Code, les changements d'un travail interrompu (Échap, erreur) ne s'affichent qu'au
  message suivant. Ce que tu modifies entre-temps est compté avec eux, comme `(interrompu)`. Si
  tu continues dans une autre session, ils sont comptés comme `(avant)`.
- Avec OpenCode, les changements s'affichent 15 secondes dans le terminal. `opencode run` les
  enregistre sans les afficher.
- Si deux agents travaillent en même temps dans le même worktree, leurs changements ne peuvent pas
  être séparés.
- Les méthodes d'un objet renvoyé par `useMemo` ne sont pas suivies : leur changement apparaît
  sur la fonction parente.
- Les `let` et `var` de premier niveau, et `export default` suivi d'une valeur qui n'est ni une
  fonction ni une classe, ne sont pas suivis : leur changement n'apparaît qu'au niveau du fichier.
- `node_modules` n'est pas dans le snapshot. S'il est seul à changer, Fallow n'est pas relancé
  après un résultat `ok` ; utilise `--force`.
- Un renommage apparaît comme une suppression et un ajout.

## Développement

```sh
cargo test                      # avec un faux Fallow
cargo test -- --include-ignored # avec le vrai Fallow en plus
```
