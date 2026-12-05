use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use crate::ast::{Document, EnumVariantDecl, EnumVariantPayload, Item, TypeExpr};
use crate::eval::Evaluator;
use crate::parser::Parser;
use crate::span::{Diagnostic, ErrorKind, Result};
use crate::types::TypeChecker;
use crate::value::{ImportResolver, StdlibProvider, Value};

/// Built-in meta-schema identifier.
pub const META_SCHEMA_NAME: &str = "usl-schema";

/// Parsed USL Schema definition (itself a USL document using native `newtype`, `struct`, `enum` declarations!).
#[derive(Debug, Clone)]
pub struct Schema {
    pub name: String,
    pub description: Option<String>,
    pub newtypes: BTreeMap<String, String>,
    pub structs: BTreeMap<String, Vec<(String, String, bool)>>,
    pub enums: BTreeMap<String, Vec<SchemaEnumVariant>>,
    pub fields: BTreeMap<String, FieldSpec>,
    pub allow_extra: bool,
}

#[derive(Debug, Clone)]
pub struct SchemaEnumVariant {
    pub name: String,
    pub payload: SchemaEnumPayload,
}

#[derive(Debug, Clone)]
pub enum SchemaEnumPayload {
    Unit,
    Tuple(Vec<String>),
    Struct(Vec<(String, String)>),
}

#[derive(Debug, Clone)]
pub struct FieldSpec {
    pub ty: SchemaType,
    pub required: bool,
    pub default: Option<Value>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub enum_values: Option<Vec<Value>>,
    pub description: Option<String>,
}

#[derive(Debug, Clone)]
pub enum SchemaType {
    Int,
    Float,
    String,
    Bool,
    Null,
    Any,
    Fn,
    Path,
    Newtype(String),
    Struct(String),
    Enum(String),
    List(Box<SchemaType>),
    Map(Box<SchemaType>),
    Record {
        fields: BTreeMap<String, FieldSpec>,
        allow_extra: bool,
    },
    Optional(Box<SchemaType>),
}

impl Schema {
    /// Load and validate a schema file (verifying it conforms to `usl-schema`).
    pub fn load(
        specifier: &str,
        base_dir: Option<&Path>,
        stdlib: Arc<dyn StdlibProvider>,
        resolver: Arc<dyn ImportResolver>,
    ) -> Result<Self> {
        if specifier == META_SCHEMA_NAME {
            return Ok(Self::meta_schema());
        }
        let resolved = resolver.resolve(specifier, base_dir)?;
        let parsed = Parser::parse_str(&resolved.content)
            .map_err(|d| d.with_file(resolved.id.clone()))?;
        let doc = crate::desugar::desugar_document(
            &parsed,
            Some(resolver.as_ref()),
            resolved.base_dir.as_deref(),
        )
        .map_err(|d| d.with_file(resolved.id.clone()))?;
        let mut tc = TypeChecker::new();
        tc.check_document_with_resolver(
            &doc,
            Some(resolver.as_ref()),
            resolved.base_dir.as_deref(),
        )
        .map_err(|d| d.with_file(resolved.id.clone()))?;
        let eval = Evaluator::new(stdlib, resolver, resolved.base_dir);
        let out = eval
            .eval_document(&doc)
            .map_err(|d| d.with_file(resolved.id.clone()))?;

        if let Some(sref) = &out.schema_ref {
            if sref != META_SCHEMA_NAME {
                return Err(Diagnostic::new(
                    ErrorKind::Schema,
                    format!(
                        "schema file `{}` declares `@schema({:?})`, expected `@schema(\"usl-schema\")`",
                        resolved.id, sref
                    ),
                    None,
                ));
            }
        }
        let meta = Self::meta_schema();
        meta.validate(&out.value)
            .map_err(|d| d.with_file(resolved.id.clone()))?;

        Self::from_doc_and_value(&doc, &out.value).map_err(|d| d.with_file(resolved.id))
    }

