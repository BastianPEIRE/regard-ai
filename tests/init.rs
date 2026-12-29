//! `init` et `deinit` : configuration existante, relance, retrait, choix par défaut.

mod common;

use std::{
    fs,
    io::Cursor,
    os::unix::fs::{PermissionsExt, symlink},
    process::Output,
};

use common::{TestRepo, regardcode, stderr, stdout};
use regardcode::{init, integrate::Tool};
use serde_json::{Value, json};

const START: &str = "<!-- regardcode:start -->";

fn repo() -> TestRepo {
    let test = TestRepo::new();
    test.write("a.ts", "export const a = 1;\n");
    test
}

fn ok(test: &TestRepo, args: &[&str]) -> String {
    let out = regardcode(&test.root, args);
    assert!(out.status.success(), "{}", stderr(&out));
    stdout(&out)
}

/// La commande échoue et n'a rien écrit dans le dépôt.
fn refused(test: &TestRepo, args: &[&str]) -> String {
    let before = test.git(&["status", "--porcelain", "-uall"]);
    let out = regardcode(&test.root, args);
    assert!(!out.status.success(), "{}", stdout(&out));
    assert_eq!(test.git(&["status", "--porcelain", "-uall"]), before);
    assert!(!test.root.join(".git/regardcode").exists());
    stderr(&out)
}

fn read(test: &TestRepo, path: &str) -> String {
    fs::read_to_string(test.root.join(path)).unwrap()
}

fn settings(test: &TestRepo) -> Value {
    serde_json::from_str(&read(test, ".claude/settings.json")).unwrap()
}

fn has_block(test: &TestRepo, path: &str) -> bool {
    test.root.join(path).exists() && read(test, path).contains(START)
}

/// Tous les fichiers du dépôt et leur contenu.
fn tree(test: &TestRepo) -> Vec<(String, String)> {
    let out = test.git(&["ls-files", "-co", "--exclude-standard"]);
    let mut paths: Vec<_> = out.lines().filter(|p| test.root.join(p).exists()).collect();
    paths.sort_unstable();
    paths.dedup();
    paths.into_iter().map(|path| (path.to_owned(), read(test, path))).collect()
}

