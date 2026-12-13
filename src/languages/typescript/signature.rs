//! A function's parameters, and the rules about them: R16 (an exported function's parameters
//! and return are typed), R15 (no `boolean` parameter), S7 (no adjacent parameters of one
//! simple type) and S11 (no parameter typed to accept anything).

use super::syntax::Source;
use tree_sitter::Node;

/// S7: adjacent parameters of one of these types are easy to swap at the call site.
const SWAPPABLE_TYPES: [&str; 4] = ["number", "boolean", "string", "bigint"];
/// S11: types that accept any object, or any function.
const ANYTHING_TYPES: [&str; 4] = ["object", "Object", "{}", "Function"];

#[derive(Debug)]
pub struct Parameter<'a, 't> {
    /// The name, or the destructuring pattern's text.
    pub name: &'a str,
    /// Where findings about it go.
    pub node: Node<'t>,
    /// The type, without its `:`.
    pub type_text: Option<&'a str>,
    pub default_text: Option<&'a str>,
    /// `this: T`, a type for the receiver, not a parameter the caller passes.
    pub is_this: bool,
}

/// Reads a function's parameters: its `parameters` list, or an arrow function's single
/// bare `parameter`.
pub fn read<'a, 't>(function: Node<'t>, source: &Source<'a>) -> Vec<Parameter<'a, 't>> {
    if let Some(bare) = function.child_by_field_name("parameter") {
        return vec![Parameter {
            name: source.text_of(bare),
            node: bare,
            type_text: None,
            default_text: None,
            is_this: false,
        }];
    }
    let Some(parameters) = function.child_by_field_name("parameters") else {
        return Vec::new();
    };
    let mut read = Vec::new();
    let mut cursor = parameters.walk();
    for node in parameters.named_children(&mut cursor) {
        if !["required_parameter", "optional_parameter"].contains(&node.kind()) {
            continue;
        }
        let Some(pattern) = node.child_by_field_name("pattern") else {
            continue;
        };
        let type_text = node
            .child_by_field_name("type")
            .and_then(|annotation| annotation.named_child(0))
            .map(|type_node| source.text_of(type_node));
        read.push(Parameter {
            name: source.text_of(pattern),
            node: pattern,
            type_text,
            default_text: node
                .child_by_field_name("value")
                .map(|value| source.text_of(value)),
            is_this: pattern.kind() == "this",
        });
    }
    read
}

/// What a function's signature must have, from where it is.
#[derive(Debug, Clone, Copy)]
pub struct Context {
    /// Exported, or a public method of an exported class: other modules call it.
    pub is_exported: bool,
    /// JavaScript, whose types live in `JSDoc` where guardian doesn't read them.
    pub is_javascript: bool,
    /// A constructor or setter, which has no return type to write.
    pub returns_nothing: bool,
}

/// The signature's findings, as (ID, message), for a function that isn't test code.
pub fn problems(
    name: &str,
    parameters: &[Parameter<'_, '_>],
    has_return_type: bool,
    context: Context,
) -> Vec<(&'static str, String)> {
    let mut found = Vec::new();
    let callers: Vec<&Parameter<'_, '_>> = parameters
        .iter()
        .filter(|parameter| !parameter.is_this)
        .collect();
    if context.is_exported && !context.is_javascript {
        let mut missing: Vec<String> = callers
            .iter()
            .filter(|parameter| parameter.type_text.is_none())
            .map(|parameter| format!("`{}`", parameter.name))
            .collect();
        if !has_return_type && !context.returns_nothing {
            missing.push("the return type".to_owned());
        }
        if !missing.is_empty() {
            let message = format!("`{name}` is exported: type {}", join(&missing));
            found.push(("R16", message));
        }
    }
    for parameter in &callers {
        let is_boolean = parameter.type_text == Some("boolean")
            || matches!(parameter.default_text, Some("true" | "false"));
        if is_boolean {
            let message = format!(
                "`{name}`: `{}` is a boolean parameter; use an options object or a union",
                parameter.name
            );
            found.push(("R15", message));
        }
        if let Some(type_text) = parameter.type_text
            && ANYTHING_TYPES.contains(&type_text)
        {
            let message = format!(
                "`{name}`: `{}` is typed `{type_text}`, which accepts anything; name its type",
                parameter.name
            );
            found.push(("S11", message));
        }
    }
    found.extend(swappable_pairs(name, &callers));
    found
}

/// S7: two adjacent parameters of one simple type.
fn swappable_pairs(name: &str, parameters: &[&Parameter<'_, '_>]) -> Vec<(&'static str, String)> {
    parameters
        .windows(2)
        .filter_map(|pair| {
            let type_text = pair[0].type_text?;
            (SWAPPABLE_TYPES.contains(&type_text) && pair[1].type_text == Some(type_text)).then(
                || {
                    let message = format!(
                        "`{name}`: adjacent `{type_text}` parameters `{}` and `{}`; {}",
                        pair[0].name, pair[1].name, "pass an options object"
                    );
                    ("S7", message)
                },
            )
        })
        .collect()
}

/// `a`, `a and b`, `a, b and c`.
fn join(items: &[String]) -> String {
    match items.split_last() {
        None => String::new(),
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::languages::typescript::syntax::{Dialect, parse};

    fn problems_of(text: &str, is_exported: bool) -> Vec<(&'static str, String)> {
        let tree = parse(text, Dialect::TypeScript).expect("parses");
        let source = Source::new(text);
        let function = tree.root_node().named_child(0).expect("a function");
        let parameters = read(function, &source);
        let has_return = function.child_by_field_name("return_type").is_some();
        let context = Context {
            is_exported,
            is_javascript: false,
            returns_nothing: false,
        };
        problems("f", &parameters, has_return, context)
    }

    #[test]
    fn signatures_are_checked() {
        let found = problems_of("function f(a, b: number, ...rest) {}\n", true);
        assert_eq!(
            found,
            [(
                "R16",
                "`f` is exported: type `a`, `...rest` and the return type".to_owned()
            )]
        );
        assert_eq!(problems_of("function f(a) {}\n", false), []);
        let positional = problems_of(
            "function f(x: number, y: number, verbose = false): void {}\n",
            false,
        );
        let ids: Vec<&str> = positional.iter().map(|(id, _)| *id).collect();
        assert_eq!(ids, ["R15", "S7"]);
        let anything = problems_of("function f(this: Window, value: object): void {}\n", false);
        let anything_ids: Vec<&str> = anything.iter().map(|(id, _)| *id).collect();
        assert_eq!(anything_ids, ["S11"]);
    }
}
