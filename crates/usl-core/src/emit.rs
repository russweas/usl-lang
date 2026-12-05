use std::collections::{BTreeMap, BTreeSet};

use crate::ast::{BinaryOp, Expr, ExprKind, Literal, Param, Pattern, StringPart, UnaryOp};
use crate::span::{Diagnostic, ErrorKind, Result};
use crate::value::{ClosureParam, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputFormat {
    Json,
    Yaml,
    Xml,
    Nix,
    Toml,
    Caddy,
    Nginx,
    Puppet,
}

#[derive(Debug, Clone, Default)]
pub struct EmitOptions {
    pub xml_root: Option<String>,
    pub nix_header_comment: Option<String>,
}

pub fn emit(val: &Value, format: OutputFormat, opts: &EmitOptions) -> Result<String> {
    match format {
        OutputFormat::Json => emit_json(val, opts),
        OutputFormat::Yaml => emit_yaml(val, opts),
        OutputFormat::Xml => emit_xml(val, opts),
        OutputFormat::Nix => emit_nix(val, opts),
        OutputFormat::Toml => emit_toml(val),
        OutputFormat::Caddy => emit_caddy(val),
        OutputFormat::Nginx => emit_nginx(val),
        OutputFormat::Puppet => emit_puppet(val),
    }
}

// ---- JSON ----

fn emit_json(val: &Value, opts: &EmitOptions) -> Result<String> {
    let jv = value_to_json(val, opts)?;
    serde_json::to_string_pretty(&jv).map_err(|e| {
        Diagnostic::new(
            ErrorKind::Emit,
            format!("JSON serialization error: {}", e),
            None,
        )
    })
}

fn value_to_json(val: &Value, opts: &EmitOptions) -> Result<serde_json::Value> {
    Ok(match val {
        Value::Int(n) => serde_json::Value::Number((*n).into()),
        Value::Float(f) => serde_json::Number::from_f64(*f)
            .map(serde_json::Value::Number)
            .unwrap_or(serde_json::Value::Null),
        Value::Str(s) => serde_json::Value::String(s.clone()),
        Value::Bool(b) => serde_json::Value::Bool(*b),
        Value::Null => serde_json::Value::Null,
        Value::List(xs) => {
            let mut arr = Vec::with_capacity(xs.len());
            for x in xs {
                arr.push(value_to_json(x, opts)?);
            }
            serde_json::Value::Array(arr)
        }
        Value::Record(map) | Value::Struct { fields: map, .. } => {
            let mut obj = serde_json::Map::new();
            for (k, v) in map {
                obj.insert(k.clone(), value_to_json(v, opts)?);
            }
            serde_json::Value::Object(obj)
        }
        Value::Newtype { inner, .. } => value_to_json(inner, opts)?,
        Value::EnumVariant {
            variant, payload, ..
        } => match payload {
            None => serde_json::Value::String(variant.clone()),
            Some(inner) => {
                let mut obj = serde_json::Map::new();
                obj.insert(variant.clone(), value_to_json(inner, opts)?);
                serde_json::Value::Object(obj)
            }
        },
        Value::Closure { .. } | Value::Builtin { .. } => {
            return Err(Diagnostic::new(
                ErrorKind::Emit,
                "cannot serialize function value to JSON",
                None,
            ));
        }
        Value::Thunk(_) => {
            return Err(Diagnostic::new(
                ErrorKind::Emit,
                "unforced thunk encountered during JSON emission",
                None,
            ));
        }
    })
}

// ---- YAML ----

fn emit_yaml(val: &Value, opts: &EmitOptions) -> Result<String> {
    let mut out = String::new();
    write_yaml(val, 0, opts, &mut out)?;
    if !out.ends_with('\n') {
        out.push('\n');
    }
    Ok(out)
}

fn write_yaml(val: &Value, indent: usize, opts: &EmitOptions, out: &mut String) -> Result<()> {
    let pad = " ".repeat(indent);
    match val {
        Value::Int(n) => out.push_str(&n.to_string()),
        Value::Float(f) => out.push_str(&f.to_string()),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Null => out.push_str("null"),
        Value::Str(s) => out.push_str(&yaml_string(s)),
        Value::Newtype { inner, .. } => write_yaml(inner, indent, opts, out)?,
        Value::EnumVariant {
            variant, payload, ..
        } => match payload {
            None => out.push_str(&yaml_string(variant)),
            Some(inner) => {
                let mut map = BTreeMap::new();
                map.insert(variant.clone(), (**inner).clone());
                write_yaml(&Value::Record(map), indent, opts, out)?;
            }
        },
        Value::List(xs) => {
            if xs.is_empty() {
                out.push_str("[]");
                return Ok(());
            }
            for (i, item) in xs.iter().enumerate() {
                if i > 0 {
                    out.push('\n');
                    out.push_str(&pad);
                }
                out.push_str("- ");
                match item {
                    Value::Record(m) | Value::Struct { fields: m, .. } if !m.is_empty() => {
                        write_yaml_record_inline_first(m, indent + 2, opts, out)?;
                    }
                    Value::List(sub) if !sub.is_empty() => {
                        out.push('\n');
                        out.push_str(&" ".repeat(indent + 2));
                        write_yaml(item, indent + 2, opts, out)?;
                    }
                    _ => write_yaml(item, indent + 2, opts, out)?,
                }
            }
        }
        Value::Record(map) | Value::Struct { fields: map, .. } => {
            if map.is_empty() {
                out.push_str("{}");
                return Ok(());
            }
            for (i, (k, v)) in map.iter().enumerate() {
                if i > 0 {
                    out.push('\n');
                    out.push_str(&pad);
                }
                out.push_str(&yaml_key(k));
                out.push(':');
                match v {
                    Value::Record(m) | Value::Struct { fields: m, .. } if !m.is_empty() => {
                        out.push('\n');
                        out.push_str(&" ".repeat(indent + 2));
                        write_yaml(v, indent + 2, opts, out)?;
                    }
                    Value::List(xs) if !xs.is_empty() => {
                        out.push('\n');
                        out.push_str(&" ".repeat(indent + 2));
                        write_yaml(v, indent + 2, opts, out)?;
                    }
                    _ => {
                        out.push(' ');
                        write_yaml(v, indent + 2, opts, out)?;
                    }
                }
            }
        }
        Value::Closure { .. } | Value::Builtin { .. } => {
            return Err(Diagnostic::new(
                ErrorKind::Emit,
                "cannot serialize function value to YAML",
                None,
            ));
        }
        Value::Thunk(_) => {
            return Err(Diagnostic::new(
                ErrorKind::Emit,
                "unforced thunk encountered during YAML emission",
                None,
            ));
        }
    }
    Ok(())
}

fn write_yaml_record_inline_first(
    map: &BTreeMap<String, Value>,
    indent: usize,
    opts: &EmitOptions,
    out: &mut String,
) -> Result<()> {
    let pad = " ".repeat(indent);
    for (i, (k, v)) in map.iter().enumerate() {
        if i > 0 {
            out.push('\n');
            out.push_str(&pad);
        }
        out.push_str(&yaml_key(k));
        out.push(':');
        match v {
            Value::Record(m) | Value::Struct { fields: m, .. } if !m.is_empty() => {
                out.push('\n');
                out.push_str(&" ".repeat(indent + 2));
                write_yaml(v, indent + 2, opts, out)?;
            }
            Value::List(xs) if !xs.is_empty() => {
                out.push('\n');
                out.push_str(&" ".repeat(indent + 2));
                write_yaml(v, indent + 2, opts, out)?;
            }
            _ => {
                out.push(' ');
                write_yaml(v, indent + 2, opts, out)?;
            }
        }
    }
    Ok(())
}

fn yaml_key(k: &str) -> String {
    if k.is_empty()
        || !k
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        serde_json::to_string(k).unwrap_or_else(|_| format!("\"{}\"", k))
    } else {
        k.to_string()
    }
}

