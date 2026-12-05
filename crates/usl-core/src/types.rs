use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::path::Path;

use crate::ast::*;
use crate::parser::Parser;
use crate::span::{Diagnostic, ErrorKind, Result};
use crate::value::ImportResolver;
/// Strong static type representation for USL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Type {
    Int,
    Float,
    String,
    Bool,
    Null,
    Any,
    List(Box<Type>),
    /// Open or closed record type (fields -> (Type, optional))
    Record(BTreeMap<String, (Type, bool)>),
    /// Homogeneous map `Map<String, V>`
    Map(Box<Type>),
    /// Nominal newtype: `Path(String)` or user-defined `newtype Port = Int`
    Newtype {
        name: String,
        inner: Box<Type>,
    },
    /// Nominal struct type
    Struct {
        name: String,
        fields: BTreeMap<String, (Type, bool)>,
    },
    /// Nominal enum type
    Enum {
        name: String,
    },
    Optional(Box<Type>),
    Union(Vec<Type>),
    Fn {
        params: Vec<Type>,
        ret: Box<Type>,
    },
}

impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Type::Int => write!(f, "Int"),
            Type::Float => write!(f, "Float"),
            Type::String => write!(f, "String"),
            Type::Bool => write!(f, "Bool"),
            Type::Null => write!(f, "Null"),
            Type::Any => write!(f, "Any"),
            Type::List(t) => write!(f, "[{}]", t),
            Type::Map(v) => write!(f, "Map<String, {}>", v),
            Type::Record(fields) => {
                write!(f, "{{ ")?;
                for (i, (k, (t, opt))) in fields.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    if *opt {
                        write!(f, "{}?: {}", k, t)?;
                    } else {
                        write!(f, "{}: {}", k, t)?;
                    }
                }
                write!(f, " }}")
            }
            Type::Struct { name, .. } => write!(f, "{}", name),
            Type::Enum { name } => write!(f, "{}", name),
            Type::Newtype { name, .. } => write!(f, "{}", name),
            Type::Optional(t) => write!(f, "{}?", t),
            Type::Union(vs) => {
                for (i, v) in vs.iter().enumerate() {
                    if i > 0 {
                        write!(f, " | ")?;
                    }
                    write!(f, "{}", v)?;
                }
                Ok(())
            }
            Type::Fn { params, ret } => {
                write!(f, "(")?;
                for (i, p) in params.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{}", p)?;
                }
                write!(f, ") -> {}", ret)
            }
        }
    }
}

impl Type {
    /// Returns true if a value of type `self` is assignable to `expected`.
    pub fn is_assignable_to(&self, expected: &Type) -> bool {
        if self == expected || matches!(expected, Type::Any) || matches!(self, Type::Any) {
            return true;
        }
        match (self, expected) {
            (Type::Int, Type::Float) => true,
            (Type::Null, Type::Optional(_)) => true,
            (Type::Optional(a), Type::Optional(b)) => a.is_assignable_to(b),
            (inner, Type::Optional(exp_inner)) => inner.is_assignable_to(exp_inner),
            (t, Type::Union(variants)) => variants.iter().any(|v| t.is_assignable_to(v)),
            (Type::Union(variants), target) => variants.iter().all(|v| v.is_assignable_to(target)),
            (Type::List(a), Type::List(b)) => a.is_assignable_to(b),
            (Type::Map(a), Type::Map(b)) => a.is_assignable_to(b),
            (Type::Record(fields), Type::Map(val_ty)) => {
                fields.values().all(|(t, _)| t.is_assignable_to(val_ty))
            }
            (Type::Record(actual), Type::Record(expected)) => {
                for (k, (exp_ty, optional)) in expected {
                    match actual.get(k) {
                        Some((act_ty, _)) => {
                            if !act_ty.is_assignable_to(exp_ty) {
                                return false;
                            }
                        }
                        None => {
                            if !*optional && !matches!(exp_ty, Type::Optional(_)) {
                                return false;
                            }
                        }
                    }
                }
                true
            }
            // Nominal newtypes NEVER implicitly coerce to/from their underlying type!
            (
                Type::Newtype {
                    name: n1,
                    inner: i1,
                },
                Type::Newtype {
                    name: n2,
                    inner: i2,
                },
            ) => n1 == n2 && i1.is_assignable_to(i2),
            (Type::Struct { name: n1, .. }, Type::Struct { name: n2, .. }) => n1 == n2,
            (Type::Record(actual), Type::Struct { fields: expected, .. }) => {
                for (k, (exp_ty, optional)) in expected {
                    match actual.get(k) {
                        Some((act_ty, _)) => {
                            if !act_ty.is_assignable_to(exp_ty) {
                                return false;
                            }
                        }
                        None => {
                            if !*optional && !matches!(exp_ty, Type::Optional(_)) {
                                return false;
                            }
                        }
                    }
                }
                true
            }
            (Type::Enum { name: n1 }, Type::Enum { name: n2 }) => n1 == n2,
            (
                Type::Fn {
                    params: p1,
                    ret: r1,
                },
                Type::Fn {
                    params: p2,
                    ret: r2,
                },
            ) => {
                p1.len() == p2.len()
                    && p1.iter().zip(p2).all(|(a, b)| b.is_assignable_to(a))
                    && r1.is_assignable_to(r2)
            }
            _ => false,
        }
    }
}

#[derive(Debug, Clone)]
enum EnumVariantType {
    Unit,
    Tuple(Vec<Type>),
    Struct(BTreeMap<String, (Type, bool)>),
}

pub struct TypeChecker {
    env: Vec<HashMap<String, Type>>,
    aliases: HashMap<String, Type>,
    newtypes: HashMap<String, Type>,
    structs: HashMap<String, BTreeMap<String, (Type, bool)>>,
    enums: HashMap<String, HashMap<String, EnumVariantType>>,
    type_params: HashSet<String>,
    std_exports: HashMap<String, Type>,
}

impl Default for TypeChecker {
    fn default() -> Self {
        Self::new()
    }
}

