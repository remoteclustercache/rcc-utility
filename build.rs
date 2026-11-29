use serde_json::Value;
use std::env;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Internal crates excluded from third-party license lists.
const INTERNAL_CRATES: &[&str] = &["rcc-utility"];

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let lockfile = find_lockfile(&manifest_dir);

    println!(
        "cargo:rerun-if-changed={}",
        manifest_dir.join("about.toml").display()
    );
    println!("cargo:rerun-if-changed={}", lockfile.display());
    println!(
        "cargo:rerun-if-changed={}",
        manifest_dir.join("deny.toml").display()
    );

    // release and the dist profile (which inherits release)
    if !matches!(env::var("PROFILE").as_deref(), Ok("release") | Ok("dist")) {
        return;
    }

    let target = env::var("TARGET").unwrap();
    let about_config = manifest_dir.join("about.toml");

    let binary_dir = match binary_output_dir() {
        Ok(dir) => dir,
        Err(err) => panic!("failed to locate binary output directory: {err}"),
    };
    // only with --target: the output dir is target/<triple>/<profile>
    if binary_dir.parent().and_then(|p| p.file_name()) != Some(target.as_ref()) {
        return;
    }
    let pkg_name = env::var("CARGO_PKG_NAME").unwrap();
    let output_file = binary_dir.join(format!("{pkg_name}-THIRD-PARTY-LICENSES.md"));
    // rerun when the file is deleted
    println!("cargo:rerun-if-changed={}", output_file.display());

    // enforce the license policy (deny.toml) first, so a violation fails the build
    // before spending time generating the third-party license file
    if let Err(err) = check_licenses_cargo_deny(&manifest_dir, &target) {
        panic!("cargo-deny license check failed:\n{err}");
    }

    if let Err(err) = generate_third_party_licenses(
        &manifest_dir,
        &about_config,
        &target,
        &lockfile,
        &pkg_name,
        &output_file,
    ) {
        panic!(
            "failed to generate {} for target {target}: {err}",
            output_file.display()
        );
    }

    // build-script stdout is hidden by cargo; cargo:warning is the only line it shows on the
    // console, so surface a confirmation that the dist license step ran
    println!(
        "cargo:warning={pkg_name}: cargo-deny licenses ok, generated {}",
        output_file.display()
    );
}

fn find_lockfile(manifest_dir: &Path) -> PathBuf {
    for ancestor in manifest_dir.ancestors() {
        let candidate = ancestor.join("Cargo.lock");
        if candidate.is_file() {
            return candidate;
        }
    }
    manifest_dir.join("Cargo.lock")
}

fn binary_output_dir() -> Result<PathBuf, String> {
    let out_dir = PathBuf::from(env::var("OUT_DIR").map_err(|e| format!("missing OUT_DIR: {e}"))?);
    out_dir
        .ancestors()
        .nth(3)
        .map(|p| p.to_path_buf())
        .ok_or_else(|| format!("unexpected OUT_DIR layout: {}", out_dir.display()))
}

fn generate_third_party_licenses(
    manifest_dir: &Path,
    about_config: &Path,
    target: &str,
    lockfile: &Path,
    pkg_name: &str,
    output_file: &Path,
) -> Result<(), String> {
    ensure_cargo_about()?;

    let output = Command::new("cargo")
        .args([
            "about",
            "generate",
            "--locked",
            "--target",
            target,
            "--manifest-path",
        ])
        .arg(manifest_dir.join("Cargo.toml"))
        .arg("--config")
        .arg(about_config)
        .args(["--format", "json"])
        .output()
        .map_err(|e| format!("failed to run cargo-about: {e}"))?;

    if !output.status.success() {
        return Err(format!(
            "cargo-about exited with {}: {}",
            output.status,
            format_command_output(&output.stdout, &output.stderr)
        ));
    }

    let data: Value = serde_json::from_slice(&output.stdout)
        .map_err(|e| format!("failed to parse cargo-about json: {e}"))?;
    let markdown = render_markdown(&data, pkg_name)?;
    std::fs::write(output_file, markdown)
        .map_err(|e| format!("failed to write output file: {e}"))?;

    // backdate to Cargo.lock's time; a file newer than this run would rerun every build
    let lock_mtime = std::fs::metadata(lockfile)
        .and_then(|m| m.modified())
        .map_err(|e| format!("failed to read {} mtime: {e}", lockfile.display()))?;
    std::fs::File::options()
        .write(true)
        .open(output_file)
        .and_then(|f| f.set_modified(lock_mtime))
        .map_err(|e| format!("failed to set output file mtime: {e}"))?;

    Ok(())
}

fn ensure_cargo_about() -> Result<(), String> {
    let check = Command::new("cargo").args(["about", "--version"]).output();
    if !matches!(&check, Ok(o) if o.status.success()) {
        return Err(
            "cargo-about is required but not installed.\n    \
             install it with: cargo install cargo-about --locked"
                .to_string(),
        );
    }
    Ok(())
}

