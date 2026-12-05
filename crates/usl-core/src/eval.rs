use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use parking_lot::Mutex;

use crate::ast::*;
use crate::parser::Parser;
use crate::span::{Diagnostic, ErrorKind, Result, Span};
use crate::types::TypeChecker;
use crate::value::{
    BuiltinFn, ClosureParam, DefaultResolver, Env, ImportResolver, StdlibProvider, SystemStdlib,
    ThunkState, Value,
};

/// Result of evaluating a USL document.
#[derive(Debug, Clone)]
pub struct EvalOutput {
    pub value: Value,
    pub schema_ref: Option<String>,
    pub tags: BTreeMap<String, Vec<Value>>,
    pub newtypes: Vec<String>,
}

pub struct Evaluator {
    pub stdlib: Arc<dyn StdlibProvider>,
    pub resolver: Arc<dyn ImportResolver>,
    pub base_dir: Option<PathBuf>,
}

impl Default for Evaluator {
    fn default() -> Self {
        Self::new(Arc::new(SystemStdlib), Arc::new(DefaultResolver::new()), None)
    }
}

impl Evaluator {
    pub fn new(
        stdlib: Arc<dyn StdlibProvider>,
        resolver: Arc<dyn ImportResolver>,
        base_dir: Option<PathBuf>,
    ) -> Self {
        Self {
            stdlib,
            resolver,
            base_dir,
        }
    }

    pub fn eval_document(&self, doc: &Document) -> Result<EvalOutput> {
        let env = Env::new();

        // Register user-defined newtype, struct, and enum constructors/type refs
        let mut newtypes = vec!["Path".to_string()];
        for item in &doc.items {
            match item {
                Item::Newtype { name, .. } => {
                    newtypes.push(name.clone());
                    let nt_name = name.clone();
                    env.define(
                        name.clone(),
                        Value::Builtin {
                            name: nt_name.clone(),
                            arity: 1,
                            bound: Vec::new(),
                            func: Arc::new(move |args| {
                                Ok(Value::Newtype {
                                    name: nt_name.clone(),
                                    inner: Box::new(args[0].clone()),
                                })
                            }),
                        },
                    );
                }
                Item::StructDecl { name, .. } => {
                    env.define(name.clone(), Value::Str(name.clone()));
                }
                Item::EnumDecl { name, variants, .. } => {
                    env.define(name.clone(), Value::Str(name.clone()));
                    register_enum_constructors(&env, name, variants);
                }
                _ => {}
            }
        }
        // Evaluate metadata tags
        let mut tags: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        let mut schema_ref = None;
        for tag in &doc.tags {
            let mut vals = Vec::new();
            for arg in &tag.args {
                let v = self.eval_and_force(arg, &env)?;
                vals.push(v);
            }
            if tag.name == "schema" {
                if let Some(Value::Str(s)) = vals.first() {
                    schema_ref = Some(s.clone());
                } else {
                    return Err(Diagnostic::new(
                        ErrorKind::Eval,
                        "`@schema(...)` requires a string path argument",
                        Some(tag.span),
                    ));
                }
            }
            tags.insert(tag.name.clone(), vals);
        }

        // Bind imports, top-level lets (lazy thunks!), and fn declarations
        for item in &doc.items {
            match item {
                Item::Import {
                    items,
                    source,
                    span,
                } => {
                    let imported = self.eval_import(source, *span)?;
                    bind_explicit_imports(&env, &imported, items, source)?;
                }
                Item::Let { name, value, .. } => {
                    // Lazy call-by-need binding: only evaluated if referenced
                    let thunk = make_thunk(value.clone(), env.clone());
                    env.define(name.clone(), thunk);
                }
                Item::FnDecl {
                    name, params, body, ..
                } => {
                    let closure = Value::Closure {
                        params: params.iter().map(param_to_closure_param).collect(),
                        bound: Vec::new(),
                        body: Arc::new(body.clone()),
                        env: env.clone(),
                        captures: BTreeMap::new(),
                    };
                    env.define(name.clone(), closure);
                }
                _ => {}
            }
        }

        // Build output record from TOML-style sections & fields
        let mut root = BTreeMap::new();
        let mut current_section: Vec<String> = Vec::new();
        let mut current_is_array = false;

        for item in &doc.items {
            match item {
                Item::Section { path, is_array, .. } => {
                    current_section = path.clone();
                    current_is_array = *is_array;
                    if *is_array {
                        push_array_table(&mut root, path)?;
                    } else if !path.is_empty() {
                        ensure_table(&mut root, path)?;
                    }
                }
                Item::Field {
                    path, value, span, ..
                } => {
                    let val = self.eval_and_force(value, &env)?;
                    let val = self.deep_force(val)?;
                    if current_section.is_empty() {
                        insert_path(&mut root, path, val, *span)?;
                    } else if current_is_array {
                        insert_in_last_array_table(&mut root, &current_section, path, val, *span)?;
                    } else {
                        let mut full = current_section.clone();
                        full.extend(path.iter().cloned());
                        insert_path(&mut root, &full, val, *span)?;
                    }
                }
                _ => {}
            }
        }

        Ok(EvalOutput {
            value: Value::Record(root),
            schema_ref,
            tags,
            newtypes,
        })
    }

    pub fn eval_expr_standalone(&self, expr: &Expr) -> Result<Value> {
        let env = self.root_env();
        let v = self.eval_and_force(expr, &env)?;
        self.deep_force(v)
    }

    fn eval_import(&self, source: &str, span: Span) -> Result<Value> {
        if source == "std" {
            return Ok(self.std_module());
        }
        let resolved = self
            .resolver
            .resolve(source, self.base_dir.as_deref())
            .map_err(|mut d| {
                if d.span.is_none() {
                    d.span = Some(span);
                }
                d
            })?;
        let parsed = Parser::parse_str(&resolved.content)
            .map_err(|d| d.with_file(resolved.id.clone()))?;
        let doc = crate::desugar::desugar_document(
            &parsed,
            Some(self.resolver.as_ref()),
            resolved.base_dir.as_deref(),
        )
        .map_err(|d| d.with_file(resolved.id.clone()))?;
        let mut tc = TypeChecker::new();
        tc.check_document_with_resolver(
            &doc,
            Some(self.resolver.as_ref()),
            resolved.base_dir.as_deref(),
        )
        .map_err(|d| d.with_file(resolved.id.clone()))?;
        let sub_eval = Evaluator::new(
            self.stdlib.clone(),
            self.resolver.clone(),
            resolved.base_dir,
        );
        // Export both output fields AND top-level functions/lets as a module record
        sub_eval.eval_module(&doc)
    }

