//! Étape 3 : extraction des symboles avec Oxc.

use regardcode::extract::{Kind, Symbol, extract, is_supported};

fn symbols(source: &str) -> Vec<Symbol> {
    extract("test.tsx", source.as_bytes()).unwrap()
}

/// "nature nom", avec le parent s'il existe.
fn names(source: &str) -> Vec<String> {
    let all = symbols(source);
    all.iter()
        .map(|s| {
            let parent = s.parent.map(|p| format!(" < {}", all[p].qualified_name));
            format!("{} {}{}", s.kind.as_str(), s.qualified_name, parent.unwrap_or_default())
        })
        .collect()
}

fn get(source: &str, name: &str) -> Symbol {
    symbols(source).into_iter().find(|s| s.qualified_name == name).unwrap()
}

#[test]
fn supports_only_typescript() {
    for path in ["a.ts", "app/[id]/page.tsx", "a.mts", "a.cts", "a.d.ts"] {
        assert!(is_supported(path), "{path}");
    }
    for path in ["a.js", "a.jsx", "a.css", "ts", "a.ts.bak"] {
        assert!(!is_supported(path), "{path}");
    }
}

#[test]
fn finds_functions_and_nested_functions() {
    let source = r#"
        export default function Page() {
            const onClick = () => { function inner() {} };
            useEffect(() => { const load = async () => {}; });
            return <button onClick={() => go()}>{items.map(function (i) { return i; })}</button>;
        }
        export const A = () => <b />, B = function named() {};
        const C = (() => 1) satisfies Fn;
    "#;
    assert_eq!(
        names(source),
        [
            "function Page",
            "function Page.onClick < Page",
            "function Page.onClick.inner < Page.onClick",
            "function Page.load < Page",
            "function A",
            "function B",
            "function C",
        ]
    );
}

#[test]
fn finds_every_kind_of_class_member() {
    let source = r#"
        abstract class K<T> extends Base {
            constructor(private a: string) { super(); }
            static make() {}
            get x() { return 1; }
            set x(v) {}
            #secret() {}
            [Symbol.iterator]() {}
            "quoted-name"() {}
            field = () => 2;
            handlers = { save() {} };
            value = 3;
            abstract todo(): void;
        }
        const Named = class { m() {} };
    "#;
    assert_eq!(
        names(source),
        [
            "class K",
            "method K.constructor < K",
            "method K.make < K",
            "method K.get x < K",
            "method K.set x < K",
            "method K.#secret < K",
            "method K.[Symbol.iterator] < K",
            "method K.quoted-name < K",
            "method K.field < K",
            "method K.handlers.save < K",
            "class Named",
            "method Named.m < Named",
        ]
    );
}

#[test]
fn finds_methods_of_named_object_literals() {
    let source = r#"
        export const api = {
            list() {},
            get: async (id: string) => id,
            remove: function () {},
            get total() { return 1; },
            nested: { deep() {} },
            [key]: () => 1,
            url: "/api",
            ...rest,
        } as const;
        function f() { const local = { run() {} }; }
        call({ anonymous() {} });
    "#;
    assert_eq!(
        names(source),
        [
            "method api.list",
            "method api.get",
            "method api.remove",
            "method api.get total",
            "method api.nested.deep",
            "method api.[key]",
            "function f",
            "method f.local.run < f",
        ]
    );
}

#[test]
fn names_anonymous_default_exports() {
    assert_eq!(names("export default function () {}"), ["function default"]);
    assert_eq!(names("export default async () => {};"), ["function default"]);
    assert_eq!(
        names("export default class { m() {} }"),
        ["class default", "method default.m < default"]
    );
    assert_eq!(names("export default { fetch() {} };"), ["method default.fetch"]);
    assert_eq!(names("export default class K {}"), ["class K"]);
    assert_eq!(names("export default interface I {}"), [""; 0]);
}

/// Les callbacks anonymes comptent dans leur parent, mais leurs fonctions nommées sont vues.
#[test]
fn ignores_anonymous_classes_and_bodyless_functions() {
    let source = r#"
        function over(a: string): void;
        function over(a: number): void;
        function over(a: any) {}
        declare function ambient(): void;
        register(class { m() { function found() {} } });
        other(function Button() {});
    "#;
    assert_eq!(names(source), ["function over", "function found", "function Button"]);
}

#[test]
fn names_functions_wrapped_by_react() {
    for call in ["memo", "forwardRef", "useCallback", "React.memo", "React.forwardRef"] {
        for function in ["() => 1", "function () {}", "function Inner() {}"] {
            let source = format!("export const Row = {call}({function});");
            assert_eq!(names(&source), ["function Row"], "{source}");
            let source = format!("export default {call}({function});");
            assert_eq!(names(&source), ["function default"], "{source}");
        }
    }
    let nested = "const Row = memo(React.forwardRef<A, B>(function Inner(props, ref) {}));";
    assert_eq!(names(nested), ["function Row"]);
    assert_eq!(names("export default memo(forwardRef(() => 1));"), ["function default"]);
    assert_eq!(
        names("function Page() { const go = React.useCallback(() => 1, []); }"),
        ["function Page", "function Page.go < Page"]
    );
}

