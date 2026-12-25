//! 文件编码读取与自动检测工具。
//!
//! 该模块面向银行/支付平台导出的文本文件，提供：
//! - 显式编码读取（如 UTF-8、GBK、BIG5）；
//! - 自动检测（`AUTO`）；
//! - UTF-8 失败时的兜底策略。
//!
//! # 示例
//! ```rust,no_run
//! use beancount_importer_rust::utils::encoding::decode_file;
//! use std::fs::{remove_file, File, write};
//!
//! let path = std::env::temp_dir().join("beancount-importer-encoding-demo.txt");
//! write(&path, b"hello")?;
//!
//! let file = File::open(&path)?;
//! let content = decode_file(file, "UTF-8")?;
//! assert_eq!(content, "hello");
//!
//! remove_file(path)?;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use crate::error::{ImporterError, ImporterResult};
use encoding_rs::Encoding;
use std::{fs::File, io::Read};

/// Reject invalid input instead of recording replacement characters in account data.
pub fn decode_file(mut file: File, name: &str) -> ImporterResult<String> {
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    let label = name.trim().to_ascii_uppercase();
    if matches!(label.as_str(), "AUTO" | "UTF-8" | "UTF8") {
        bytes = match String::from_utf8(bytes) {
            Ok(mut s) => {
                if s.starts_with('\u{feff}') {
                    s.drain(..3);
                }
                return Ok(s);
            }
            Err(error) => error.into_bytes(),
        };
        if label != "AUTO" {
            log::warn!("stage=decode encoding=UTF-8 invalid, detecting legacy encoding");
        }
        for encoding in [encoding_rs::GBK, encoding_rs::GB18030, encoding_rs::BIG5] {
            let (decoded, _, errors) = encoding.decode(&bytes);
            if !errors {
                return Ok(decoded.into_owned());
            }
        }
    } else {
        let encoding = Encoding::for_label(label.as_bytes()).ok_or_else(|| {
            ImporterError::Config(format!("unknown tabular_options.encoding '{name}'"))
        })?;
        let (decoded, _, errors) = encoding.decode(&bytes);
        if !errors {
            return Ok(decoded.into_owned());
        }
    }
    Err(ImporterError::Config(format!(
        "cannot decode input with encoding '{name}', check tabular_options.encoding"
    )))
}
