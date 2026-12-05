use std::path::Path;
use std::sync::Arc;

use usl::{EmitOptions, Loader, MemoryStdlib, OutputFormat};
use usl_core::emit::emit;
use usl_core::value::DefaultResolver;
use usl_core::Engine;

// Compile-time schema-driven struct/enum/newtype generation — zero hand-written #[derive(Deserialize)]!
usl::include_schema!("../../examples/service.schema.usl");

#[test]
fn schema_codegen_loads_structs_enums_and_newtypes() {
    let stdlib = MemoryStdlib::default().with_var("APP_ENV", "prod");
    let cfg: ServiceConfig = Loader::new()
        .with_stdlib(stdlib)
        .require_schema(true)
        .load_file(Path::new("../../examples/service.usl"))
        .expect("service.usl should validate and deserialize into generated ServiceConfig");

    assert_eq!(cfg.service.name, "billing-api");
    assert_eq!(cfg.service.env, Environment::Prod);
    assert_eq!(
        cfg.service.endpoint,
        Endpoint {
            host: Hostname("0.0.0.0".into()),
            port: Port(8080),
        }
    );
    assert_eq!(cfg.service.replicas, 6);
    assert_eq!(
        cfg.service.tags,
        Some(vec!["http".into(), "billing".into(), "prod".into()])
    );
}

#[test]
fn functions_require_explicit_types() {
    let engine = Engine::default();
    let untyped_param = r#"
fn add(a, b: Int) -> Int = a + b
x = add(1, 2)
"#;
    assert!(
        engine.compile_str(untyped_param, None, None).is_err(),
        "untyped function parameter must fail to parse"
    );

    let untyped_ret = r#"
fn add(a: Int, b: Int) = a + b
x = add(1, 2)
"#;
    assert!(
        engine.compile_str(untyped_ret, None, None).is_err(),
        "function missing return type must fail to parse"
    );

    let untyped_lambda = r#"
let inc = fn(x) => x + 1
x = inc(1)
"#;
    assert!(
        engine.compile_str(untyped_lambda, None, None).is_err(),
        "untyped lambda must fail to parse"
    );
}

#[test]
fn structs_enums_and_newtypes_are_strongly_typed() {
    let engine = Engine::default();

    // Nominal newtype rejects raw primitive
    let bad_newtype = r#"
newtype Port = Int
fn bind(p: Port) -> Int = match p { Port(n) => n }
result = bind(8080)
"#;
    let err = engine
        .compile_str(bad_newtype, None, None)
        .expect_err("raw Int must not coerce to Port");
    assert!(err.message.contains("Port"), "unexpected error: {}", err);

    // Struct missing required field fails typecheck
    let bad_struct = r#"
struct Pair { a: Int, b: String }
p = Pair { a = 1 }
"#;
    let err = engine
        .compile_str(bad_struct, None, None)
        .expect_err("missing struct field must fail typecheck");
    assert!(err.message.contains("missing required field"), "unexpected: {}", err);

    // Enum with payload + pattern matching works
    let good_enum = r#"
enum Mode {
  Off,
  Port(Int),
  Custom { host: String, port: Int },
}

fn describe(m: Mode) -> String =
  match m {
    Mode::Off => "off",
    Mode::Port(p) => "port:${p}",
    Mode::Custom({ host, port }) => "${host}:${port}",
  }

a = describe(Mode::Off)
b = describe(Mode::Port(9000))
c = describe(Mode::Custom { host = "localhost", port = 443 })
"#;
    let compiled = engine.compile_str(good_enum, None, None).expect("valid enum match");
    let json = emit(&compiled.output.value, OutputFormat::Json, &EmitOptions::default()).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed["a"], "off");
    assert_eq!(parsed["b"], "port:9000");
    assert_eq!(parsed["c"], "localhost:443");
}

#[test]
fn tail_call_recursion_handles_deep_loops_without_overflow() {
    let engine = Engine::default();
    let src = r#"
fn sum_to(n: Int, acc: Int) -> Int =
  if n == 0 then acc else sum_to(n - 1, acc + n)

total = sum_to(50000, 0)
"#;
    let compiled = engine.compile_str(src, None, None).expect("TCO evaluation");
    let json = emit(&compiled.output.value, OutputFormat::Json, &EmitOptions::default()).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed["total"], 1_250_025_000i64);
}

#[test]
fn lazy_evaluation_skips_unreferenced_failing_bindings() {
    let engine = Engine::default();
    let src = r#"
let boom = 1 / 0
let safe = 42
value = if true then safe else boom
"#;
    let compiled = engine
        .compile_str(src, None, None)
        .expect("unused failing thunk must not be forced");
    let json = emit(&compiled.output.value, OutputFormat::Json, &EmitOptions::default()).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed["value"], 42);
}

