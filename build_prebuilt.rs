//! Prebuilt FFmpeg binaries.
//!
//! Compiling FFmpeg from source (the `build` feature) takes minutes. For every release of this
//! crate, CI compiles FFmpeg for the common targets and feature sets and uploads the result to
//! GitHub releases. Before compiling from source, the build script tries to download the archive
//! matching the target and the enabled features and falls back to compiling when there is none.
//!
//! An archive is the `dist` directory of `make install` (`lib/`, `include/`) plus
//! `extralibs.txt`, the `EXTRALIBS` lines of FFmpeg's `ffbuild/config.mak`, which list the
//! system libraries FFmpeg has to be linked with.
//!
//! Environment variables:
//! - `FFMPEG_BINARIES_URL`: download URL template, `{tag}` and `{key}` are replaced. `file://`
//!   URLs work for testing.
//! - `FFMPEG_FORCE_BUILD`: always compile from source.
//! - `FFMPEG_BINARIES_CACHE`: where downloaded archives are kept (default: the user cache
//!   directory), so that every project on the machine downloads them once.
//! - `FFMPEG_BINARIES_EXPORT_DIR`: after compiling from source, write the archive and its key to
//!   this directory (used by CI to produce the binaries).
//!
//! Archives are compiled with the `build-portable` flags, so setting `FFMPEG_MARCH` or
//! `FFMPEG_MTUNE` compiles from source as well.

use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

const DEFAULT_URL: &str =
    "https://github.com/dmtrKovalenko/rust-ffmpeg-sys/releases/download/{tag}/ffmpeg-{key}.tar.gz";

/// Name of the file in the `dist` directory that keeps the `EXTRALIBS` of the build.
pub const EXTRALIBS_FILE: &str = "extralibs.txt";

pub fn rerun_if_env_changed() {
    for var in [
        "NM",
        "FFMPEG_BINARIES_URL",
        "FFMPEG_FORCE_BUILD",
        "FFMPEG_BINARIES_CACHE",
        "FFMPEG_BINARIES_EXPORT_DIR",
        "FFMPEG_MARCH",
        "FFMPEG_MTUNE",
    ] {
        println!("cargo:rerun-if-env-changed={var}");
    }
}

/// Release tag the binaries of this crate version are uploaded to.
pub fn tag() -> String {
    format!("binaries-{}", env::var("CARGO_PKG_VERSION").unwrap())
}

/// Identifies a build: the target and every enabled feature that changes what is compiled.
pub fn key() -> String {
    let mut features: Vec<String> = env::vars()
        .filter_map(|(var, _)| {
            let feature = var.strip_prefix("CARGO_FEATURE_")?.to_lowercase();
            match feature.as_str() {
                // implied by every prebuilt archive or irrelevant to the compiled code
                "build" | "static" | "build_portable" | "non_exhaustive_enums" | "default" => None,
                _ => {
                    let short = ["build_lib_", "build_license_", "build_"]
                        .iter()
                        .find_map(|prefix| feature.strip_prefix(prefix))
                        .unwrap_or(&feature);
                    Some(short.replace('_', "-"))
                }
            }
        })
        .collect();
    features.sort();

    let target = env::var("TARGET").unwrap();
    if features.is_empty() {
        target
    } else {
        format!("{target}-{}", features.join("-"))
    }
}

// x264 changes the exported encoder symbol with every ABI build. Read the actual
// reference so this also works with older archives that carry no version metadata.
fn check_x264_symbols(symbols: &str, version: &str) -> io::Result<()> {
    // x264.pc reports 0.<X264_BUILD>.<revision>.
    let installed = version
        .split('.')
        .nth(1)
        .and_then(|s| s.parse::<u32>().ok())
        .ok_or_else(|| io::Error::other(format!("unknown x264 version {version}")))?;
    let required = symbols
        .split_whitespace()
        .find_map(|symbol| {
            // Mach-O prefixes C symbols with an underscore.
            symbol
                .trim_start_matches('_')
                .strip_prefix("x264_encoder_open_")?
                .parse::<u32>()
                .ok()
        })
        .ok_or_else(|| io::Error::other("missing x264 encoder symbol in libavcodec.a"))?;
    if required != installed {
        return Err(io::Error::other(format!(
            "FFmpeg requires x264 build {required}, installed build is {installed}"
        )));
    }
    Ok(())
}