    fn eval_module(&self, doc: &Document) -> Result<Value> {
        let env = Env::new();
        let mut exports = BTreeMap::new();

        for item in &doc.items {
            match item {
                Item::Newtype { name, .. } => {
                    let nt_name = name.clone();
                    let ctor = Value::Builtin {
                        name: nt_name.clone(),
                        arity: 1,
                        bound: Vec::new(),
                        func: Arc::new(move |args| {
                            Ok(Value::Newtype {
                                name: nt_name.clone(),
                                inner: Box::new(args[0].clone()),
                            })
                        }),
                    };
                    env.define(name.clone(), ctor.clone());
                    exports.insert(name.clone(), ctor);
                }
                Item::StructDecl { name, .. } => {
                    env.define(name.clone(), Value::Str(name.clone()));
                    exports.insert(name.clone(), Value::Str(name.clone()));
                }
                Item::EnumDecl { name, variants, .. } => {
                    env.define(name.clone(), Value::Str(name.clone()));
                    exports.insert(name.clone(), Value::Str(name.clone()));
                    register_enum_constructors(&env, name, variants);
                }
                _ => {}
            }
        }
        for item in &doc.items {
            match item {
                Item::Import {
                    items,
                    source,
                    span,
                } => {
                    let imported = self.eval_import(source, *span)?;
                    bind_explicit_imports(&env, &imported, items, source)?;
                }
                Item::Let { name, value, .. } => {
                    let thunk = make_thunk(value.clone(), env.clone());
                    env.define(name.clone(), thunk.clone());
                    exports.insert(name.clone(), thunk);
                }
                Item::TypeAlias { name, .. } | Item::StructDecl { name, .. } => {
                    // Type-only exports are valid targets of `import { TypeName } from "..."`
                    exports.insert(name.clone(), Value::Null);
                }
                Item::FnDecl {
                    name, params, body, ..
                } => {
                    let closure = Value::Closure {
                        params: params.iter().map(param_to_closure_param).collect(),
                        bound: Vec::new(),
                        body: Arc::new(body.clone()),
                        env: env.clone(),
                        captures: BTreeMap::new(),
                    };
                    env.define(name.clone(), closure.clone());
                    exports.insert(name.clone(), closure);
                }
                _ => {}
            }
        }

        // Also include document fields
        let mut current_section: Vec<String> = Vec::new();
        let mut current_is_array = false;
        for item in &doc.items {
            match item {
                Item::Section { path, is_array, .. } => {
                    current_section = path.clone();
                    current_is_array = *is_array;
                    if *is_array {
                        push_array_table(&mut exports, path)?;
                    } else if !path.is_empty() {
                        ensure_table(&mut exports, path)?;
                    }
                }
                Item::Field {
                    path, value, span, ..
                } => {
                    let thunk = make_thunk(value.clone(), env.clone());
                    if current_section.is_empty() {
                        insert_path(&mut exports, path, thunk, *span)?;
                    } else if current_is_array {
                        insert_in_last_array_table(
                            &mut exports,
                            &current_section,
                            path,
                            thunk,
                            *span,
                        )?;
                    } else {
                        let mut full = current_section.clone();
                        full.extend(path.iter().cloned());
                        insert_path(&mut exports, &full, thunk, *span)?;
                    }
                }
                _ => {}
            }
        }

        Ok(Value::Record(exports))
    }

    fn root_env(&self) -> Env {
        // Standalone expression evaluation keeps `std` modules directly accessible for `usl eval`
        let env = Env::new();
        if let Value::Record(map) = self.std_module() {
            for (k, v) in map {
                env.define(k, v);
            }
        }
        env
    }

    fn std_module(&self) -> Value {
        let path_ctor = Value::Builtin {
            name: "Path".into(),
            arity: 1,
            bound: Vec::new(),
            func: Arc::new(|args| {
                Ok(Value::Newtype {
                    name: "Path".into(),
                    inner: Box::new(args[0].clone()),
                })
            }),
        };
        // std.env (backed by StdlibProvider trait)
        let stdlib_get = self.stdlib.clone();
        let stdlib_req = self.stdlib.clone();
        let mut env_mod = BTreeMap::new();
        env_mod.insert(
            "get".into(),
            builtin("std.env.get", 1, move |args| {
                let key = expect_str(&args[0], "std.env.get")?;
                Ok(match stdlib_get.env_get(key) {
                    Some(v) => Value::Str(v),
                    None => Value::Null,
                })
            }),
        );
        env_mod.insert(
            "require".into(),
            builtin("std.env.require", 1, move |args| {
                let key = expect_str(&args[0], "std.env.require")?;
                Ok(Value::Str(stdlib_req.env_require(key)?))
            }),
        );

        // std.str
        let mut str_mod = BTreeMap::new();
        str_mod.insert(
            "from_int".into(),
            builtin("std.str.from_int", 1, |args| match &args[0] {
                Value::Int(n) => Ok(Value::Str(n.to_string())),
                other => Err(type_err("std.str.from_int", "Int", other)),
            }),
        );
        str_mod.insert(
            "len".into(),
            builtin("std.str.len", 1, |args| {
                let s = expect_str(&args[0], "std.str.len")?;
                Ok(Value::Int(s.chars().count() as i64))
            }),
        );
        str_mod.insert(
            "upper".into(),
            builtin("std.str.upper", 1, |args| {
                Ok(Value::Str(expect_str(&args[0], "std.str.upper")?.to_uppercase()))
            }),
        );
        str_mod.insert(
            "lower".into(),
            builtin("std.str.lower", 1, |args| {
                Ok(Value::Str(expect_str(&args[0], "std.str.lower")?.to_lowercase()))
            }),
        );
        str_mod.insert(
            "trim".into(),
            builtin("std.str.trim", 1, |args| {
                Ok(Value::Str(expect_str(&args[0], "std.str.trim")?.trim().to_string()))
            }),
        );
        str_mod.insert(
            "join".into(),
            builtin("std.str.join", 2, |args| {
                let sep = expect_str(&args[0], "std.str.join")?;
                let list = expect_list(&args[1], "std.str.join")?;
                let mut parts = Vec::with_capacity(list.len());
                for item in list {
                    parts.push(expect_str(item, "std.str.join")?.to_string());
                }
                Ok(Value::Str(parts.join(sep)))
            }),
        );
        str_mod.insert(
            "split".into(),
            builtin("std.str.split", 2, |args| {
                let sep = expect_str(&args[0], "std.str.split")?;
                let s = expect_str(&args[1], "std.str.split")?;
                Ok(Value::List(
                    s.split(sep).map(|p| Value::Str(p.to_string())).collect(),
                ))
            }),
        );
        str_mod.insert(
            "replace".into(),
            builtin("std.str.replace", 3, |args| {
                let from = expect_str(&args[0], "std.str.replace")?;
                let to = expect_str(&args[1], "std.str.replace")?;
                let s = expect_str(&args[2], "std.str.replace")?;
                Ok(Value::Str(s.replace(from, to)))
            }),
        );
        str_mod.insert(
            "contains".into(),
            builtin("std.str.contains", 2, |args| {
                let needle = expect_str(&args[0], "std.str.contains")?;
                let haystack = expect_str(&args[1], "std.str.contains")?;
                Ok(Value::Bool(haystack.contains(needle)))
            }),
        );

        // std.list (higher-order functions capture an evaluator clone)
        let eval_map = self.clone_handle();
        let eval_filter = self.clone_handle();
        let eval_fold = self.clone_handle();
        let mut list_mod = BTreeMap::new();
        list_mod.insert(
            "len".into(),
            builtin("std.list.len", 1, |args| {
                Ok(Value::Int(expect_list(&args[0], "std.list.len")?.len() as i64))
            }),
        );
        list_mod.insert(
            "range".into(),
            builtin("std.list.range", 2, |args| {
                let start = expect_int(&args[0], "std.list.range")?;
                let end = expect_int(&args[1], "std.list.range")?;
                Ok(Value::List((start..end).map(Value::Int).collect()))
            }),
        );
        list_mod.insert(
            "concat".into(),
            builtin("std.list.concat", 1, |args| {
                let outer = expect_list(&args[0], "std.list.concat")?;
                let mut out = Vec::new();
                for sub in outer {
                    out.extend(expect_list(sub, "std.list.concat")?.iter().cloned());
                }
                Ok(Value::List(out))
            }),
        );
        list_mod.insert(
            "map".into(),
            builtin("std.list.map", 2, move |args| {
                let func = args[0].clone();
                let list = expect_list(&args[1], "std.list.map")?;
                let mut out = Vec::with_capacity(list.len());
                for item in list {
                    let v = eval_map.apply(func.clone(), vec![item.clone()], Span::default())?;
                    out.push(eval_map.force(v)?);
                }
                Ok(Value::List(out))
            }),
        );
        list_mod.insert(
            "filter".into(),
            builtin("std.list.filter", 2, move |args| {
                let pred = args[0].clone();
                let list = expect_list(&args[1], "std.list.filter")?;
                let mut out = Vec::new();
                for item in list {
                    let keep = eval_filter.apply(pred.clone(), vec![item.clone()], Span::default())?;
                    let keep = eval_filter.force(keep)?;
                    if matches!(keep, Value::Bool(true)) {
                        out.push(item.clone());
                    }
                }
                Ok(Value::List(out))
            }),
        );
        list_mod.insert(
            "fold".into(),
            builtin("std.list.fold", 3, move |args| {
                let mut acc = args[0].clone();
                let func = args[1].clone();
                let list = expect_list(&args[2], "std.list.fold")?;
                for item in list {
                    let next =
                        eval_fold.apply(func.clone(), vec![acc, item.clone()], Span::default())?;
                    acc = eval_fold.force(next)?;
                }
                Ok(acc)
            }),
        );

        // std.record
        let mut record_mod = BTreeMap::new();
        record_mod.insert(
            "keys".into(),
            builtin("std.record.keys", 1, |args| {
                let map = expect_record(&args[0], "std.record.keys")?;
                Ok(Value::List(map.keys().cloned().map(Value::Str).collect()))
            }),
        );
        record_mod.insert(
            "has".into(),
            builtin("std.record.has", 2, |args| {
                let map = expect_record(&args[0], "std.record.has")?;
                let key = expect_str(&args[1], "std.record.has")?;
                Ok(Value::Bool(map.contains_key(key)))
            }),
        );
        record_mod.insert(
            "from_entries".into(),
            builtin("std.record.from_entries", 1, |args| {
                let list = expect_list(&args[0], "std.record.from_entries")?;
                let mut out = BTreeMap::new();
                for entry in list {
                    let rec = expect_record(entry, "std.record.from_entries")?;
                    let k = rec
                        .get("key")
                        .and_then(|v| v.as_str())
                        .ok_or_else(|| {
                            Diagnostic::new(
                                ErrorKind::Eval,
                                "std.record.from_entries entries must have string `key` field",
                                None,
                            )
                        })?;
                    let v = rec.get("value").cloned().unwrap_or(Value::Null);
                    out.insert(k.to_string(), v);
                }
                Ok(Value::Record(out))
            }),
        );

        let s_host = self.stdlib.clone();
        let s_os = self.stdlib.clone();
        let s_arch = self.stdlib.clone();
        let s_user = self.stdlib.clone();
        let s_cwd = self.stdlib.clone();
        let mut sys_mod = BTreeMap::new();
        sys_mod.insert(
            "hostname".into(),
            builtin("std.sys.hostname", 0, move |_| Ok(Value::Str(s_host.sys_hostname()))),
        );
        sys_mod.insert(
            "os".into(),
            builtin("std.sys.os", 0, move |_| Ok(Value::Str(s_os.sys_os()))),
        );
        sys_mod.insert(
            "arch".into(),
            builtin("std.sys.arch", 0, move |_| Ok(Value::Str(s_arch.sys_arch()))),
        );
        sys_mod.insert(
            "user".into(),
            builtin("std.sys.user", 0, move |_| Ok(Value::Str(s_user.sys_user()))),
        );
        sys_mod.insert(
            "cwd".into(),
            builtin("std.sys.cwd", 0, move |_| Ok(Value::Str(s_cwd.sys_cwd()))),
        );

        // `types` module for strongly-typed schema definitions (`types.String`, `types.List(types.String)`, ...)
        let mut types_mod = BTreeMap::new();
        for prim in ["Int", "Float", "String", "Bool", "Null", "Any", "Fn", "Path", "Record"] {
            types_mod.insert(prim.into(), Value::Str(prim.into()));
        }
        types_mod.insert(
            "List".into(),
            builtin("std.types.List", 1, |args| {
                let inner = value_to_type_name(&args[0])?;
                Ok(Value::Str(format!("[{}]", inner)))
            }),
        );
        types_mod.insert(
            "Map".into(),
            builtin("std.types.Map", 1, |args| {
                let inner = value_to_type_name(&args[0])?;
                Ok(Value::Str(format!("Map<{}>", inner)))
            }),
        );
        types_mod.insert(
            "Optional".into(),
            builtin("std.types.Optional", 1, |args| {
                let inner = value_to_type_name(&args[0])?;
                Ok(Value::Str(format!("{}?", inner)))
            }),
        );

        let mut std_mod = BTreeMap::new();
        std_mod.insert("Path".into(), path_ctor);
        std_mod.insert("Env".into(), Value::Record(env_mod));
        std_mod.insert("Sys".into(), Value::Record(sys_mod));
        std_mod.insert("str".into(), Value::Record(str_mod));
        std_mod.insert("list".into(), Value::Record(list_mod));
        std_mod.insert("record".into(), Value::Record(record_mod));
        std_mod.insert("types".into(), Value::Record(types_mod));
        Value::Record(std_mod)
    }

