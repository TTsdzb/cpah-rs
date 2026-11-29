use std::env;
use std::fs::{self, File};
use std::io::{BufWriter, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

fn collect_files(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .expect("Failed to read templates directory")
        .map(|entry| entry.expect("Failed to read directory entry"))
        .collect();
    entries.sort_by_key(|e| e.file_name());

    for entry in entries {
        let path = entry.path();
        if path.is_dir() {
            collect_files(root, &path, out);
        } else if path.is_file() {
            let rel = path
                .strip_prefix(root)
                .expect("Template file must be under root")
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            out.push((rel, path));
        }
    }
}

fn generate_embedded_templates() {
    println!("cargo:rerun-if-changed=assets/templates");

    let manifest_dir =
        PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR not set"));
    let templates_root = manifest_dir.join("assets").join("templates");
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR not set"));
    let dest_path = out_dir.join("embedded_templates.rs");

    let mut lang_dirs: Vec<String> = fs::read_dir(templates_root.join("languages"))
        .expect("Failed to read assets/templates/languages")
        .filter_map(|entry| {
            let entry = entry.ok()?;
            if entry.path().is_dir() {
                Some(entry.file_name().to_string_lossy().into_owned())
            } else {
                None
            }
        })
        .collect();
    lang_dirs.sort();

    let mut files = Vec::new();
    collect_files(&templates_root, &templates_root, &mut files);
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let file = File::create(&dest_path).expect("Failed to create embedded_templates.rs");
    let mut writer = BufWriter::new(file);

    writeln!(writer, "pub const LANGUAGE_DIRS: &[&str] = &[").unwrap();
    for dir in &lang_dirs {
        writeln!(writer, "    {:?},", dir).unwrap();
    }
    writeln!(writer, "];\n").unwrap();

    writeln!(
        writer,
        "pub fn get_template_bytes(rel_path: &str) -> Option<&'static [u8]> {{"
    )
    .unwrap();
    writeln!(writer, "    match rel_path {{").unwrap();
    for (rel, abs) in &files {
        let abs_str = abs.to_string_lossy();
        writeln!(
            writer,
            "        {:?} => Some(include_bytes!({:?})),",
            rel, abs_str
        )
        .unwrap();
    }
    writeln!(writer, "        _ => None,").unwrap();
    writeln!(writer, "    }}").unwrap();
    writeln!(writer, "}}").unwrap();
}

fn run_first_tool(candidates: &[&str], args: &[&str], work_dir: &Path) {
    let mut attempted = Vec::new();
    for &tool in candidates {
        match Command::new(tool).args(args).current_dir(work_dir).output() {
            Ok(output) => {
                if output.status.success() {
                    return;
                }
                let stderr = String::from_utf8_lossy(&output.stderr);
                let stdout = String::from_utf8_lossy(&output.stdout);
                panic!(
                    "Resource compiler `{}` failed with status {}: stdout=`{}` stderr=`{}`",
                    tool,
                    output.status,
                    stdout.trim(),
                    stderr.trim()
                );
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {
                attempted.push(tool);
            }
            Err(err) => {
                panic!("Failed to execute resource compiler `{}`: {}", tool, err);
            }
        }
    }
    panic!(
        "No Windows resource compiler found; tried: {}",
        attempted.join(", ")
    );
}

fn embed_windows_icon() {
    println!("cargo:rerun-if-changed=ui/assets/icon.ico");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let manifest_dir =
        PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR not set"));
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR not set"));
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let target_arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();

    let src_ico = manifest_dir.join("ui").join("assets").join("icon.ico");
    let dst_ico = out_dir.join("icon.ico");
    fs::copy(&src_ico, &dst_ico).expect("Failed to copy ui/assets/icon.ico into OUT_DIR");

    let rc_path = out_dir.join("icon.rc");
    fs::write(&rc_path, "1 ICON \"icon.ico\"\n").expect("Failed to write icon.rc");

    if target_env == "msvc" {
        run_first_tool(
            &["rc.exe", "llvm-rc"],
            &["/nologo", "/fo", "icon.res", "icon.rc"],
            &out_dir,
        );
        println!(
            "cargo:rustc-link-arg-bin=cpah-rs={}",
            out_dir.join("icon.res").display()
        );
    } else {
        let (candidates, target_fmt): (&[&str], Option<&str>) = match target_arch.as_str() {
            "x86_64" => (&["x86_64-w64-mingw32-windres", "windres"], Some("pe-x86-64")),
            "x86" => (&["i686-w64-mingw32-windres", "windres"], Some("pe-i386")),
            _ => (&["llvm-windres", "windres"], None),
        };
        let mut args = vec!["-O", "coff"];
        if let Some(fmt) = target_fmt {
            args.push("-F");
            args.push(fmt);
        }
        args.extend_from_slice(&["icon.rc", "-o", "icon.o"]);
        run_first_tool(candidates, &args, &out_dir);
        println!(
            "cargo:rustc-link-arg-bin=cpah-rs={}",
            out_dir.join("icon.o").display()
        );
    }
}

fn main() {
    slint_build::compile(".").expect("Slint build failed");
    generate_embedded_templates();
    embed_windows_icon();
}
