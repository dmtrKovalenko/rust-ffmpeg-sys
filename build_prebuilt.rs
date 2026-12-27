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
//! - `FFMPEG_BINARIES_BUNDLE_LIBS`: static libraries (a path list, like `PATH`) that are copied
//!   into the archive's `lib/` on export. CI bundles x264 and x265 this way: their ABI version is
//!   part of a symbol name (`x264_encoder_open_165`), so an FFmpeg compiled against one x264
//!   doesn't link with another, and the installed one differs from machine to machine.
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
        "FFMPEG_BINARIES_BUNDLE_LIBS",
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

/// Finds the ABI build a library wants in its undefined symbols, e.g. 165 in
/// `x264_encoder_open_165`.
fn required_build(symbols: &str, prefix: &str) -> Option<u32> {
    symbols.split_whitespace().find_map(|symbol| {
        // Mach-O prefixes C symbols with an underscore.
        symbol
            .trim_start_matches('_')
            .strip_prefix(prefix)?
            .parse()
            .ok()
    })
}

/// x264.pc reports 0.<X264_BUILD>.<revision>.
fn x264_build(version: &str) -> Option<u32> {
    version.split('.').nth(1)?.parse().ok()
}

/// x265.pc has only the release (4.3), the ABI build is in x265_config.h.
fn x265_build(config: &str) -> Option<u32> {
    config.lines().find_map(|line| {
        let mut words = line.split_whitespace();
        (words.next() == Some("#define") && words.next() == Some("X265_BUILD"))
            .then(|| words.next()?.parse().ok())?
    })
}

fn check_build(name: &str, required: Option<u32>, installed: Option<u32>) -> io::Result<()> {
    let required = required
        .ok_or_else(|| io::Error::other(format!("missing {name} symbol in libavcodec.a")))?;
    let installed =
        installed.ok_or_else(|| io::Error::other(format!("unknown installed {name} build")))?;
    if required != installed {
        return Err(io::Error::other(format!(
            "FFmpeg requires {name} build {required}, installed build is {installed}"
        )));
    }
    Ok(())
}

/// x264 and x265 put their ABI build into the name of an exported function, so FFmpeg links only
/// with the build it was compiled against. Reads the actual reference, so this also works with
/// older archives that carry no version metadata.
fn check_external_codecs(dist: &Path) -> io::Result<()> {
    // An archive that carries its own static library links with that one: `dist/lib` comes before
    // the system's libraries, so the installed version doesn't matter.
    let from_system = |feature: &str, lib: &str| {
        env::var_os(feature).is_some()
            && ![
                format!("lib{lib}.a"),
                format!("lib{lib}.lib"),
                format!("{lib}.lib"),
            ]
            .iter()
            .any(|name| dist.join("lib").join(name).is_file())
    };
    let x264 = from_system("CARGO_FEATURE_BUILD_LIB_X264", "x264");
    let x265 = from_system("CARGO_FEATURE_BUILD_LIB_X265", "x265");
    if !x264 && !x265 {
        return Ok(());
    }

    let output = Command::new(env::var_os("NM").unwrap_or_else(|| "nm".into()))
        .arg("-u")
        .arg(dist.join("lib/libavcodec.a"))
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other("nm could not inspect libavcodec.a"));
    }
    let symbols = String::from_utf8_lossy(&output.stdout);

    if x264 {
        let version = probe("x264")?;
        let required = required_build(&symbols, "x264_encoder_open_");
        check_build("x264", required, x264_build(&version))?;
    }
    if x265 {
        probe("x265")?;
        let include = pkg_config::get_variable("x265", "includedir").map_err(io::Error::other)?;
        let header = Path::new(&include).join("x265_config.h");
        println!("cargo:rerun-if-changed={}", header.display());
        let required = required_build(&symbols, "x265_api_get_");
        check_build("x265", required, x265_build(&fs::read_to_string(header)?))?;
    }
    Ok(())
}

/// Version of an installed library. Reruns the build script when its pkg-config file changes.
fn probe(name: &str) -> io::Result<String> {
    let library = pkg_config::Config::new()
        .cargo_metadata(false)
        .probe(name)
        .map_err(io::Error::other)?;
    if let Ok(dir) = pkg_config::get_variable(name, "pcfiledir") {
        let pc = Path::new(&dir).join(format!("{name}.pc"));
        if pc.is_file() {
            println!("cargo:rerun-if-changed={}", pc.display());
        }
    }
    Ok(library.version)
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
    if let Err(err) = check_external_codecs(dist) {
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
        // the archives use the dynamic C runtime
        || (env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") && crt_static())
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
    let unpacked = run(tar().arg("-xzf").arg(&archive).arg("-C").arg(dist));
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
    // Next to FFmpeg's own libraries, the linker finds them before the system's.
    if let Some(libs) = env::var_os("FFMPEG_BINARIES_BUNDLE_LIBS") {
        for lib in env::split_paths(&libs) {
            let name = lib
                .file_name()
                .ok_or_else(|| io::Error::other(format!("{} is not a library", lib.display())))?;
            fs::copy(&lib, dist.join("lib").join(name))?;
        }
    }
    let key = key();
    run(tar()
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

/// Whether the target links the C runtime statically (`-C target-feature=+crt-static`).
pub fn crt_static() -> bool {
    env::var("CARGO_CFG_TARGET_FEATURE")
        .is_ok_and(|features| features.split(',').any(|feature| feature == "crt-static"))
}

/// Windows has its own tar. The GNU tar of Git or MSYS2, which may come first in `PATH`, takes
/// `C:` in a path for a remote host.
fn tar() -> Command {
    let system = env::var_os("SystemRoot")
        .map(|root| PathBuf::from(root).join("System32").join("tar.exe"))
        .filter(|tar| cfg!(windows) && tar.is_file());
    Command::new(system.unwrap_or_else(|| "tar".into()))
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
    use super::{check_build, required_build, x264_build, x265_build};

    #[test]
    fn reads_required_builds_on_linux_and_macos() {
        for symbols in [
            "U x264_encoder_open_163\nU x265_api_get_199",
            "_x264_encoder_open_163\n_x265_api_get_199",
        ] {
            assert_eq!(required_build(symbols, "x264_encoder_open_"), Some(163));
            assert_eq!(required_build(symbols, "x265_api_get_"), Some(199));
        }
        assert_eq!(
            required_build("U x264_encoder_close", "x264_encoder_open_"),
            None
        );
    }

    #[test]
    fn reads_installed_builds() {
        assert_eq!(x264_build("0.164.3108"), Some(164));
        assert_eq!(x264_build("unknown"), None);
        let config = "/* X265_BUILD is the soname */\n#define X265_BUILD 217\n";
        assert_eq!(x265_build(config), Some(217));
        assert_eq!(x265_build("#define X265_NS x265"), None);
    }

    #[test]
    fn accepts_only_the_same_build() {
        assert!(check_build("x265", Some(217), Some(217)).is_ok());
        let err = check_build("x265", Some(224), Some(217)).unwrap_err();
        assert_eq!(
            err.to_string(),
            "FFmpeg requires x265 build 224, installed build is 217"
        );
        assert!(check_build("x264", None, Some(164)).is_err());
        assert!(check_build("x264", Some(164), None).is_err());
    }
}