    fn clone_handle(&self) -> Self {
        Self {
            stdlib: self.stdlib.clone(),
            resolver: self.resolver.clone(),
            base_dir: self.base_dir.clone(),
        }
    }

    /// Evaluates an expression using an explicit trampoline loop for Tail Call Optimization (TCO).
    pub fn eval_and_force(&self, expr: &Expr, env: &Env) -> Result<Value> {
        let mut cur_expr = expr.clone();
        let mut cur_env = env.clone();

        loop {
            match cur_expr.kind {
                ExprKind::Literal(lit) => {
                    return Ok(match lit {
                        Literal::Int(n) => Value::Int(n),
                        Literal::Float(f) => Value::Float(f),
                        Literal::Str(s) => Value::Str(s),
                        Literal::Bool(b) => Value::Bool(b),
                        Literal::Null => Value::Null,
                    });
                }
                ExprKind::StringInterp(parts) => {
                    let mut out = String::new();
                    for part in parts {
                        match part {
                            StringPart::Literal(s) => out.push_str(&s),
                            StringPart::Expr(e) => {
                                let v = self.eval_and_force(&e, &cur_env)?;
                                let v = self.deep_force(v)?;
                                out.push_str(&value_to_interp_string(&v)?);
                            }
                        }
                    }
                    return Ok(Value::Str(out));
                }
                ExprKind::Var(name) => {
                    let val = cur_env.get(&name).ok_or_else(|| {
                        Diagnostic::new(
                            ErrorKind::Eval,
                            format!("undefined variable `{}`", name),
                            Some(cur_expr.span),
                        )
                    })?;
                    return self.force(val);
                }
                ExprKind::List(items) => {
                    // Lazy list elements: store thunks until forced
                    let mut out = Vec::with_capacity(items.len());
                    for item in items {
                        out.push(make_thunk(item, cur_env.clone()));
                    }
                    return Ok(Value::List(out));
                }
                ExprKind::Record(fields) => {
                    // Lazy record fields (Nix-style attribute set)
                    let mut map = BTreeMap::new();
                    for (k, v) in fields {
                        map.insert(k, make_thunk(v, cur_env.clone()));
                    }
                    return Ok(Value::Record(map));
                }
                ExprKind::StructInit { name, fields } => {
                    let mut map = BTreeMap::new();
                    for (k, v) in fields {
                        map.insert(k, make_thunk(v, cur_env.clone()));
                    }
                    return Ok(Value::Struct { name, fields: map });
                }
                ExprKind::EnumPath { enum_name, variant } => {
                    let key = format!("{}::{}", enum_name, variant);
                    let val = cur_env.get(&key).ok_or_else(|| {
                        Diagnostic::new(
                            ErrorKind::Eval,
                            format!("unknown enum variant `{}`", key),
                            Some(cur_expr.span),
                        )
                    })?;
                    return Ok(val);
                }
                ExprKind::LetIn { bindings, body } => {
                    let next_env = cur_env.push_scope();
                    for (name, _, val_expr) in bindings {
                        let thunk = make_thunk(val_expr, next_env.clone());
                        next_env.define(name, thunk);
                    }
                    // Tail position! Continue trampoline loop.
                    cur_env = next_env;
                    cur_expr = *body;
                }
                ExprKind::Lambda { params, body, .. } => {
                    return Ok(Value::Closure {
                        params: params.iter().map(param_to_closure_param).collect(),
                        bound: Vec::new(),
                        body: Arc::new(*body),
                        env: cur_env,
                        captures: BTreeMap::new(),
                    });
                }
                ExprKind::If {
                    cond,
                    then_branch,
                    else_branch,
                } => {
                    let c = self.eval_and_force(&cond, &cur_env)?;
                    match c {
                        Value::Bool(true) => {
                            cur_expr = *then_branch;
                        }
                        Value::Bool(false) => {
                            cur_expr = *else_branch;
                        }
                        other => {
                            return Err(Diagnostic::new(
                                ErrorKind::Eval,
                                format!("`if` condition must be Bool, got {}", other.type_name()),
                                Some(cond.span),
                            ));
                        }
                    }
                }
                ExprKind::Match { scrutinee, arms } => {
                    let scrut = self.eval_and_force(&scrutinee, &cur_env)?;
                    let mut matched = None;
                    for arm in arms {
                        let arm_env = cur_env.push_scope();
                        if self.match_pattern(&arm.pattern, &scrut, &arm_env)? {
                            if let Some(guard) = &arm.guard {
                                let g = self.eval_and_force(guard, &arm_env)?;
                                if !matches!(g, Value::Bool(true)) {
                                    continue;
                                }
                            }
                            matched = Some((arm.body, arm_env));
                            break;
                        }
                    }
                    if let Some((body, arm_env)) = matched {
                        // Tail position!
                        cur_expr = body;
                        cur_env = arm_env;
                    } else {
                        return Err(Diagnostic::new(
                            ErrorKind::Eval,
                            format!("non-exhaustive match for value {:?}", scrut),
                            Some(cur_expr.span),
                        ));
                    }
                }
                ExprKind::Import(source) => {
                    return self.eval_import(&source, cur_expr.span);
                }
                ExprKind::Call { callee, args } => {
                    let func = self.eval_and_force(&callee, &cur_env)?;
                    let call_span = cur_expr.span;
                    // Tail-call optimization for saturated user closures
                    if let Value::Closure {
                        params,
                        mut bound,
                        body,
                        env: closure_env,
                        captures,
                    } = func
                    {
                        for arg_expr in args {
                            // Evaluate argument values in tail/saturated calls so accumulators
                            // (e.g. `acc + n` in TCO loops) do not build deep thunk chains.
                            // Top-level `let`, `let..in`, records, lists, and `if`/`match` branches stay lazy.
                            bound.push(self.eval_and_force(&arg_expr, &cur_env)?);
                        }
                        if bound.len() > params.len() {
                            return Err(Diagnostic::new(
                                ErrorKind::Eval,
                                format!(
                                    "function expected {} argument(s), got {}",
                                    params.len(),
                                    bound.len()
                                ),
                                Some(call_span),
                            ));
                        }
                        if bound.len() < params.len() {
                            return Ok(Value::Closure {
                                params,
                                bound,
                                body,
                                env: closure_env,
                                captures,
                            });
                        }
                        let next_env = closure_env.push_scope();
                        for (p, v) in params.iter().zip(bound.into_iter()) {
                            self.bind_closure_param(p, v, &next_env, call_span)?;
                        }
                        // Trampoline tail jump — zero stack growth!
                        cur_expr = (*body).clone();
                        cur_env = next_env;
                        continue;
                    }

                    // Builtin call: force arguments strictly for native Rust functions
                    let mut forced_args = Vec::with_capacity(args.len());
                    for arg_expr in args {
                        let v = self.eval_and_force(&arg_expr, &cur_env)?;
                        forced_args.push(self.deep_force(v)?);
                    }
                    return self.apply_builtin(func, forced_args, call_span);
                }
                ExprKind::Field { target, field } => {
                    let t = self.eval_and_force(&target, &cur_env)?;
                    match t {
                        Value::Record(map) | Value::Struct { fields: map, .. } => {
                            let val = map.get(&field).cloned().ok_or_else(|| {
                                Diagnostic::new(
                                    ErrorKind::Eval,
                                    format!("record/struct has no field `{}`", field),
                                    Some(cur_expr.span),
                                )
                            })?;
                            return self.force(val);
                        }
                        other => {
                            return Err(Diagnostic::new(
                                ErrorKind::Eval,
                                format!(
                                    "cannot access field `{}` on {}",
                                    field,
                                    other.type_name()
                                ),
                                Some(cur_expr.span),
                            ));
                        }
                    }
                }
                ExprKind::Index { target, index } => {
                    let t = self.eval_and_force(&target, &cur_env)?;
                    let idx = self.eval_and_force(&index, &cur_env)?;
                    match (t, idx) {
                        (Value::List(items), Value::Int(i)) => {
                            let u = usize::try_from(i).ok();
                            let elem = u.and_then(|u| items.get(u)).cloned().ok_or_else(|| {
                                Diagnostic::new(
                                    ErrorKind::Eval,
                                    format!("list index {} out of bounds (len {})", i, items.len()),
                                    Some(cur_expr.span),
                                )
                            })?;
                            return self.force(elem);
                        }
                        (Value::Record(map), Value::Str(k)) => {
                            let elem = map.get(&k).cloned().ok_or_else(|| {
                                Diagnostic::new(
                                    ErrorKind::Eval,
                                    format!("record has no key `{}`", k),
                                    Some(cur_expr.span),
                                )
                            })?;
                            return self.force(elem);
                        }
                        (other, idx_val) => {
                            return Err(Diagnostic::new(
                                ErrorKind::Eval,
                                format!(
                                    "cannot index {} with {}",
                                    other.type_name(),
                                    idx_val.type_name()
                                ),
                                Some(cur_expr.span),
                            ));
                        }
                    }
                }
                ExprKind::Unary { op, expr: inner } => {
                    let v = self.eval_and_force(&inner, &cur_env)?;
                    return match (op, v) {
                        (UnaryOp::Neg, Value::Int(n)) => Ok(Value::Int(-n)),
                        (UnaryOp::Neg, Value::Float(f)) => Ok(Value::Float(-f)),
                        (UnaryOp::Not, Value::Bool(b)) => Ok(Value::Bool(!b)),
                        (_, other) => Err(Diagnostic::new(
                            ErrorKind::Eval,
                            format!("invalid unary operation on {}", other.type_name()),
                            Some(cur_expr.span),
                        )),
                    };
                }
                ExprKind::Binary { op, left, right } => {
                    // Short-circuiting operators
                    match op {
                        BinaryOp::And => {
                            let l = self.eval_and_force(&left, &cur_env)?;
                            match l {
                                Value::Bool(false) => return Ok(Value::Bool(false)),
                                Value::Bool(true) => {
                                    cur_expr = *right;
                                    continue;
                                }
                                other => {
                                    return Err(Diagnostic::new(
                                        ErrorKind::Eval,
                                        format!("`and` expects Bool, got {}", other.type_name()),
                                        Some(left.span),
                                    ));
                                }
                            }
                        }
                        BinaryOp::Or => {
                            let l = self.eval_and_force(&left, &cur_env)?;
                            match l {
                                Value::Bool(true) => return Ok(Value::Bool(true)),
                                Value::Bool(false) => {
                                    cur_expr = *right;
                                    continue;
                                }
                                other => {
                                    return Err(Diagnostic::new(
                                        ErrorKind::Eval,
                                        format!("`or` expects Bool, got {}", other.type_name()),
                                        Some(left.span),
                                    ));
                                }
                            }
                        }
                        BinaryOp::Coalesce => {
                            let l = self.eval_and_force(&left, &cur_env)?;
                            if matches!(l, Value::Null) {
                                cur_expr = *right;
                                continue;
                            }
                            return Ok(l);
                        }
                        BinaryOp::Pipe => {
                            let arg = make_thunk(*left, cur_env.clone());
                            let func = self.eval_and_force(&right, &cur_env)?;
                            return self.apply(func, vec![arg], cur_expr.span);
                        }
                        _ => {}
                    }

                    let l = self.eval_and_force(&left, &cur_env)?;
                    let r = self.eval_and_force(&right, &cur_env)?;
                    return self.eval_binary(op, l, r, cur_expr.span);
                }
            }
        }
    }