    /// Built-in `usl-schema` meta-schema that validates schema files themselves.
    /// Notice: no `[types]` section — schemas declare types natively with `newtype`, `struct`, and `enum`.
    pub fn meta_schema() -> Self {
        let mut meta_fields = BTreeMap::new();
        meta_fields.insert("name".into(), FieldSpec::simple(SchemaType::String, true));
        meta_fields.insert(
            "description".into(),
            FieldSpec::simple(SchemaType::String, false),
        );
        meta_fields.insert(
            "allow_extra".into(),
            FieldSpec::simple(SchemaType::Bool, false),
        );

        let mut fields = BTreeMap::new();
        fields.insert(
            "meta".into(),
            FieldSpec::simple(
                SchemaType::Record {
                    fields: meta_fields,
                    allow_extra: true,
                },
                true,
            ),
        );
        fields.insert(
            "fields".into(),
            FieldSpec::simple(SchemaType::Map(Box::new(SchemaType::Any)), true),
        );

        Self {
            name: "UslSchema".into(),
            description: Some("Built-in meta-schema for USL schema definitions".into()),
            newtypes: BTreeMap::new(),
            structs: BTreeMap::new(),
            enums: BTreeMap::new(),
            fields,
            allow_extra: false,
        }
    }

    pub fn from_doc_and_value(doc: &Document, val: &Value) -> Result<Self> {
        // Extract native USL type declarations (`newtype`, `struct`, `enum`) from the schema file AST
        let mut newtypes = BTreeMap::new();
        let mut structs = BTreeMap::new();
        let mut enums = BTreeMap::new();

        for item in &doc.items {
            match item {
                Item::Newtype { name, inner, .. } => {
                    newtypes.insert(name.clone(), type_expr_to_string(inner));
                }
                Item::StructDecl { name, fields, .. } => {
                    let fs = fields
                        .iter()
                        .map(|(k, te, opt)| (k.clone(), type_expr_to_string(te), *opt))
                        .collect();
                    structs.insert(name.clone(), fs);
                }
                Item::EnumDecl { name, variants, .. } => {
                    let vs = variants.iter().map(enum_variant_to_schema).collect();
                    enums.insert(name.clone(), vs);
                }
                _ => {}
            }
        }

        let root = val.as_record().ok_or_else(|| {
            Diagnostic::new(ErrorKind::Schema, "schema root must be a record", None)
        })?;
        let meta = root
            .get("meta")
            .and_then(|v| v.as_record())
            .ok_or_else(|| {
                Diagnostic::new(ErrorKind::Schema, "schema missing `[meta]` section", None)
            })?;
        let name = meta
            .get("name")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                Diagnostic::new(ErrorKind::Schema, "schema missing `meta.name` string", None)
            })?
            .to_string();
        let description = meta
            .get("description")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let allow_extra = meta
            .get("allow_extra")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        let fields_map = root
            .get("fields")
            .and_then(|v| v.as_record())
            .ok_or_else(|| {
                Diagnostic::new(ErrorKind::Schema, "schema missing `[fields]` section", None)
            })?;
        let mut fields = BTreeMap::new();
        for (fname, fval) in fields_map {
            fields.insert(
                fname.clone(),
                parse_field_spec(fname, fval, &newtypes, &structs, &enums)?,
            );
        }

        Ok(Self {
            name,
            description,
            newtypes,
            structs,
            enums,
            fields,
            allow_extra,
        })
    }

    pub fn validate(&self, val: &Value) -> Result<()> {
        validate_record(
            "",
            val,
            &self.fields,
            self.allow_extra,
            &self.newtypes,
            &self.structs,
            &self.enums,
        )
    }

    pub fn apply_defaults(&self, val: &mut Value) {
        if let Value::Record(map) = val {
            apply_record_defaults(map, &self.fields);
        }
    }

    /// Generate idiomatic Rust structs, newtypes, and enums (`#[derive(Debug, Clone, serde::Deserialize)]`)
    /// directly from this USL schema.
    pub fn generate_rust_types(&self) -> String {
        let mut out = String::new();
        let mut emitted_structs = Vec::new();

        // 1. Emit user-defined newtypes declared via `newtype Foo = ...`
        for (nt_name, inner) in &self.newtypes {
            if nt_name == "Path" {
                continue;
            }
            let inner_rs = map_type_str_to_rust(inner);
            out.push_str(&format!(
                "#[derive(Debug, Clone, PartialEq, serde::Deserialize)]\n#[serde(transparent)]\npub struct {}(pub {});\n\n",
                to_pascal_case(nt_name),
                inner_rs
            ));
        }

        // 2. Emit user-defined enums declared via `enum Foo { ... }`
        for (ename, variants) in &self.enums {
            out.push_str("#[derive(Debug, Clone, PartialEq, serde::Deserialize)]\n");
            out.push_str(&format!("pub enum {} {{\n", to_pascal_case(ename)));
            for v in variants {
                let vname = to_pascal_case(&v.name);
                match &v.payload {
                    SchemaEnumPayload::Unit => {
                        out.push_str(&format!("    {},\n", vname));
                    }
                    SchemaEnumPayload::Tuple(ts) => {
                        let inner: Vec<String> =
                            ts.iter().map(|t| map_type_str_to_rust(t)).collect();
                        out.push_str(&format!("    {}({}),\n", vname, inner.join(", ")));
                    }
                    SchemaEnumPayload::Struct(fs) => {
                        out.push_str(&format!("    {} {{\n", vname));
                        for (fk, ft) in fs {
                            out.push_str(&format!(
                                "        {}: {},\n",
                                sanitize_rust_ident(fk),
                                map_type_str_to_rust(ft)
                            ));
                        }
                        out.push_str("    },\n");
                    }
                }
            }
            out.push_str("}\n\n");
        }

        // 3. Emit user-defined structs declared via `struct Foo { ... }`
        for (sname, sfields) in &self.structs {
            out.push_str("#[derive(Debug, Clone, PartialEq, serde::Deserialize)]\n");
            out.push_str(&format!("pub struct {} {{\n", to_pascal_case(sname)));
            for (fk, ft, opt) in sfields {
                let rust_ident = sanitize_rust_ident(fk);
                if rust_ident != *fk {
                    out.push_str(&format!("    #[serde(rename = {:?})]\n", fk));
                }
                let mut rs_ty = map_type_str_to_rust(ft);
                if *opt && !rs_ty.starts_with("Option<") {
                    out.push_str("    #[serde(default)]\n");
                    rs_ty = format!("Option<{}>", rs_ty);
                }
                out.push_str(&format!("    pub {}: {},\n", rust_ident, rs_ty));
            }
            out.push_str("}\n\n");
        }

        // 4. Emit root and nested field structs
        let root_name = to_pascal_case(&self.name);
        emit_record_struct(&root_name, &self.fields, &mut emitted_structs);

        for s in emitted_structs {
            out.push_str(&s);
            out.push('\n');
        }
        out
    }
}

