//! Turning a program's calls into tool arguments, and its values into JSON.

use super::*;

/// What a program may not call, said to the program.
pub(super) fn refused_message(name: &str) -> String {
    format!("{name} cannot be called from a program; call it directly")
}

/// The JSON arguments of a call a program made: keyword arguments become the object; one
/// positional dict is the whole object; other positional values fill the schema's required
/// parameters in order. A call that does not fit is an error naming the tool's parameters.
pub(super) fn tool_arguments(spec: &ToolSpec, call: &Call) -> Result<String, String> {
    let via_tool = call.function == TOOL_FUNCTION;
    let positional = if via_tool {
        &call.args[1..]
    } else {
        &call.args[..]
    };
    let wrong = |what: &str| format!("TypeError: {what}; {}", parameter_list(spec));
    let mut object = Map::new();
    if let [only] = positional
        && call.kwargs.is_empty()
        && only.type_name() == "dict"
    {
        return match to_json(only.as_ref(), 0)? {
            Value::Object(map) => Ok(Value::Object(map).to_string()),
            _ => Err(wrong("the dict could not be read as arguments")),
        };
    }
    if !positional.is_empty() {
        let required: Vec<&str> = spec.parameters["required"]
            .as_array()
            .map(|names| names.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        if positional.len() > required.len() {
            return Err(wrong(&format!(
                "{} takes {} positional argument(s) at most",
                spec.name,
                required.len()
            )));
        }
        for (name, value) in required.iter().zip(positional) {
            object.insert((*name).to_string(), to_json(value.as_ref(), 0)?);
        }
    }
    for (key, value) in &call.kwargs {
        let Some(key) = key.as_ref().as_str() else {
            return Err(wrong("keyword names must be text"));
        };
        if object
            .insert(key.to_string(), to_json(value.as_ref(), 0)?)
            .is_some()
        {
            return Err(wrong(&format!("{key} was given twice")));
        }
    }
    Ok(Value::Object(object).to_string())
}

/// `name(a, b, c=...)`-style list of a tool's parameters, required ones first.
fn parameter_list(spec: &ToolSpec) -> String {
    let required: Vec<&str> = spec.parameters["required"]
        .as_array()
        .map(|names| names.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let mut names: Vec<String> = required.iter().map(|name| (*name).to_string()).collect();
    if let Some(properties) = spec.parameters["properties"].as_object() {
        names.extend(
            properties
                .keys()
                .filter(|key| !required.contains(&key.as_str()))
                .map(|key| format!("{key}=")),
        );
    }
    format!("{} takes: {}", spec.name, names.join(", "))
}

/// A Python value as JSON. Only the plain data a tool's arguments are made of is accepted.
fn to_json(value: ObjectRef<'_>, depth: usize) -> Result<Value, String> {
    if depth > MAX_DEPTH {
        return Err("TypeError: the value is nested too deeply".to_string());
    }
    let unsupported = |kind: &str| format!("TypeError: a {kind} cannot be passed to a tool");
    match value.type_name() {
        "NoneType" => Ok(Value::Null),
        "bool" => value
            .as_bool()
            .map(Value::from)
            .ok_or_else(|| unsupported("bool")),
        "int" => value
            .as_int()
            .map(Value::from)
            .ok_or_else(|| "TypeError: an int that large cannot be passed to a tool".to_string()),
        "float" => value
            .as_float()
            .and_then(serde_json::Number::from_f64)
            .map(Value::Number)
            .ok_or_else(|| {
                "TypeError: a float that is not finite cannot be passed to a tool".to_string()
            }),
        "str" => value
            .as_str()
            .map(Value::from)
            .ok_or_else(|| unsupported("str")),
        "list" | "tuple" => {
            let items = value.items().ok_or_else(|| unsupported("list"))?;
            items
                .into_iter()
                .map(|item| to_json(item, depth + 1))
                .collect::<Result<Vec<_>, _>>()
                .map(Value::Array)
        }
        "dict" => {
            let pairs = value.pairs().ok_or_else(|| unsupported("dict"))?;
            let mut map = Map::new();
            for (key, item) in pairs {
                let Some(key) = key.as_str() else {
                    return Err("TypeError: a dict passed to a tool needs text keys".to_string());
                };
                map.insert(key.to_string(), to_json(item, depth + 1)?);
            }
            Ok(Value::Object(map))
        }
        other => Err(unsupported(other)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_values_become_json_arguments() {
        let value = MontyObject::dict([
            (MontyObject::string("path"), MontyObject::string("a.txt")),
            (MontyObject::string("limit"), MontyObject::int(3)),
            (
                MontyObject::string("tags"),
                MontyObject::list([MontyObject::bool(true), MontyObject::none()]),
            ),
        ]);
        let json = to_json(value.as_ref(), 0).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"path": "a.txt", "limit": 3, "tags": [true, null]})
        );
        let set = MontyObject::set([MontyObject::int(1)]);
        assert!(
            to_json(set.as_ref(), 0)
                .unwrap_err()
                .starts_with("TypeError")
        );
    }

    fn parsed(text: &str) -> Value {
        serde_json::from_str(text).unwrap()
    }

    fn spec(required: &[&str]) -> ToolSpec {
        ToolSpec {
            name: "read_file".into(),
            description: String::new(),
            parameters: serde_json::json!({"type": "object", "properties": {
                "path": {"type": "string"}, "limit": {"type": "integer"}},
                "required": required}),
        }
    }

    fn call(args: Vec<MontyObject>, kwargs: Vec<(&str, MontyObject)>) -> Call {
        Call {
            function: "read_file".into(),
            args,
            kwargs: kwargs
                .into_iter()
                .map(|(key, value)| (MontyObject::string(key), value))
                .collect(),
        }
    }

    #[test]
    fn arguments_come_from_keywords_one_dict_or_the_required_parameters_in_order() {
        let spec = spec(&["path"]);
        let by_keyword = call(vec![], vec![("path", MontyObject::string("a"))]);
        assert_eq!(
            parsed(&tool_arguments(&spec, &by_keyword).unwrap()),
            json!({"path": "a"})
        );
        let by_dict = call(
            vec![MontyObject::dict([(
                MontyObject::string("path"),
                MontyObject::string("b"),
            )])],
            vec![],
        );
        assert_eq!(
            parsed(&tool_arguments(&spec, &by_dict).unwrap()),
            json!({"path": "b"})
        );
        let by_position = call(
            vec![MontyObject::string("c")],
            vec![("limit", MontyObject::int(2))],
        );
        assert_eq!(
            parsed(&tool_arguments(&spec, &by_position).unwrap()),
            json!({"limit": 2, "path": "c"})
        );
    }

    #[test]
    fn arguments_that_do_not_fit_name_the_parameters() {
        let spec = spec(&["path"]);
        let too_many = call(
            vec![MontyObject::string("a"), MontyObject::string("b")],
            vec![],
        );
        let error = tool_arguments(&spec, &too_many).unwrap_err();
        assert!(error.starts_with("TypeError"), "{error}");
        assert!(error.contains("path, limit="), "{error}");
        let twice = call(
            vec![MontyObject::string("a")],
            vec![("path", MontyObject::string("b"))],
        );
        assert!(tool_arguments(&spec, &twice).unwrap_err().contains("twice"));
    }

    #[test]
    fn the_tool_function_names_the_tool_first() {
        let spec = spec(&["path"]);
        let via = Call {
            function: TOOL_FUNCTION.into(),
            args: vec![MontyObject::string("read_file"), MontyObject::string("a")],
            kwargs: vec![],
        };
        assert_eq!(
            parsed(&tool_arguments(&spec, &via).unwrap()),
            json!({"path": "a"})
        );
    }
}
