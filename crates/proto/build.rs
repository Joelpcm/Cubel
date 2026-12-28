//! Generates the messages of the API from `proto/`, and one type for each
//! method with the permission it asks for.

use heck::{ToSnakeCase, ToUpperCamelCase};
use prost::Message;
use prost_reflect::{DescriptorPool, DynamicMessage, ExtensionDescriptor, MethodDescriptor, ReflectMessage, Value};
use std::{env, error::Error, fmt::Write, fs, path::Path, process::Command};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const API: &str = "cubel.v1";
const OPTIONS: &str = "cubel.options.v1";

fn main() -> Result<()> {
    for path in ["proto", "buf.yaml"] {
        println!("cargo::rerun-if-changed={path}");
    }
    let out = env::var("OUT_DIR")?;
    let path = Path::new(&out).join("cubel.binpb");
    let done = Command::new("buf")
        .args(["build", "--as-file-descriptor-set", "-o"])
        .arg(&path)
        .status()
        .map_err(|error| format!("buf is needed, see https://buf.build/docs/cli/installation: {error}"))?;
    if !done.success() {
        return Err("the API definitions are not valid".into());
    }
    let raw = fs::read(&path)?;

    prost_build::Config::new()
        .compile_well_known_types()
        .extern_path(".google.protobuf", "::pbjson_types")
        .compile_fds(prost_types::FileDescriptorSet::decode(raw.as_slice())?)?;
    pbjson_build::Builder::new()
        .register_descriptors(&raw)?
        .extern_path(".google.protobuf", "::pbjson_types")
        // A page left open from another version must keep working.
        .ignore_unknown_fields()
        .build(&[".cubel"])?;
    let pool = DescriptorPool::decode(raw.as_slice())?;
    fs::write(Path::new(&out).join("rpc.rs"), methods(&pool)?)?;
    fs::write(Path::new(&out).join("meta.rs"), tables(&pool)?)?;
    Ok(())
}

fn extension(pool: &DescriptorPool, name: &str) -> Result<ExtensionDescriptor> {
    let name = format!("{OPTIONS}.{name}");
    pool.get_extension_by_name(&name).ok_or_else(|| format!("{name} is missing").into())
}

fn methods(pool: &DescriptorPool) -> Result<String> {
    let perm = extension(pool, "perm")?;
    let mut code = String::new();
    let mut rules = String::new();
    for service in pool.services().filter(|service| service.parent_file().package_name() == API) {
        let module = service.name().to_snake_case();
        writeln!(code, "pub mod {module} {{\n    use super::*;")?;
        for method in service.methods() {
            let path = format!("/{}/{}", service.full_name(), method.name());
            if method.is_client_streaming() || method.is_server_streaming() {
                return Err(format!("{path}: the panel only answers one message to each one").into());
            }
            let (rule, object) = rule(&method, &perm).map_err(|error| format!("{path}: {error}"))?;
            let name = method.name().to_upper_camel_case();
            let [request, answer] =
                [method.input(), method.output()].map(|message| message.name().to_upper_camel_case());
            writeln!(
                code,
                "    pub struct {name};
    impl Call for {name} {{
        const PATH: &str = {path:?};
        const RULE: Rule = {rule};
        type Request = v1::{request};
        type Answer = v1::{answer};
        fn object(_request: &Self::Request) -> &str {{
            {object}
        }}
    }}"
            )?;
            writeln!(rules, "    ({path:?}, {rule}),")?;
        }
        writeln!(code, "}}")?;
    }
    writeln!(code, "/// Every method of the API.\npub const RULES: &[(&str, Rule)] = &[\n{rules}];")?;

    let source = extension(pool, "scope_source")?;
    let resources = pool.get_enum_by_name(&format!("{OPTIONS}.ResourceType")).ok_or("ResourceType is missing")?;
    writeln!(code, "/// Resources that can be granted for one object, and the kind of that object.")?;
    writeln!(code, "pub const SCOPES: &[(ResourceType, ResourceType)] = &[")?;
    for value in resources.values() {
        if let Some(of) = value.options().get_extension(&source).as_enum_number().filter(|number| *number != 0) {
            let of = resources.get_value(of).ok_or("unknown resource")?;
            writeln!(code, "    ({}, {}),", variant(&resources, value.name()), variant(&resources, of.name()))?;
        }
    }
    writeln!(code, "];")?;
    Ok(code)
}

/// The rule of a method and how to read the object it acts on. Without one
/// the panel does not compile.
fn rule(method: &MethodDescriptor, perm: &ExtensionDescriptor) -> Result<(String, String)> {
    let options = method.options();
    if !options.has_extension(perm) {
        return Err("it does not say which permission it needs".into());
    }
    let perm = options.get_extension(perm);
    let perm = perm.as_message().ok_or("its permission cannot be read")?;
    let nothing = "\"\"".to_owned();
    match (flag(perm, "public"), flag(perm, "session")) {
        (true, false) => return Ok(("Rule::Public".into(), nothing)),
        (false, true) => return Ok(("Rule::Session".into(), nothing)),
        (true, true) => return Err("it cannot be public and need a session".into()),
        (false, false) => {}
    }

    let named = |field: &str| -> Result<String> {
        let kind = perm.descriptor().get_field_by_name(field).ok_or("unknown option")?.kind();
        let kind = kind.as_enum().ok_or("not a list of values")?.clone();
        let number = perm.get_field_by_name(field).and_then(|value| value.as_enum_number()).unwrap_or_default();
        let value = kind.get_value(number).ok_or("unknown value")?;
        Ok(variant(&kind, value.name()))
    };
    let (resource, action, scope) = (named("resource")?, named("action")?, named("scope")?);
    if resource.ends_with("::Unspecified") || action.ends_with("::Unspecified") {
        return Err("its permission needs a resource and an action".into());
    }

    let field = perm.get_field_by_name("object_id_field");
    let field = field.as_deref().and_then(Value::as_str).unwrap_or_default();
    let object = if field.is_empty() {
        nothing
    } else {
        let found = method.input().get_field_by_name(field).ok_or_else(|| format!("{field} is not in the request"))?;
        if found.supports_presence() {
            format!("_request.{field}.as_deref().unwrap_or_default()")
        } else {
            format!("&_request.{field}")
        }
    };
    let collection = flag(perm, "collection");
    Ok((
        format!("Rule::Needs {{ resource: {resource}, action: {action}, scope: {scope}, collection: {collection} }}"),
        object,
    ))
}