impl FieldSpec {
    fn simple(ty: SchemaType, required: bool) -> Self {
        Self {
            ty,
            required,
            default: None,
            min: None,
            max: None,
            enum_values: None,
            description: None,
        }
    }
}

fn enum_variant_to_schema(v: &EnumVariantDecl) -> SchemaEnumVariant {
    let payload = match &v.payload {
        EnumVariantPayload::Unit => SchemaEnumPayload::Unit,
        EnumVariantPayload::Tuple(ts) => {
            SchemaEnumPayload::Tuple(ts.iter().map(type_expr_to_string).collect())
        }
        EnumVariantPayload::Struct(fs) => SchemaEnumPayload::Struct(
            fs.iter()
                .map(|(k, t)| (k.clone(), type_expr_to_string(t)))
                .collect(),
        ),
    };
    SchemaEnumVariant {
        name: v.name.clone(),
        payload,
    }
}

fn type_expr_to_string(te: &TypeExpr) -> String {
    match te {
        TypeExpr::Named { name, args, .. } => {
            if args.is_empty() {
                name.clone()
            } else {
                let inner: Vec<String> = args.iter().map(type_expr_to_string).collect();
                format!("{}<{}>", name, inner.join(", "))
            }
        }
        TypeExpr::Optional { inner, .. } => format!("{}?", type_expr_to_string(inner)),
        TypeExpr::List { elem, .. } => format!("[{}]", type_expr_to_string(elem)),
        TypeExpr::Record { .. } => "Record".into(),
        TypeExpr::Fn { .. } => "Fn".into(),
        TypeExpr::Union { .. } => "Any".into(),
        TypeExpr::Literal { .. } => "Any".into(),
    }
}