#[test]
fn does_not_name_other_calls() {
    let source = r#"
        const total = items.reduce(() => 1);
        const value = useMemo(() => 1, []);
        const a = other.memo(() => 1);
        const b = memo(Row);
        const c = memo(connect(() => 1));
        memo(() => 1);
        export default memo(Row);
    "#;
    assert_eq!(names(source), [""; 0]);
}

/// Les dépendances et la fonction de comparaison suivent le corps.
#[test]
fn sees_changes_after_the_body() {
    let base = get("const f = useCallback(() => 1, [a]);", "f");
    let deps = get("const f = useCallback(() => 1, [a, b]);", "f");
    assert_ne!(base.signature_hash, deps.signature_hash);
    assert_eq!(base.body_hash, deps.body_hash);
    let source = "const Row = memo(() => 1, function same() { return true; });";
    assert_eq!(names(source), ["function Row", "function same"]);
}

#[test]
fn numbers_homonyms() {
    let all = symbols("if (a) { function f() {} } else { function f() {} }");
    let found: Vec<_> = all.iter().map(|s| (s.qualified_name.as_str(), s.ordinal)).collect();
    assert_eq!(found, [("f", 0), ("f", 1)]);
}

#[test]
fn reports_lines() {
    let class = "// é\n@Dec()\nexport class K {\n  @Log()\n  m() {\n  }\n}\n";
    let k = get(class, "K");
    assert_eq!((k.start_line, k.end_line), (2, 7));
    let m = get(class, "K.m");
    assert_eq!((m.start_line, m.end_line), (4, 6));
    let arrow = get("\nconst a =\n  () =>\n    1;\n", "a");
    assert_eq!((arrow.start_line, arrow.end_line), (2, 4));
}

#[test]
fn separates_signature_and_body() {
    let base = get("function f(a: string) { return a; }", "f");
    assert_eq!(base, get("function f(a: string) { return a; }", "f"));

    let signature = get("function f(a: string, b?: number) { return a; }", "f");
    assert_ne!(base.signature_hash, signature.signature_hash);
    assert_eq!(base.body_hash, signature.body_hash);

    let body = get("function f(a: string) { return a + 1; }", "f");
    assert_eq!(base.signature_hash, body.signature_hash);
    assert_ne!(base.body_hash, body.body_hash);
    assert_ne!(base.own_hash, body.own_hash);
}

#[test]
fn moving_a_symbol_changes_nothing_but_lines() {
    let before = get("function f() { return 1; }", "f");
    let mut after = get("import x from 'x';\n\nfunction f() { return 1; }", "f");
    assert_ne!(before.start_line, after.start_line);
    (after.start_line, after.end_line) = (before.start_line, before.end_line);
    assert_eq!(before, after);
}

#[test]
fn own_hash_ignores_children() {
    let base = get("class K {\n  a = 1;\n\n  m() { return 1; }\n}", "K");
    let child_changed = get("class K {\n  a = 1;\n\n  m(x) { return 2; }\n}", "K");
    let child_added = get("class K {\n  a = 1;\n\n  m() { return 1; }\n\n  n() {}\n}", "K");
    let child_removed = get("class K {\n  a = 1;\n}", "K");
    for other in [&child_changed, &child_added, &child_removed] {
        assert_ne!(base.body_hash, other.body_hash);
        assert_eq!(base.own_hash, other.own_hash);
    }
    let own_changed = get("class K {\n  a = 2;\n\n  m() { return 1; }\n}", "K");
    assert_ne!(base.own_hash, own_changed.own_hash);

    let page =
        |body| get(&format!("function Page() {{ const go = () => {body}; return 1; }}"), "Page");
    assert_eq!(page("1").own_hash, page("2").own_hash);
}

/// La valeur par défaut d'un paramètre est un enfant placé hors du corps.
#[test]
fn handles_children_outside_the_body() {
    let source = "function f(cb = function g() {}) { return 1; }";
    assert_eq!(names(source), ["function f", "function f.g < f"]);
    assert_eq!(get(source, "f").own_hash, get("function f() { return 1; }", "f").own_hash);
}

#[test]
fn rejects_invalid_files() {
    let error = |source: &[u8]| extract("a.ts", source).unwrap_err();
    assert_eq!(error(b"const a = 1;\nexport function (").line, Some(2));
    assert!(!error(b"function f() { return 1 ").message.is_empty());
    assert_eq!(error(b"\xff\xfe").message, "fichier non UTF-8");
    // Du JSX dans un `.ts` est une erreur, pas dans un `.tsx`.
    assert!(extract("a.ts", b"const a = <b>x</b>;").is_err());
    assert!(extract("a.tsx", b"const a = <b>x</b>;").is_ok());
}

#[test]
fn accepts_empty_files_and_bom() {
    assert!(symbols("").is_empty());
    assert!(symbols("// rien").is_empty());
    let bom = symbols("\u{feff}function f() {}");
    assert_eq!((bom[0].qualified_name.as_str(), bom[0].kind), ("f", Kind::Function));
}
