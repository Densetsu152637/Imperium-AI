//! Renders the types, generics and function signatures of rustdoc JSON (format 61) as Rust
//! source text. A shape the printer does not know prints as `_`, so a format change degrades a
//! signature instead of stopping the build; the format version itself is checked by the caller.

use serde_json::Value;

/// How deep a type is followed; the data is untrusted and could nest without end.
const MAX_DEPTH: u8 = 12;

fn flag(value: Option<&Value>, key: &str) -> bool {
    value
        .and_then(|v| v.get(key))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn unknown() -> String {
    "_".to_owned()
}

fn sub(value: Option<&Value>, depth: u8) -> String {
    value.map_or_else(unknown, |v| ty(v, depth))
}

fn is_unit(value: &Value) -> bool {
    value
        .get("tuple")
        .and_then(Value::as_array)
        .is_some_and(Vec::is_empty)
}

/// A type.
pub(crate) fn ty(value: &Value, depth: u8) -> String {
    if depth > MAX_DEPTH {
        return unknown();
    }
    if let Some(text) = value.as_str() {
        return if text == "infer" {
            unknown()
        } else {
            text.to_owned()
        };
    }
    let Some((kind, body)) = value.as_object().and_then(|m| m.iter().next()) else {
        return unknown();
    };
    let next = depth + 1;
    match kind.as_str() {
        "primitive" | "generic" => body.as_str().map_or_else(unknown, str::to_owned),
        "resolved_path" => path(body, next),
        "borrowed_ref" => {
            let lifetime = body
                .get("lifetime")
                .and_then(Value::as_str)
                .map(|l| format!("{l} "))
                .unwrap_or_default();
            let mutable = if flag(Some(body), "is_mutable") {
                "mut "
            } else {
                ""
            };
            format!("&{lifetime}{mutable}{}", sub(body.get("type"), next))
        }
        "raw_pointer" => {
            let mutable = if flag(Some(body), "is_mutable") {
                "mut"
            } else {
                "const"
            };
            format!("*{mutable} {}", sub(body.get("type"), next))
        }
        "slice" => format!("[{}]", ty(body, next)),
        "array" => format!(
            "[{}; {}]",
            sub(body.get("type"), next),
            body.get("len").and_then(Value::as_str).unwrap_or("_")
        ),
        "tuple" => {
            let parts: Vec<String> = body
                .as_array()
                .map(|items| items.iter().map(|t| ty(t, next)).collect())
                .unwrap_or_default();
            match parts.as_slice() {
                [only] => format!("({only},)"),
                _ => format!("({})", parts.join(", ")),
            }
        }
        "dyn_trait" => {
            let mut parts: Vec<String> = body
                .get("traits")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|t| t.get("trait"))
                        .map(|p| path(p, next))
                        .collect()
                })
                .unwrap_or_default();
            if let Some(lifetime) = body.get("lifetime").and_then(Value::as_str) {
                parts.push(lifetime.to_owned());
            }
            format!("dyn {}", parts.join(" + "))
        }
        "impl_trait" => format!(
            "impl {}",
            body.as_array()
                .map(|list| bounds(list, next))
                .unwrap_or_default()
        ),
        "function_pointer" => {
            let inputs: Vec<String> = body
                .pointer("/sig/inputs")
                .and_then(Value::as_array)
                .map(|items| items.iter().map(|i| sub(i.get(1), next)).collect())
                .unwrap_or_default();
            let mut out = format!("fn({})", inputs.join(", "));
            if let Some(output) = body.pointer("/sig/output")
                && !output.is_null()
                && !is_unit(output)
            {
                out.push_str(" -> ");
                out.push_str(&ty(output, next));
            }
            out
        }
        "qualified_path" => {
            let self_type = sub(body.get("self_type"), next);
            let name = body.get("name").and_then(Value::as_str).unwrap_or("_");
            // rustdoc leaves the trait path empty for `Self::Item`.
            let rendered = body
                .get("trait")
                .filter(|t| !t.is_null())
                .map(|t| path(t, next))
                .unwrap_or_default();
            if !rendered.is_empty() {
                format!("<{self_type} as {rendered}>::{name}")
            } else if self_type == "Self" {
                format!("Self::{name}")
            } else {
                format!("<{self_type}>::{name}")
            }
        }
        "pat" => sub(body.get("type"), next),
        _ => unknown(),
    }
}