fn parse_field_spec(
    path: &str,
    val: &Value,
    newtypes: &BTreeMap<String, String>,
    structs: &BTreeMap<String, Vec<(String, String, bool)>>,
    enums: &BTreeMap<String, Vec<SchemaEnumVariant>>,
) -> Result<FieldSpec> {
    let rec = val.as_record().ok_or_else(|| {
        Diagnostic::new(
            ErrorKind::Schema,
            format!("field spec `{}` must be a record", path),
            None,
        )
    })?;

    let required = rec
        .get("required")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let default = rec.get("default").cloned();
    let min = rec.get("min").and_then(val_to_f64);
    let max = rec.get("max").and_then(val_to_f64);
    let enum_values = rec
        .get("enum")
        .and_then(|v| v.as_list())
        .map(|xs| xs.to_vec());
    let description = rec
        .get("description")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let allow_extra = rec
        .get("allow_extra")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let ty = if let Some(sub) = rec.get("fields").and_then(|v| v.as_record()) {
        let mut sub_fields = BTreeMap::new();
        for (k, v) in sub {
            sub_fields.insert(
                k.clone(),
                parse_field_spec(&format!("{}.{}", path, k), v, newtypes, structs, enums)?,
            );
        }
        SchemaType::Record {
            fields: sub_fields,
            allow_extra,
        }
    } else {
        let type_str = match rec.get("type") {
            Some(Value::Str(s)) => s.as_str(),
            Some(Value::Builtin { name, .. }) => name.as_str(),
            _ => {
                return Err(Diagnostic::new(
                    ErrorKind::Schema,
                    format!("field spec `{}` must define `type` or `fields`", path),
                    None,
                ));
            }
        };
        parse_schema_type(path, type_str, rec, newtypes, structs, enums)?
    };

    Ok(FieldSpec {
        ty,
        required,
        default,
        min,
        max,
        enum_values,
        description,
    })
}