impl TypeChecker {
    pub fn new() -> Self {
        let mut tc = Self {
            env: vec![HashMap::new()],
            aliases: HashMap::new(),
            newtypes: HashMap::new(),
            structs: HashMap::new(),
            enums: HashMap::new(),
            type_params: HashSet::new(),
            std_exports: HashMap::new(),
        };
        tc.register_std_exports();
        tc
    }

    fn register_std_exports(&mut self) {
        // Built-in `std` module typing
        let mut env_mod = BTreeMap::new();
        env_mod.insert(
            "get".into(),
            (
                Type::Fn {
                    params: vec![Type::String],
                    ret: Box::new(Type::Optional(Box::new(Type::String))),
                },
                false,
            ),
        );
        env_mod.insert(
            "require".into(),
            (
                Type::Fn {
                    params: vec![Type::String],
                    ret: Box::new(Type::String),
                },
                false,
            ),
        );

        let mut str_mod = BTreeMap::new();
        str_mod.insert(
            "from_int".into(),
            (
                Type::Fn {
                    params: vec![Type::Int],
                    ret: Box::new(Type::String),
                },
                false,
            ),
        );
        str_mod.insert(
            "len".into(),
            (
                Type::Fn {
                    params: vec![Type::String],
                    ret: Box::new(Type::Int),
                },
                false,
            ),
        );
        str_mod.insert(
            "upper".into(),
            (
                Type::Fn {
                    params: vec![Type::String],
                    ret: Box::new(Type::String),
                },
                false,
            ),
        );
        str_mod.insert(
            "lower".into(),
            (
                Type::Fn {
                    params: vec![Type::String],
                    ret: Box::new(Type::String),
                },
                false,
            ),
        );
        str_mod.insert(
            "trim".into(),
            (
                Type::Fn {
                    params: vec![Type::String],
                    ret: Box::new(Type::String),
                },
                false,
            ),
        );
        str_mod.insert(
            "join".into(),
            (
                Type::Fn {
                    params: vec![Type::String, Type::List(Box::new(Type::String))],
                    ret: Box::new(Type::String),
                },
                false,
            ),
        );
        str_mod.insert(
            "split".into(),
            (
                Type::Fn {
                    params: vec![Type::String, Type::String],
                    ret: Box::new(Type::List(Box::new(Type::String))),
                },
                false,
            ),
        );
        str_mod.insert(
            "replace".into(),
            (
                Type::Fn {
                    params: vec![Type::String, Type::String, Type::String],
                    ret: Box::new(Type::String),
                },
                false,
            ),
        );
        str_mod.insert(
            "contains".into(),
            (
                Type::Fn {
                    params: vec![Type::String, Type::String],
                    ret: Box::new(Type::Bool),
                },
                false,
            ),
        );

        let mut list_mod = BTreeMap::new();
        list_mod.insert(
            "len".into(),
            (
                Type::Fn {
                    params: vec![Type::List(Box::new(Type::Any))],
                    ret: Box::new(Type::Int),
                },
                false,
            ),
        );
        list_mod.insert(
            "map".into(),
            (
                Type::Fn {
                    params: vec![
                        Type::Fn {
                            params: vec![Type::Any],
                            ret: Box::new(Type::Any),
                        },
                        Type::List(Box::new(Type::Any)),
                    ],
                    ret: Box::new(Type::List(Box::new(Type::Any))),
                },
                false,
            ),
        );
        list_mod.insert(
            "filter".into(),
            (
                Type::Fn {
                    params: vec![
                        Type::Fn {
                            params: vec![Type::Any],
                            ret: Box::new(Type::Bool),
                        },
                        Type::List(Box::new(Type::Any)),
                    ],
                    ret: Box::new(Type::List(Box::new(Type::Any))),
                },
                false,
            ),
        );
        list_mod.insert(
            "fold".into(),
            (
                Type::Fn {
                    params: vec![
                        Type::Any,
                        Type::Fn {
                            params: vec![Type::Any, Type::Any],
                            ret: Box::new(Type::Any),
                        },
                        Type::List(Box::new(Type::Any)),
                    ],
                    ret: Box::new(Type::Any),
                },
                false,
            ),
        );
        list_mod.insert(
            "range".into(),
            (
                Type::Fn {
                    params: vec![Type::Int, Type::Int],
                    ret: Box::new(Type::List(Box::new(Type::Int))),
                },
                false,
            ),
        );
        list_mod.insert(
            "concat".into(),
            (
                Type::Fn {
                    params: vec![Type::List(Box::new(Type::List(Box::new(Type::Any))))],
                    ret: Box::new(Type::List(Box::new(Type::Any))),
                },
                false,
            ),
        );

        let mut record_mod = BTreeMap::new();
        record_mod.insert(
            "keys".into(),
            (
                Type::Fn {
                    params: vec![Type::Any],
                    ret: Box::new(Type::List(Box::new(Type::String))),
                },
                false,
            ),
        );
        record_mod.insert(
            "has".into(),
            (
                Type::Fn {
                    params: vec![Type::Any, Type::String],
                    ret: Box::new(Type::Bool),
                },
                false,
            ),
        );
        record_mod.insert(
            "from_entries".into(),
            (
                Type::Fn {
                    params: vec![Type::List(Box::new(Type::Any))],
                    ret: Box::new(Type::Any),
                },
                false,
            ),
        );

        let mut sys_mod = BTreeMap::new();
        for fname in ["hostname", "os", "arch", "user", "cwd"] {
            sys_mod.insert(
                fname.into(),
                (
                    Type::Fn {
                        params: vec![],
                        ret: Box::new(Type::String),
                    },
                    false,
                ),
            );
        }

        let mut types_mod = BTreeMap::new();
        for prim in ["Int", "Float", "String", "Bool", "Null", "Any", "Fn", "Path", "Record"] {
            types_mod.insert(prim.into(), (Type::Any, false));
        }
        for ctor in ["List", "Map", "Optional"] {
            types_mod.insert(
                ctor.into(),
                (
                    Type::Fn {
                        params: vec![Type::Any],
                        ret: Box::new(Type::Any),
                    },
                    false,
                ),
            );
        }

        self.std_exports.insert("Env".into(), Type::Record(env_mod));
        self.std_exports.insert("Sys".into(), Type::Record(sys_mod));
        self.std_exports.insert("str".into(), Type::Record(str_mod));
        self.std_exports.insert("list".into(), Type::Record(list_mod));
        self.std_exports.insert("record".into(), Type::Record(record_mod));
        self.std_exports.insert("types".into(), Type::Record(types_mod));
    }