/// A path with its generic arguments (`Vec<T>`, `FnMut(&T) -> bool`).
fn path(value: &Value, depth: u8) -> String {
    let raw = value
        .get("path")
        .or_else(|| value.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("_");
    let raw = raw
        .strip_prefix("crate::")
        .or_else(|| raw.strip_prefix("$crate::"))
        .unwrap_or(raw);
    format!("{raw}{}", generic_args(value.get("args"), depth))
}

fn term(value: &Value, depth: u8) -> String {
    if let Some(t) = value.get("type") {
        return ty(t, depth);
    }
    value
        .pointer("/const/expr")
        .and_then(Value::as_str)
        .map_or_else(unknown, str::to_owned)
}

fn generic_arg(value: &Value, depth: u8) -> String {
    if let Some(text) = value.as_str() {
        return if text == "infer" {
            unknown()
        } else {
            text.to_owned()
        };
    }
    if let Some(t) = value.get("type") {
        return ty(t, depth);
    }
    if let Some(lifetime) = value.get("lifetime").and_then(Value::as_str) {
        return lifetime.to_owned();
    }
    value
        .pointer("/const/expr")
        .and_then(Value::as_str)
        .map_or_else(unknown, str::to_owned)
}

fn constraint(value: &Value, depth: u8) -> String {
    let name = value.get("name").and_then(Value::as_str).unwrap_or("_");
    let tail = generic_args(value.get("args"), depth);
    let binding = value.get("binding");
    if let Some(equal) = binding.and_then(|b| b.get("equality")) {
        return format!("{name}{tail} = {}", term(equal, depth));
    }
    let list = binding
        .and_then(|b| b.get("constraint"))
        .and_then(Value::as_array)
        .map(|list| bounds(list, depth))
        .unwrap_or_default();
    format!("{name}{tail}: {list}")
}

fn generic_args(value: Option<&Value>, depth: u8) -> String {
    let Some(value) = value.filter(|v| !v.is_null()) else {
        return String::new();
    };
    if let Some(angle) = value.get("angle_bracketed") {
        let mut parts: Vec<String> = angle
            .get("args")
            .and_then(Value::as_array)
            .map(|items| items.iter().map(|a| generic_arg(a, depth)).collect())
            .unwrap_or_default();
        if let Some(items) = angle.get("constraints").and_then(Value::as_array) {
            parts.extend(items.iter().map(|c| constraint(c, depth)));
        }
        return if parts.is_empty() {
            String::new()
        } else {
            format!("<{}>", parts.join(", "))
        };
    }
    if let Some(paren) = value.get("parenthesized") {
        let inputs: Vec<String> = paren
            .get("inputs")
            .and_then(Value::as_array)
            .map(|items| items.iter().map(|t| ty(t, depth)).collect())
            .unwrap_or_default();
        let mut out = format!("({})", inputs.join(", "));
        if let Some(output) = paren.get("output")
            && !output.is_null()
            && !is_unit(output)
        {
            out.push_str(" -> ");
            out.push_str(&ty(output, depth));
        }
        return out;
    }
    String::new()
}

fn bound(value: &Value, depth: u8) -> Option<String> {
    if let Some(t) = value.get("trait_bound") {
        let rendered = path(t.get("trait")?, depth);
        let maybe = t.get("modifier").and_then(Value::as_str) == Some("maybe");
        return Some(if maybe {
            format!("?{rendered}")
        } else {
            rendered
        });
    }
    value
        .get("outlives")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

fn bounds(list: &[Value], depth: u8) -> String {
    list.iter()
        .filter_map(|b| bound(b, depth))
        .collect::<Vec<_>>()
        .join(" + ")
}

/// `<'a, T: Clone, const N: usize>`; with `with_bounds` false only the names. A parameter that
/// stands for an `impl Trait` argument is left out: it is printed in the argument itself.
pub(crate) fn generic_params(generics: Option<&Value>, with_bounds: bool) -> String {
    let Some(params) = generics
        .and_then(|g| g.get("params"))
        .and_then(Value::as_array)
    else {
        return String::new();
    };
    let mut parts = Vec::new();
    for param in params {
        let name = param.get("name").and_then(Value::as_str).unwrap_or("_");
        let Some(kind) = param.get("kind").and_then(Value::as_object) else {
            continue;
        };
        if let Some(t) = kind.get("type") {
            if flag(Some(t), "is_synthetic") {
                continue;
            }
            let list = if with_bounds {
                t.get("bounds")
                    .and_then(Value::as_array)
                    .map(|b| bounds(b, 1))
                    .unwrap_or_default()
            } else {
                String::new()
            };
            parts.push(if list.is_empty() {
                name.to_owned()
            } else {
                format!("{name}: {list}")
            });
        } else if let Some(l) = kind.get("lifetime") {
            let outlives: Vec<&str> = l
                .get("outlives")
                .and_then(Value::as_array)
                .map(|items| items.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            parts.push(if with_bounds && !outlives.is_empty() {
                format!("{name}: {}", outlives.join(" + "))
            } else {
                name.to_owned()
            });
        } else if let Some(c) = kind.get("const") {
            parts.push(format!("const {name}: {}", sub(c.get("type"), 1)));
        }
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!("<{}>", parts.join(", "))
    }
}

fn predicate(value: &Value) -> Option<String> {
    if let Some(b) = value.get("bound_predicate") {
        let list = b.get("bounds")?.as_array()?;
        return Some(format!("{}: {}", sub(b.get("type"), 1), bounds(list, 1)));
    }
    let l = value.get("lifetime_predicate")?;
    let outlives: Vec<&str> = l
        .get("outlives")?
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    Some(format!(
        "{}: {}",
        l.get("lifetime")?.as_str()?,
        outlives.join(" + ")
    ))
}

/// ` where T: Clone, U: Copy`, or nothing.
fn where_clause(generics: Option<&Value>) -> String {
    let Some(items) = generics
        .and_then(|g| g.get("where_predicates"))
        .and_then(Value::as_array)
    else {
        return String::new();
    };
    let parts: Vec<String> = items.iter().filter_map(predicate).collect();
    if parts.is_empty() {
        String::new()
    } else {
        format!(" where {}", parts.join(", "))
    }
}

/// One parameter: `self`, `&self`, `&mut self`, `self: Box<Self>` or `name: Type`.
fn param(input: &Value) -> String {
    let name = input.get(0).and_then(Value::as_str).unwrap_or("_");
    let Some(kind) = input.get(1) else {
        return name.to_owned();
    };
    if name != "self" {
        return format!("{name}: {}", ty(kind, 1));
    }
    let is_self = |t: &Value| t.get("generic").and_then(Value::as_str) == Some("Self");
    if is_self(kind) {
        return "self".to_owned();
    }
    if let Some(reference) = kind.get("borrowed_ref")
        && reference.get("type").is_some_and(is_self)
    {
        let lifetime = reference
            .get("lifetime")
            .and_then(Value::as_str)
            .map(|l| format!("{l} "))
            .unwrap_or_default();
        let mutable = if flag(Some(reference), "is_mutable") {
            "mut "
        } else {
            ""
        };
        return format!("&{lifetime}{mutable}self");
    }
    format!("self: {}", ty(kind, 1))
}

/// Whether the first parameter is a `self` receiver.
pub(crate) fn has_receiver(function: &Value) -> bool {
    function.pointer("/sig/inputs/0/0").and_then(Value::as_str) == Some("self")
}

/// `pub const fn name<T: Bound>(&self, x: T) -> Out where ...` from a rustdoc `function` body.
/// `public` adds the `pub` of an inherent method; trait items have none. `const_listed` false
/// leaves out the `const` of a function whose const-ness is unstable.
pub(crate) fn fn_signature(
    name: &str,
    function: &Value,
    public: bool,
    const_listed: bool,
) -> String {
    let header = function.get("header");
    let mut out = String::new();
    if public {
        out.push_str("pub ");
    }
    if const_listed && flag(header, "is_const") {
        out.push_str("const ");
    }
    if flag(header, "is_async") {
        out.push_str("async ");
    }
    if flag(header, "is_unsafe") {
        out.push_str("unsafe ");
    }
    let generics = function.get("generics");
    out.push_str("fn ");
    out.push_str(name);
    out.push_str(&generic_params(generics, true));
    let mut inputs: Vec<String> = function
        .pointer("/sig/inputs")
        .and_then(Value::as_array)
        .map(|items| items.iter().map(param).collect())
        .unwrap_or_default();
    if flag(function.get("sig"), "is_c_variadic") {
        inputs.push("...".to_owned());
    }
    out.push('(');
    out.push_str(&inputs.join(", "));
    out.push(')');
    if let Some(output) = function.pointer("/sig/output")
        && !output.is_null()
        && !is_unit(output)
    {
        out.push_str(" -> ");
        out.push_str(&ty(output, 1));
    }
    out.push_str(&where_clause(generics));
    out
}

/// `<T, A>` for a type declaration: the parameter names only.
pub(crate) fn declaration_params(generics: Option<&Value>) -> String {
    generic_params(generics, false)
}