fn parse_schema_type(
    path: &str,
    type_str: &str,
    rec: &BTreeMap<String, Value>,
    newtypes: &BTreeMap<String, String>,
    structs: &BTreeMap<String, Vec<(String, String, bool)>>,
    enums: &BTreeMap<String, Vec<SchemaEnumVariant>>,
) -> Result<SchemaType> {
    let trimmed = type_str.trim();
    if let Some(inner) = trimmed.strip_suffix('?') {
        return Ok(SchemaType::Optional(Box::new(parse_schema_type(
            path, inner, rec, newtypes, structs, enums,
        )?)));
    }
    if trimmed.starts_with('[') && trimmed.ends_with(']') {
        let inner = &trimmed[1..trimmed.len() - 1];
        return Ok(SchemaType::List(Box::new(parse_schema_type(
            path, inner, rec, newtypes, structs, enums,
        )?)));
    }
    match trimmed {
        "Int" => Ok(SchemaType::Int),
        "Float" => Ok(SchemaType::Float),
        "String" => Ok(SchemaType::String),
        "Bool" => Ok(SchemaType::Bool),
        "Null" => Ok(SchemaType::Null),
        "Any" => Ok(SchemaType::Any),
        "Fn" => Ok(SchemaType::Fn),
        "Path" => Ok(SchemaType::Path),
        "List" => {
            if let Some(items_val) = rec.get("items") {
                if let Some(s) = items_val.as_str() {
                    Ok(SchemaType::List(Box::new(parse_schema_type(
                        path, s, rec, newtypes, structs, enums,
                    )?)))
                } else {
                    let sub =
                        parse_field_spec(&format!("{}[]", path), items_val, newtypes, structs, enums)?;
                    Ok(SchemaType::List(Box::new(sub.ty)))
                }
            } else {
                Ok(SchemaType::List(Box::new(SchemaType::Any)))
            }
        }
        "Map" => {
            if let Some(val_spec) = rec.get("values") {
                if let Some(s) = val_spec.as_str() {
                    Ok(SchemaType::Map(Box::new(parse_schema_type(
                        path, s, rec, newtypes, structs, enums,
                    )?)))
                } else {
                    let sub =
                        parse_field_spec(&format!("{}.*", path), val_spec, newtypes, structs, enums)?;
                    Ok(SchemaType::Map(Box::new(sub.ty)))
                }
            } else {
                Ok(SchemaType::Map(Box::new(SchemaType::Any)))
            }
        }
        "Record" => {
            let allow_extra = rec
                .get("allow_extra")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            Ok(SchemaType::Record {
                fields: BTreeMap::new(),
                allow_extra,
            })
        }
        other => {
            if newtypes.contains_key(other) {
                Ok(SchemaType::Newtype(other.to_string()))
            } else if structs.contains_key(other) {
                Ok(SchemaType::Struct(other.to_string()))
            } else if enums.contains_key(other) {
                Ok(SchemaType::Enum(other.to_string()))
            } else {
                Err(Diagnostic::new(
                    ErrorKind::Schema,
                    format!("unknown schema type `{}` at `{}`", other, path),
                    None,
                ))
            }
        }
    }
}

fn validate_record(
    prefix: &str,
    val: &Value,
    fields: &BTreeMap<String, FieldSpec>,
    allow_extra: bool,
    newtypes: &BTreeMap<String, String>,
    structs: &BTreeMap<String, Vec<(String, String, bool)>>,
    enums: &BTreeMap<String, Vec<SchemaEnumVariant>>,
) -> Result<()> {
    let map = match val {
        Value::Record(m) | Value::Struct { fields: m, .. } => m,
        _ => {
            return Err(Diagnostic::new(
                ErrorKind::Schema,
                format!(
                    "field `{}` expected Record, got {}",
                    display_path(prefix),
                    val.type_name()
                ),
                None,
            ));
        }
    };

    for (name, spec) in fields {
        let full = join_path(prefix, name);
        match map.get(name) {
            Some(v) => validate_field(&full, v, spec, newtypes, structs, enums)?,
            None => {
                if spec.required && spec.default.is_none() {
                    return Err(Diagnostic::new(
                        ErrorKind::Schema,
                        format!("missing required field `{}`", full),
                        None,
                    ));
                }
            }
        }
    }

    if !allow_extra {
        for key in map.keys() {
            if !fields.contains_key(key) {
                return Err(Diagnostic::new(
                    ErrorKind::Schema,
                    format!(
                        "unexpected field `{}` not allowed by schema",
                        join_path(prefix, key)
                    ),
                    None,
                ));
            }
        }
    }
    Ok(())
}

fn validate_field(
    path: &str,
    val: &Value,
    spec: &FieldSpec,
    newtypes: &BTreeMap<String, String>,
    structs: &BTreeMap<String, Vec<(String, String, bool)>>,
    enums: &BTreeMap<String, Vec<SchemaEnumVariant>>,
) -> Result<()> {
    validate_type(path, val, &spec.ty, newtypes, structs, enums)?;
    if let Some(min) = spec.min {
        if let Some(num) = val_to_f64(val) {
            if num < min {
                return Err(Diagnostic::new(
                    ErrorKind::Schema,
                    format!("field `{}` value {} is less than minimum {}", path, num, min),
                    None,
                ));
            }
        }
    }
    if let Some(max) = spec.max {
        if let Some(num) = val_to_f64(val) {
            if num > max {
                return Err(Diagnostic::new(
                    ErrorKind::Schema,
                    format!("field `{}` value {} exceeds maximum {}", path, num, max),
                    None,
                ));
            }
        }
    }
    if let Some(allowed) = &spec.enum_values {
        if !allowed.iter().any(|a| simple_eq(a, val)) {
            return Err(Diagnostic::new(
                ErrorKind::Schema,
                format!("field `{}` value {:?} is not in allowed enum values", path, val),
                None,
            ));
        }
    }
    Ok(())
}

