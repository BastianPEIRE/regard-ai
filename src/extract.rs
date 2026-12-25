//! Extraction des classes, fonctions, méthodes et constantes d'un fichier TypeScript avec Oxc.

use std::{collections::HashMap, fmt, path::Path};

use oxc_allocator::Allocator;
use oxc_ast::ast::*;
use oxc_ast_visit::{Visit, walk};
use oxc_parser::Parser;
use oxc_span::{GetSpan, SourceType, Span};
use oxc_syntax::scope::ScopeFlags;

/// À augmenter dès que l'extraction ou les hash changent : les fichiers sont alors réanalysés.
///
/// - 2 : constantes de premier niveau.
/// - 3 : le premier `const` local d'une fonction exportée n'est plus pris pour l'une d'elles.
pub const EXTRACTOR_VERSION: i64 = 3;
/// Première version qui extrait les constantes.
pub const CONSTANTS_SINCE: i64 = 2;
/// Avant cette version, une constante qui a un parent est une fausse constante.
pub const LOCAL_CONSTANTS_FIXED_IN: i64 = 3;

const DEFAULT_NAME: &str = "default";
/// Appels React qui rendent la fonction reçue : elle prend le nom de la variable.
const REACT_WRAPPERS: [&str; 3] = ["memo", "forwardRef", "useCallback"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Class,
    Function,
    Method,
    /// `const` de premier niveau dont la valeur n'est ni une fonction ni une classe.
    Constant,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Class => "class",
            Self::Function => "function",
            Self::Method => "method",
            Self::Constant => "constant",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        [Self::Class, Self::Function, Self::Method, Self::Constant]
            .into_iter()
            .find(|k| k.as_str() == text)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Symbol {
    /// Indice du parent dans la liste. Un parent précède toujours ses enfants.
    pub parent: Option<usize>,
    pub kind: Kind,
    pub qualified_name: String,
    /// Départage les symboles de même nature et de même nom, dans l'ordre du fichier.
    pub ordinal: u32,
    pub start_line: u32,
    pub end_line: u32,
    /// Tout ce qui entoure le corps : nom, paramètres, types, décorateurs, et ce qui suit,
    /// comme les dépendances de `useCallback`.
    pub signature_hash: String,
    /// Corps complet, texte brut.
    pub body_hash: String,
    /// Corps sans les symboles enfants, espaces réduits : il ne bouge pas quand seul un
    /// enfant est modifié, ajouté ou supprimé.
    pub own_hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    pub message: String,
    pub line: Option<u32>,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.line {
            Some(line) => write!(f, "ligne {line} : {}", self.message),
            None => f.write_str(&self.message),
        }
    }
}

impl std::error::Error for ParseError {}

/// Indique si les symboles de ce fichier sont extraits.
pub fn is_supported(path: &str) -> bool {
    let ext = Path::new(path).extension().and_then(|e| e.to_str());
    matches!(ext, Some("ts" | "tsx" | "mts" | "cts"))
}

/// Extrait les symboles. Le moindre problème de syntaxe rend le fichier invalide, même si
/// Oxc a pu produire un AST partiel.
pub fn extract(path: &str, content: &[u8]) -> Result<Vec<Symbol>, ParseError> {
    let error = |message: String| ParseError { message, line: None };
    let source = std::str::from_utf8(content).map_err(|_| error("fichier non UTF-8".into()))?;
    let source_type = SourceType::from_path(path).map_err(|e| error(e.to_string()))?;

    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, source_type).parse();
    let lines = Lines::new(source);
    if parsed.fatal_error || parsed.diagnostics.has_errors() {
        let first = parsed.diagnostics.first();
        return Err(ParseError {
            message: first.map_or("erreur de syntaxe".into(), |d| d.message.to_string()),
            line: first.and_then(|d| d.labels.first()).map(|l| lines.at(l.offset() as usize)),
        });
    }

    let mut extractor = Extractor { source, ..Extractor::default() };
    extractor.visit_program(&parsed.program);
    Ok(extractor.finish(&lines))
}