fn check_x264(dist: &Path) -> io::Result<()> {
    if env::var_os("CARGO_FEATURE_BUILD_LIB_X264").is_none() {
        return Ok(());
    }
    // An archive that carries its own static x264 links with that one: `dist/lib` comes before
    // the system's libraries, so the installed version doesn't matter.
    if dist.join("lib/libx264.a").is_file() {
        return Ok(());
    }
    let x264 = pkg_config::Config::new()
        .cargo_metadata(false)
        .probe("x264")
        .map_err(io::Error::other)?;
    if let Ok(dir) = pkg_config::get_variable("x264", "pcfiledir") {
        let pc = Path::new(&dir).join("x264.pc");
        if pc.is_file() {
            println!("cargo:rerun-if-changed={}", pc.display());
        }
    }
    let output = Command::new(env::var_os("NM").unwrap_or_else(|| "nm".into()))
        .arg("-u")
        .arg(dist.join("lib/libavcodec.a"))
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other("nm could not inspect libavcodec.a"));
    }
    check_x264_symbols(&String::from_utf8_lossy(&output.stdout), &x264.version)
}

/// Recheck a previous installation too, since OUT_DIR survives build script reruns.
pub fn reuse_or_install(dist: &Path, statik: bool) -> bool {
    let cached = dist.join("lib/libavutil.a").exists();
    if env::var_os("FFMPEG_FORCE_BUILD").is_some() {
        if cached {
            fs::remove_dir_all(dist).expect("failed to remove previous FFmpeg build");
        }
        return false;
    }
    if !cached && (!statik || !try_install(dist)) {
        return false;
    }
    if let Err(err) = check_x264(dist) {
        println!("cargo:warning={err}, compiling FFmpeg from source");
        fs::remove_dir_all(dist).expect("failed to remove incompatible FFmpeg libraries");
        return false;
    }
    if !cached {
        println!(
            "cargo:warning=Using prebuilt FFmpeg binaries {}/{}",
            tag(),
            key()
        );
    }
    true
}

fn try_install(dist: &Path) -> bool {
    if env::var_os("FFMPEG_MARCH").is_some()
        || env::var_os("FFMPEG_MTUNE").is_some()
        || env::var_os("FFMPEG_BINARIES_EXPORT_DIR").is_some()
    {
        return false;
    }

    let (tag, key) = (tag(), key());
    let url = env::var("FFMPEG_BINARIES_URL")
        .unwrap_or_else(|_| DEFAULT_URL.to_owned())
        .replace("{tag}", &tag)
        .replace("{key}", &key);

    match install(&url, &key, dist) {
        Ok(()) => true,
        Err(err) => {
            println!("No prebuilt FFmpeg binaries at {url} ({err}), compiling from source");
            let _ = fs::remove_dir_all(dist);
            false
        }
    }
}

fn install(url: &str, key: &str, dist: &Path) -> io::Result<()> {
    let archive = match cache_dir() {
        Some(cache) => {
            let archive = cache.join(tag()).join(format!("ffmpeg-{key}.tar.gz"));
            if !archive.exists() {
                download(url, &archive)?;
            }
            archive
        }
        None => {
            let archive =
                PathBuf::from(env::var("OUT_DIR").unwrap()).join("ffmpeg-prebuilt.tar.gz");
            download(url, &archive)?;
            archive
        }
    };

    fs::create_dir_all(dist)?;
    let unpacked = run(Command::new("tar")
        .arg("-xzf")
        .arg(&archive)
        .arg("-C")
        .arg(dist));
    if let Err(err) = unpacked {
        // A broken cached archive must not break every later build.
        let _ = fs::remove_file(&archive);
        return Err(err);
    }

    for required in ["lib", "include", EXTRALIBS_FILE] {
        if !dist.join(required).exists() {
            return Err(io::Error::other(format!("archive has no {required}")));
        }
    }
    Ok(())
}