fn validate_type(
    path: &str,
    val: &Value,
    ty: &SchemaType,
    newtypes: &BTreeMap<String, String>,
    structs: &BTreeMap<String, Vec<(String, String, bool)>>,
    enums: &BTreeMap<String, Vec<SchemaEnumVariant>>,
) -> Result<()> {
    match ty {
        SchemaType::Any => Ok(()),
        SchemaType::Optional(inner) => {
            if matches!(val, Value::Null) {
                Ok(())
            } else {
                validate_type(path, val, inner, newtypes, structs, enums)
            }
        }
        SchemaType::Int => match val {
            Value::Int(_) => Ok(()),
            _ => Err(schema_type_err(path, "Int", val)),
        },
        SchemaType::Float => match val {
            Value::Float(_) | Value::Int(_) => Ok(()),
            _ => Err(schema_type_err(path, "Float", val)),
        },
        SchemaType::String => match val {
            Value::Str(_) => Ok(()),
            _ => Err(schema_type_err(path, "String", val)),
        },
        SchemaType::Bool => match val {
            Value::Bool(_) => Ok(()),
            _ => Err(schema_type_err(path, "Bool", val)),
        },
        SchemaType::Null => match val {
            Value::Null => Ok(()),
            _ => Err(schema_type_err(path, "Null", val)),
        },
        SchemaType::Fn => match val {
            Value::Closure { .. } | Value::Builtin { .. } => Ok(()),
            _ => Err(schema_type_err(path, "Fn", val)),
        },
        SchemaType::Path => match val {
            Value::Newtype { name, inner } if name == "Path" => {
                validate_type(path, inner, &SchemaType::String, newtypes, structs, enums)
            }
            _ => Err(schema_type_err(path, "Path", val)),
        },
        SchemaType::Newtype(expected_name) => match val {
            Value::Newtype { name, inner } if name == expected_name => {
                if let Some(inner_str) = newtypes.get(expected_name) {
                    let inner_ty = parse_schema_type(
                        path,
                        inner_str,
                        &BTreeMap::new(),
                        newtypes,
                        structs,
                        enums,
                    )?;
                    validate_type(path, inner, &inner_ty, newtypes, structs, enums)?;
                }
                Ok(())
            }
            _ => Err(schema_type_err(path, expected_name, val)),
        },
        SchemaType::Struct(expected_name) => match val {
            Value::Struct { name, fields } if name == expected_name => {
                if let Some(spec_fields) = structs.get(expected_name) {
                    for (fk, ft_str, opt) in spec_fields {
                        let fpath = join_path(path, fk);
                        match fields.get(fk) {
                            Some(fv) => {
                                let ft = parse_schema_type(
                                    &fpath,
                                    ft_str,
                                    &BTreeMap::new(),
                                    newtypes,
                                    structs,
                                    enums,
                                )?;
                                validate_type(&fpath, fv, &ft, newtypes, structs, enums)?;
                            }
                            None if !*opt => {
                                return Err(Diagnostic::new(
                                    ErrorKind::Schema,
                                    format!("missing required struct field `{}`", fpath),
                                    None,
                                ));
                            }
                            None => {}
                        }
                    }
                }
                Ok(())
            }
            _ => Err(schema_type_err(path, expected_name, val)),
        },
        SchemaType::Enum(expected_name) => match val {
            Value::EnumVariant {
                enum_name,
                variant,
                payload,
            } if enum_name == expected_name => {
                if let Some(variants) = enums.get(expected_name) {
                    let Some(vspec) = variants.iter().find(|v| &v.name == variant) else {
                        return Err(Diagnostic::new(
                            ErrorKind::Schema,
                            format!(
                                "field `{}` has unknown variant `{}::{}`",
                                path, expected_name, variant
                            ),
                            None,
                        ));
                    };
                    match (&vspec.payload, payload) {
                        (SchemaEnumPayload::Unit, None) => Ok(()),
                        (SchemaEnumPayload::Tuple(ts), Some(p)) if ts.len() == 1 => {
                            let pt = parse_schema_type(
                                path,
                                &ts[0],
                                &BTreeMap::new(),
                                newtypes,
                                structs,
                                enums,
                            )?;
                            validate_type(path, p, &pt, newtypes, structs, enums)
                        }
                        (SchemaEnumPayload::Tuple(_), Some(_))
                        | (SchemaEnumPayload::Struct(_), Some(_)) => Ok(()),
                        _ => Err(Diagnostic::new(
                            ErrorKind::Schema,
                            format!(
                                "field `{}` variant `{}::{}` payload mismatch",
                                path, expected_name, variant
                            ),
                            None,
                        )),
                    }
                } else {
                    Ok(())
                }
            }
            _ => Err(schema_type_err(path, expected_name, val)),
        },
        SchemaType::List(elem_ty) => {
            let items = val
                .as_list()
                .ok_or_else(|| schema_type_err(path, "List", val))?;
            for (idx, item) in items.iter().enumerate() {
                validate_type(
                    &format!("{}[{}]", path, idx),
                    item,
                    elem_ty,
                    newtypes,
                    structs,
                    enums,
                )?;
            }
            Ok(())
        }
        SchemaType::Map(val_ty) => {
            let map = val
                .as_record()
                .ok_or_else(|| schema_type_err(path, "Map", val))?;
            for (k, v) in map {
                validate_type(&join_path(path, k), v, val_ty, newtypes, structs, enums)?;
            }
            Ok(())
        }
        SchemaType::Record {
            fields,
            allow_extra,
        } => validate_record(path, val, fields, *allow_extra, newtypes, structs, enums),
    }
}