#[test]
fn installs_claude_and_runs_the_first_analysis() {
    let test = repo();
    let text = ok(&test, &["init", "--tools", "claude"]);
    assert!(text.contains("Créés     : .claude/settings.json, CLAUDE.md\n"), "{text}");
    assert!(text.contains("Analyse #1 enregistrée."), "{text}");
    assert!(text.contains("regardcode export --format md"), "{text}");
    assert!(text.contains("Ouvre une nouvelle session dans Claude Code"), "{text}");
    let hooks = &settings(&test)["hooks"];
    for (event, before) in [("UserPromptSubmit", true), ("Stop", false)] {
        let command = hooks[event][0]["hooks"][0]["command"].as_str().unwrap();
        assert_eq!(command.contains(" --before "), before);
        assert!(command.contains("--agent claude-code"));
        assert!(command.contains(r#"--session "$CLAUDE_CODE_SESSION_ID""#));
        assert!(command.ends_with("2>/dev/null || true"));
    }
    // La configuration fait partie de la première analyse, pas du premier travail.
    assert!(ok(&test, &["analyze"]).starts_with("Aucun changement"));
}

#[test]
fn keeps_the_existing_configuration_and_removes_only_its_own() {
    let test = repo();
    let original = "{\n    \"model\": \"opus\",\n    \"hooks\": {\n        \"Stop\": [\n            {\n                \"hooks\": [\n                    {\n                        \"type\": \"command\",\n                        \"command\": \"notify\"\n                    }\n                ]\n            }\n        ]\n    },\n    \"env\": {\n        \"B\": \"1\",\n        \"A\": \"2\"\n    }\n}\n";
    test.write(".claude/settings.json", original);
    test.write("CLAUDE.md", "# Projet\n\nRègles.\n");
    test.write("AGENTS.md", "Autres règles.\n");
    let before = tree(&test);

    ok(&test, &["init", "--tools", "claude"]);
    let new = settings(&test);
    let keys: Vec<_> = new.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["model", "hooks", "env"]);
    assert_eq!(new["hooks"]["Stop"][0]["hooks"][0]["command"], "notify");
    assert_eq!(new["hooks"]["Stop"].as_array().unwrap().len(), 2);
    assert!(read(&test, ".claude/settings.json").contains("\n    \"model\""));
    assert!(read(&test, "CLAUDE.md").starts_with("# Projet\n\nRègles.\n\n<!-- regardcode"));
    assert_eq!(read(&test, "AGENTS.md"), "Autres règles.\n");

    ok(&test, &["deinit"]);
    assert_eq!(tree(&test), before);
    assert_eq!(ok(&test, &["deinit"]), "Aucune configuration à retirer.\n");
}

#[test]
fn can_be_run_again() {
    let test = repo();
    ok(&test, &["init", "--tools", "claude"]);
    let first = tree(&test);
    let text = ok(&test, &["init", "--tools", "claude"]);
    assert!(text.starts_with("Configuration déjà à jour"), "{text}");
    assert_eq!(tree(&test), first);

    // Ancienne version du hook, en double, entre d'autres hooks : mise à jour sur place.
    let mut old = settings(&test);
    let ours = json!({ "type": "command", "command": "regardcode analyze --hook claude --old" });
    let mine = json!({ "type": "command", "command": "mine" });
    old["hooks"]["Stop"] = json!([{ "hooks": [mine, ours, ours] }, { "hooks": [ours] }]);
    old["hooks"]["SessionEnd"] = json!([{ "hooks": [ours] }]);
    test.write(".claude/settings.json", &old.to_string());
    let block = read(&test, "CLAUDE.md");
    test.write("CLAUDE.md", &format!("avant\n\n{block}\naprès\n{block}"));
    ok(&test, &["init", "--tools", "claude"]);
    let stop = settings(&test)["hooks"]["Stop"].clone();
    assert_eq!(stop.as_array().unwrap().len(), 1);
    assert_eq!(stop[0]["hooks"].as_array().unwrap().len(), 2);
    assert_eq!(stop[0]["hooks"][0], mine);
    assert!(!stop.to_string().contains("--old"));
    assert!(settings(&test)["hooks"].get("SessionEnd").is_none());
    assert_eq!(read(&test, "CLAUDE.md"), format!("avant\n\n{block}\naprès\n"));

    ok(&test, &["deinit"]);
    assert_eq!(settings(&test), json!({ "hooks": { "Stop": [{ "hooks": [mine] }] } }));
}

/// Un nouveau fichier cacherait celui que l'autre outil lit déjà.
#[test]
fn chooses_the_instruction_file_each_tool_reads() {
    type Case<'a> = (&'a [(&'a str, &'a str)], &'a [&'a str]);
    let cases: [Case; 7] = [
        (&[], &["CLAUDE.md"]),
        (&[("AGENTS.md", "x\n")], &["AGENTS.md"]),
        (&[("AGENTS.md", "x\n"), ("CLAUDE.md", "y\n")], &["CLAUDE.md"]),
        (&[("AGENTS.md", "x\n"), ("CLAUDE.md", "y\n@AGENTS.md\n")], &["AGENTS.md"]),
        (&[("AGENTS.md", "x\n"), ("CLAUDE.local.md", "y\n")], &["CLAUDE.md"]),
        (&[(".claude/CLAUDE.md", "y\n")], &[".claude/CLAUDE.md"]),
        (&[("AGENTS.md", "x\n"), (".claude/CLAUDE.md", "@../AGENTS.md")], &["AGENTS.md"]),
    ];
    for (files, expected) in cases {
        let test = repo();
        for (path, content) in files {
            test.write(path, content);
        }
        let before = tree(&test);
        ok(&test, &["init", "--tools", "claude"]);
        let blocks: Vec<_> = ["CLAUDE.md", ".claude/CLAUDE.md", "AGENTS.md"]
            .into_iter()
            .filter(|path| has_block(&test, path))
            .collect();
        assert_eq!(blocks, expected, "{files:?}");
        ok(&test, &["deinit"]);
        assert_eq!(tree(&test), before, "{files:?}");
    }
}