fn yaml_string(s: &str) -> String {
    let needs_quote = s.is_empty()
        || s.contains('\n')
        || s.contains(':')
        || s.contains('#')
        || s.starts_with(' ')
        || s.ends_with(' ')
        || s.starts_with([
            '-', '?', '[', ']', '{', '}', '&', '*', '!', '|', '>', '\'', '"', '%', '@', '`', '<',
        ])
        || matches!(s, "true" | "false" | "null" | "yes" | "no" | "on" | "off")
        || s.parse::<f64>().is_ok();
    if needs_quote {
        serde_json::to_string(s).unwrap_or_else(|_| format!("\"{}\"", s))
    } else {
        s.to_string()
    }
}

// ---- XML ----

fn emit_xml(val: &Value, opts: &EmitOptions) -> Result<String> {
    let root = opts.xml_root.as_deref().unwrap_or("spec");
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    write_xml_node(root, val, 0, opts, &mut out)?;
    Ok(out)
}

fn write_xml_node(
    tag: &str,
    val: &Value,
    indent: usize,
    opts: &EmitOptions,
    out: &mut String,
) -> Result<()> {
    let pad = " ".repeat(indent);
    let safe_tag = sanitize_xml_tag(tag);
    match val {
        Value::Int(n) => out.push_str(&format!("{}<{}>{}</{}>\n", pad, safe_tag, n, safe_tag)),
        Value::Float(f) => out.push_str(&format!("{}<{}>{}</{}>\n", pad, safe_tag, f, safe_tag)),
        Value::Bool(b) => out.push_str(&format!("{}<{}>{}</{}>\n", pad, safe_tag, b, safe_tag)),
        Value::Null => out.push_str(&format!("{}<{} />\n", pad, safe_tag)),
        Value::Str(s) => out.push_str(&format!(
            "{}<{}>{}</{}>\n",
            pad,
            safe_tag,
            xml_escape(s),
            safe_tag
        )),
        Value::Newtype { inner, .. } => write_xml_node(tag, inner, indent, opts, out)?,
        Value::EnumVariant {
            variant, payload, ..
        } => match payload {
            None => out.push_str(&format!(
                "{}<{}>{}</{}>\n",
                pad,
                safe_tag,
                xml_escape(variant),
                safe_tag
            )),
            Some(inner) => {
                out.push_str(&format!("{}<{}>\n", pad, safe_tag));
                write_xml_node(variant, inner, indent + 2, opts, out)?;
                out.push_str(&format!("{}</{}>\n", pad, safe_tag));
            }
        },
        Value::List(xs) => {
            if xs.is_empty() {
                out.push_str(&format!("{}<{} />\n", pad, safe_tag));
                return Ok(());
            }
            out.push_str(&format!("{}<{}>\n", pad, safe_tag));
            for item in xs {
                write_xml_node("item", item, indent + 2, opts, out)?;
            }
            out.push_str(&format!("{}</{}>\n", pad, safe_tag));
        }
        Value::Record(map) | Value::Struct { fields: map, .. } => {
            if map.is_empty() {
                out.push_str(&format!("{}<{} />\n", pad, safe_tag));
                return Ok(());
            }
            out.push_str(&format!("{}<{}>\n", pad, safe_tag));
            for (k, v) in map {
                write_xml_node(k, v, indent + 2, opts, out)?;
            }
            out.push_str(&format!("{}</{}>\n", pad, safe_tag));
        }
        Value::Closure { .. } | Value::Builtin { .. } => {
            return Err(Diagnostic::new(
                ErrorKind::Emit,
                "cannot serialize function value to XML",
                None,
            ));
        }
        Value::Thunk(_) => {
            return Err(Diagnostic::new(
                ErrorKind::Emit,
                "unforced thunk encountered during XML emission",
                None,
            ));
        }
    }
    Ok(())
}

fn sanitize_xml_tag(tag: &str) -> String {
    let mut s = String::new();
    for (i, ch) in tag.chars().enumerate() {
        if i == 0 {
            if ch.is_ascii_alphabetic() || ch == '_' {
                s.push(ch);
            } else {
                s.push('_');
            }
        } else if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.') {
            s.push(ch);
        } else {
            s.push('_');
        }
    }
    if s.is_empty() { "item".into() } else { s }
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

// ---- Nix ----

fn emit_nix(val: &Value, opts: &EmitOptions) -> Result<String> {
    let mut out = String::new();
    if let Some(header) = &opts.nix_header_comment {
        for line in header.lines() {
            out.push_str("# ");
            out.push_str(line);
            out.push('\n');
        }
    }
    write_nix_value(val, 0, opts, &mut out)?;
    out.push('\n');
    Ok(out)
}

