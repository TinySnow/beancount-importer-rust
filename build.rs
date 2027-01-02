//! Embed the same mapping tree used by the release package.
use std::{
    collections::BTreeMap,
    env, fs, io,
    path::{Path, PathBuf},
};

fn collect(dir: &Path, files: &mut BTreeMap<String, PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            collect(&path, files)?;
        } else if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("yml"))
        {
            let name = path
                .file_stem()
                .and_then(|s| s.to_str())
                .expect("mapping filename must be UTF-8")
                .to_ascii_lowercase();
            if let Some(previous) = files.insert(name.clone(), path.clone()) {
                panic!("duplicate embedded mapping provider {name}: {previous:?} and {path:?}");
            }
        }
    }
    Ok(())
}

fn main() -> io::Result<()> {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=mapping");
    let mut files = BTreeMap::new();
    let root = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("mapping");
    if root.try_exists()? {
        collect(&root, &mut files)?;
    }
    let mut code =
        String::from("pub(super) static EMBEDDED_FIELD_MAPPINGS: &[(&str, &str)] = &[\n");
    for (name, path) in files {
        let path = path.to_str().expect("mapping path must be UTF-8");
        code.push_str(&format!("    ({name:?}, include_str!({path:?})),\n"));
    }
    code.push_str("];\n");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(out.join("embedded_mappings.rs"), code)
}