fn apply_record_defaults(map: &mut BTreeMap<String, Value>, fields: &BTreeMap<String, FieldSpec>) {
    for (name, spec) in fields {
        if !map.contains_key(name) {
            if let Some(default) = &spec.default {
                map.insert(name.clone(), default.clone());
            }
        }
        if let Some(existing) = map.get_mut(name) {
            if let SchemaType::Record {
                fields: sub_fields, ..
            } = &spec.ty
            {
                if let Value::Record(sub_map) = existing {
                    apply_record_defaults(sub_map, sub_fields);
                }
            }
        }
    }
}

fn emit_record_struct(
    struct_name: &str,
    fields: &BTreeMap<String, FieldSpec>,
    emitted: &mut Vec<String>,
) {
    let mut code = String::new();
    code.push_str("#[derive(Debug, Clone, serde::Deserialize)]\n");
    code.push_str(&format!("pub struct {} {{\n", struct_name));
    for (fname, spec) in fields {
        let rust_ident = sanitize_rust_ident(fname);
        if rust_ident != *fname {
            code.push_str(&format!("    #[serde(rename = {:?})]\n", fname));
        }
        let field_struct_hint = format!("{}{}", struct_name, to_pascal_case(fname));
        let mut rs_ty = schema_type_to_rust(&spec.ty, &field_struct_hint, emitted);
        if !spec.required && spec.default.is_none() && !matches!(spec.ty, SchemaType::Optional(_)) {
            code.push_str("    #[serde(default)]\n");
            rs_ty = format!("Option<{}>", rs_ty);
        }
        code.push_str(&format!("    pub {}: {},\n", rust_ident, rs_ty));
    }
    code.push_str("}\n");
    emitted.push(code);
}