fn write_nix_value(
    val: &Value,
    indent: usize,
    opts: &EmitOptions,
    out: &mut String,
) -> Result<()> {
    let pad = " ".repeat(indent);
    let inner_pad = " ".repeat(indent + 2);
    match val {
        Value::Int(n) => out.push_str(&n.to_string()),
        Value::Float(f) => {
            let s = f.to_string();
            out.push_str(&s);
            if !s.contains('.') && !s.contains('e') && !s.contains('E') {
                out.push_str(".0");
            }
        }
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Null => out.push_str("null"),
        Value::Str(s) => out.push_str(&nix_string(s)),
        Value::Newtype { name, inner } => {
            if name == "Path" {
                if let Some(p) = inner.as_str() {
                    out.push_str(p);
                    return Ok(());
                }
            }
            write_nix_value(inner, indent, opts, out)?;
        }
        Value::EnumVariant {
            variant, payload, ..
        } => match payload {
            None => out.push_str(&nix_string(variant)),
            Some(inner) => {
                let mut map = BTreeMap::new();
                map.insert(variant.clone(), (**inner).clone());
                write_nix_value(&Value::Record(map), indent, opts, out)?;
            }
        },
        Value::List(xs) => {
            if xs.is_empty() {
                out.push_str("[ ]");
                return Ok(());
            }
            let simple = xs.iter().all(|x| {
                matches!(
                    x,
                    Value::Int(_) | Value::Float(_) | Value::Bool(_) | Value::Str(_)
                )
            });
            if simple && xs.len() <= 4 {
                out.push_str("[ ");
                for (i, item) in xs.iter().enumerate() {
                    if i > 0 {
                        out.push(' ');
                    }
                    write_nix_value(item, indent + 2, opts, out)?;
                }
                out.push_str(" ]");
            } else {
                out.push_str("[\n");
                for item in xs {
                    out.push_str(&inner_pad);
                    write_nix_value(item, indent + 2, opts, out)?;
                    out.push('\n');
                }
                out.push_str(&pad);
                out.push(']');
            }
        }
        Value::Record(map) | Value::Struct { fields: map, .. } => {
            if map.is_empty() {
                out.push_str("{ }");
                return Ok(());
            }
            out.push_str("{\n");
            for (k, v) in map {
                out.push_str(&inner_pad);
                out.push_str(&nix_attr_key(k));
                out.push_str(" = ");
                write_nix_value(v, indent + 2, opts, out)?;
                out.push_str(";\n");
            }
            out.push_str(&pad);
            out.push('}');
        }
        Value::Closure {
            params,
            bound,
            body,
            captures,
            ..
        } => {
            if bound.is_empty() {
                write_nix_closure(params, body, captures, indent, opts, out)?;
            } else {
                out.push('(');
                write_nix_closure(params, body, captures, indent, opts, out)?;
                out.push(')');
                for b in bound {
                    out.push(' ');
                    out.push('(');
                    write_nix_value(b, indent + 2, opts, out)?;
                    out.push(')');
                }
            }
        }
        Value::Builtin { name, .. } => {
            return Err(Diagnostic::new(
                ErrorKind::Emit,
                format!("cannot emit host builtin `{}` directly to Nix", name),
                None,
            ));
        }
        Value::Thunk(_) => {
            return Err(Diagnostic::new(
                ErrorKind::Emit,
                "unforced thunk encountered during Nix emission",
                None,
            ));
        }
    }
    Ok(())
}

/// Compiles a USL closure directly into a native Nix lambda (`{ self, nixpkgs }: let ... in ...`).
fn write_nix_closure(
    params: &[ClosureParam],
    body: &Expr,
    captures: &BTreeMap<String, Value>,
    indent: usize,
    opts: &EmitOptions,
    out: &mut String,
) -> Result<()> {
    let pad = " ".repeat(indent);
    let inner_pad = " ".repeat(indent + 2);

    // Emit curried Nix parameters: `{ self, nixpkgs }: ` or `x: y: `
    for (i, p) in params.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        match p {
            ClosureParam::Ident(name) => {
                out.push_str(name);
                out.push(':');
            }
            ClosureParam::Record(fields) => {
                out.push_str("{ ");
                out.push_str(&fields.join(", "));
                out.push_str(" }:");
            }
        }
    }

    // Collect non-builtin captured free variables to emit as a `let ... in` block
    let emit_captures: Vec<(&String, &Value)> = captures
        .iter()
        .filter(|(_, v)| !matches!(v, Value::Builtin { .. }))
        .collect();

    let mut known_newtypes: BTreeSet<String> = captures
        .iter()
        .filter_map(|(k, v)| match v {
            Value::Builtin { .. } => Some(k.clone()),
            _ => None,
        })
        .collect();
    known_newtypes.insert("Path".into());

    if !emit_captures.is_empty() {
        out.push('\n');
        out.push_str(&pad);
        out.push_str("let\n");
        for (name, val) in emit_captures {
            out.push_str(&inner_pad);
            out.push_str(&nix_attr_key(name));
            out.push_str(" = ");
            write_nix_value(val, indent + 2, opts, out)?;
            out.push_str(";\n");
        }
        out.push_str(&pad);
        out.push_str("in\n");
        out.push_str(&pad);
        write_nix_expr(body, indent, &known_newtypes, out)?;
    } else {
        out.push('\n');
        out.push_str(&pad);
        write_nix_expr(body, indent, &known_newtypes, out)?;
    }
    Ok(())
}