    pub fn force(&self, val: Value) -> Result<Value> {
        let Value::Thunk(cell) = val else {
            return Ok(val);
        };
        let state = {
            let mut guard = cell.lock();
            match &*guard {
                ThunkState::Evaluated(v) => return Ok(v.clone()),
                ThunkState::Evaluating => {
                    return Err(Diagnostic::new(
                        ErrorKind::Eval,
                        "infinite recursion detected while forcing lazy value",
                        None,
                    ));
                }
                ThunkState::Unevaluated { expr, env } => {
                    let pair = (expr.clone(), env.clone());
                    *guard = ThunkState::Evaluating;
                    pair
                }
            }
        };
        let evaluated = self.eval_and_force(&state.0, &state.1)?;
        let evaluated = self.force(evaluated)?;
        *cell.lock() = ThunkState::Evaluated(evaluated.clone());
        Ok(evaluated)
    }

    pub fn deep_force(&self, val: Value) -> Result<Value> {
        let v = self.force(val)?;
        match v {
            Value::List(xs) => {
                let mut out = Vec::with_capacity(xs.len());
                for x in xs {
                    out.push(self.deep_force(x)?);
                }
                Ok(Value::List(out))
            }
            Value::Record(map) => {
                let mut out = BTreeMap::new();
                for (k, v) in map {
                    out.insert(k, self.deep_force(v)?);
                }
                Ok(Value::Record(out))
            }
            Value::Newtype { name, inner } => Ok(Value::Newtype {
                name,
                inner: Box::new(self.deep_force(*inner)?),
            }),
            Value::Struct { name, fields } => {
                let mut out = BTreeMap::new();
                for (k, v) in fields {
                    out.insert(k, self.deep_force(v)?);
                }
                Ok(Value::Struct { name, fields: out })
            }
            Value::EnumVariant {
                enum_name,
                variant,
                payload,
            } => {
                let payload = match payload {
                    Some(p) => Some(Box::new(self.deep_force(*p)?)),
                    None => None,
                };
                Ok(Value::EnumVariant {
                    enum_name,
                    variant,
                    payload,
                })
            }
            Value::Closure {
                params,
                bound,
                body,
                env,
                mut captures,
            } => {
                let mut free = std::collections::BTreeSet::new();
                let mut bound_names = std::collections::BTreeSet::new();
                for p in &params {
                    match p {
                        ClosureParam::Ident(n) => {
                            bound_names.insert(n.clone());
                        }
                        ClosureParam::Record(fs) => {
                            for f in fs {
                                bound_names.insert(f.clone());
                            }
                        }
                    }
                }
                collect_free_vars(&body, &bound_names, &mut free);
                for name in free {
                    if name == "std" || captures.contains_key(&name) {
                        continue;
                    }
                    if let Some(val) = env.get(&name) {
                        let forced = self.deep_force(val)?;
                        captures.insert(name, forced);
                    }
                }
                Ok(Value::Closure {
                    params,
                    bound,
                    body,
                    env,
                    captures,
                })
            }
            other => Ok(other),
        }
    }