/// Symbole repéré, avant le calcul des hash.
struct Found {
    parent: Option<usize>,
    kind: Kind,
    qualified_name: String,
    full: Span,
    body: Span,
    /// Remplace le texte autour du corps, pour une constante issue d'une déstructuration.
    signature: Option<String>,
}

#[derive(Default)]
struct Extractor<'s> {
    source: &'s str,
    found: Vec<Found>,
    /// Noms englobants : symboles et objets nommés.
    scope: Vec<String>,
    parent: Option<usize>,
    /// La classe visitée a un nom : ses membres peuvent être extraits.
    in_named_class: bool,
    /// La prochaine déclaration de variables est de premier niveau.
    top_level: bool,
}

/// Fonction ou classe qui prend le nom de ce à quoi elle est affectée.
struct Target {
    kind: Kind,
    name: String,
    /// Texte complet, du début de la déclaration à sa fin.
    full: Span,
}

impl Extractor<'_> {
    fn symbol(&mut self, target: Target, body: Span, walk: impl FnOnce(&mut Self)) {
        self.symbol_with(target, body, None, walk);
    }

    fn symbol_with(
        &mut self,
        target: Target,
        body: Span,
        signature: Option<String>,
        walk: impl FnOnce(&mut Self),
    ) {
        let Target { kind, name, full } = target;
        self.scope.push(name);
        self.found.push(Found {
            parent: self.parent,
            kind,
            qualified_name: self.scope.join("."),
            full,
            body,
            signature,
        });
        let parent = self.parent.replace(self.found.len() - 1);
        walk(self);
        self.parent = parent;
        self.scope.pop();
    }

    fn function<'a>(&mut self, target: Target, it: &Function<'a>) {
        // Sans corps : surcharge, `declare` ou méthode abstraite.
        if let Some(body) = &it.body {
            self.symbol(target, body.span(), |v| {
                walk::walk_function(v, it, ScopeFlags::Function);
            });
        }
    }

    fn class<'a>(&mut self, target: Target, it: &Class<'a>) {
        let outer = std::mem::replace(&mut self.in_named_class, true);
        self.symbol(target, it.body.span, |v| walk::walk_class(v, it));
        self.in_named_class = outer;
    }

    /// Visite une valeur affectée à un nom.
    fn value<'a>(&mut self, target: Target, value: &Expression<'a>) {
        match value.get_inner_expression() {
            Expression::ArrowFunctionExpression(it) => {
                self.symbol(target, it.body.span(), |v| {
                    walk::walk_arrow_function_expression(v, it);
                });
            }
            Expression::FunctionExpression(it) => self.function(target, it),
            Expression::ClassExpression(it) => {
                self.class(Target { kind: Kind::Class, ..target }, it);
            }
            Expression::ObjectExpression(it) => {
                self.scope.push(target.name);
                self.object_members(it);
                self.scope.pop();
            }
            Expression::CallExpression(call) if wraps_function(call) => {
                let mut arguments = call.arguments.iter();
                if let Some(function) = arguments.next().and_then(Argument::as_expression) {
                    self.value(target, function);
                }
                arguments.for_each(|argument| self.visit_argument(argument));
            }
            _ => self.visit_expression(value),
        }
    }

    fn object_members<'a>(&mut self, it: &ObjectExpression<'a>) {
        for property in &it.properties {
            self.object_property(property);
        }
    }

    fn object_property<'a>(&mut self, property: &ObjectPropertyKind<'a>) {
        match property {
            ObjectPropertyKind::ObjectProperty(it) => {
                self.visit_property_key(&it.key);
                let name = self.key_name(&it.key);
                self.value(Target { kind: Kind::Method, name, full: it.span }, &it.value);
            }
            ObjectPropertyKind::MethodProperty(it) => {
                self.visit_property_key(&it.key);
                let name = self.key_name(&it.key);
                let name = match it.kind {
                    ObjectMethodKind::Method => name,
                    ObjectMethodKind::Get => format!("get {name}"),
                    ObjectMethodKind::Set => format!("set {name}"),
                };
                self.function(Target { kind: Kind::Method, name, full: it.span }, &it.value);
            }
            ObjectPropertyKind::SpreadProperty(it) => self.visit_spread_element(it),
        }
    }

    fn class_field<'a>(
        &mut self,
        span: Span,
        decorators: &[Decorator<'a>],
        key: &PropertyKey<'a>,
        value: Option<&Expression<'a>>,
    ) {
        for decorator in decorators {
            self.visit_decorator(decorator);
        }
        self.visit_property_key(key);
        if let Some(value) = value {
            let name = self.key_name(key);
            let full = with_decorators(span, decorators);
            self.value(Target { kind: Kind::Method, name, full }, value);
        }
    }

    /// `constant` : la déclaration est un `const` de premier niveau.
    fn declarator<'a>(&mut self, it: &VariableDeclarator<'a>, full: Span, constant: bool) {
        // Sans valeur : `let x;` ou `declare const x: T;`.
        let Some(init) = &it.init else {
            return walk::walk_variable_declarator(self, it);
        };
        match it.id.get_identifier_name() {
            Some(name) if constant && !is_function_or_class(init) => {
                let target = Target { kind: Kind::Constant, name: name.to_string(), full };
                self.symbol(target, init.span(), |v| match init.get_inner_expression() {
                    Expression::ObjectExpression(object) => v.object_members(object),
                    _ => v.visit_expression(init),
                });
            }
            Some(name) => {
                let name = name.to_string();
                self.value(Target { kind: Kind::Function, name, full }, init);
            }
            None if constant => self.destructured(it, init, full),
            None => walk::walk_variable_declarator(self, it),
        }
    }

    /// Une constante par nom créé. Elles partagent la même valeur.
    fn destructured<'a>(&mut self, it: &VariableDeclarator<'a>, init: &Expression<'a>, full: Span) {
        self.visit_binding_pattern(&it.id);
        let annotation = it.type_annotation.as_ref().map_or("", |t| self.text(t.span));
        let mut bindings = Vec::new();
        self.bindings(&it.id, annotation.to_owned(), &mut bindings);
        let target = |name| Target { kind: Kind::Constant, name, full };
        if bindings.len() == 1
            && let Some((name, signature)) = bindings.pop()
        {
            self.symbol_with(target(name), init.span(), Some(signature), |v| {
                v.visit_expression(init);
            });
            return;
        }
        for (name, signature) in bindings {
            self.symbol_with(target(name), init.span(), Some(signature), |_| {});
        }
        self.visit_expression(init);
    }

    /// Noms créés par un motif, avec leur chemin et leurs valeurs par défaut. Ajouter un nom
    /// au motif ne change donc pas la signature des autres.
    fn bindings(&self, it: &BindingPattern<'_>, path: String, out: &mut Vec<(String, String)>) {
        match it {
            BindingPattern::BindingIdentifier(id) => out.push((id.name.to_string(), path)),
            BindingPattern::ObjectPattern(object) => {
                for property in &object.properties {
                    let path = format!("{path}.{}", self.key_name(&property.key));
                    self.bindings(&property.value, path, out);
                }
                if let Some(rest) = &object.rest {
                    self.bindings(&rest.argument, format!("{path}..."), out);
                }
            }
            BindingPattern::ArrayPattern(array) => {
                for (index, element) in array.elements.iter().enumerate() {
                    if let Some(element) = element.as_binding_pattern() {
                        self.bindings(element, format!("{path}[{index}]"), out);
                    }
                }
                if let Some(rest) = &array.rest {
                    let index = array.elements.len();
                    self.bindings(&rest.argument, format!("{path}[{index}...]"), out);
                }
            }
            BindingPattern::AssignmentPattern(it) => {
                let path = format!("{path} = {}", self.text(it.right.span()));
                self.bindings(&it.left, path, out);
            }
        }
    }

    fn key_name(&self, key: &PropertyKey<'_>) -> String {
        if let Some(name) = key.private_name() {
            return format!("#{name}");
        }
        match key.static_name().as_ref().and_then(|name| name.as_str()) {
            Some(name) => name.to_owned(),
            // Clé calculée, comme `[Symbol.iterator]`.
            None => format!("[{}]", self.text(key.span())),
        }
    }

    fn text(&self, span: Span) -> &str {
        &self.source[span.start as usize..span.end as usize]
    }

    fn finish(self, lines: &Lines) -> Vec<Symbol> {
        let mut children = vec![Vec::new(); self.found.len()];
        for found in &self.found {
            if let Some(parent) = found.parent {
                children[parent].push(found.full);
            }
        }
        let mut ordinals: HashMap<(Kind, &str), u32> = HashMap::new();
        self.found
            .iter()
            .zip(&children)
            .map(|(found, children)| {
                let next = ordinals.entry((found.kind, &found.qualified_name)).or_default();
                let ordinal = *next;
                *next += 1;
                let before = self.text(Span::new(found.full.start, found.body.start));
                let after = self.text(Span::new(found.body.end, found.full.end));
                Symbol {
                    parent: found.parent,
                    kind: found.kind,
                    qualified_name: found.qualified_name.clone(),
                    ordinal,
                    start_line: lines.at(found.full.start as usize),
                    end_line: lines.at(found.full.end as usize),
                    signature_hash: match &found.signature {
                        Some(signature) => hash(signature),
                        None => hash(&format!("{before}\0{after}")),
                    },
                    body_hash: hash(self.text(found.body)),
                    own_hash: hash(&self.own_text(found.body, children)),
                }
            })
            .collect()
    }

    /// Texte de `body` sans les zones `children`, avec les espaces réduits.
    fn own_text(&self, body: Span, children: &[Span]) -> String {
        let mut own = String::new();
        let mut start = body.start;
        for child in children {
            // Un enfant placé hors du corps, comme une valeur de paramètre par défaut,
            // appartient à la signature.
            if child.start >= start && child.end <= body.end {
                own.push_str(self.text(Span::new(start, child.start)));
                own.push(' ');
                start = child.end;
            }
        }
        own.push_str(self.text(Span::new(start, body.end)));
        own.split_whitespace().collect::<Vec<_>>().join(" ")
    }
}