/// Compiles a USL AST expression inside a closure directly to idiomatic Nix syntax.
fn write_nix_expr(
    expr: &Expr,
    indent: usize,
    known_newtypes: &BTreeSet<String>,
    out: &mut String,
) -> Result<()> {
    let pad = " ".repeat(indent);
    let inner_pad = " ".repeat(indent + 2);
    match &expr.kind {
        ExprKind::Literal(lit) => match lit {
            Literal::Int(n) => out.push_str(&n.to_string()),
            Literal::Float(f) => {
                let s = f.to_string();
                out.push_str(&s);
                if !s.contains('.') && !s.contains('e') && !s.contains('E') {
                    out.push_str(".0");
                }
            }
            Literal::Str(s) => out.push_str(&nix_string(s)),
            Literal::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Literal::Null => out.push_str("null"),
        },
        ExprKind::StringInterp(parts) => {
            out.push('"');
            for part in parts {
                match part {
                    StringPart::Literal(s) => {
                        for ch in s.chars() {
                            match ch {
                                '"' => out.push_str("\\\""),
                                '\\' => out.push_str("\\\\"),
                                '\n' => out.push_str("\\n"),
                                '\r' => out.push_str("\\r"),
                                '\t' => out.push_str("\\t"),
                                '$' => out.push_str("\\$"),
                                c => out.push(c),
                            }
                        }
                    }
                    StringPart::Expr(e) => {
                        out.push_str("${");
                        write_nix_expr(e, indent, known_newtypes, out)?;
                        out.push('}');
                    }
                }
            }
            out.push('"');
        }
        ExprKind::Var(name) => out.push_str(name),
        ExprKind::EnumPath { variant, .. } => out.push_str(&nix_string(variant)),
        ExprKind::List(items) => {
            if items.is_empty() {
                out.push_str("[ ]");
                return Ok(());
            }
            out.push_str("[ ");
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                let wrap = needs_nix_arg_parens(item);
                if wrap {
                    out.push('(');
                }
                write_nix_expr(item, indent + 2, known_newtypes, out)?;
                if wrap {
                    out.push(')');
                }
            }
            out.push_str(" ]");
        }
        ExprKind::Record(fields) | ExprKind::StructInit { fields, .. } => {
            if fields.is_empty() {
                out.push_str("{ }");
                return Ok(());
            }
            out.push_str("{\n");
            for (k, v) in fields {
                out.push_str(&inner_pad);
                out.push_str(&nix_attr_key(k));
                out.push_str(" = ");
                write_nix_expr(v, indent + 2, known_newtypes, out)?;
                out.push_str(";\n");
            }
            out.push_str(&pad);
            out.push('}');
        }
        ExprKind::LetIn { bindings, body } => {
            out.push_str("let\n");
            for (name, _, val) in bindings {
                out.push_str(&inner_pad);
                out.push_str(&nix_attr_key(name));
                out.push_str(" = ");
                write_nix_expr(val, indent + 2, known_newtypes, out)?;
                out.push_str(";\n");
            }
            out.push_str(&pad);
            out.push_str("in\n");
            out.push_str(&pad);
            write_nix_expr(body, indent, known_newtypes, out)?;
        }
        ExprKind::Lambda { params, body, .. } => {
            for (i, p) in params.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                match p {
                    Param::Ident { name, .. } => {
                        out.push_str(name);
                        out.push(':');
                    }
                    Param::Record { fields, .. } => {
                        let names: Vec<&str> = fields.iter().map(|(k, _)| k.as_str()).collect();
                        out.push_str("{ ");
                        out.push_str(&names.join(", "));
                        out.push_str(" }:");
                    }
                }
            }
            out.push(' ');
            write_nix_expr(body, indent, known_newtypes, out)?;
        }
        ExprKind::Call { callee, args } => {
            // `Path("./Cargo.lock")` compiles directly to Nix path literal `./Cargo.lock`
            if let ExprKind::Var(name) = &callee.kind {
                if name == "Path" && args.len() == 1 {
                    if let ExprKind::Literal(Literal::Str(p)) = &args[0].kind {
                        out.push_str(p);
                        return Ok(());
                    }
                }
                // User-defined newtype constructors unwrap transparently to their inner expression
                if known_newtypes.contains(name) && args.len() == 1 {
                    write_nix_expr(&args[0], indent, known_newtypes, out)?;
                    return Ok(());
                }
            }
            // Enum variant constructor `Enum::Variant(x)` -> `{ Variant = x; }`
            if let ExprKind::EnumPath { variant, .. } = &callee.kind {
                if args.len() == 1 {
                    out.push_str("{ ");
                    out.push_str(&nix_attr_key(variant));
                    out.push_str(" = ");
                    write_nix_expr(&args[0], indent, known_newtypes, out)?;
                    out.push_str("; }");
                    return Ok(());
                }
            }
            let wrap_callee = matches!(
                callee.kind,
                ExprKind::Lambda { .. }
                    | ExprKind::LetIn { .. }
                    | ExprKind::If { .. }
                    | ExprKind::Binary { .. }
            );
            if wrap_callee {
                out.push('(');
            }
            write_nix_expr(callee, indent, known_newtypes, out)?;
            if wrap_callee {
                out.push(')');
            }
            for arg in args {
                out.push(' ');
                let wrap = needs_nix_arg_parens(arg);
                if wrap {
                    out.push('(');
                }
                write_nix_expr(arg, indent, known_newtypes, out)?;
                if wrap {
                    out.push(')');
                }
            }
        }
        ExprKind::Field { target, field } => {
            let wrap = matches!(
                target.kind,
                ExprKind::Call { .. }
                    | ExprKind::Binary { .. }
                    | ExprKind::If { .. }
                    | ExprKind::LetIn { .. }
                    | ExprKind::Lambda { .. }
            );
            if wrap {
                out.push('(');
            }
            write_nix_expr(target, indent, known_newtypes, out)?;
            if wrap {
                out.push(')');
            }
            out.push('.');
            out.push_str(&nix_attr_key(field));
        }
        ExprKind::Index { target, index } => {
            // Dynamic attrset lookup `target[key]` -> `target.${key}` when key is string/var,
            // or `builtins.elemAt target idx` for integer literal
            if let ExprKind::Literal(Literal::Int(i)) = index.kind {
                out.push_str("(builtins.elemAt ");
                let wrap = needs_nix_arg_parens(target);
                if wrap {
                    out.push('(');
                }
                write_nix_expr(target, indent, known_newtypes, out)?;
                if wrap {
                    out.push(')');
                }
                out.push_str(&format!(" {})", i));
            } else {
                let wrap = matches!(
                    target.kind,
                    ExprKind::Call { .. } | ExprKind::Binary { .. } | ExprKind::If { .. }
                );
                if wrap {
                    out.push('(');
                }
                write_nix_expr(target, indent, known_newtypes, out)?;
                if wrap {
                    out.push(')');
                }
                out.push_str(".${");
                write_nix_expr(index, indent, known_newtypes, out)?;
                out.push('}');
            }
        }
        ExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            out.push_str("if ");
            write_nix_expr(cond, indent, known_newtypes, out)?;
            out.push_str(" then ");
            write_nix_expr(then_branch, indent, known_newtypes, out)?;
            out.push_str(" else ");
            write_nix_expr(else_branch, indent, known_newtypes, out)?;
        }
        ExprKind::Match { scrutinee, arms } => {
            // Compile `match x { pat => body, ... }` to a Nix `let __match = ...; in if ... then ... else ...` chain
            out.push_str("let __match = ");
            write_nix_expr(scrutinee, indent + 2, known_newtypes, out)?;
            out.push_str("; in ");
            write_nix_match_arms(arms, indent, known_newtypes, out)?;
        }
        ExprKind::Unary { op, expr: inner } => {
            match op {
                UnaryOp::Neg => out.push_str("(-"),
                UnaryOp::Not => out.push_str("(!"),
            }
            write_nix_expr(inner, indent, known_newtypes, out)?;
            out.push(')');
        }
        ExprKind::Binary { op, left, right } => match op {
            BinaryOp::Pipe => {
                // `x |> f` -> `(f x)`
                out.push('(');
                write_nix_expr(right, indent, known_newtypes, out)?;
                out.push(' ');
                let wrap = needs_nix_arg_parens(left);
                if wrap {
                    out.push('(');
                }
                write_nix_expr(left, indent, known_newtypes, out)?;
                if wrap {
                    out.push(')');
                }
                out.push(')');
            }
            BinaryOp::Coalesce => {
                out.push_str("(let __v = ");
                write_nix_expr(left, indent, known_newtypes, out)?;
                out.push_str("; in if __v != null then __v else ");
                write_nix_expr(right, indent, known_newtypes, out)?;
                out.push(')');
            }
            BinaryOp::Mod => {
                out.push_str("(let __a = ");
                write_nix_expr(left, indent, known_newtypes, out)?;
                out.push_str("; __b = ");
                write_nix_expr(right, indent, known_newtypes, out)?;
                out.push_str("; in __a - (__a / __b) * __b)");
            }
            _ => {
                let nix_op = match op {
                    BinaryOp::Add => "+",
                    BinaryOp::Sub => "-",
                    BinaryOp::Mul => "*",
                    BinaryOp::Div => "/",
                    BinaryOp::Concat => "+",
                    BinaryOp::Merge => "//",
                    BinaryOp::Eq => "==",
                    BinaryOp::NotEq => "!=",
                    BinaryOp::Lt => "<",
                    BinaryOp::LtEq => "<=",
                    BinaryOp::Gt => ">",
                    BinaryOp::GtEq => ">=",
                    BinaryOp::And => "&&",
                    BinaryOp::Or => "||",
                    BinaryOp::Pipe | BinaryOp::Coalesce | BinaryOp::Mod => unreachable!(),
                };
                out.push('(');
                write_nix_expr(left, indent, known_newtypes, out)?;
                out.push(' ');
                out.push_str(nix_op);
                out.push(' ');
                write_nix_expr(right, indent, known_newtypes, out)?;
                out.push(')');
            }
        },
        ExprKind::Import(src) => {
            out.push_str("import ");
            out.push_str(src);
        }
    }
    Ok(())
}