    pub fn apply(&self, func: Value, args: Vec<Value>, span: Span) -> Result<Value> {
        let func = self.force(func)?;
        match func {
            Value::Closure {
                params,
                mut bound,
                body,
                env,
                captures,
            } => {
                bound.extend(args);
                if bound.len() > params.len() {
                    return Err(Diagnostic::new(
                        ErrorKind::Eval,
                        format!(
                            "function expected {} argument(s), got {}",
                            params.len(),
                            bound.len()
                        ),
                        Some(span),
                    ));
                }
                if bound.len() < params.len() {
                    return Ok(Value::Closure {
                        params,
                        bound,
                        body,
                        env,
                        captures,
                    });
                }
                let next_env = env.push_scope();
                for (p, v) in params.iter().zip(bound.into_iter()) {
                    self.bind_closure_param(p, v, &next_env, span)?;
                }
                self.eval_and_force(&body, &next_env)
            }
            other => {
                let mut forced = Vec::with_capacity(args.len());
                for a in args {
                    forced.push(self.deep_force(a)?);
                }
                self.apply_builtin(other, forced, span)
            }
        }
    }

    fn apply_builtin(&self, func: Value, args: Vec<Value>, span: Span) -> Result<Value> {
        match func {
            Value::Builtin {
                name,
                arity,
                mut bound,
                func,
            } => {
                bound.extend(args);
                if bound.len() > arity {
                    return Err(Diagnostic::new(
                        ErrorKind::Eval,
                        format!(
                            "builtin `{}` expected {} argument(s), got {}",
                            name,
                            arity,
                            bound.len()
                        ),
                        Some(span),
                    ));
                }
                if bound.len() < arity {
                    return Ok(Value::Builtin {
                        name,
                        arity,
                        bound,
                        func,
                    });
                }
                func(&bound).map_err(|mut d| {
                    if d.span.is_none() {
                        d.span = Some(span);
                    }
                    d
                })
            }
            other => Err(Diagnostic::new(
                ErrorKind::Eval,
                format!("cannot call value of type {}", other.type_name()),
                Some(span),
            )),
        }
    }