impl<'a> Visit<'a> for Extractor<'_> {
    fn visit_program(&mut self, it: &Program<'a>) {
        for statement in &it.body {
            // `export function f() { const x = 1; }` est aussi un export : seule compte la
            // nature de ce qui est exporté.
            self.top_level = match statement {
                Statement::VariableDeclaration(_) => true,
                Statement::ExportDeclaration(it) => {
                    matches!(it.declaration, Declaration::VariableDeclaration(_))
                }
                _ => false,
            };
            self.visit_statement(statement);
        }
    }

    fn visit_function(&mut self, it: &Function<'a>, flags: ScopeFlags) {
        match &it.id {
            Some(id) => {
                let name = id.name.to_string();
                self.function(Target { kind: Kind::Function, name, full: it.span }, it);
            }
            None => walk::walk_function(self, it, flags),
        }
    }

    fn visit_class(&mut self, it: &Class<'a>) {
        if let Some(id) = &it.id {
            let full = with_decorators(it.span, &it.decorators);
            self.class(Target { kind: Kind::Class, name: id.name.to_string(), full }, it);
        } else {
            let outer = std::mem::replace(&mut self.in_named_class, false);
            walk::walk_class(self, it);
            self.in_named_class = outer;
        }
    }

    fn visit_method_definition(&mut self, it: &MethodDefinition<'a>) {
        if !self.in_named_class {
            return walk::walk_method_definition(self, it);
        }
        for decorator in &it.decorators {
            self.visit_decorator(decorator);
        }
        self.visit_property_key(&it.key);
        let name = self.key_name(&it.key);
        let name = match it.kind {
            MethodDefinitionKind::Get => format!("get {name}"),
            MethodDefinitionKind::Set => format!("set {name}"),
            MethodDefinitionKind::Method | MethodDefinitionKind::Constructor => name,
        };
        let full = with_decorators(it.span, &it.decorators);
        self.function(Target { kind: Kind::Method, name, full }, &it.value);
    }

    fn visit_property_definition(&mut self, it: &PropertyDefinition<'a>) {
        if self.in_named_class {
            self.class_field(it.span, &it.decorators, &it.key, it.value.as_ref());
        } else {
            walk::walk_property_definition(self, it);
        }
    }

    fn visit_accessor_property(&mut self, it: &AccessorProperty<'a>) {
        if self.in_named_class {
            self.class_field(it.span, &it.decorators, &it.key, it.value.as_ref());
        } else {
            walk::walk_accessor_property(self, it);
        }
    }

    fn visit_variable_declaration(&mut self, it: &VariableDeclaration<'a>) {
        let top_level = std::mem::take(&mut self.top_level);
        let constant = top_level && it.kind == VariableDeclarationKind::Const;
        match &it.declarations[..] {
            // Seule dans sa déclaration : `const` et le `;` font partie du symbole.
            [only] => self.declarator(only, it.span, constant),
            several => several.iter().for_each(|d| self.declarator(d, d.span, constant)),
        }
    }

    fn visit_export_default_declaration(&mut self, it: &ExportDefaultDeclaration<'a>) {
        let target = |kind| Target { kind, name: DEFAULT_NAME.to_owned(), full: it.span };
        match &it.declaration {
            ExportDefaultDeclarationKind::FunctionDeclaration(f) if f.id.is_none() => {
                self.function(target(Kind::Function), f);
            }
            ExportDefaultDeclarationKind::ClassDeclaration(c) if c.id.is_none() => {
                self.class(target(Kind::Class), c);
            }
            other => match other.as_expression() {
                Some(value) => self.value(target(Kind::Function), value),
                None => walk::walk_export_default_declaration(self, it),
            },
        }
    }
}