fn write_nix_match_arms(
    arms: &[crate::ast::MatchArm],
    indent: usize,
    known_newtypes: &BTreeSet<String>,
    out: &mut String,
) -> Result<()> {
    if arms.is_empty() {
        out.push_str("throw \"non-exhaustive match\"");
        return Ok(());
    }
    let arm = &arms[0];
    match &arm.pattern {
        Pattern::Wildcard(_) => write_nix_expr(&arm.body, indent, known_newtypes, out),
        Pattern::Ident(name, _) => {
            out.push_str(&format!("let {} = __match; in ", name));
            write_nix_expr(&arm.body, indent, known_newtypes, out)
        }
        Pattern::Literal(lit, _) => {
            out.push_str("if __match == ");
            let lit_expr = Expr::new(ExprKind::Literal(lit.clone()), arm.span);
            write_nix_expr(&lit_expr, indent, known_newtypes, out)?;
            out.push_str(" then ");
            write_nix_expr(&arm.body, indent, known_newtypes, out)?;
            out.push_str(" else ");
            write_nix_match_arms(&arms[1..], indent, known_newtypes, out)
        }
        Pattern::EnumVariant {
            variant,
            payload: None,
            ..
        } => {
            out.push_str("if __match == ");
            out.push_str(&nix_string(variant));
            out.push_str(" then ");
            write_nix_expr(&arm.body, indent, known_newtypes, out)?;
            out.push_str(" else ");
            write_nix_match_arms(&arms[1..], indent, known_newtypes, out)
        }
        _ => Err(Diagnostic::new(
            ErrorKind::Emit,
            "complex pattern matching inside deferred Nix lambdas is not yet supported",
            Some(arm.span),
        )),
    }
}

fn needs_nix_arg_parens(expr: &Expr) -> bool {
    matches!(
        expr.kind,
        ExprKind::Call { .. }
            | ExprKind::Lambda { .. }
            | ExprKind::LetIn { .. }
            | ExprKind::If { .. }
            | ExprKind::Match { .. }
            | ExprKind::Binary { .. }
            | ExprKind::Unary { .. }
    )
}

fn nix_attr_key(k: &str) -> String {
    let valid = !k.is_empty()
        && !matches!(
            k,
            "assert" | "else" | "if" | "in" | "inherit" | "let" | "or" | "rec" | "then" | "with"
        )
        && k.chars().enumerate().all(|(i, c)| {
            if i == 0 {
                c.is_ascii_alphabetic() || c == '_'
            } else {
                c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '\'')
            }
        });
    if valid {
        k.to_string()
    } else {
        nix_string(k)
    }
}

