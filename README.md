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