    pub fn register_newtype(&mut self, name: &str, inner: Type) {
        let nt = Type::Newtype {
            name: name.to_string(),
            inner: Box::new(inner.clone()),
        };
        self.newtypes.insert(name.to_string(), inner.clone());
        // Constructor function: `Name(inner) -> Name`
        self.define(
            name,
            Type::Fn {
                params: vec![inner],
                ret: Box::new(nt),
            },
        );
    }

    fn push_scope(&mut self) {
        self.env.push(HashMap::new());
    }

    fn pop_scope(&mut self) {
        self.env.pop();
    }

    fn define(&mut self, name: &str, ty: Type) {
        if let Some(scope) = self.env.last_mut() {
            scope.insert(name.to_string(), ty);
        }
    }

    fn lookup(&self, name: &str) -> Option<Type> {
        for scope in self.env.iter().rev() {
            if let Some(t) = scope.get(name) {
                return Some(t.clone());
            }
        }
        None
    }

    pub fn resolve_type_expr(&self, expr: &TypeExpr) -> Result<Type> {
        match expr {
            TypeExpr::Named { name, args, span } => match name.as_str() {
                "Int" => Ok(Type::Int),
                "Float" => Ok(Type::Float),
                "String" => Ok(Type::String),
                "Bool" => Ok(Type::Bool),
                "Null" => Ok(Type::Null),
                "Any" => Ok(Type::Any),
                "List" => {
                    let elem = if let Some(a) = args.first() {
                        self.resolve_type_expr(a)?
                    } else {
                        Type::Any
                    };
                    Ok(Type::List(Box::new(elem)))
                }
                "Map" => {
                    let val = if args.len() == 2 {
                        self.resolve_type_expr(&args[1])?
                    } else if let Some(a) = args.first() {
                        self.resolve_type_expr(a)?
                    } else {
                        Type::Any
                    };
                    Ok(Type::Map(Box::new(val)))
                }
                "Record" => Ok(Type::Map(Box::new(Type::Any))),
                other => {
                    if self.type_params.contains(other) {
                        Ok(Type::Any)
                    } else if let Some(inner) = self.newtypes.get(other) {
                        Ok(Type::Newtype {
                            name: other.to_string(),
                            inner: Box::new(inner.clone()),
                        })
                    } else if let Some(fields) = self.structs.get(other) {
                        Ok(Type::Struct {
                            name: other.to_string(),
                            fields: fields.clone(),
                        })
                    } else if self.enums.contains_key(other) {
                        Ok(Type::Enum {
                            name: other.to_string(),
                        })
                    } else if let Some(alias) = self.aliases.get(other) {
                        Ok(alias.clone())
                    } else {
                        Err(Diagnostic::new(
                            ErrorKind::Type,
                            format!("unknown type `{}`", other),
                            Some(*span),
                        ))
                    }
                }
            },
            TypeExpr::Optional { inner, .. } => {
                Ok(Type::Optional(Box::new(self.resolve_type_expr(inner)?)))
            }
            TypeExpr::List { elem, .. } => Ok(Type::List(Box::new(self.resolve_type_expr(elem)?))),
            TypeExpr::Record { fields, .. } => {
                let mut map = BTreeMap::new();
                for (k, te, opt) in fields {
                    map.insert(k.clone(), (self.resolve_type_expr(te)?, *opt));
                }
                Ok(Type::Record(map))
            }
            TypeExpr::Fn { params, ret, .. } => {
                let mut p_tys = Vec::with_capacity(params.len());
                for p in params {
                    match p {
                        FnTypeParam::Unnamed(t) | FnTypeParam::Named { ty: t, .. } => {
                            p_tys.push(self.resolve_type_expr(t)?);
                        }
                        FnTypeParam::Record(fields) => {
                            let mut map = BTreeMap::new();
                            for (k, t) in fields {
                                map.insert(k.clone(), (self.resolve_type_expr(t)?, false));
                            }
                            p_tys.push(Type::Record(map));
                        }
                    }
                }
                Ok(Type::Fn {
                    params: p_tys,
                    ret: Box::new(self.resolve_type_expr(ret)?),
                })
            }
            TypeExpr::Union { variants, .. } => {
                let mut vs = Vec::new();
                for v in variants {
                    vs.push(self.resolve_type_expr(v)?);
                }
                Ok(Type::Union(vs))
            }
            TypeExpr::Literal { value, .. } => Ok(match value {
                Literal::Int(_) => Type::Int,
                Literal::Float(_) => Type::Float,
                Literal::Str(_) => Type::String,
                Literal::Bool(_) => Type::Bool,
                Literal::Null => Type::Null,
            }),
        }
    }

    pub fn check_document(&mut self, doc: &Document) -> Result<()> {
        self.check_document_with_resolver(doc, None, None)
    }