#[test]
fn schema_validation_rejects_out_of_range_values() {
    let bad_replicas = r#"
@schema("./service.schema.usl")
newtype Port = Int
newtype Hostname = String
enum Environment { Dev, Staging, Prod }
struct Endpoint { host: Hostname, port: Port }
[service]
name = "api"
env = Environment::Dev
endpoint = Endpoint { host = Hostname("127.0.0.1"), port = Port(8080) }
replicas = 500
"#;
    let engine = Engine::new(
        Arc::new(MemoryStdlib::default()),
        Arc::new(DefaultResolver::offline()),
    );
    let err = engine
        .compile_str(bad_replicas, None, Some(Path::new("../../examples")))
        .expect_err("replicas > max 64 should fail schema validation");
    assert!(err.message.contains("maximum"), "unexpected error: {}", err);
}

#[test]
fn pure_usl_flake_compiles_closures_to_valid_nix() {
    let engine = Engine::new(
        Arc::new(MemoryStdlib::default()),
        Arc::new(DefaultResolver::offline()),
    );
    let compiled = engine
        .compile_file(Path::new("../../flake.usl"))
        .expect("flake.usl must compile and validate against NixFlake schema");
    let nix = emit(&compiled.output.value, OutputFormat::Nix, &EmitOptions::default())
        .expect("flake.usl must emit valid Nix");
    assert!(nix.contains("outputs = { self, nixpkgs }:"));
    assert!(nix.contains("lockFile = ./Cargo.lock;"));
    assert!(nix.contains("for_each"));
    assert!(!nix.contains("mk_outputs"));
}

#[test]
fn toml_function_section_syntax_works_inline_and_with_type_alias() {
    let engine = Engine::default();
    let src = r#"
struct Summary {
  sum: Int,
  product: Int,
}

[compute]: (in1: Int, in2: Int) -> Summary
sum = in1 + in2
product = in1 * in2
"#;
    let compiled = engine
        .compile_str(src, None, None)
        .expect("TOML function section should parse and typecheck");
    let nix = emit(&compiled.output.value, OutputFormat::Nix, &EmitOptions::default())
        .expect("function section should emit cleanly to Nix");
    assert!(nix.contains("compute = in1: in2:"));
    assert!(nix.contains("sum = (in1 + in2);"));
    assert!(nix.contains("product = (in1 * in2);"));
}

#[test]
fn explicit_imports_required_and_star_imports_rejected() {
    let engine = Engine::new(
        Arc::new(MemoryStdlib::default()),
        Arc::new(DefaultResolver::offline()),
    );
    let base = Some(Path::new("../../examples"));

    let star1 = r#"import * from "./ports.usl""#;
    assert!(
        engine.compile_str(star1, None, base).is_err(),
        "star import must be rejected"
    );

    let star2 = r#"import { * } from "./ports.usl""#;
    assert!(
        engine.compile_str(star2, None, base).is_err(),
        "star inside braces must be rejected"
    );

    let bare = r#"import "./ports.usl" as ports"#;
    assert!(
        engine.compile_str(bare, None, base).is_err(),
        "bare module import must be rejected"
    );

    let missing = r#"
import { does_not_exist } from "./ports.usl"
x = does_not_exist(1)
"#;
    let err = engine
        .compile_str(missing, None, base)
        .expect_err("importing missing export must fail");
    assert!(err.message.contains("no exported item"), "unexpected: {}", err);

    let aliased = r#"
import { offset_port as add_port } from "./ports.usl"
port = add_port(8000, 80)
"#;
    let compiled = engine
        .compile_str(aliased, None, base)
        .expect("explicit aliased import should succeed");
    let json = emit(&compiled.output.value, OutputFormat::Json, &EmitOptions::default()).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed["port"], 8080);
}

#[test]
fn emits_json_yaml_xml_and_nix_from_same_document() {
    let engine = Engine::new(
        Arc::new(MemoryStdlib::default().with_var("APP_ENV", "staging")),
        Arc::new(DefaultResolver::offline()),
    );
    let compiled = engine
        .compile_file(Path::new("../../examples/service.usl"))
        .expect("compile service.usl");
    let opts = EmitOptions::default();

    let json = emit(&compiled.output.value, OutputFormat::Json, &opts).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed["service"]["replicas"], 2);
    assert_eq!(parsed["service"]["env"], "Staging");
    assert_eq!(parsed["service"]["endpoint"]["port"], 8080);

    let yaml = emit(&compiled.output.value, OutputFormat::Yaml, &opts).unwrap();
    assert!(yaml.contains("name: billing-api"));
    assert!(yaml.contains("env: Staging"));
    assert!(yaml.contains("replicas: 2"));

    let xml = emit(&compiled.output.value, OutputFormat::Xml, &opts).unwrap();
    assert!(xml.contains("<name>billing-api</name>"));
    assert!(xml.contains("<env>Staging</env>"));

    let nix = emit(&compiled.output.value, OutputFormat::Nix, &opts).unwrap();
    assert!(nix.contains("name = \"billing-api\";"));
    assert!(nix.contains("env = \"Staging\";"));
}