fn flag(perm: &DynamicMessage, name: &str) -> bool {
    perm.get_field_by_name(name).and_then(|value| value.as_bool()).unwrap_or_default()
}

/// `RESOURCE_TYPE_SERVERS` is `ResourceType::Servers` in the generated code.
fn variant(kind: &prost_reflect::EnumDescriptor, value: &str) -> String {
    let prefix = format!("{}_", kind.name().to_snake_case().to_uppercase());
    let short = value.strip_prefix(&prefix).unwrap_or(value);
    format!("{}::{}", kind.name(), short.to_upper_camel_case())
}

fn text(message: &DynamicMessage, name: &str) -> String {
    message.get_field_by_name(name).and_then(|value| value.as_str().map(str::to_owned)).unwrap_or_default()
}

/// The settings of a server and the loaders, which are written as annotations.
fn tables(pool: &DescriptorPool) -> Result<String> {
    let settings = pool.get_message_by_name(&format!("{API}.ServerProperties")).ok_or("ServerProperties is missing")?;
    let mut code = "pub const CATEGORIES: &[(&str, &str)] = &[\n".to_owned();
    let categories = settings.options().get_extension(&extension(pool, "prop_categories")?).into_owned();
    let categories = categories.as_message().and_then(|all| all.get_field_by_name("categories")).ok_or("categories")?;
    for category in categories.as_list().ok_or("categories")? {
        let category = category.as_message().ok_or("category")?;
        writeln!(code, "    ({:?}, {:?}),", text(category, "slug"), text(category, "label"))?;
    }

    writeln!(code, "];\npub const SETTINGS: &[Setting] = &[")?;
    let annotation = extension(pool, "prop")?;
    for field in settings.fields().filter(|field| field.options().has_extension(&annotation)) {
        let options = field.options();
        let meta = options.get_extension(&annotation);
        let meta = meta.as_message().ok_or("prop")?;
        let kind = match field.kind() {
            prost_reflect::Kind::Bool => "Flag",
            prost_reflect::Kind::Int32 => "Number",
            prost_reflect::Kind::String => "Text",
            other => return Err(format!("{}: {other:?} is not a type of setting", field.name()).into()),
        };
        let choices = meta.get_field_by_name("options").ok_or("options")?.into_owned();
        let choices: Vec<_> = choices.as_list().ok_or("options")?.iter().filter_map(Value::as_str).collect();
        writeln!(code, "    Setting {{ key: {:?}, kind: Kind::{kind},", field.json_name())?;
        for (name, option) in [
            ("env", "env"),
            ("prop", "prop"),
            ("default", "default_value"),
            ("description", "desc"),
            ("input", "input"),
            ("label", "label"),
            ("category", "category"),
        ] {
            writeln!(code, "        {name}: {:?},", text(meta, option))?;
        }
        for name in ["system", "required", "ephemeral"] {
            writeln!(code, "        {name}: {},", flag(meta, name))?;
        }
        writeln!(code, "        choices: &{choices:?} }},")?;
    }

    writeln!(code, "];\npub const LOADERS: &[Loader] = &[")?;
    let loaders = pool.get_enum_by_name(&format!("{API}.ModLoader")).ok_or("ModLoader is missing")?;
    let (value, loader) = (extension(pool, "value")?, extension(pool, "loader")?);
    let categories = pool.get_enum_by_name(&format!("{OPTIONS}.ModLoaderCategory")).ok_or("ModLoaderCategory")?;
    for item in loaders.values() {
        let options = item.options();
        if !options.has_extension(&loader) {
            continue;
        }
        let (value, meta) = (options.get_extension(&value), options.get_extension(&loader));
        let (value, meta) = (value.as_message().ok_or("value")?, meta.as_message().ok_or("loader")?);
        let own = item.name().trim_start_matches("MOD_LOADER_").to_lowercase();
        let name = Some(text(value, "name")).filter(|name| !name.is_empty()).unwrap_or(own);
        let category = meta.get_field_by_name("category").and_then(|value| value.as_enum_number()).unwrap_or_default();
        let category = categories.get_value(category).ok_or("unknown category")?;
        writeln!(
            code,
            "    Loader {{ loader: {}, name: {name:?}, label: {:?}, description: {:?}, category: {}, folder: {:?} }},",
            variant(&loaders, item.name()),
            text(value, "label"),
            text(value, "desc"),
            variant(&categories, category.name()),
            text(meta, "mods_directory"),
        )?;
    }
    writeln!(code, "];")?;
    Ok(code)
}