    fn eval_binary(&self, op: BinaryOp, l: Value, r: Value, span: Span) -> Result<Value> {
        match op {
            BinaryOp::Add => match (l, r) {
                (Value::Int(a), Value::Int(b)) => Ok(Value::Int(a + b)),
                (Value::Float(a), Value::Float(b)) => Ok(Value::Float(a + b)),
                (Value::Int(a), Value::Float(b)) => Ok(Value::Float(a as f64 + b)),
                (Value::Float(a), Value::Int(b)) => Ok(Value::Float(a + b as f64)),
                (a, b) => Err(bin_err("+", &a, &b, span)),
            },
            BinaryOp::Sub => match (l, r) {
                (Value::Int(a), Value::Int(b)) => Ok(Value::Int(a - b)),
                (Value::Float(a), Value::Float(b)) => Ok(Value::Float(a - b)),
                (Value::Int(a), Value::Float(b)) => Ok(Value::Float(a as f64 - b)),
                (Value::Float(a), Value::Int(b)) => Ok(Value::Float(a - b as f64)),
                (a, b) => Err(bin_err("-", &a, &b, span)),
            },
            BinaryOp::Mul => match (l, r) {
                (Value::Int(a), Value::Int(b)) => Ok(Value::Int(a * b)),
                (Value::Float(a), Value::Float(b)) => Ok(Value::Float(a * b)),
                (Value::Int(a), Value::Float(b)) => Ok(Value::Float(a as f64 * b)),
                (Value::Float(a), Value::Int(b)) => Ok(Value::Float(a * b as f64)),
                (a, b) => Err(bin_err("*", &a, &b, span)),
            },
            BinaryOp::Div => match (l, r) {
                (Value::Int(_), Value::Int(0)) => Err(Diagnostic::new(
                    ErrorKind::Eval,
                    "division by zero",
                    Some(span),
                )),
                (Value::Int(a), Value::Int(b)) => Ok(Value::Int(a / b)),
                (Value::Float(a), Value::Float(b)) => Ok(Value::Float(a / b)),
                (Value::Int(a), Value::Float(b)) => Ok(Value::Float(a as f64 / b)),
                (Value::Float(a), Value::Int(b)) => Ok(Value::Float(a / b as f64)),
                (a, b) => Err(bin_err("/", &a, &b, span)),
            },
            BinaryOp::Mod => match (l, r) {
                (Value::Int(_), Value::Int(0)) => Err(Diagnostic::new(
                    ErrorKind::Eval,
                    "modulo by zero",
                    Some(span),
                )),
                (Value::Int(a), Value::Int(b)) => Ok(Value::Int(a % b)),
                (a, b) => Err(bin_err("%", &a, &b, span)),
            },
            BinaryOp::Concat => match (l, r) {
                (Value::Str(a), Value::Str(b)) => Ok(Value::Str(format!("{}{}", a, b))),
                (Value::List(mut a), Value::List(b)) => {
                    a.extend(b);
                    Ok(Value::List(a))
                }
                (a, b) => Err(bin_err("++", &a, &b, span)),
            },
            BinaryOp::Merge => match (l, r) {
                (Value::Record(mut a), Value::Record(b)) => {
                    for (k, v) in b {
                        a.insert(k, v);
                    }
                    Ok(Value::Record(a))
                }
                (a, b) => Err(bin_err("//", &a, &b, span)),
            },
            BinaryOp::Eq => Ok(Value::Bool(self.values_equal(l, r)?)),
            BinaryOp::NotEq => Ok(Value::Bool(!self.values_equal(l, r)?)),
            BinaryOp::Lt => Ok(Value::Bool(compare_vals(&l, &r, span)? < 0)),
            BinaryOp::LtEq => Ok(Value::Bool(compare_vals(&l, &r, span)? <= 0)),
            BinaryOp::Gt => Ok(Value::Bool(compare_vals(&l, &r, span)? > 0)),
            BinaryOp::GtEq => Ok(Value::Bool(compare_vals(&l, &r, span)? >= 0)),
            BinaryOp::And | BinaryOp::Or | BinaryOp::Coalesce | BinaryOp::Pipe => unreachable!(),
        }
    }

    fn values_equal(&self, a: Value, b: Value) -> Result<bool> {
        let a = self.deep_force(a)?;
        let b = self.deep_force(b)?;
        Ok(match (a, b) {
            (Value::Int(x), Value::Int(y)) => x == y,
            (Value::Float(x), Value::Float(y)) => x == y,
            (Value::Int(x), Value::Float(y)) => (x as f64) == y,
            (Value::Float(x), Value::Int(y)) => x == (y as f64),
            (Value::Str(x), Value::Str(y)) => x == y,
            (Value::Bool(x), Value::Bool(y)) => x == y,
            (Value::Null, Value::Null) => true,
            (Value::List(xs), Value::List(ys)) => {
                if xs.len() != ys.len() {
                    return Ok(false);
                }
                for (x, y) in xs.into_iter().zip(ys.into_iter()) {
                    if !self.values_equal(x, y)? {
                        return Ok(false);
                    }
                }
                true
            }
            (Value::Record(m1), Value::Record(m2)) => {
                if m1.len() != m2.len() {
                    return Ok(false);
                }
                for (k, v1) in m1 {
                    let Some(v2) = m2.get(&k) else {
                        return Ok(false);
                    };
                    if !self.values_equal(v1, v2.clone())? {
                        return Ok(false);
                    }
                }
                true
            }
            (
                Value::Newtype {
                    name: n1,
                    inner: i1,
                },
                Value::Newtype {
                    name: n2,
                    inner: i2,
                },
            ) => n1 == n2 && self.values_equal(*i1, *i2)?,
            (
                Value::Struct {
                    name: n1,
                    fields: f1,
                },
                Value::Struct {
                    name: n2,
                    fields: f2,
                },
            ) => {
                if n1 != n2 || f1.len() != f2.len() {
                    return Ok(false);
                }
                for (k, v1) in f1 {
                    let Some(v2) = f2.get(&k) else {
                        return Ok(false);
                    };
                    if !self.values_equal(v1, v2.clone())? {
                        return Ok(false);
                    }
                }
                true
            }
            (
                Value::EnumVariant {
                    enum_name: e1,
                    variant: v1,
                    payload: p1,
                },
                Value::EnumVariant {
                    enum_name: e2,
                    variant: v2,
                    payload: p2,
                },
            ) => {
                if e1 != e2 || v1 != v2 {
                    return Ok(false);
                }
                match (p1, p2) {
                    (None, None) => true,
                    (Some(a), Some(b)) => self.values_equal(*a, *b)?,
                    _ => false,
                }
            }
            _ => false,
        })
    }