fn nix_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '$' => out.push_str("\\$"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

// ---- TOML (Cargo.toml, pyproject.toml, etc.) ----

fn emit_toml(val: &Value) -> Result<String> {
    let map = match val {
        Value::Record(m) | Value::Struct { fields: m, .. } => m,
        other => {
            return Err(Diagnostic::new(
                ErrorKind::Emit,
                format!("TOML root must be a record/struct, got {}", other.type_name()),
                None,
            ));
        }
    };
    let mut out = String::new();
    write_toml_table(&[], map, &mut out)?;
    Ok(out)
}

fn write_toml_table(
    prefix: &[String],
    map: &BTreeMap<String, Value>,
    out: &mut String,
) -> Result<()> {
    // Pass 1: emit scalar and inline list values first (valid TOML requires scalars before subtables)
    let mut has_scalars = false;
    let mut subtables: Vec<(&String, &BTreeMap<String, Value>)> = Vec::new();
    let mut array_tables: Vec<(&String, &Vec<Value>)> = Vec::new();

    for (k, v) in map {
        let v_unwrapped = unwrap_simple_newtype(v);
        match v_unwrapped {
            Value::Record(sub) | Value::Struct { fields: sub, .. } => {
                subtables.push((k, sub));
            }
            Value::List(xs)
                if !xs.is_empty()
                    && xs.iter().all(|x| {
                        matches!(
                            unwrap_simple_newtype(x),
                            Value::Record(_) | Value::Struct { .. }
                        )
                    }) =>
            {
                array_tables.push((k, xs));
            }
            Value::Null => {}
            _ => {
                if !prefix.is_empty() && !has_scalars {
                    if !out.is_empty() {
                        out.push('\n');
                    }
                    out.push('[');
                    out.push_str(&toml_path(prefix));
                    out.push_str("]\n");
                }
                has_scalars = true;
                out.push_str(&toml_key(k));
                out.push_str(" = ");
                out.push_str(&toml_value(v_unwrapped)?);
                out.push('\n');
            }
        }
    }

    if !prefix.is_empty() && !has_scalars && subtables.is_empty() && array_tables.is_empty() {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push('[');
        out.push_str(&toml_path(prefix));
        out.push_str("]\n");
    }

    // Pass 2: subtables
    for (k, sub) in subtables {
        let mut next = prefix.to_vec();
        next.push(k.clone());
        write_toml_table(&next, sub, out)?;
    }

    // Pass 3: array of tables `[[...]]`
    for (k, items) in array_tables {
        let mut next = prefix.to_vec();
        next.push(k.clone());
        let hdr = toml_path(&next);
        for item in items {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str("[[");
            out.push_str(&hdr);
            out.push_str("]]\n");
            if let Value::Record(m) | Value::Struct { fields: m, .. } = unwrap_simple_newtype(item) {
                for (fk, fv) in m {
                    let fv = unwrap_simple_newtype(fv);
                    if matches!(fv, Value::Null) {
                        continue;
                    }
                    out.push_str(&toml_key(fk));
                    out.push_str(" = ");
                    out.push_str(&toml_value(fv)?);
                    out.push('\n');
                }
            }
        }
    }
    Ok(())
}

fn toml_value(val: &Value) -> Result<String> {
    Ok(match unwrap_simple_newtype(val) {
        Value::Int(n) => n.to_string(),
        Value::Float(f) => {
            let s = f.to_string();
            if !s.contains('.') && !s.contains('e') && !s.contains('E') {
                format!("{}.0", s)
            } else {
                s
            }
        }
        Value::Bool(b) => if *b { "true" } else { "false" }.into(),
        Value::Str(s) => serde_json::to_string(s).unwrap_or_else(|_| format!("\"{}\"", s)),
        Value::EnumVariant {
            variant, payload, ..
        } => match payload {
            None => serde_json::to_string(variant).unwrap_or_else(|_| format!("\"{}\"", variant)),
            Some(inner) => format!("{{ {} = {} }}", toml_key(variant), toml_value(inner)?),
        },
        Value::List(xs) => {
            let mut parts = Vec::with_capacity(xs.len());
            for x in xs {
                parts.push(toml_value(x)?);
            }
            format!("[{}]", parts.join(", "))
        }
        Value::Record(map) | Value::Struct { fields: map, .. } => {
            let mut parts = Vec::with_capacity(map.len());
            for (k, v) in map {
                if matches!(unwrap_simple_newtype(v), Value::Null) {
                    continue;
                }
                parts.push(format!("{} = {}", toml_key(k), toml_value(v)?));
            }
            format!("{{ {} }}", parts.join(", "))
        }
        Value::Null => "null".into(),
        other => {
            return Err(Diagnostic::new(
                ErrorKind::Emit,
                format!("cannot serialize {} to TOML", other.type_name()),
                None,
            ));
        }
    })
}

fn toml_key(k: &str) -> String {
    if !k.is_empty()
        && k.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        k.to_string()
    } else {
        serde_json::to_string(k).unwrap_or_else(|_| format!("\"{}\"", k))
    }
}

fn toml_path(segs: &[String]) -> String {
    segs.iter()
        .map(|s| toml_key(s))
        .collect::<Vec<_>>()
        .join(".")
}

// ---- Caddyfile ----

fn emit_caddy(val: &Value) -> Result<String> {
    let map = match val {
        Value::Record(m) | Value::Struct { fields: m, .. } => m,
        other => {
            return Err(Diagnostic::new(
                ErrorKind::Emit,
                format!("Caddyfile root must be a record/struct, got {}", other.type_name()),
                None,
            ));
        }
    };
    let mut out = String::new();

    // Optional global options block `{ ... }`
    if let Some(Value::Record(global) | Value::Struct { fields: global, .. }) =
        map.get("global").map(unwrap_simple_newtype)
    {
        out.push_str("{\n");
        write_caddy_directives(global, 1, &mut out)?;
        out.push_str("}\n\n");
    }

    // Sites block: either under `sites` map or top-level keys (excluding `global`)
    if let Some(Value::Record(sites) | Value::Struct { fields: sites, .. }) =
        map.get("sites").map(unwrap_simple_newtype)
    {
        for (addr, cfg) in sites {
            write_caddy_site(addr, cfg, &mut out)?;
        }
    } else {
        for (k, v) in map {
            if k == "global" {
                continue;
            }
            write_caddy_site(k, v, &mut out)?;
        }
    }
    Ok(out)
}

fn write_caddy_site(addr: &str, cfg: &Value, out: &mut String) -> Result<()> {
    let Some(map) = record_like(cfg) else {
        return Err(Diagnostic::new(
            ErrorKind::Emit,
            format!("Caddy site `{}` must be a record/struct", addr),
            None,
        ));
    };
    out.push_str(addr);
    out.push_str(" {\n");
    write_caddy_directives(map, 1, out)?;
    out.push_str("}\n\n");
    Ok(())
}