    pub fn check_document_with_resolver(
        &mut self,
        doc: &Document,
        resolver: Option<&dyn ImportResolver>,
        base_dir: Option<&Path>,
    ) -> Result<()> {
        // Pass 0: process explicit imports first so imported types & symbols are in scope
        for item in &doc.items {
            if let Item::Import { items, source, .. } = item {
                if source == "std" {
                    for spec in items {
                        if spec.name == "Path" {
                            self.register_newtype(spec.local_name(), Type::String);
                        } else if let Some(ty) = self.std_exports.get(&spec.name).cloned() {
                            self.define(spec.local_name(), ty);
                        } else {
                            return Err(Diagnostic::new(
                                ErrorKind::Import,
                                format!(
                                    "`std` has no export `{}` (available: Env, Sys, Path, types, str, list, record)",
                                    spec.name
                                ),
                                Some(spec.span),
                            ));
                        }
                    }
                } else {
                    let mut imported_loaded = false;
                    if let Some(res) = resolver {
                        if let Ok(resolved) = res.resolve(source, base_dir) {
                            if let Ok(sub_parsed) = Parser::parse_str(&resolved.content) {
                                if let Ok(sub_doc) = crate::desugar::desugar_document(
                                    &sub_parsed,
                                    Some(res),
                                    resolved.base_dir.as_deref(),
                                ) {
                                    let mut sub_tc = TypeChecker::new();
                                    if sub_tc
                                        .check_document_with_resolver(
                                            &sub_doc,
                                            Some(res),
                                            resolved.base_dir.as_deref(),
                                        )
                                        .is_ok()
                                    {
                                        // Register transitive types referenced by imported signatures/aliases
                                        for (k, v) in &sub_tc.structs {
                                            self.structs.entry(k.clone()).or_insert_with(|| v.clone());
                                        }
                                        for (k, v) in &sub_tc.enums {
                                            self.enums.entry(k.clone()).or_insert_with(|| v.clone());
                                        }
                                        for (k, v) in &sub_tc.newtypes {
                                            self.newtypes.entry(k.clone()).or_insert_with(|| v.clone());
                                        }
                                        for (k, v) in &sub_tc.aliases {
                                            self.aliases.entry(k.clone()).or_insert_with(|| v.clone());
                                        }
                                        for spec in items {
                                            let local = spec.local_name();
                                            if let Some(inner) = sub_tc.newtypes.get(&spec.name) {
                                                self.register_newtype(local, inner.clone());
                                            } else if let Some(fields) =
                                                sub_tc.structs.get(&spec.name)
                                            {
                                                self.structs.insert(local.to_string(), fields.clone());
                                                self.define(local, Type::Any);
                                            } else if let Some(vmap) = sub_tc.enums.get(&spec.name)
                                            {
                                                self.enums.insert(local.to_string(), vmap.clone());
                                                self.define(local, Type::Any);
                                            } else if let Some(alias) =
                                                sub_tc.aliases.get(&spec.name)
                                            {
                                                self.aliases
                                                    .insert(local.to_string(), alias.clone());
                                                self.define(local, Type::Any);
                                            } else if let Some(val_ty) = sub_tc.lookup(&spec.name) {
                                                self.define(local, val_ty);
                                            } else {
                                                self.define(local, Type::Any);
                                            }
                                        }
                                        imported_loaded = true;
                                    }
                                }
                            }
                        }
                    }
                    if !imported_loaded {
                        for spec in items {
                            self.define(spec.local_name(), Type::Any);
                            self.aliases
                                .entry(spec.local_name().to_string())
                                .or_insert(Type::Any);
                        }
                    }
                }
            }
        }

        // Pre-register struct and enum names so recursive / out-of-order references resolve cleanly
        for item in &doc.items {
            match item {
                Item::StructDecl { name, .. } => {
                    self.structs.entry(name.clone()).or_default();
                    self.define(name, Type::Any);
                }
                Item::EnumDecl { name, .. } => {
                    self.enums.entry(name.clone()).or_default();
                    self.define(name, Type::Any);
                }
                _ => {}
            }
        }

        for item in &doc.items {
            match item {
                Item::Newtype { name, inner, .. } => {
                    let inner_ty = self.resolve_type_expr(inner)?;
                    self.register_newtype(name, inner_ty);
                }
                Item::StructDecl {
                    name,
                    type_params,
                    fields,
                    ..
                } => {
                    let prev = self.push_type_params(type_params);
                    let mut map = BTreeMap::new();
                    for (fname, fte, opt) in fields {
                        map.insert(fname.clone(), (self.resolve_type_expr(fte)?, *opt));
                    }
                    self.type_params = prev;
                    self.structs.insert(name.clone(), map);
                }
                Item::EnumDecl { name, variants, .. } => {
                    let mut vmap = HashMap::new();
                    for v in variants {
                        let vty = match &v.payload {
                            EnumVariantPayload::Unit => EnumVariantType::Unit,
                            EnumVariantPayload::Tuple(ts) => {
                                let mut resolved = Vec::with_capacity(ts.len());
                                for t in ts {
                                    resolved.push(self.resolve_type_expr(t)?);
                                }
                                EnumVariantType::Tuple(resolved)
                            }
                            EnumVariantPayload::Struct(fs) => {
                                let mut fmap = BTreeMap::new();
                                for (fk, ft) in fs {
                                    fmap.insert(fk.clone(), (self.resolve_type_expr(ft)?, false));
                                }
                                EnumVariantType::Struct(fmap)
                            }
                        };
                        vmap.insert(v.name.clone(), vty);
                    }
                    self.enums.insert(name.clone(), vmap);
                }
                Item::TypeAlias {
                    name,
                    type_params,
                    ty,
                    ..
                } => {
                    let prev = self.push_type_params(type_params);
                    let resolved = self.resolve_type_expr(ty)?;
                    self.type_params = prev;
                    self.aliases.insert(name.clone(), resolved);
                }
                _ => {}
            }
        }

        for item in &doc.items {
            if let Item::FnDecl {
                name,
                type_params,
                params,
                ret_ty,
                ..
            } = item
            {
                let prev = self.push_type_params(type_params);
                let mut p_tys = Vec::with_capacity(params.len());
                for param in params {
                    p_tys.push(self.resolve_param_type(param)?);
                }
                let r_ty = self.resolve_type_expr(ret_ty)?;
                self.type_params = prev;
                self.define(
                    name,
                    Type::Fn {
                        params: p_tys,
                        ret: Box::new(r_ty),
                    },
                );
            }
        }

        // Second pass: check bindings, function bodies, and fields
        for item in &doc.items {
            match item {
                Item::Let {
                    name,
                    ty,
                    value,
                    span,
                } => {
                    // If annotated, pre-bind for recursive let-lambdas
                    let expected = if let Some(te) = ty {
                        let t = self.resolve_type_expr(te)?;
                        self.define(name, t.clone());
                        Some(t)
                    } else {
                        None
                    };
                    let actual = self.check_expr(value)?;
                    if let Some(exp) = expected {
                        if !actual.is_assignable_to(&exp) {
                            return Err(Diagnostic::new(
                                ErrorKind::Type,
                                format!(
                                    "binding `{}` declared as `{}`, but expression has type `{}`",
                                    name, exp, actual
                                ),
                                Some(*span),
                            ));
                        }
                        self.define(name, exp);
                    } else {
                        self.define(name, actual);
                    }
                }
                Item::FnDecl {
                    name,
                    type_params,
                    params,
                    ret_ty,
                    body,
                    span,
                } => {
                    let prev = self.push_type_params(type_params);
                    let expected_ret = self.resolve_type_expr(ret_ty)?;
                    self.push_scope();
                    for param in params {
                        self.bind_param(param)?;
                    }
                    let actual_ret = self.check_expr(body)?;
                    self.pop_scope();
                    self.type_params = prev;
                    if !actual_ret.is_assignable_to(&expected_ret) {
                        return Err(Diagnostic::new(
                            ErrorKind::Type,
                            format!(
                                "function `{}` declared return type `{}`, but body has type `{}`",
                                name, expected_ret, actual_ret
                            ),
                            Some(*span),
                        ));
                    }
                }
                Item::Field {
                    path,
                    ty,
                    value,
                    span,
                } => {
                    let actual = self.check_expr(value)?;
                    if let Some(te) = ty {
                        let exp = self.resolve_type_expr(te)?;
                        if !actual.is_assignable_to(&exp) {
                            return Err(Diagnostic::new(
                                ErrorKind::Type,
                                format!(
                                    "field `{}` declared as `{}`, but value has type `{}`",
                                    path.join("."),
                                    exp,
                                    actual
                                ),
                                Some(*span),
                            ));
                        }
                    }
                }
                Item::Import { .. }
                | Item::Newtype { .. }
                | Item::TypeAlias { .. }
                | Item::StructDecl { .. }
                | Item::EnumDecl { .. }
                | Item::Section { .. } => {}
            }
        }
        Ok(())
    }