fn download(url: &str, destination: &Path) -> io::Result<()> {
    fs::create_dir_all(destination.parent().unwrap())?;
    // Written next to the destination and renamed, so parallel builds never see half a file.
    let partial = destination.with_extension(format!("partial-{}", std::process::id()));
    let result = run(Command::new("curl")
        .args([
            "--fail",
            "--location",
            "--silent",
            "--show-error",
            "--retry",
            "3",
        ])
        .arg("--output")
        .arg(&partial)
        .arg(url))
    .and_then(|()| fs::rename(&partial, destination));
    if result.is_err() {
        let _ = fs::remove_file(&partial);
    }
    result
}

fn cache_dir() -> Option<PathBuf> {
    if let Some(dir) = env::var_os("FFMPEG_BINARIES_CACHE") {
        return Some(PathBuf::from(dir));
    }
    let home = env::var_os("HOME").map(PathBuf::from);
    let base = if cfg!(target_os = "macos") {
        home.map(|home| home.join("Library/Caches"))
    } else if cfg!(windows) {
        env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else {
        env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .or_else(|| home.map(|home| home.join(".cache")))
    };
    Some(base?.join("ffmpeg-sys-fframes"))
}

/// Keeps the `EXTRALIBS` lines of a source build next to the libraries, so that a prebuilt
/// archive knows which system libraries to link.
pub fn save_extralibs(config_mak: &Path, dist: &Path) -> io::Result<()> {
    let extralibs: String = fs::read_to_string(config_mak)?
        .lines()
        .filter(|line| line.starts_with("EXTRALIBS"))
        .map(|line| format!("{line}\n"))
        .collect();
    fs::write(dist.join(EXTRALIBS_FILE), extralibs)
}

/// Writes `ffmpeg-{key}.tar.gz` and `key.txt`/`tag.txt` to `FFMPEG_BINARIES_EXPORT_DIR`.
pub fn export(dist: &Path) -> io::Result<()> {
    let Some(export_dir) = env::var_os("FFMPEG_BINARIES_EXPORT_DIR").map(PathBuf::from) else {
        return Ok(());
    };
    fs::create_dir_all(&export_dir)?;
    let key = key();
    run(Command::new("tar")
        // pkg-config files hold absolute paths of the build machine
        .arg("--exclude=lib/pkgconfig")
        .arg("-czf")
        .arg(export_dir.join(format!("ffmpeg-{key}.tar.gz")))
        .arg("-C")
        .arg(dist)
        .args(["lib", "include", EXTRALIBS_FILE]))?;
    fs::write(export_dir.join("key.txt"), &key)?;
    fs::write(export_dir.join("tag.txt"), tag())
}

fn run(command: &mut Command) -> io::Result<()> {
    let output = command.output()?;
    if output.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "{command:?} failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::check_x264_symbols;

    #[test]
    fn matches_linux_and_macos_symbols() {
        for symbol in ["U x264_encoder_open_163", "U _x264_encoder_open_163"] {
            assert!(check_x264_symbols(symbol, "0.163.3060").is_ok());
            let err = check_x264_symbols(symbol, "0.164.3108").unwrap_err();
            assert!(
                err.to_string()
                    .contains("requires x264 build 163, installed build is 164")
            );
        }
    }

    #[test]
    fn rejects_unverified_builds() {
        assert!(check_x264_symbols("U x264_encoder_close", "0.164.3108").is_err());
        assert!(check_x264_symbols("U x264_encoder_open_164", "unknown").is_err());
    }
}
