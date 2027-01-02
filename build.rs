//! 编译时把发布包里的列映射一并带进可执行文件。
//!
//! 这样只复制二进制也能找到内置列名。修改映射后要重新编译才能更新这份后备副本。
//! 运行时仍优先读外部文件，具体选择顺序见 `runtime/config_loader/mapping.rs`。
use std::{
    collections::BTreeMap,
    env, fs, io,
    path::{Path, PathBuf},
};

/// 递归收集 .yml，按去掉扩展名的小写文件名建立索引。
/// 目录只负责分类，查找时只有供应商名，因此跨目录重名也必须在构建时拦住。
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

/// 生成按供应商名查找 YAML 原文的表，交给配置加载器通过 `include!` 引入。
fn main() -> io::Result<()> {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=mapping");
    let mut files = BTreeMap::new();
    let root = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("mapping");
    // 有序表让不同文件系统上的遍历顺序不影响生成结果。
    if root.try_exists()? {
        collect(&root, &mut files)?;
    }
    let mut code =
        String::from("pub(super) static EMBEDDED_FIELD_MAPPINGS: &[(&str, &str)] = &[\n");
    for (name, path) in files {
        let path = path.to_str().expect("mapping path must be UTF-8");
        // 用调试格式生成带引号和转义的 Rust 字符串字面量，兼容路径里的反斜杠。
        code.push_str(&format!("    ({name:?}, include_str!({path:?})),\n"));
    }
    code.push_str("];\n");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(out.join("embedded_mappings.rs"), code)
}