fn write_caddy_directives(
    map: &BTreeMap<String, Value>,
    depth: usize,
    out: &mut String,
) -> Result<()> {
    let pad = "    ".repeat(depth);
    for (k, v) in map {
        let v = unwrap_simple_newtype(v);
        match v {
            Value::Null | Value::Bool(false) => {}
            Value::Bool(true) => out.push_str(&format!("{}{}\n", pad, k)),
            Value::Int(n) => out.push_str(&format!("{}{} {}\n", pad, k, n)),
            Value::Float(f) => out.push_str(&format!("{}{} {}\n", pad, k, f)),
            Value::Str(s) => out.push_str(&format!("{}{} {}\n", pad, k, caddy_arg(s))),
            Value::EnumVariant { variant, payload: None, .. } => {
                out.push_str(&format!("{}{} {}\n", pad, k, variant));
            }
            Value::List(xs) => {
                // If list of scalars, emit space-separated args on one directive line;
                // if list of records, emit repeated directive blocks.
                if xs.iter().all(|x| record_like(x).is_none()) {
                    let args: Vec<String> = xs
                        .iter()
                        .map(|x| scalar_to_caddy_arg(unwrap_simple_newtype(x)))
                        .collect();
                    out.push_str(&format!("{}{} {}\n", pad, k, args.join(" ")));
                } else {
                    for item in xs {
                        if let Some(sub) = record_like(item) {
                            out.push_str(&format!("{}{} {{\n", pad, k));
                            write_caddy_directives(sub, depth + 1, out)?;
                            out.push_str(&format!("{}}}\n", pad));
                        }
                    }
                }
            }
            Value::Record(sub) | Value::Struct { fields: sub, .. } => {
                // Special case: `handle` / `route` map of path -> directives
                if matches!(k.as_str(), "handle" | "handle_path" | "route")
                    && sub.values().all(|sv| record_like(sv).is_some())
                {
                    for (matcher, body) in sub {
                        out.push_str(&format!("{}{} {} {{\n", pad, k, matcher));
                        if let Some(body_map) = record_like(body) {
                            write_caddy_directives(body_map, depth + 1, out)?;
                        }
                        out.push_str(&format!("{}}}\n", pad));
                    }
                } else {
                    out.push_str(&format!("{}{} {{\n", pad, k));
                    write_caddy_directives(sub, depth + 1, out)?;
                    out.push_str(&format!("{}}}\n", pad));
                }
            }
            other => {
                return Err(Diagnostic::new(
                    ErrorKind::Emit,
                    format!("cannot emit {} in Caddyfile", other.type_name()),
                    None,
                ));
            }
        }
    }
    Ok(())
}

fn caddy_arg(s: &str) -> String {
    if s.is_empty() || s.contains([' ', '\t', '"', '{', '}']) {
        serde_json::to_string(s).unwrap_or_else(|_| format!("\"{}\"", s))
    } else {
        s.to_string()
    }
}

fn scalar_to_caddy_arg(v: &Value) -> String {
    match v {
        Value::Str(s) => caddy_arg(s),
        Value::Int(n) => n.to_string(),
        Value::Float(f) => f.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::EnumVariant { variant, .. } => variant.clone(),
        _ => String::new(),
    }
}

// ---- nginx.conf ----

fn emit_nginx(val: &Value) -> Result<String> {
    let Some(map) = record_like(val) else {
        return Err(Diagnostic::new(
            ErrorKind::Emit,
            format!("nginx root must be a record/struct, got {}", val.type_name()),
            None,
        ));
    };
    let mut out = String::new();
    write_nginx_directives(map, 0, &mut out)?;
    Ok(out)
}

fn write_nginx_directives(
    map: &BTreeMap<String, Value>,
    depth: usize,
    out: &mut String,
) -> Result<()> {
    let pad = "    ".repeat(depth);
    for (k, v) in map {
        let v = unwrap_simple_newtype(v);
        match v {
            Value::Null => {}
            Value::Bool(b) => {
                out.push_str(&format!("{}{} {};\n", pad, k, if *b { "on" } else { "off" }));
            }
            Value::Int(n) => out.push_str(&format!("{}{} {};\n", pad, k, n)),
            Value::Float(f) => out.push_str(&format!("{}{} {};\n", pad, k, f)),
            Value::Str(s) => out.push_str(&format!("{}{} {};\n", pad, k, nginx_arg(s))),
            Value::EnumVariant { variant, payload: None, .. } => {
                out.push_str(&format!("{}{} {};\n", pad, k, variant));
            }
            Value::List(xs) => {
                // `servers` -> repeated `server { ... }` blocks; `upstreams` -> `upstream <name> { ... }`
                if xs.iter().all(|x| record_like(x).is_some()) {
                    let block_name = match k.as_str() {
                        "servers" => "server",
                        "locations" => "location",
                        other => other,
                    };
                    for item in xs {
                        if let Some(sub) = record_like(item) {
                            out.push_str(&format!("{}{} {{\n", pad, block_name));
                            write_nginx_directives(sub, depth + 1, out)?;
                            out.push_str(&format!("{}}}\n", pad));
                        }
                    }
                } else {
                    let args: Vec<String> = xs
                        .iter()
                        .map(|x| match unwrap_simple_newtype(x) {
                            Value::Str(s) => nginx_arg(s),
                            Value::Int(n) => n.to_string(),
                            Value::Float(f) => f.to_string(),
                            Value::Bool(b) => if *b { "on" } else { "off" }.into(),
                            Value::EnumVariant { variant, .. } => variant.clone(),
                            _ => String::new(),
                        })
                        .collect();
                    out.push_str(&format!("{}{} {};\n", pad, k, args.join(" ")));
                }
            }
            Value::Record(sub) | Value::Struct { fields: sub, .. } => {
                // Named sub-blocks like `locations = { "/" = { ... }, "/api" = { ... } }` or `upstreams = { app = { ... } }`
                if matches!(k.as_str(), "locations" | "upstreams")
                    && sub.values().all(|sv| record_like(sv).is_some())
                {
                    let block_kw = if k == "locations" { "location" } else { "upstream" };
                    for (label, body) in sub {
                        out.push_str(&format!("{}{} {} {{\n", pad, block_kw, label));
                        if let Some(body_map) = record_like(body) {
                            write_nginx_directives(body_map, depth + 1, out)?;
                        }
                        out.push_str(&format!("{}}}\n", pad));
                    }
                } else {
                    out.push_str(&format!("{}{} {{\n", pad, k));
                    write_nginx_directives(sub, depth + 1, out)?;
                    out.push_str(&format!("{}}}\n", pad));
                }
            }
            other => {
                return Err(Diagnostic::new(
                    ErrorKind::Emit,
                    format!("cannot emit {} in nginx config", other.type_name()),
                    None,
                ));
            }
        }
    }
    Ok(())
}