fn check_licenses_cargo_deny(manifest_dir: &Path, target: &str) -> Result<(), String> {
    ensure_cargo_deny()?;
    // run from the crate root so cargo-deny finds Cargo.toml and deny.toml beside it
    let output = Command::new("cargo")
        .current_dir(manifest_dir)
        .args(["deny", "--locked", "--target", target, "check", "licenses"])
        .output()
        .map_err(|e| format!("failed to run cargo-deny: {e}"))?;
    if !output.status.success() {
        return Err(format_command_output(&output.stdout, &output.stderr));
    }
    Ok(())
}

fn ensure_cargo_deny() -> Result<(), String> {
    let check = Command::new("cargo").args(["deny", "--version"]).output();
    if !matches!(&check, Ok(o) if o.status.success()) {
        return Err(
            "cargo-deny is required but not installed.\n    \
             install it with: cargo install cargo-deny --locked"
                .to_string(),
        );
    }
    Ok(())
}

fn format_command_output(stdout: &[u8], stderr: &[u8]) -> String {
    let err = String::from_utf8_lossy(stderr).trim().to_string();
    let out = String::from_utf8_lossy(stdout).trim().to_string();
    match (err.is_empty(), out.is_empty()) {
        (false, false) => format!("{err}\n{out}"),
        (false, true) => err,
        (true, false) => out,
        (true, true) => "(no output)".to_string(),
    }
}

fn escape_md_cell(s: &str) -> String {
    s.replace('|', "\\|")
}

fn code_fence_for(text: &str) -> String {
    let max_ticks = text
        .split(|c: char| c != '`')
        .map(str::len)
        .max()
        .unwrap_or(0);
    "`".repeat(max_ticks.max(3) + 1)
}

fn render_markdown(data: &Value, pkg_name: &str) -> Result<String, String> {
    let mut crates: Vec<(&str, &str, &str)> = Vec::new();
    let mut unlicensed: Vec<String> = Vec::new();

    for c in data["crates"]
        .as_array()
        .ok_or("cargo-about json missing `crates` array")?
    {
        let name = c["package"]["name"]
            .as_str()
            .ok_or("crate entry missing package.name")?;
        if INTERNAL_CRATES.contains(&name) {
            continue;
        }
        let version = c["package"]["version"]
            .as_str()
            .ok_or("crate entry missing package.version")?;
        let license = c["license"].as_str().unwrap_or("Unknown");
        if license == "Unknown" {
            unlicensed.push(format!("{name} {version}"));
            continue;
        }
        crates.push((name, version, license));
    }

    if !unlicensed.is_empty() {
        return Err(format!(
            "the following third-party crates have no recognized open-source license: {}",
            unlicensed.join(", ")
        ));
    }

    crates.sort_by(|a, b| a.0.cmp(b.0).then(a.1.cmp(b.1)));

    let mut out = String::new();

    out.push_str("# Third-Party Licenses\n\n");
    let _ = writeln!(
        out,
        "This file lists the open-source dependencies compiled into `{pkg_name}` and their licenses.\n"
    );
    let _ = writeln!(
        out,
        "`{pkg_name}` itself is MIT licensed, see its `LICENSE` file.\n\n"
    );
    let _ = writeln!(out, "**{} third-party crates**", crates.len());
    out.push_str("\n\n## Summary\n\n");
    out.push_str("| Crate | Version | License |\n|---|---|---|\n");
    for (name, version, license) in &crates {
        let _ = writeln!(
            out,
            "| {} | {} | {} |",
            escape_md_cell(name),
            escape_md_cell(version),
            escape_md_cell(license),
        );
    }

    out.push_str("\n## Full License Texts\n");

    for license in data["licenses"]
        .as_array()
        .ok_or("cargo-about json missing `licenses` array")?
    {
        let name = license["name"].as_str().unwrap_or("Unknown License");
        let id = license["id"].as_str().unwrap_or("Unknown");
        let text = license["text"].as_str().unwrap_or("").trim_end();

        let mut used_by: Vec<String> = license["used_by"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|u| {
                        let name = u["crate"]["name"].as_str()?;
                        if INTERNAL_CRATES.contains(&name) {
                            return None;
                        }
                        let version = u["crate"]["version"].as_str()?;
                        Some(format!("{name} {version}"))
                    })
                    .collect()
            })
            .unwrap_or_default();
        used_by.sort();

        if used_by.is_empty() {
            // Only internal path crates used this license text - not third-party.
            continue;
        }

        let fence = code_fence_for(text);

        out.push_str("\n---\n\n");
        let _ = writeln!(out, "### {name} ({id})\n");
        let _ = writeln!(out, "Used by: {}\n", used_by.join(", "));
        out.push_str(&fence);
        out.push('\n');
        out.push_str(text);
        out.push('\n');
        out.push_str(&fence);
        out.push_str("\n\n");
    }

    Ok(out)
}