fn schema_type_to_rust(
    ty: &SchemaType,
    struct_hint: &str,
    emitted: &mut Vec<String>,
) -> String {
    match ty {
        SchemaType::Int => "i64".into(),
        SchemaType::Float => "f64".into(),
        SchemaType::String => "String".into(),
        SchemaType::Bool => "bool".into(),
        SchemaType::Null => "()".into(),
        SchemaType::Any | SchemaType::Fn => "usl::Value".into(),
        SchemaType::Path => "std::path::PathBuf".into(),
        SchemaType::Optional(inner) => {
            format!("Option<{}>", schema_type_to_rust(inner, struct_hint, emitted))
        }
        SchemaType::Newtype(name) | SchemaType::Struct(name) | SchemaType::Enum(name) => {
            to_pascal_case(name)
        }
        SchemaType::List(elem) => {
            let item_hint = format!("{}Item", struct_hint);
            format!("Vec<{}>", schema_type_to_rust(elem, &item_hint, emitted))
        }
        SchemaType::Map(val) => {
            let val_hint = format!("{}Entry", struct_hint);
            format!(
                "std::collections::BTreeMap<String, {}>",
                schema_type_to_rust(val, &val_hint, emitted)
            )
        }
        SchemaType::Record { fields, .. } => {
            if fields.is_empty() {
                "std::collections::BTreeMap<String, usl::Value>".into()
            } else {
                emit_record_struct(struct_hint, fields, emitted);
                struct_hint.to_string()
            }
        }
    }
}

fn map_type_str_to_rust(s: &str) -> String {
    let trimmed = s.trim();
    if let Some(inner) = trimmed.strip_suffix('?') {
        return format!("Option<{}>", map_type_str_to_rust(inner));
    }
    if trimmed.starts_with('[') && trimmed.ends_with(']') {
        return format!("Vec<{}>", map_type_str_to_rust(&trimmed[1..trimmed.len() - 1]));
    }
    match trimmed {
        "Int" => "i64".into(),
        "Float" => "f64".into(),
        "Bool" => "bool".into(),
        "String" => "String".into(),
        "Path" => "std::path::PathBuf".into(),
        "Any" | "Fn" => "usl::Value".into(),
        other => to_pascal_case(other),
    }
}

fn to_pascal_case(s: &str) -> String {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                None => String::new(),
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
            }
        })
        .collect()
}

fn sanitize_rust_ident(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| if c.is_alphanumeric() || c == '_' { c } else { '_' })
        .collect();
    match cleaned.as_str() {
        "type" | "match" | "in" | "fn" | "let" | "mod" | "ref" | "self" | "Self" | "super"
        | "crate" | "struct" | "enum" | "trait" | "impl" | "use" | "as" | "if" | "else"
        | "loop" | "while" | "for" | "return" | "break" | "continue" | "where" | "async"
        | "await" | "dyn" | "move" | "pub" | "static" | "const" | "mut" | "unsafe" | "extern" => {
            format!("r#{}", cleaned)
        }
        _ => cleaned,
    }
}

fn schema_type_err(path: &str, expected: &str, got: &Value) -> Diagnostic {
    Diagnostic::new(
        ErrorKind::Schema,
        format!(
            "field `{}` expected `{}`, got `{}`",
            display_path(path),
            expected,
            got.type_name()
        ),
        None,
    )
}

fn display_path(path: &str) -> &str {
    if path.is_empty() { "<root>" } else { path }
}

fn join_path(prefix: &str, seg: &str) -> String {
    if prefix.is_empty() {
        seg.to_string()
    } else {
        format!("{}.{}", prefix, seg)
    }
}

fn val_to_f64(val: &Value) -> Option<f64> {
    match val {
        Value::Int(n) => Some(*n as f64),
        Value::Float(f) => Some(*f),
        _ => None,
    }
}

fn simple_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Int(x), Value::Int(y)) => x == y,
        (Value::Float(x), Value::Float(y)) => x == y,
        (Value::Str(x), Value::Str(y)) => x == y,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Null, Value::Null) => true,
        _ => false,
    }
}
