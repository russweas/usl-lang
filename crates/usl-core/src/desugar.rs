use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use crate::ast::*;
use crate::parser::Parser;
use crate::span::{Diagnostic, ErrorKind, Result, Span};
use crate::value::ImportResolver;

/// Expand typed TOML sections `[name]: Type`:
/// - If `Type` resolves to a function type (e.g. `(a: Int, b: Int) -> Out` or `NixFlakeOutputs`),
///   desugars into a typed `Item::Field { ty: Some(...), value: Lambda { ... } }`.
/// - If `Type` is a struct, record, or map type (e.g. `[package]: CargoPackage`),
///   desugars into a typed `Item::Field { ty: Some(Type), value: StructInit / Record }` so the
///   typechecker enforces every field type and required field!
/// - For typed array sections `[[bin]]: CargoBin`, keeps the section for array accumulation while
///   inserting a typed StructInit/Record check via `Item::Field` validation in the typechecker.
pub fn desugar_document(
    doc: &Document,
    resolver: Option<&dyn ImportResolver>,
    base_dir: Option<&Path>,
) -> Result<Document> {
    let mut type_aliases: HashMap<String, TypeExpr> = HashMap::new();
    let mut declared_structs: HashSet<String> = HashSet::new();

    for item in &doc.items {
        match item {
            Item::TypeAlias { name, ty, .. } => {
                type_aliases.insert(name.clone(), ty.clone());
            }
            Item::StructDecl { name, .. } => {
                declared_structs.insert(name.clone());
            }
            Item::Import { items, source, .. } => {
                if let Some(res) = resolver {
                    if let Ok(resolved) = res.resolve(source, base_dir) {
                        if let Ok(sub_doc) = Parser::parse_str(&resolved.content) {
                            for sub_item in &sub_doc.items {
                                match sub_item {
                                    Item::TypeAlias { name, ty, .. } => {
                                        for spec in items {
                                            if &spec.name == name {
                                                type_aliases.insert(
                                                    spec.local_name().to_string(),
                                                    ty.clone(),
                                                );
                                            }
                                        }
                                    }
                                    Item::StructDecl { name, .. } => {
                                        for spec in items {
                                            if &spec.name == name {
                                                declared_structs
                                                    .insert(spec.local_name().to_string());
                                            }
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }

    let mut out_items = Vec::new();
    let mut idx = 0;

    while idx < doc.items.len() {
        if let Item::Section {
            path,
            is_array: false,
            ty: Some(sec_ty),
            span: sec_span,
        } = &doc.items[idx]
        {
            let sec_path = path.clone();
            let resolved_ty = resolve_alias(sec_ty, &type_aliases);

            // Collect body items belonging to this typed section (fields, local lets/fns, and nested subsections)
            let mut local_lets: Vec<(String, Option<TypeExpr>, Expr)> = Vec::new();
            let mut body_tree = BodyNode::Record(BTreeMap::new());
            let mut sub_prefix: Vec<String> = Vec::new();
            let mut end_span = *sec_span;

            idx += 1;
            while idx < doc.items.len() {
                match &doc.items[idx] {
                    Item::Section {
                        path: next_path,
                        ty: next_ty,
                        ..
                    } => {
                        if next_ty.is_none()
                            && next_path.len() > sec_path.len()
                            && next_path[..sec_path.len()] == sec_path[..]
                        {
                            sub_prefix = next_path[sec_path.len()..].to_vec();
                            idx += 1;
                            continue;
                        } else {
                            break;
                        }
                    }
                    Item::Let {
                        name,
                        ty,
                        value,
                        span,
                    } => {
                        local_lets.push((name.clone(), ty.clone(), value.clone()));
                        end_span = *span;
                        idx += 1;
                    }
                    Item::FnDecl {
                        name,
                        params,
                        ret_ty,
                        body,
                        span,
                        ..
                    } => {
                        let lam = Expr::new(
                            ExprKind::Lambda {
                                params: params.clone(),
                                ret_ty: ret_ty.clone(),
                                body: Box::new(body.clone()),
                            },
                            *span,
                        );
                        local_lets.push((name.clone(), None, lam));
                        end_span = *span;
                        idx += 1;
                    }
                    Item::Field {
                        path: fpath,
                        value,
                        span,
                        ..
                    } => {
                        let mut full = sub_prefix.clone();
                        full.extend(fpath.iter().cloned());
                        body_tree.insert(&full, value.clone(), *span)?;
                        end_span = *span;
                        idx += 1;
                    }
                    Item::Import { .. }
                    | Item::Newtype { .. }
                    | Item::TypeAlias { .. }
                    | Item::StructDecl { .. }
                    | Item::EnumDecl { .. } => {
                        break;
                    }
                }
            }

            let full_span = sec_span.merge(end_span);
            let (field_ty, field_expr) = match resolved_ty {
                TypeExpr::Fn {
                    params: sig_params,
                    ret: ret_ty,
                    ..
                } => {
                    let lambda_params = fn_type_params_to_params(&sig_params, *sec_span)?;
                    let record_expr = wrap_struct_if_named(
                        &ret_ty,
                        body_tree.into_expr(end_span),
                        &declared_structs,
                    );
                    let body_expr = wrap_local_lets(local_lets, record_expr, full_span);
                    let lambda_expr = Expr::new(
                        ExprKind::Lambda {
                            params: lambda_params,
                            ret_ty: *ret_ty,
                            body: Box::new(body_expr),
                        },
                        full_span,
                    );
                    (None, lambda_expr)
                }
                _ => {
                    // Non-function typed section: `[package]: CargoPackage` or `[deps]: Map<String, String>`
                    let record_expr = wrap_struct_if_named(
                        sec_ty,
                        body_tree.into_expr(end_span),
                        &declared_structs,
                    );
                    let value_expr = wrap_local_lets(local_lets, record_expr, full_span);
                    (Some(sec_ty.clone()), value_expr)
                }
            };

            if sec_path.len() > 1 {
                let (last, prefix) = sec_path.split_last().unwrap();
                out_items.push(Item::Section {
                    path: prefix.to_vec(),
                    is_array: false,
                    ty: None,
                    span: *sec_span,
                });
                out_items.push(Item::Field {
                    path: vec![last.clone()],
                    ty: field_ty,
                    value: field_expr,
                    span: full_span,
                });
            } else {
                out_items.push(Item::Section {
                    path: Vec::new(),
                    is_array: false,
                    ty: None,
                    span: *sec_span,
                });
                out_items.push(Item::Field {
                    path: sec_path,
                    ty: field_ty,
                    value: field_expr,
                    span: full_span,
                });
            }
            continue;
        }

        out_items.push(doc.items[idx].clone());
        idx += 1;
    }

    Ok(Document {
        tags: doc.tags.clone(),
        items: out_items,
    })
}

fn wrap_local_lets(
    local_lets: Vec<(String, Option<TypeExpr>, Expr)>,
    body: Expr,
    span: Span,
) -> Expr {
    if local_lets.is_empty() {
        body
    } else {
        Expr::new(
            ExprKind::LetIn {
                bindings: local_lets,
                body: Box::new(body),
            },
            span,
        )
    }
}

fn wrap_struct_if_named(
    target_ty: &TypeExpr,
    expr: Expr,
    declared_structs: &HashSet<String>,
) -> Expr {
    match (target_ty, expr) {
        (
            TypeExpr::Named { name, .. },
            Expr {
                kind: ExprKind::Record(fields),
                span,
            },
        ) if declared_structs.contains(name) => Expr::new(
            ExprKind::StructInit {
                name: name.clone(),
                fields,
            },
            span,
        ),
        (_, expr) => expr,
    }
}

fn resolve_alias(sig: &TypeExpr, aliases: &HashMap<String, TypeExpr>) -> TypeExpr {
    let mut current = sig.clone();
    for _ in 0..8 {
        if let TypeExpr::Named { name, .. } = &current {
            if let Some(target) = aliases.get(name) {
                current = target.clone();
                continue;
            }
        }
        break;
    }
    current
}

fn fn_type_params_to_params(params: &[FnTypeParam], span: Span) -> Result<Vec<Param>> {
    let mut out = Vec::with_capacity(params.len());
    for p in params {
        match p {
            FnTypeParam::Named { name, ty } => out.push(Param::Ident {
                name: name.clone(),
                ty: ty.clone(),
                span,
            }),
            FnTypeParam::Record(fields) => out.push(Param::Record {
                fields: fields.clone(),
                span,
            }),
            FnTypeParam::Unnamed(_) => {
                return Err(Diagnostic::new(
                    ErrorKind::Type,
                    "function section parameters must be named (e.g. `(in1: Int, in2: Int) -> Output` or `({ self: Any, nixpkgs: Any }) -> Any`)",
                    Some(span),
                ));
            }
        }
    }
    Ok(out)
}

enum BodyNode {
    Record(BTreeMap<String, BodyNode>),
    Leaf(Expr),
}

impl BodyNode {
    fn insert(&mut self, path: &[String], expr: Expr, span: Span) -> Result<()> {
        let (last, prefix) = path.split_last().ok_or_else(|| {
            Diagnostic::new(
                ErrorKind::Parse,
                "empty field path in typed section",
                Some(span),
            )
        })?;
        let mut cur = self;
        for seg in prefix {
            let BodyNode::Record(map) = cur else {
                return Err(Diagnostic::new(
                    ErrorKind::Parse,
                    format!("conflicting field `{}` in typed section", seg),
                    Some(span),
                ));
            };
            cur = map
                .entry(seg.clone())
                .or_insert_with(|| BodyNode::Record(BTreeMap::new()));
        }
        let BodyNode::Record(map) = cur else {
            return Err(Diagnostic::new(
                ErrorKind::Parse,
                format!("conflicting field `{}` in typed section", last),
                Some(span),
            ));
        };
        map.insert(last.clone(), BodyNode::Leaf(expr));
        Ok(())
    }

    fn into_expr(self, span: Span) -> Expr {
        match self {
            BodyNode::Leaf(e) => e,
            BodyNode::Record(map) => {
                let fields = map
                    .into_iter()
                    .map(|(k, v)| (k, v.into_expr(span)))
                    .collect();
                Expr::new(ExprKind::Record(fields), span)
            }
        }
    }
}