    fn match_pattern(&self, pat: &Pattern, val: &Value, env: &Env) -> Result<bool> {
        let val = self.force(val.clone())?;
        match pat {
            Pattern::Wildcard(_) => Ok(true),
            Pattern::Ident(name, _) => {
                env.define(name.clone(), val);
                Ok(true)
            }
            Pattern::Literal(lit, _) => Ok(match (lit, &val) {
                (Literal::Int(a), Value::Int(b)) => a == b,
                (Literal::Float(a), Value::Float(b)) => a == b,
                (Literal::Str(a), Value::Str(b)) => a == b,
                (Literal::Bool(a), Value::Bool(b)) => a == b,
                (Literal::Null, Value::Null) => true,
                _ => false,
            }),
            Pattern::List { elems, rest, .. } => {
                let Value::List(items) = val else {
                    return Ok(false);
                };
                if rest.is_some() {
                    if items.len() < elems.len() {
                        return Ok(false);
                    }
                } else if items.len() != elems.len() {
                    return Ok(false);
                }
                for (p, item) in elems.iter().zip(items.iter()) {
                    if !self.match_pattern(p, item, env)? {
                        return Ok(false);
                    }
                }
                if let Some(rest_name) = rest {
                    env.define(rest_name.clone(), Value::List(items[elems.len()..].to_vec()));
                }
                Ok(true)
            }
            Pattern::Record { fields, .. } => {
                let Value::Record(map) = val else {
                    return Ok(false);
                };
                for (k, p) in fields {
                    let Some(v) = map.get(k) else {
                        return Ok(false);
                    };
                    if !self.match_pattern(p, v, env)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            Pattern::Newtype { name, inner, .. } => {
                if let Value::Newtype {
                    name: vname,
                    inner: vinner,
                } = val
                {
                    if &vname == name {
                        return self.match_pattern(inner, &vinner, env);
                    }
                }
                Ok(false)
            }
            Pattern::EnumVariant {
                enum_name,
                variant,
                payload,
                ..
            } => {
                if let Value::EnumVariant {
                    enum_name: ve,
                    variant: vv,
                    payload: vp,
                } = val
                {
                    if &ve == enum_name && &vv == variant {
                        return match (payload, vp) {
                            (None, None) => Ok(true),
                            (Some(p), Some(v)) => self.match_pattern(p, &v, env),
                            _ => Ok(false),
                        };
                    }
                }
                Ok(false)
            }
            Pattern::Struct { name, fields, .. } => {
                let Value::Struct {
                    name: sname,
                    fields: map,
                } = val
                else {
                    return Ok(false);
                };
                if &sname != name {
                    return Ok(false);
                }
                for (k, p) in fields {
                    let Some(v) = map.get(k) else {
                        return Ok(false);
                    };
                    if !self.match_pattern(p, v, env)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            Pattern::Or { left, right, .. } => {
                if self.match_pattern(left, &val, env)? {
                    Ok(true)
                } else {
                    self.match_pattern(right, &val, env)
                }
            }
        }
    }

    fn bind_closure_param(
        &self,
        param: &ClosureParam,
        val: Value,
        env: &Env,
        span: Span,
    ) -> Result<()> {
        match param {
            ClosureParam::Ident(name) => {
                env.define(name.clone(), val);
                Ok(())
            }
            ClosureParam::Record(fields) => {
                let forced = self.force(val)?;
                let map = match forced {
                    Value::Record(m) | Value::Struct { fields: m, .. } => m,
                    other => {
                        return Err(Diagnostic::new(
                            ErrorKind::Eval,
                            format!(
                                "expected record for destructuring parameter, got {}",
                                other.type_name()
                            ),
                            Some(span),
                        ));
                    }
                };
                for f in fields {
                    let fv = map.get(f).cloned().ok_or_else(|| {
                        Diagnostic::new(
                            ErrorKind::Eval,
                            format!("missing required record field `{}` in function argument", f),
                            Some(span),
                        )
                    })?;
                    env.define(f.clone(), fv);
                }
                Ok(())
            }
        }
    }
}

fn bind_explicit_imports(
    env: &Env,
    module: &Value,
    items: &[ImportSpec],
    source: &str,
) -> Result<()> {
    let Some(exports) = module.as_record() else {
        return Err(Diagnostic::new(
            ErrorKind::Import,
            format!("imported module `{}` did not evaluate to a record", source),
            None,
        ));
    };
    for spec in items {
        let Some(val) = exports.get(&spec.name) else {
            return Err(Diagnostic::new(
                ErrorKind::Import,
                format!("module `{}` has no exported item `{}`", source, spec.name),
                Some(spec.span),
            ));
        };
        env.define(spec.local_name().to_string(), val.clone());
    }
    Ok(())
}


fn param_to_closure_param(p: &Param) -> ClosureParam {
    match p {
        Param::Ident { name, .. } => ClosureParam::Ident(name.clone()),
        Param::Record { fields, .. } => {
            ClosureParam::Record(fields.iter().map(|(k, _)| k.clone()).collect())
        }
    }
}

fn register_enum_constructors(env: &Env, enum_name: &str, variants: &[EnumVariantDecl]) {
    for v in variants {
        let key = format!("{}::{}", enum_name, v.name);
        let e_name = enum_name.to_string();
        let v_name = v.name.clone();
        let val = match &v.payload {
            EnumVariantPayload::Unit => Value::EnumVariant {
                enum_name: e_name,
                variant: v_name,
                payload: None,
            },
            EnumVariantPayload::Tuple(ts) => {
                let arity = ts.len().max(1);
                Value::Builtin {
                    name: key.clone(),
                    arity,
                    bound: Vec::new(),
                    func: Arc::new(move |args| {
                        let payload = if args.len() == 1 {
                            args[0].clone()
                        } else {
                            Value::List(args.to_vec())
                        };
                        Ok(Value::EnumVariant {
                            enum_name: e_name.clone(),
                            variant: v_name.clone(),
                            payload: Some(Box::new(payload)),
                        })
                    }),
                }
            }
            EnumVariantPayload::Struct(_) => Value::Builtin {
                name: key.clone(),
                arity: 1,
                bound: Vec::new(),
                func: Arc::new(move |args| {
                    Ok(Value::EnumVariant {
                        enum_name: e_name.clone(),
                        variant: v_name.clone(),
                        payload: Some(Box::new(args[0].clone())),
                    })
                }),
            },
        };
        env.define(key, val);
    }
}

fn value_to_interp_string(val: &Value) -> Result<String> {
    match val {
        Value::Str(s) => Ok(s.clone()),
        Value::Int(n) => Ok(n.to_string()),
        Value::Float(f) => Ok(f.to_string()),
        Value::Bool(b) => Ok(b.to_string()),
        Value::Newtype { inner, .. } => value_to_interp_string(inner),
        Value::EnumVariant { variant, payload: None, .. } => Ok(variant.clone()),
        other => Err(Diagnostic::new(
            ErrorKind::Eval,
            format!("cannot interpolate value of type {} into string", other.type_name()),
            None,
        )),
    }
}

fn collect_free_vars(
    expr: &Expr,
    bound: &std::collections::BTreeSet<String>,
    free: &mut std::collections::BTreeSet<String>,
) {
    match &expr.kind {
        ExprKind::Literal(_) | ExprKind::Import(_) | ExprKind::EnumPath { .. } => {}
        ExprKind::StringInterp(parts) => {
            for part in parts {
                if let StringPart::Expr(e) = part {
                    collect_free_vars(e, bound, free);
                }
            }
        }
        ExprKind::Var(name) => {
            if !bound.contains(name) {
                free.insert(name.clone());
            }
        }
        ExprKind::List(items) => {
            for i in items {
                collect_free_vars(i, bound, free);
            }
        }
        ExprKind::Record(fields) | ExprKind::StructInit { fields, .. } => {
            for (_, v) in fields {
                collect_free_vars(v, bound, free);
            }
        }
        ExprKind::LetIn { bindings, body } => {
            let mut inner_bound = bound.clone();
            for (n, _, _) in bindings {
                inner_bound.insert(n.clone());
            }
            for (_, _, v) in bindings {
                collect_free_vars(v, &inner_bound, free);
            }
            collect_free_vars(body, &inner_bound, free);
        }
        ExprKind::Lambda { params, body, .. } => {
            let mut inner_bound = bound.clone();
            for p in params {
                match p {
                    Param::Ident { name, .. } => {
                        inner_bound.insert(name.clone());
                    }
                    Param::Record { fields, .. } => {
                        for (k, _) in fields {
                            inner_bound.insert(k.clone());
                        }
                    }
                }
            }
            collect_free_vars(body, &inner_bound, free);
        }
        ExprKind::Call { callee, args } => {
            collect_free_vars(callee, bound, free);
            for a in args {
                collect_free_vars(a, bound, free);
            }
        }
        ExprKind::Field { target, .. } => collect_free_vars(target, bound, free),
        ExprKind::Index { target, index } => {
            collect_free_vars(target, bound, free);
            collect_free_vars(index, bound, free);
        }
        ExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            collect_free_vars(cond, bound, free);
            collect_free_vars(then_branch, bound, free);
            collect_free_vars(else_branch, bound, free);
        }
        ExprKind::Match { scrutinee, arms } => {
            collect_free_vars(scrutinee, bound, free);
            for arm in arms {
                let mut arm_bound = bound.clone();
                collect_pattern_binds(&arm.pattern, &mut arm_bound);
                if let Some(g) = &arm.guard {
                    collect_free_vars(g, &arm_bound, free);
                }
                collect_free_vars(&arm.body, &arm_bound, free);
            }
        }
        ExprKind::Unary { expr, .. } => collect_free_vars(expr, bound, free),
        ExprKind::Binary { left, right, .. } => {
            collect_free_vars(left, bound, free);
            collect_free_vars(right, bound, free);
        }
    }
}

fn collect_pattern_binds(pat: &Pattern, bound: &mut std::collections::BTreeSet<String>) {
    match pat {
        Pattern::Wildcard(_) | Pattern::Literal(_, _) => {}
        Pattern::Ident(n, _) => {
            bound.insert(n.clone());
        }
        Pattern::List { elems, rest, .. } => {
            for e in elems {
                collect_pattern_binds(e, bound);
            }
            if let Some(r) = rest {
                bound.insert(r.clone());
            }
        }
        Pattern::Record { fields, .. } | Pattern::Struct { fields, .. } => {
            for (_, p) in fields {
                collect_pattern_binds(p, bound);
            }
        }
        Pattern::Newtype { inner, .. } => collect_pattern_binds(inner, bound),
        Pattern::EnumVariant { payload, .. } => {
            if let Some(p) = payload {
                collect_pattern_binds(p, bound);
            }
        }
        Pattern::Or { left, right, .. } => {
            collect_pattern_binds(left, bound);
            collect_pattern_binds(right, bound);
        }
    }
}
fn make_thunk(expr: Expr, env: Env) -> Value {
    Value::Thunk(Arc::new(Mutex::new(ThunkState::Unevaluated {
        expr: Arc::new(expr),
        env,
    })))
}

fn builtin<F>(name: &str, arity: usize, func: F) -> Value
where
    F: Fn(&[Value]) -> Result<Value> + Send + Sync + 'static,
{
    let f: BuiltinFn = Arc::new(func);
    Value::Builtin {
        name: name.to_string(),
        arity,
        bound: Vec::new(),
        func: f,
    }
}

fn expect_str<'a>(val: &'a Value, ctx: &str) -> Result<&'a str> {
    val.as_str()
        .ok_or_else(|| type_err(ctx, "String", val))
}

fn expect_int(val: &Value, ctx: &str) -> Result<i64> {
    val.as_int()
        .ok_or_else(|| type_err(ctx, "Int", val))
}

fn expect_list<'a>(val: &'a Value, ctx: &str) -> Result<&'a [Value]> {
    val.as_list()
        .ok_or_else(|| type_err(ctx, "List", val))
}