    pub fn check_expr(&mut self, expr: &Expr) -> Result<Type> {
        match &expr.kind {
            ExprKind::Literal(lit) => Ok(match lit {
                Literal::Int(_) => Type::Int,
                Literal::Float(_) => Type::Float,
                Literal::Str(_) => Type::String,
                Literal::Bool(_) => Type::Bool,
                Literal::Null => Type::Null,
            }),
            ExprKind::StringInterp(parts) => {
                for part in parts {
                    if let StringPart::Expr(e) = part {
                        self.check_expr(e)?;
                    }
                }
                Ok(Type::String)
            }
            ExprKind::Var(name) => self.lookup(name).ok_or_else(|| {
                Diagnostic::new(
                    ErrorKind::Type,
                    format!("undefined identifier `{}`", name),
                    Some(expr.span),
                )
            }),
            ExprKind::List(items) => {
                if items.is_empty() {
                    return Ok(Type::List(Box::new(Type::Any)));
                }
                let mut elem_ty = self.check_expr(&items[0])?;
                for item in &items[1..] {
                    let t = self.check_expr(item)?;
                    if !t.is_assignable_to(&elem_ty) {
                        if elem_ty.is_assignable_to(&t) {
                            elem_ty = t;
                        } else {
                            elem_ty = Type::Union(vec![elem_ty, t]);
                        }
                    }
                }
                Ok(Type::List(Box::new(elem_ty)))
            }
            ExprKind::Record(fields) => {
                let mut map = BTreeMap::new();
                for (k, v) in fields {
                    let vt = self.check_expr(v)?;
                    map.insert(k.clone(), (vt, false));
                }
                Ok(Type::Record(map))
            }
            ExprKind::StructInit { name, fields } => {
                let Some(expected_fields) = self.structs.get(name).cloned() else {
                    return Err(Diagnostic::new(
                        ErrorKind::Type,
                        format!("unknown struct `{}`", name),
                        Some(expr.span),
                    ));
                };
                let mut provided = BTreeMap::new();
                for (k, v) in fields {
                    let vt = self.check_expr(v)?;
                    let Some((exp_ty, _)) = expected_fields.get(k) else {
                        return Err(Diagnostic::new(
                            ErrorKind::Type,
                            format!("struct `{}` has no field `{}`", name, k),
                            Some(v.span),
                        ));
                    };
                    if !vt.is_assignable_to(exp_ty) {
                        return Err(Diagnostic::new(
                            ErrorKind::Type,
                            format!(
                                "struct `{}` field `{}` expected `{}`, got `{}`",
                                name, k, exp_ty, vt
                            ),
                            Some(v.span),
                        ));
                    }
                    provided.insert(k.clone(), vt);
                }
                for (k, (exp_ty, opt)) in &expected_fields {
                    if !provided.contains_key(k) && !*opt && !matches!(exp_ty, Type::Optional(_)) {
                        return Err(Diagnostic::new(
                            ErrorKind::Type,
                            format!("missing required field `{}` in struct `{}`", k, name),
                            Some(expr.span),
                        ));
                    }
                }
                Ok(Type::Struct {
                    name: name.clone(),
                    fields: expected_fields,
                })
            }
            ExprKind::EnumPath { enum_name, variant } => {
                let Some(vmap) = self.enums.get(enum_name) else {
                    return Err(Diagnostic::new(
                        ErrorKind::Type,
                        format!("unknown enum `{}`", enum_name),
                        Some(expr.span),
                    ));
                };
                let Some(vty) = vmap.get(variant).cloned() else {
                    return Err(Diagnostic::new(
                        ErrorKind::Type,
                        format!("enum `{}` has no variant `{}`", enum_name, variant),
                        Some(expr.span),
                    ));
                };
                let enum_ty = Type::Enum {
                    name: enum_name.clone(),
                };
                Ok(match vty {
                    EnumVariantType::Unit => enum_ty,
                    EnumVariantType::Tuple(params) => Type::Fn {
                        params,
                        ret: Box::new(enum_ty),
                    },
                    EnumVariantType::Struct(fields) => Type::Fn {
                        params: vec![Type::Record(fields)],
                        ret: Box::new(enum_ty),
                    },
                })
            }
            ExprKind::LetIn { bindings, body } => {
                self.push_scope();
                for (name, ty_ann, val) in bindings {
                    let expected = if let Some(te) = ty_ann {
                        let t = self.resolve_type_expr(te)?;
                        self.define(name, t.clone());
                        Some(t)
                    } else {
                        None
                    };
                    let actual = self.check_expr(val)?;
                    if let Some(exp) = expected {
                        if !actual.is_assignable_to(&exp) {
                            self.pop_scope();
                            return Err(Diagnostic::new(
                                ErrorKind::Type,
                                format!(
                                    "let binding `{}` declared as `{}`, found `{}`",
                                    name, exp, actual
                                ),
                                Some(val.span),
                            ));
                        }
                        self.define(name, exp);
                    } else {
                        self.define(name, actual);
                    }
                }
                let res = self.check_expr(body);
                self.pop_scope();
                res
            }
            ExprKind::Lambda {
                params,
                ret_ty,
                body,
            } => {
                let expected_ret = self.resolve_type_expr(ret_ty)?;
                let mut param_tys = Vec::with_capacity(params.len());
                self.push_scope();
                for param in params {
                    let pty = self.bind_param(param)?;
                    param_tys.push(pty);
                }
                let actual_ret = self.check_expr(body)?;
                self.pop_scope();
                if !actual_ret.is_assignable_to(&expected_ret) {
                    return Err(Diagnostic::new(
                        ErrorKind::Type,
                        format!(
                            "lambda declared return type `{}`, but body has type `{}`",
                            expected_ret, actual_ret
                        ),
                        Some(expr.span),
                    ));
                }
                Ok(Type::Fn {
                    params: param_tys,
                    ret: Box::new(expected_ret),
                })
            }
            ExprKind::Call { callee, args } => {
                let callee_ty = self.check_expr(callee)?;
                let mut arg_tys = Vec::with_capacity(args.len());
                for a in args {
                    arg_tys.push(self.check_expr(a)?);
                }
                match callee_ty {
                    Type::Any => Ok(Type::Any),
                    Type::Fn { params, ret } => {
                        if args.len() > params.len() {
                            return Err(Diagnostic::new(
                                ErrorKind::Type,
                                format!(
                                    "expected {} argument(s), got {}",
                                    params.len(),
                                    args.len()
                                ),
                                Some(expr.span),
                            ));
                        }
                        for (idx, (act, exp)) in arg_tys.iter().zip(params.iter()).enumerate() {
                            if !act.is_assignable_to(exp) {
                                return Err(Diagnostic::new(
                                    ErrorKind::Type,
                                    format!(
                                        "argument {} has type `{}`, expected `{}`",
                                        idx + 1,
                                        act,
                                        exp
                                    ),
                                    Some(args[idx].span),
                                ));
                            }
                        }
                        if args.len() == params.len() {
                            Ok(*ret)
                        } else {
                            // Curried partial application
                            Ok(Type::Fn {
                                params: params[args.len()..].to_vec(),
                                ret,
                            })
                        }
                    }
                    other => Err(Diagnostic::new(
                        ErrorKind::Type,
                        format!("cannot call value of type `{}`", other),
                        Some(callee.span),
                    )),
                }
            }
            ExprKind::Field { target, field } => {
                let t = self.check_expr(target)?;
                match t {
                    Type::Any => Ok(Type::Any),
                    Type::Map(v) => Ok(*v),
                    Type::Record(fields) | Type::Struct { fields, .. } => {
                        if let Some((ft, _)) = fields.get(field) {
                            Ok(ft.clone())
                        } else {
                            Err(Diagnostic::new(
                                ErrorKind::Type,
                                format!("record/struct has no field `{}`", field),
                                Some(expr.span),
                            ))
                        }
                    }
                    other => Err(Diagnostic::new(
                        ErrorKind::Type,
                        format!("cannot access field `{}` on type `{}`", field, other),
                        Some(expr.span),
                    )),
                }
            }
            ExprKind::Index { target, index } => {
                let t = self.check_expr(target)?;
                let idx_t = self.check_expr(index)?;
                match t {
                    Type::Any => Ok(Type::Any),
                    Type::List(elem) => {
                        if !idx_t.is_assignable_to(&Type::Int) {
                            return Err(Diagnostic::new(
                                ErrorKind::Type,
                                format!("list index must be `Int`, got `{}`", idx_t),
                                Some(index.span),
                            ));
                        }
                        Ok(*elem)
                    }
                    Type::Map(v) => {
                        if !idx_t.is_assignable_to(&Type::String) {
                            return Err(Diagnostic::new(
                                ErrorKind::Type,
                                format!("map index must be `String`, got `{}`", idx_t),
                                Some(index.span),
                            ));
                        }
                        Ok(*v)
                    }
                    Type::Record(_) => Ok(Type::Any),
                    other => Err(Diagnostic::new(
                        ErrorKind::Type,
                        format!("cannot index into type `{}`", other),
                        Some(expr.span),
                    )),
                }
            }
            ExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                let ct = self.check_expr(cond)?;
                if !ct.is_assignable_to(&Type::Bool) {
                    return Err(Diagnostic::new(
                        ErrorKind::Type,
                        format!("`if` condition must be `Bool`, got `{}`", ct),
                        Some(cond.span),
                    ));
                }
                let tt = self.check_expr(then_branch)?;
                let et = self.check_expr(else_branch)?;
                if tt.is_assignable_to(&et) {
                    Ok(et)
                } else if et.is_assignable_to(&tt) {
                    Ok(tt)
                } else {
                    Ok(Type::Union(vec![tt, et]))
                }
            }
            ExprKind::Match { scrutinee, arms } => {
                let st = self.check_expr(scrutinee)?;
                let mut result_ty: Option<Type> = None;
                for arm in arms {
                    self.push_scope();
                    self.bind_pattern(&arm.pattern, &st)?;
                    if let Some(guard) = &arm.guard {
                        let gt = self.check_expr(guard)?;
                        if !gt.is_assignable_to(&Type::Bool) {
                            self.pop_scope();
                            return Err(Diagnostic::new(
                                ErrorKind::Type,
                                format!("match guard must be `Bool`, got `{}`", gt),
                                Some(guard.span),
                            ));
                        }
                    }
                    let bt = self.check_expr(&arm.body)?;
                    self.pop_scope();
                    result_ty = Some(match result_ty {
                        None => bt,
                        Some(prev) => {
                            if bt.is_assignable_to(&prev) {
                                prev
                            } else if prev.is_assignable_to(&bt) {
                                bt
                            } else {
                                Type::Union(vec![prev, bt])
                            }
                        }
                    });
                }
                Ok(result_ty.unwrap_or(Type::Null))
            }
            ExprKind::Import(_) => Ok(Type::Any),
            ExprKind::Unary { op, expr: inner } => {
                let it = self.check_expr(inner)?;
                match op {
                    UnaryOp::Neg => match it {
                        Type::Int => Ok(Type::Int),
                        Type::Float => Ok(Type::Float),
                        Type::Any => Ok(Type::Any),
                        other => Err(Diagnostic::new(
                            ErrorKind::Type,
                            format!("cannot negate type `{}`", other),
                            Some(expr.span),
                        )),
                    },
                    UnaryOp::Not => {
                        if !it.is_assignable_to(&Type::Bool) {
                            return Err(Diagnostic::new(
                                ErrorKind::Type,
                                format!("`not` expects `Bool`, got `{}`", it),
                                Some(expr.span),
                            ));
                        }
                        Ok(Type::Bool)
                    }
                }
            }
            ExprKind::Binary { op, left, right } => {
                let lt = self.check_expr(left)?;
                let rt = self.check_expr(right)?;
                match op {
                    BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div => {
                        match (&lt, &rt) {
                            (Type::Int, Type::Int) => Ok(Type::Int),
                            (Type::Int | Type::Float, Type::Int | Type::Float) => Ok(Type::Float),
                            (Type::Any, _) | (_, Type::Any) => Ok(Type::Any),
                            _ => Err(Diagnostic::new(
                                ErrorKind::Type,
                                format!("arithmetic operator cannot apply to `{}` and `{}`", lt, rt),
                                Some(expr.span),
                            )),
                        }
                    }
                    BinaryOp::Mod => match (&lt, &rt) {
                        (Type::Int, Type::Int) => Ok(Type::Int),
                        (Type::Any, _) | (_, Type::Any) => Ok(Type::Any),
                        _ => Err(Diagnostic::new(
                            ErrorKind::Type,
                            format!("`%` requires `Int`, got `{}` and `{}`", lt, rt),
                            Some(expr.span),
                        )),
                    },
                    BinaryOp::Concat => match (&lt, &rt) {
                        (Type::String, Type::String) => Ok(Type::String),
                        (Type::List(a), Type::List(b)) => {
                            if a.is_assignable_to(b) {
                                Ok(Type::List(b.clone()))
                            } else if b.is_assignable_to(a) {
                                Ok(Type::List(a.clone()))
                            } else {
                                Ok(Type::List(Box::new(Type::Union(vec![
                                    (**a).clone(),
                                    (**b).clone(),
                                ]))))
                            }
                        }
                        (Type::Any, _) | (_, Type::Any) => Ok(Type::Any),
                        _ => Err(Diagnostic::new(
                            ErrorKind::Type,
                            format!("`++` expects two `String`s or two `List`s, got `{}` and `{}`", lt, rt),
                            Some(expr.span),
                        )),
                    },
                    BinaryOp::Merge => match (&lt, &rt) {
                        (Type::Record(a), Type::Record(b)) => {
                            let mut merged = a.clone();
                            for (k, v) in b {
                                merged.insert(k.clone(), v.clone());
                            }
                            Ok(Type::Record(merged))
                        }
                        (Type::Map(_), Type::Map(_))
                        | (Type::Record(_), Type::Map(_))
                        | (Type::Map(_), Type::Record(_))
                        | (Type::Any, _)
                        | (_, Type::Any) => Ok(Type::Any),
                        _ => Err(Diagnostic::new(
                            ErrorKind::Type,
                            format!("`//` expects records, got `{}` and `{}`", lt, rt),
                            Some(expr.span),
                        )),
                    },
                    BinaryOp::Coalesce => match lt {
                        Type::Optional(inner) => {
                            if rt.is_assignable_to(&inner) {
                                Ok(*inner)
                            } else if inner.is_assignable_to(&rt) {
                                Ok(rt)
                            } else {
                                Ok(Type::Union(vec![*inner, rt]))
                            }
                        }
                        Type::Null => Ok(rt),
                        other => Ok(other),
                    },
                    BinaryOp::Eq | BinaryOp::NotEq => Ok(Type::Bool),
                    BinaryOp::Lt | BinaryOp::LtEq | BinaryOp::Gt | BinaryOp::GtEq => {
                        match (&lt, &rt) {
                            (Type::Int | Type::Float, Type::Int | Type::Float)
                            | (Type::String, Type::String)
                            | (Type::Any, _)
                            | (_, Type::Any) => Ok(Type::Bool),
                            _ => Err(Diagnostic::new(
                                ErrorKind::Type,
                                format!("cannot compare `{}` and `{}`", lt, rt),
                                Some(expr.span),
                            )),
                        }
                    }
                    BinaryOp::And | BinaryOp::Or => {
                        if !lt.is_assignable_to(&Type::Bool) || !rt.is_assignable_to(&Type::Bool) {
                            return Err(Diagnostic::new(
                                ErrorKind::Type,
                                format!("logical operator expects `Bool`, got `{}` and `{}`", lt, rt),
                                Some(expr.span),
                            ));
                        }
                        Ok(Type::Bool)
                    }
                    BinaryOp::Pipe => match rt {
                        Type::Any => Ok(Type::Any),
                        Type::Fn { params, ret } => {
                            if params.is_empty() {
                                return Err(Diagnostic::new(
                                    ErrorKind::Type,
                                    "pipe target function takes 0 arguments",
                                    Some(right.span),
                                ));
                            }
                            if !lt.is_assignable_to(&params[0]) {
                                return Err(Diagnostic::new(
                                    ErrorKind::Type,
                                    format!(
                                        "piped value of type `{}` is not assignable to `{}`",
                                        lt, params[0]
                                    ),
                                    Some(expr.span),
                                ));
                            }
                            if params.len() == 1 {
                                Ok(*ret)
                            } else {
                                Ok(Type::Fn {
                                    params: params[1..].to_vec(),
                                    ret,
                                })
                            }
                        }
                        other => Err(Diagnostic::new(
                            ErrorKind::Type,
                            format!("`|>` target must be a function, got `{}`", other),
                            Some(right.span),
                        )),
                    },
                }
            }
        }
    }

    fn resolve_param_type(&self, param: &Param) -> Result<Type> {
        match param {
            Param::Ident { ty, .. } => self.resolve_type_expr(ty),
            Param::Record { fields, .. } => {
                let mut map = BTreeMap::new();
                for (k, te) in fields {
                    map.insert(k.clone(), (self.resolve_type_expr(te)?, false));
                }
                Ok(Type::Record(map))
            }
        }
    }

    fn bind_param(&mut self, param: &Param) -> Result<Type> {
        match param {
            Param::Ident { name, ty, .. } => {
                let t = self.resolve_type_expr(ty)?;
                self.define(name, t.clone());
                Ok(t)
            }
            Param::Record { fields, .. } => {
                let mut map = BTreeMap::new();
                for (k, te) in fields {
                    let t = self.resolve_type_expr(te)?;
                    self.define(k, t.clone());
                    map.insert(k.clone(), (t, false));
                }
                Ok(Type::Record(map))
            }
        }
    }

    fn bind_pattern(&mut self, pat: &Pattern, scrutinee_ty: &Type) -> Result<()> {
        match pat {
            Pattern::Wildcard(_) | Pattern::Literal(_, _) => Ok(()),
            Pattern::Ident(name, _) => {
                self.define(name, scrutinee_ty.clone());
                Ok(())
            }
            Pattern::List { elems, rest, .. } => {
                let elem_ty = match scrutinee_ty {
                    Type::List(e) => (**e).clone(),
                    _ => Type::Any,
                };
                for e in elems {
                    self.bind_pattern(e, &elem_ty)?;
                }
                if let Some(r) = rest {
                    self.define(r, Type::List(Box::new(elem_ty)));
                }
                Ok(())
            }
            Pattern::Record { fields, .. } => {
                for (k, p) in fields {
                    let ft = match scrutinee_ty {
                        Type::Record(map) => map
                            .get(k)
                            .map(|(t, _)| t.clone())
                            .unwrap_or(Type::Any),
                        Type::Map(v) => (**v).clone(),
                        _ => Type::Any,
                    };
                    self.bind_pattern(p, &ft)?;
                }
                Ok(())
            }
            Pattern::Newtype { name, inner, span } => {
                let inner_ty = self.newtypes.get(name).cloned().ok_or_else(|| {
                    Diagnostic::new(
                        ErrorKind::Type,
                        format!("unknown newtype `{}` in pattern", name),
                        Some(*span),
                    )
                })?;
                self.bind_pattern(inner, &inner_ty)
            }
            Pattern::EnumVariant {
                enum_name,
                variant,
                payload,
                span,
            } => {
                let vty = self
                    .enums
                    .get(enum_name)
                    .and_then(|m| m.get(variant))
                    .cloned()
                    .ok_or_else(|| {
                        Diagnostic::new(
                            ErrorKind::Type,
                            format!("unknown enum variant `{}::{}`", enum_name, variant),
                            Some(*span),
                        )
                    })?;
                if let Some(p) = payload {
                    let inner_ty = match vty {
                        EnumVariantType::Unit => Type::Null,
                        EnumVariantType::Tuple(ts) => {
                            if ts.len() == 1 {
                                ts.into_iter().next().unwrap()
                            } else {
                                Type::List(Box::new(Type::Any))
                            }
                        }
                        EnumVariantType::Struct(fs) => Type::Record(fs),
                    };
                    self.bind_pattern(p, &inner_ty)?;
                }
                Ok(())
            }
            Pattern::Struct { name, fields, span } => {
                let sfields = self.structs.get(name).cloned().ok_or_else(|| {
                    Diagnostic::new(
                        ErrorKind::Type,
                        format!("unknown struct `{}` in pattern", name),
                        Some(*span),
                    )
                })?;
                for (k, p) in fields {
                    let ft = sfields
                        .get(k)
                        .map(|(t, _)| t.clone())
                        .unwrap_or(Type::Any);
                    self.bind_pattern(p, &ft)?;
                }
                Ok(())
            }
            Pattern::Or { left, right, .. } => {
                self.bind_pattern(left, scrutinee_ty)?;
                self.bind_pattern(right, scrutinee_ty)
            }
        }
    }

    fn push_type_params(&mut self, params: &[String]) -> HashSet<String> {
        let prev = self.type_params.clone();
        for p in params {
            self.type_params.insert(p.clone());
        }
        prev
    }
}
