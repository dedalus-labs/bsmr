use std::env;
use std::fs;
use std::path::PathBuf;

/// Generates a CRC-32 table into OUT_DIR so the library depends on build script output.
fn main() {
    let mut table = String::from("pub const CRC_TABLE: [u32; 256] = [");
    for n in 0u32..256 {
        let mut c = n;
        for _ in 0..8 {
            c = if c & 1 == 1 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 };
        }
        table.push_str(&format!("{c:#010x},"));
    }
    table.push_str("];\n");
    let out = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR is set by Cargo"));
    fs::write(out.join("table.rs"), table).expect("write generated table");
    println!("cargo::rerun-if-changed=build.rs");
}