fn expect_record<'a>(val: &'a Value, ctx: &str) -> Result<&'a BTreeMap<String, Value>> {
    val.as_record()
        .ok_or_else(|| type_err(ctx, "Record", val))
}

fn type_err(ctx: &str, expected: &str, got: &Value) -> Diagnostic {
    Diagnostic::new(
        ErrorKind::Eval,
        format!("{}: expected {}, got {}", ctx, expected, got.type_name()),
        None,
    )
}

fn bin_err(op: &str, a: &Value, b: &Value, span: Span) -> Diagnostic {
    Diagnostic::new(
        ErrorKind::Eval,
        format!(
            "operator `{}` cannot be applied to {} and {}",
            op,
            a.type_name(),
            b.type_name()
        ),
        Some(span),
    )
}

fn compare_vals(a: &Value, b: &Value, span: Span) -> Result<i8> {
    match (a, b) {
        (Value::Int(x), Value::Int(y)) => Ok(x.cmp(y) as i8),
        (Value::Float(x), Value::Float(y)) => {
            Ok(x.partial_cmp(y).map(|o| o as i8).unwrap_or(0))
        }
        (Value::Int(x), Value::Float(y)) => {
            Ok((*x as f64).partial_cmp(y).map(|o| o as i8).unwrap_or(0))
        }
        (Value::Float(x), Value::Int(y)) => {
            Ok(x.partial_cmp(&(*y as f64)).map(|o| o as i8).unwrap_or(0))
        }
        (Value::Str(x), Value::Str(y)) => Ok(x.cmp(y) as i8),
        _ => Err(Diagnostic::new(
            ErrorKind::Eval,
            format!("cannot compare {} and {}", a.type_name(), b.type_name()),
            Some(span),
        )),
    }
}

fn ensure_table(root: &mut BTreeMap<String, Value>, path: &[String]) -> Result<()> {
    let mut current = root;
    for seg in path {
        let entry = current
            .entry(seg.clone())
            .or_insert_with(|| Value::Record(BTreeMap::new()));
        match entry {
            Value::Record(map) => current = map,
            _ => {
                return Err(Diagnostic::new(
                    ErrorKind::Eval,
                    format!("section `[{}]` conflicts with existing non-table key `{}`", path.join("."), seg),
                    None,
                ));
            }
        }
    }
    Ok(())
}

fn push_array_table(root: &mut BTreeMap<String, Value>, path: &[String]) -> Result<()> {
    let (last, prefix) = path.split_last().ok_or_else(|| {
        Diagnostic::new(ErrorKind::Eval, "empty array section header", None)
    })?;
    let mut current = root;
    for seg in prefix {
        let entry = current
            .entry(seg.clone())
            .or_insert_with(|| Value::Record(BTreeMap::new()));
        match entry {
            Value::Record(map) => current = map,
            _ => {
                return Err(Diagnostic::new(
                    ErrorKind::Eval,
                    format!("section `[[{}]]` conflicts with non-table key `{}`", path.join("."), seg),
                    None,
                ));
            }
        }
    }
    let arr = current
        .entry(last.clone())
        .or_insert_with(|| Value::List(Vec::new()));
    match arr {
        Value::List(items) => {
            items.push(Value::Record(BTreeMap::new()));
            Ok(())
        }
        _ => Err(Diagnostic::new(
            ErrorKind::Eval,
            format!("section `[[{}]]` conflicts with existing non-list key", path.join(".")),
            None,
        )),
    }
}

fn insert_in_last_array_table(
    root: &mut BTreeMap<String, Value>,
    section: &[String],
    field_path: &[String],
    value: Value,
    span: Span,
) -> Result<()> {
    let (last, prefix) = section.split_last().unwrap();
    let mut current = root;
    for seg in prefix {
        match current.get_mut(seg) {
            Some(Value::Record(m)) => current = m,
            _ => {
                return Err(Diagnostic::new(
                    ErrorKind::Eval,
                    format!("missing parent table `{}`", seg),
                    Some(span),
                ));
            }
        }
    }
    let Some(Value::List(items)) = current.get_mut(last) else {
        return Err(Diagnostic::new(
            ErrorKind::Eval,
            format!("missing array table `[[{}]]`", section.join(".")),
            Some(span),
        ));
    };
    let Some(Value::Record(table)) = items.last_mut() else {
        return Err(Diagnostic::new(
            ErrorKind::Eval,
            format!("empty array table `[[{}]]`", section.join(".")),
            Some(span),
        ));
    };
    insert_path(table, field_path, value, span)
}

fn insert_path(
    root: &mut BTreeMap<String, Value>,
    path: &[String],
    value: Value,
    span: Span,
) -> Result<()> {
    let (last, prefix) = path.split_last().unwrap();
    let mut current = root;
    for seg in prefix {
        let entry = current
            .entry(seg.clone())
            .or_insert_with(|| Value::Record(BTreeMap::new()));
        match entry {
            Value::Record(m) => current = m,
            _ => {
                return Err(Diagnostic::new(
                    ErrorKind::Eval,
                    format!("key `{}` is not a record", seg),
                    Some(span),
                ));
            }
        }
    }
    current.insert(last.clone(), value);
    Ok(())
}

fn value_to_type_name(val: &Value) -> Result<String> {
    match val {
        Value::Str(s) => Ok(s.clone()),
        Value::Builtin { name, .. } => Ok(name.clone()),
        other => Err(Diagnostic::new(
            ErrorKind::Eval,
            format!(
                "expected a schema type descriptor (e.g. `types.String` or a declared type name), got {}",
                other.type_name()
            ),
            None,
        )),
    }
}
