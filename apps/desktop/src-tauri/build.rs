use flate2::write::ZlibEncoder;
use flate2::Compression;
use std::io::Write;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=resources/pdfium.dll");
    println!("cargo:rerun-if-changed=icons/icon.ico");
    println!("cargo:rerun-if-changed=icons/32x32.png");
    println!("cargo:rerun-if-changed=icons/128x128.png");
    println!("cargo:rerun-if-changed=icons/128x128@2x.png");

    let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR not set"));
    let out_zlib = out_dir.join("pdfium.dll.zlib");
    let out_meta = out_dir.join("pdfium_size.txt");
    let dll_path = PathBuf::from("resources/pdfium.dll");

    if dll_path.exists() {
        let raw = std::fs::read(&dll_path).expect("failed to read resources/pdfium.dll");
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::best());
        encoder.write_all(&raw).expect("failed to compress pdfium.dll");
        let compressed = encoder.finish().expect("failed to finish pdfium.dll compression");
        std::fs::write(&out_zlib, compressed).expect("failed to write pdfium.dll.zlib");
        std::fs::write(&out_meta, raw.len().to_string()).expect("failed to write pdfium_size.txt");
    } else {
        std::fs::write(&out_zlib, []).expect("failed to write empty pdfium.dll.zlib");
        std::fs::write(&out_meta, "0").expect("failed to write pdfium_size.txt");
    }

    tauri_build::build()
}