fn is_function_or_class(value: &Expression<'_>) -> bool {
    match value.get_inner_expression() {
        Expression::ArrowFunctionExpression(_)
        | Expression::FunctionExpression(_)
        | Expression::ClassExpression(_) => true,
        Expression::CallExpression(call) => wraps_function(call),
        _ => false,
    }
}

/// `memo(…)`, `React.forwardRef(…)`…, imbriqués ou non, autour d'une fonction.
fn wraps_function(call: &CallExpression<'_>) -> bool {
    let name = match &call.callee {
        Expression::Identifier(id) => id.name.as_str(),
        Expression::StaticMemberExpression(member) if member.object.is_specific_id("React") => {
            member.property.name.as_str()
        }
        _ => return false,
    };
    let argument = call.arguments.first().and_then(Argument::as_expression);
    REACT_WRAPPERS.contains(&name)
        && match argument.map(Expression::get_inner_expression) {
            Some(Expression::ArrowFunctionExpression(_) | Expression::FunctionExpression(_)) => {
                true
            }
            Some(Expression::CallExpression(inner)) => wraps_function(inner),
            _ => false,
        }
}

/// Les décorateurs peuvent précéder le début officiel du nœud.
fn with_decorators(span: Span, decorators: &[Decorator<'_>]) -> Span {
    let start = decorators.first().map_or(span.start, |d| d.span.start.min(span.start));
    Span::new(start, span.end)
}

fn hash(text: &str) -> String {
    blake3::hash(text.as_bytes()).to_hex().to_string()
}

/// Conversion d'une position en numéro de ligne, à partir de 1.
struct Lines(Vec<usize>);

impl Lines {
    fn new(source: &str) -> Self {
        Self(source.match_indices('\n').map(|(i, _)| i).collect())
    }

    fn at(&self, offset: usize) -> u32 {
        self.0.partition_point(|&newline| newline < offset) as u32 + 1
    }
}
