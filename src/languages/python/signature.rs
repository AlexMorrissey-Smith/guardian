//! A function's parameters, and the rules about them: R16 (every parameter and the return
//! annotated), R15 (no positional `bool`), S7 (no adjacent parameters of one simple type) and
//! S11 (no parameter typed `object`).

use super::syntax::Source;
use tree_sitter::Node;

/// S7: adjacent parameters of one of these types are easy to swap at the call site.
const SWAPPABLE_TYPES: [&str; 5] = ["int", "float", "bool", "str", "bytes"];

#[derive(Debug)]
pub struct Parameter<'a, 't> {
    pub name: &'a str,
    /// The name's node, where findings about it go.
    pub node: Node<'t>,
    pub type_text: Option<&'a str>,
    pub default_text: Option<&'a str>,
    /// After `*` or `*args`: the call site must name it.
    pub is_keyword_only: bool,
    /// `*args` or `**kwargs`.
    pub is_args: bool,
    pub is_kwargs: bool,
}

/// Reads a `parameters` node.
pub fn read<'a, 't>(parameters: Node<'t>, source: &Source<'a>) -> Vec<Parameter<'a, 't>> {
    let mut read = Vec::new();
    let mut keyword_only = false;
    let mut cursor = parameters.walk();
    for node in parameters.named_children(&mut cursor) {
        if node.kind() == "keyword_separator" {
            keyword_only = true;
            continue;
        }
        let Some(parameter) = parameter(node, source, keyword_only) else {
            continue;
        };
        keyword_only |= parameter.is_args;
        read.push(parameter);
    }
    read
}

fn parameter<'a, 't>(
    node: Node<'t>,
    source: &Source<'a>,
    is_keyword_only: bool,
) -> Option<Parameter<'a, 't>> {
    let field = |name: &str| node.child_by_field_name(name);
    let (name_node, type_node, default_node) = match node.kind() {
        "default_parameter" => (field("name")?, None, field("value")),
        "typed_default_parameter" => (field("name")?, field("type"), field("value")),
        // The name is the first child: an identifier, or a `*args` or `**kwargs` pattern.
        "typed_parameter" => (node.named_child(0)?, field("type"), None),
        "identifier" | "list_splat_pattern" | "dictionary_splat_pattern" => (node, None, None),
        _ => return None,
    };
    let (name_node, is_args, is_kwargs) = match name_node.kind() {
        "list_splat_pattern" => (name_node.named_child(0)?, true, false),
        "dictionary_splat_pattern" => (name_node.named_child(0)?, false, true),
        _ => (name_node, false, false),
    };
    Some(Parameter {
        name: source.text_of(name_node),
        node: name_node,
        type_text: type_node.map(|type_node| source.text_of(type_node)),
        default_text: default_node.map(|default_node| source.text_of(default_node)),
        is_keyword_only,
        is_args,
        is_kwargs,
    })
}

/// The signature's findings, as (ID, message), for a function that isn't test code.
pub fn problems(
    name: &str,
    short_name: &str,
    parameters: &[Parameter<'_, '_>],
    is_method: bool,
    has_return_type: bool,
) -> Vec<(&'static str, String)> {
    let mut found = Vec::new();
    let unannotated: Vec<String> = parameters
        .iter()
        .enumerate()
        .filter(|(index, parameter)| {
            let is_receiver = is_method && *index == 0 && ["self", "cls"].contains(&parameter.name);
            parameter.type_text.is_none() && !is_receiver
        })
        .map(|(_, parameter)| format!("`{}`", parameter.name))
        .collect();
    let needs_return = !has_return_type && short_name != "__init__";
    if !unannotated.is_empty() || needs_return {
        let mut missing = unannotated;
        if needs_return {
            missing.push("the return type".to_owned());
        }
        let message = format!("`{name}`: annotate {}", join(&missing));
        found.push(("R16", message));
    }
    for parameter in parameters {
        let is_bool = parameter.type_text == Some("bool")
            || matches!(parameter.default_text, Some("True" | "False"));
        if is_bool && !parameter.is_keyword_only && !parameter.is_args && !parameter.is_kwargs {
            let message = format!(
                "`{name}`: `{}` is a positional bool; make it keyword-only, or an enum",
                parameter.name
            );
            found.push(("R15", message));
        }
        if parameter.type_text == Some("object") {
            let message = format!(
                "`{name}`: `{}` accepts anything; name its type",
                parameter.name
            );
            found.push(("S11", message));
        }
    }
    found.extend(swappable_pairs(name, parameters));
    found
}

/// S7: two adjacent positional parameters of one simple type.
fn swappable_pairs(name: &str, parameters: &[Parameter<'_, '_>]) -> Vec<(&'static str, String)> {
    let positional: Vec<&Parameter<'_, '_>> = parameters
        .iter()
        .filter(|parameter| {
            !parameter.is_keyword_only && !parameter.is_args && !parameter.is_kwargs
        })
        .collect();
    positional
        .windows(2)
        .filter_map(|pair| {
            let type_text = pair[0].type_text?;
            (SWAPPABLE_TYPES.contains(&type_text) && pair[1].type_text == Some(type_text)).then(
                || {
                    let message = format!(
                        "`{name}`: adjacent `{type_text}` parameters `{}` and `{}`; {}",
                        pair[0].name, pair[1].name, "make them keyword-only"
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
    use crate::languages::python::syntax;

    fn problems_of(text: &str) -> Vec<(&'static str, String)> {
        let tree = syntax::parse(text).expect("parses");
        let source = Source::new(text);
        let function = tree.root_node().named_child(0).expect("a function");
        let parameters = function
            .child_by_field_name("parameters")
            .expect("parameters");
        let read = read(parameters, &source);
        let has_return = function.child_by_field_name("return_type").is_some();
        problems("f", "f", &read, false, has_return)
    }

    #[test]
    fn signatures_are_checked() {
        let found = problems_of("def f(a, b: int, *args, flag: bool = False, **kw): pass\n");
        assert_eq!(
            found[0],
            (
                "R16",
                "`f`: annotate `a`, `args`, `kw` and the return type".to_owned()
            )
        );
        assert_eq!(found.len(), 1, "keyword-only bools are fine: {found:?}");
        let positional = problems_of("def f(x: int, y: int, verbose: bool) -> None: pass\n");
        let ids: Vec<&str> = positional.iter().map(|(id, _)| *id).collect();
        assert_eq!(ids, ["R15", "S7"]);
        assert_eq!(problems_of("def f(*, a: int, b: int) -> None: pass\n"), []);
        let anything = problems_of("def f(value: object) -> None: pass\n");
        assert_eq!(anything[0].0, "S11");
    }
}