fn nginx_arg(s: &str) -> String {
    if s.is_empty() || s.contains([';', '{', '}']) {
        serde_json::to_string(s).unwrap_or_else(|_| format!("\"{}\"", s))
    } else {
        s.to_string()
    }
}

// ---- Puppet manifest (.pp) ----
// Supports:
//   - `[node."web01.example.com"]` or `[class.nginx]` blocks containing Puppet resources
//   - Direct top-level resource type maps: `package = { nginx = { ensure = "installed" } }`
//     emitting:
//       package { 'nginx':
//         ensure => 'installed',
//       }

fn emit_puppet(val: &Value) -> Result<String> {
    let Some(map) = record_like(val) else {
        return Err(Diagnostic::new(
            ErrorKind::Emit,
            format!("Puppet manifest root must be a record/struct, got {}", val.type_name()),
            None,
        ));
    };
    let mut out = String::new();

    for (k, v) in map {
        let v = unwrap_simple_newtype(v);
        if k == "node" || k == "class" {
            if let Some(named_blocks) = record_like(v) {
                for (label, body) in named_blocks {
                    let header = if k == "node" {
                        format!("node {} {{\n", puppet_single_quote(label))
                    } else {
                        format!("class {} {{\n", label)
                    };
                    out.push_str(&header);
                    if let Some(res_map) = record_like(body) {
                        write_puppet_body(res_map, 1, &mut out)?;
                    }
                    out.push_str("}\n\n");
                }
            }
        } else if let Some(titles) = record_like(v) {
            write_puppet_resource_type(k, titles, 0, &mut out)?;
        } else {
            out.push_str(&format!("${} = {}\n", k, puppet_value(v, 0)?));
        }
    }
    Ok(out)
}

fn write_puppet_body(
    map: &BTreeMap<String, Value>,
    depth: usize,
    out: &mut String,
) -> Result<()> {
    let pad = "  ".repeat(depth);
    for (k, v) in map {
        let v = unwrap_simple_newtype(v);
        if k == "include" {
            match v {
                Value::Str(s) => out.push_str(&format!("{}include {}\n", pad, s)),
                Value::List(xs) => {
                    for x in xs {
                        if let Value::Str(s) = unwrap_simple_newtype(x) {
                            out.push_str(&format!("{}include {}\n", pad, s));
                        }
                    }
                }
                _ => {}
            }
        } else if let Some(titles) = record_like(v) {
            // Check if all values inside are resource attribute records (e.g. `package = { nginx = { ensure = ... } }`)
            if !titles.is_empty() && titles.values().all(|tv| record_like(tv).is_some()) {
                write_puppet_resource_type(k, titles, depth, out)?;
            } else {
                out.push_str(&format!("{}${} = {}\n", pad, k, puppet_value(v, depth)?));
            }
        } else {
            out.push_str(&format!("{}${} = {}\n", pad, k, puppet_value(v, depth)?));
        }
    }
    Ok(())
}

fn write_puppet_resource_type(
    res_type: &str,
    titles: &BTreeMap<String, Value>,
    depth: usize,
    out: &mut String,
) -> Result<()> {
    let pad = "  ".repeat(depth);
    let attr_pad = "  ".repeat(depth + 1);
    for (title, attrs_val) in titles {
        let Some(attrs) = record_like(attrs_val) else {
            return Err(Diagnostic::new(
                ErrorKind::Emit,
                format!("Puppet resource `{}[{}]` must be a record of attributes", res_type, title),
                None,
            ));
        };
        out.push_str(&format!("{}{} {{ {}:\n", pad, res_type, puppet_single_quote(title)));
        let max_key = attrs.keys().map(|k| k.len()).max().unwrap_or(0);
        for (ak, av) in attrs {
            let av = unwrap_simple_newtype(av);
            if matches!(av, Value::Null) {
                continue;
            }
            let align = " ".repeat(max_key.saturating_sub(ak.len()));
            out.push_str(&format!(
                "{}{}{} => {},\n",
                attr_pad,
                ak,
                align,
                puppet_value(av, depth + 1)?
            ));
        }
        out.push_str(&format!("{}}}\n", pad));
    }
    Ok(())
}

fn puppet_value(val: &Value, depth: usize) -> Result<String> {
    Ok(match unwrap_simple_newtype(val) {
        Value::Int(n) => n.to_string(),
        Value::Float(f) => f.to_string(),
        Value::Bool(b) => if *b { "true" } else { "false" }.into(),
        Value::Null => "undef".into(),
        Value::Str(s) => puppet_single_quote(s),
        Value::EnumVariant { variant, payload: None, .. } => puppet_single_quote(variant),
        Value::EnumVariant {
            variant,
            payload: Some(inner),
            ..
        } => format!("{{ {} => {} }}", puppet_single_quote(variant), puppet_value(inner, depth)?),
        Value::List(xs) => {
            let mut parts = Vec::with_capacity(xs.len());
            for x in xs {
                parts.push(puppet_value(x, depth)?);
            }
            format!("[{}]", parts.join(", "))
        }
        Value::Record(map) | Value::Struct { fields: map, .. } => {
            let mut parts = Vec::with_capacity(map.len());
            for (k, v) in map {
                parts.push(format!(
                    "{} => {}",
                    puppet_single_quote(k),
                    puppet_value(v, depth + 1)?
                ));
            }
            format!("{{ {} }}", parts.join(", "))
        }
        other => {
            return Err(Diagnostic::new(
                ErrorKind::Emit,
                format!("cannot serialize {} to Puppet manifest", other.type_name()),
                None,
            ));
        }
    })
}

fn puppet_single_quote(s: &str) -> String {
    if s.contains('\n') {
        serde_json::to_string(s).unwrap_or_else(|_| format!("\"{}\"", s))
    } else {
        format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'"))
    }
}

fn unwrap_simple_newtype(v: &Value) -> &Value {
    let mut cur = v;
    while let Value::Newtype { inner, .. } = cur {
        cur = inner;
    }
    cur
}

fn record_like(v: &Value) -> Option<&BTreeMap<String, Value>> {
    match unwrap_simple_newtype(v) {
        Value::Record(m) | Value::Struct { fields: m, .. } => Some(m),
        _ => None,
    }
}