#[test]
fn follows_links_inside_the_repository_only() {
    let test = repo();
    test.write("AGENTS.md", "x\n");
    symlink("AGENTS.md", test.root.join("CLAUDE.md")).unwrap();
    ok(&test, &["init", "--tools", "claude"]);
    assert!(test.root.join("CLAUDE.md").is_symlink());
    assert_eq!(read(&test, "AGENTS.md").matches(START).count(), 1);
    ok(&test, &["deinit"]);
    assert_eq!(read(&test, "AGENTS.md"), "x\n");

    // La configuration globale, liée depuis le dépôt.
    let test = repo();
    let global = test.root.with_file_name("global");
    fs::create_dir(&global).unwrap();
    fs::write(global.join("settings.json"), "{}").unwrap();
    symlink(&global, test.root.join(".claude")).unwrap();
    let error = refused(&test, &["init", "--tools", "claude"]);
    assert!(error.contains("hors du dépôt"), "{error}");
    assert_eq!(fs::read_to_string(global.join("settings.json")).unwrap(), "{}");
}

#[test]
fn refuses_what_it_cannot_understand() {
    let cases = [
        (".claude/settings.json", "{ // commentaire\n}", "n'est pas un JSON valide"),
        (".claude/settings.json", "[]", "n'est pas un objet JSON"),
        (".claude/settings.json", r#"{"hooks":[]}"#, "« hooks » a un format inattendu"),
        (".claude/settings.json", r#"{"hooks":{"Stop":{}}}"#, "« Stop » a un format inattendu"),
        ("CLAUDE.md", "<!-- regardcode:start -->\nx\n", "regardcode:end --> manque"),
        ("CLAUDE.md", "<!-- regardcode:end -->\n", "marqueurs regardcode incohérents"),
    ];
    for (path, content, expected) in cases {
        let test = repo();
        test.write(path, content);
        let error = refused(&test, &["init", "--tools", "claude"]);
        assert!(error.contains(expected), "{error}");
        assert_eq!(read(&test, path), content);
    }
}

#[test]
fn keeps_line_endings_and_permissions() {
    let test = repo();
    test.write("CLAUDE.md", "a\r\nb");
    let path = test.root.join("CLAUDE.md");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    ok(&test, &["init", "--tools", "claude"]);
    let text = read(&test, "CLAUDE.md");
    assert_eq!(text.matches('\n').count(), text.matches("\r\n").count());
    assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    ok(&test, &["deinit"]);
    // Seule la fin de ligne finale, ajoutée pour séparer le bloc, reste.
    assert_eq!(read(&test, "CLAUDE.md"), "a\r\nb\r\n");
}

#[test]
fn without_terminal_uses_the_saved_choice_or_fails() {
    let test = repo();
    let error = refused(&test, &["init"]);
    assert!(error.contains("regardcode init --tools claude,opencode"), "{error}");

    let config = test.root.with_file_name("home").join(".config/regardcode/config.json");
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    fs::write(&config, "{").unwrap();
    assert!(refused(&test, &["init"]).contains("est invalide"));
    fs::write(&config, r#"{"tools":["claude"]}"#).unwrap();
    ok(&test, &["init"]);
    assert!(test.root.join(".claude/settings.json").exists());
    assert_eq!(fs::read_to_string(&config).unwrap(), r#"{"tools":["claude"]}"#);
}

#[test]
fn an_answer_becomes_the_default_choice() {
    let ask = |answer: &str, default: &[Tool]| {
        let mut output = Vec::new();
        let tools = init::ask(&mut Cursor::new(answer), &mut output, default);
        (tools.map_err(|e| e.to_string()), String::from_utf8(output).unwrap())
    };
    let (tools, text) = ask("9\nx\n2\n", &[]);
    assert_eq!(tools, Ok(vec![Tool::Opencode]));
    assert_eq!(text.matches("Réponds 1, 2 ou 3.").count(), 2);
    assert!(text.contains("Choix : "));
    let (tools, text) = ask("\n", &Tool::ALL);
    assert_eq!(tools, Ok(Tool::ALL.to_vec()));
    assert!(text.contains("Choix [3] : "));
    assert_eq!(ask("", &Tool::ALL).0, Err("aucun choix, rien n'a été modifié".to_owned()));
}

#[test]
fn warns_about_untracked_secrets() {
    let test = repo();
    test.write(".env", "A=1");
    test.write(".env.example", "A=");
    test.write("ignored/.env", "A=1");
    test.write(".gitignore", "ignored/\n");
    let text = ok(&test, &["init", "--tools", "claude"]);
    assert!(text.contains("ressemblent à des secrets"), "{text}");
    assert!(text.contains("    .env\n    Ajoute"), "{text}");
}

fn refs(test: &TestRepo) -> String {
    test.git(&["for-each-ref", "--format=%(refname)", "refs/regardcode"])
}

#[test]
fn deinit_keeps_the_analyses_unless_asked() {
    let test = repo();
    ok(&test, &["init", "--tools", "claude"]);
    ok(&test, &["deinit"]);
    assert_eq!(refs(&test), "refs/regardcode/1\n");
    let data = test.root.join(".git/regardcode");
    assert!(data.join("regardcode.db").exists());

    ok(&test, &["init", "--tools", "claude"]);
    let out: Output = regardcode(&test.root, &["deinit", "--data"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("--yes"), "{}", stderr(&out));
    assert!(test.root.join(".claude/settings.json").exists() && data.exists());

    fs::write(data.join("regardcode.v1.db"), "copie").unwrap();
    test.git(&["update-ref", "refs/regardcode/autre", "refs/regardcode/1"]);
    let snapshot = test.git(&["rev-parse", "refs/regardcode/1"]).trim().to_owned();
    let text = ok(&test, &["deinit", "--data", "--yes"]);
    assert!(text.contains("git gc --prune=now"), "{text}");
    assert!(!data.exists() && refs(&test).is_empty());
    assert!(!test.root.join(".claude").exists());
    // Comme annoncé, l'objet existe encore.
    assert_eq!(test.git(&["cat-file", "-t", &snapshot]).trim(), "commit");
    test.git(&["gc", "-q", "--prune=now"]);
    let gone = std::process::Command::new("git")
        .current_dir(&test.root)
        .args(["cat-file", "-e", &snapshot])
        .output()
        .unwrap();
    assert!(!gone.status.success());
    let text = ok(&test, &["deinit", "--data", "--yes"]);
    assert!(text.contains("Aucune analyse à supprimer."), "{text}");
}

#[test]
fn data_removal_needs_a_clear_yes() {
    let ask = |answer: &str| {
        let (mut input, mut output) = (Cursor::new(answer.to_owned()), Vec::new());
        init::confirm_data_removal(false, Some((&mut input, &mut output))).unwrap()
    };
    assert!(ask("o\n") && ask("Oui\n"));
    assert!(!ask("\n") && !ask("n\n") && !ask(""));
}

const PLUGIN: &str = ".opencode/plugins/regardcode";

#[test]
fn installs_the_opencode_plugin() {
    let test = repo();
    test.write(".opencode/plugins/mine.js", "export default {}\n");
    let before = tree(&test);
    let text = ok(&test, &["init", "--tools", "opencode"]);
    assert!(text.contains("dans OpenCode pour"), "{text}");
    for file in ["index.js", "rpc.js", "tui.js"] {
        let content = read(&test, &format!("{PLUGIN}/{file}"));
        assert!(content.starts_with("// Généré par `regardcode init`"));
    }
    assert!(has_block(&test, "AGENTS.md") && !test.root.join("CLAUDE.md").exists());
    // Une ancienne version est mise à jour.
    test.write(&format!("{PLUGIN}/tui.js"), "// Généré par `regardcode init`\nancien\n");
    let text = ok(&test, &["init", "--tools", "opencode"]);
    assert!(text.starts_with("Modifiés  : .opencode/plugins/regardcode/tui.js\n"), "{text}");
    ok(&test, &["deinit"]);
    assert_eq!(tree(&test), before);
}

#[test]
fn never_replaces_a_plugin_it_did_not_write() {
    let test = repo();
    test.write(&format!("{PLUGIN}/index.js"), "// à moi\n");
    // Rien n'est écrit, pas même la partie Claude Code.
    let error = refused(&test, &["init", "--tools", "claude,opencode"]);
    assert!(error.contains("ne vient pas de regardcode"), "{error}");
    ok(&test, &["deinit"]);
    assert_eq!(read(&test, &format!("{PLUGIN}/index.js")), "// à moi\n");
}

#[test]
fn both_tools_share_the_instructions() {
    let test = repo();
    let text = ok(&test, &["init", "--tools", "claude,opencode"]);
    assert!(text.contains("dans Claude Code et OpenCode"), "{text}");
    assert!(has_block(&test, "AGENTS.md") && !test.root.join("CLAUDE.md").exists());

    ok(&test, &["deinit", "--tools", "opencode"]);
    assert!(!test.root.join(".opencode").exists());
    assert!(test.root.join(".claude/settings.json").exists() && has_block(&test, "AGENTS.md"));
    ok(&test, &["deinit", "--tools", "claude"]);
    assert_eq!(tree(&test), [("a.ts".to_owned(), "export const a = 1;\n".to_owned())]);

    // OpenCode sait lire `CLAUDE.md` seul.
    test.write("CLAUDE.md", "x\n");
    ok(&test, &["init", "--tools", "claude"]);
    ok(&test, &["init", "--tools", "opencode"]);
    assert!(has_block(&test, "CLAUDE.md") && !test.root.join("AGENTS.md").exists());

    // Deux fichiers distincts : un bloc dans chacun, puis un seul pour l'outil restant.
    test.write("AGENTS.md", "y\n");
    ok(&test, &["init", "--tools", "claude,opencode"]);
    assert!(has_block(&test, "CLAUDE.md") && has_block(&test, "AGENTS.md"));
    ok(&test, &["deinit", "--tools", "claude"]);
    assert!(!has_block(&test, "CLAUDE.md") && has_block(&test, "AGENTS.md"));
}

/// Fallow ne lit pas les dossiers cachés, et se dit dégradé s'ils contiennent du code.
#[test]
fn the_plugin_does_not_degrade_fallow() {
    let test = repo();
    let degraded = |test: &TestRepo| {
        let args = ["analyze", "--force"];
        ok(test, &args).contains("mode dégradé")
    };
    test.fake(
        "output",
        r#"{"kind":"dead-code","findings":[],"workspace_diagnostics":[{"path":".opencode",
            "kind":"skipped-source-dotdir","degrades_analysis":true,"message":"x"}]}"#,
    );
    test.write(".opencode/opencode.json", "{}");
    test.write(".opencode/node_modules/x/index.js", "");
    ok(&test, &["init", "--tools", "opencode"]);
    assert!(!degraded(&test));
    // Le plugin de l'utilisateur peut importer du code du projet.
    test.write(".opencode/plugins/mine.ts", "import '../../a'");
    assert!(degraded(&test));
}
