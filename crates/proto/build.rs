//! Generates the messages of the API from `proto/`.

use prost::Message;
use std::{env, error::Error, fs, path::Path, process::Command};

const PACKAGE: &str = "cubel.v1";
const GOOGLE: &str = "google.protobuf";

fn main() -> Result<(), Box<dyn Error>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for path in ["proto", "buf.yaml", "buf.lock"] {
        println!("cargo::rerun-if-changed={}", root.join(path).display());
    }

    // Buf brings the files that ours import.
    let path = Path::new(&env::var("OUT_DIR")?).join("cubel.binpb");
    let done = Command::new("buf")
        .args(["build", "--as-file-descriptor-set", "-o"])
        .arg(&path)
        .current_dir(&root)
        .status()
        .map_err(|error| format!("buf is needed, see https://buf.build/docs/cli/installation: {error}"))?;
    if !done.success() {
        return Err("the API definitions are not valid".into());
    }
    let raw = fs::read(&path)?;

    // The rest are annotations for the documentation.
    let mut set = prost_types::FileDescriptorSet::decode(raw.as_slice())?;
    set.file.retain(|file| [PACKAGE, GOOGLE].contains(&file.package()));
    let kept: Vec<String> = set.file.iter().map(|file| file.name().to_owned()).collect();
    for file in &mut set.file {
        file.dependency.retain(|name| kept.contains(name));
        file.public_dependency.clear();
    }

    prost_build::Config::new()
        .compile_well_known_types()
        .extern_path(".google.protobuf", "::pbjson_types")
        .compile_fds(set)?;
    pbjson_build::Builder::new()
        .register_descriptors(&raw)?
        .extern_path(".google.protobuf", "::pbjson_types")
        // A page left open from another version must keep working.
        .ignore_unknown_fields()
        .build(&[".cubel.v1"])?;
    Ok(())
}
