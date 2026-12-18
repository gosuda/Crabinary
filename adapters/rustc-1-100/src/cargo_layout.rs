//! Cargo 1.100.1 directory layout discovery and locked `.crate` extraction.

use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use crabinary::adapter::{AdapterResponse, DependencyManifestPath};
use crabinary::error::CrabinaryError;
use rustix::fs::{FlockOperation, flock};

use crabinary::plan::{LockPackage, Lockfile, TomlArena, TomlDoc, TomlLimits};

mod checksum;
mod config;
use config::CargoConfig;
mod sources;

use sources::{Location, invalid, registry_dirs};

/// Resolves Cargo 1.100.1 directories, config hierarchy, vendor dir, and cached registry crates.
///
/// # Errors
///
/// Returns [`CrabinaryError::InvalidInput`], [`CrabinaryError::Io`], or [`CrabinaryError::Process`]
/// when paths cannot be resolved or `/bin/tar` / `cargo` fails.
pub fn probe_cargo_layout(
    workspace_root: &str,
    cargo_home_override: Option<&str>,
    fetch_if_missing: bool,
) -> Result<AdapterResponse, CrabinaryError> {
    if workspace_root.is_empty() {
        return Err(CrabinaryError::InvalidInput {
            context: "adapter::probe_cargo_layout",
            detail: "workspace_root cannot be empty".to_owned(),
        });
    }
    let ws_root = PathBuf::from(workspace_root);
    if !ws_root.is_dir() {
        return Err(CrabinaryError::InvalidInput {
            context: "adapter::probe_cargo_layout",
            detail: format!("workspace_root is not a directory: {}", ws_root.display()),
        });
    }

    let invocation = fs::canonicalize(&ws_root)
        .map_err(|err| CrabinaryError::io_path("resolve Cargo invocation", &ws_root, err))?;
    let cargo_home = invocation.join(resolve_cargo_home(cargo_home_override)?);
    let config = CargoConfig::discover(&invocation, &cargo_home)?;
    let registry = cargo_home.join("registry");
    let sources = PackageSources {
        config: &config,
        src: registry.join("src"),
        cache: registry.join("cache"),
    };
    let manifests = sources.discover(&invocation, &cargo_home, fetch_if_missing)?;
    let target_dir = ["CARGO_TARGET_DIR", "CARGO_BUILD_TARGET_DIR"]
        .into_iter()
        .find_map(|key| env::var_os(key).filter(|value| !value.is_empty()))
        .map(|target| invocation.join(target));
    Ok(AdapterResponse::CargoLayout {
        cargo_home: cargo_home.display().to_string(),
        registry_src: sources.src.display().to_string(),
        registry_cache: sources.cache.display().to_string(),
        vendor_dir: config.sources.vendor_dir().map(|p| p.display().to_string()),
        target_dir: target_dir
            .as_ref()
            .unwrap_or(&config.target_dir)
            .display()
            .to_string(),
        config_files: config.files,
        manifests,
    })
}

fn resolve_cargo_home(override_home: Option<&str>) -> Result<PathBuf, CrabinaryError> {
    if let Some(raw) = override_home.filter(|s| !s.is_empty()) {
        return Ok(PathBuf::from(raw));
    }
    if let Some(raw) = env::var_os("CARGO_HOME").filter(|s| !s.is_empty()) {
        return Ok(PathBuf::from(raw));
    }
    if let Some(home) = env::var_os("HOME").filter(|s| !s.is_empty()) {
        return Ok(PathBuf::from(home).join(".cargo"));
    }
    Err(CrabinaryError::InvalidInput {
        context: "adapter::probe_cargo_layout",
        detail: "neither CARGO_HOME nor HOME is set".to_owned(),
    })
}

struct PackageSources<'a> {
    config: &'a CargoConfig,
    src: PathBuf,
    cache: PathBuf,
}

impl PackageSources<'_> {
    fn discover(
        &self,
        invocation: &Path,
        home: &Path,
        fetch_if_missing: bool,
    ) -> Result<Vec<DependencyManifestPath>, CrabinaryError> {
        let manifest = self.config.workspace.join("Cargo.toml");
        let path = self.config.workspace.join("Cargo.lock");
        let can_fetch = fetch_if_missing && manifest.is_file();
        if !path.is_file() {
            if !can_fetch {
                return Ok(Vec::new());
            }
            run_cargo_subcommand(
                &["generate-lockfile", "--manifest-path"],
                &manifest,
                home,
                invocation,
            )?;
        }
        let text = fs::read_to_string(&path)
            .map_err(|err| CrabinaryError::io_path("read Cargo.lock", &path, err))?;
        let lock = Lockfile::parse_for_path(&path, &text)?;
        let (manifests, missing) = self.resolve(&lock)?;
        if !missing || !can_fetch {
            return Ok(manifests);
        }
        run_cargo_subcommand(
            &["fetch", "--locked", "--manifest-path"],
            &manifest,
            home,
            invocation,
        )?;
        self.resolve(&lock).map(|(manifests, _)| manifests)
    }

    fn resolve(
        &self,
        lock: &Lockfile,
    ) -> Result<(Vec<DependencyManifestPath>, bool), CrabinaryError> {
        let mut manifests = Vec::new();
        let mut resolved = std::collections::HashSet::new();
        let mut missing = false;
        for package in &lock.packages {
            let Some(source) = package.source.as_deref() else {
                continue;
            };
            let Some(path) = self.locate(package, source)? else {
                missing = true;
                continue;
            };
            let canonical = fs::canonicalize(&path)
                .map_err(|err| CrabinaryError::io_path("resolve locked manifest", &path, err))?;
            if !resolved.insert(canonical) {
                return Err(invalid(
                    "one manifest was assigned to several locked packages",
                ));
            }
            manifests.push(DependencyManifestPath {
                name: package.name.clone(),
                version: package.version.clone(),
                source: source.to_owned(),
                path: path.display().to_string(),
            });
        }
        Ok((manifests, missing))
    }

    fn locate(
        &self,
        package: &LockPackage,
        source: &str,
    ) -> Result<Option<PathBuf>, CrabinaryError> {
        let Some(locked) = package.checksum.as_deref() else {
            return Ok(None);
        };
        let dir_name = format!("{}-{}", package.name, package.version);
        match self.config.sources.location(source)? {
            Location::Directory(vendor) => {
                let mut found = None;
                for name in [&dir_name, &package.name] {
                    let dir = vendor.join(name);
                    let Some(item) = matching_manifest(package, &dir)? else {
                        continue;
                    };
                    checksum::verify_vendor(&dir, locked)?;
                    if found.replace(item).is_some() {
                        return Err(invalid("ambiguous directory source for locked package"));
                    }
                }
                Ok(found)
            }
            Location::Registry(origin) => {
                for index in registry_dirs(origin) {
                    let archive = self.cache.join(&index).join(format!("{dir_name}.crate"));
                    if !archive.is_file() {
                        continue;
                    }
                    checksum::verify_file(&archive, locked)?;
                    let destination = self.src.join(index);
                    if !destination.join(&dir_name).join(".cargo-ok").is_file() {
                        extract_cached_crate(&destination, &archive, &dir_name)?;
                    }
                    return matching_manifest(package, &destination.join(&dir_name));
                }
                Ok(None)
            }
        }
    }
}

fn matching_manifest(package: &LockPackage, dir: &Path) -> Result<Option<PathBuf>, CrabinaryError> {
    let path = dir.join("Cargo.toml");
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(CrabinaryError::io_path(
                "read dependency manifest",
                &path,
                err,
            ));
        }
    };
    let mut arena = TomlArena::new();
    let doc = TomlDoc::parse_into(&text, TomlLimits::CARGO, &mut arena)?;
    let mut scratch = String::new();
    let matches = doc.get_str(&["package", "name"], &mut scratch)? == Some(&package.name)
        && doc.get_str(&["package", "version"], &mut scratch)? == Some(&package.version);
    Ok(matches.then_some(path))
}

fn extract_cached_crate(
    index_src_dir: &Path,
    crate_archive: &Path,
    dir_name: &str,
) -> Result<(), CrabinaryError> {
    fs::create_dir_all(index_src_dir)
        .map_err(|err| CrabinaryError::io_path("create registry src dir", index_src_dir, err))?;

    let lock_path = index_src_dir.join(".crabinary-extract.lock");
    let lock_file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)
        .map_err(|err| CrabinaryError::io_path("open crate extract lock", &lock_path, err))?;
    flock(&lock_file, FlockOperation::LockExclusive)
        .map_err(|err| CrabinaryError::io_path("lock crate extraction", &lock_path, err.into()))?;

    let target_dir = index_src_dir.join(dir_name);
    let ok_path = target_dir.join(".cargo-ok");
    if ok_path.is_file() {
        let _ = flock(&lock_file, FlockOperation::Unlock);
        return Ok(());
    }

    let output = Command::new("/bin/tar")
        .arg("-xzf")
        .arg(crate_archive)
        .arg("-C")
        .arg(index_src_dir)
        .arg("--no-same-owner")
        .arg("--no-same-permissions")
        .arg("--")
        .arg(dir_name)
        .output()
        .map_err(|err| CrabinaryError::io_path("run /bin/tar", crate_archive, err))?;
    if !output.status.success() {
        let _ = flock(&lock_file, FlockOperation::Unlock);
        return Err(CrabinaryError::Process {
            program: "/bin/tar".to_owned(),
            detail: String::from_utf8_lossy(&output.stderr).into_owned(),
        });
    }

    let tmp_ok = target_dir.join(".cargo-ok.tmp");
    let mut file = File::create_new(&tmp_ok)
        .map_err(|err| CrabinaryError::io_path("create .cargo-ok.tmp", &tmp_ok, err))?;
    file.write_all(br#"{"v":1}"#)
        .and_then(|()| file.sync_all())
        .map_err(|err| CrabinaryError::io_path("write .cargo-ok", &tmp_ok, err))?;
    fs::rename(&tmp_ok, &ok_path)
        .map_err(|err| CrabinaryError::io_path("commit .cargo-ok", &ok_path, err))?;

    let _ = flock(&lock_file, FlockOperation::Unlock);
    Ok(())
}

fn run_cargo_subcommand(
    args_prefix: &[&str],
    manifest_path: &Path,
    cargo_home: &Path,
    invocation: &Path,
) -> Result<(), CrabinaryError> {
    let output = Command::new("cargo")
        .current_dir(invocation)
        .args(args_prefix)
        .arg(
            fs::canonicalize(manifest_path)
                .map_err(|err| CrabinaryError::io_path("resolve manifest", manifest_path, err))?,
        )
        .env("CARGO_HOME", cargo_home)
        .output()
        .map_err(|err| CrabinaryError::io_path("run cargo", manifest_path, err))?;
    if !output.status.success() {
        return Err(CrabinaryError::Process {
            program: "cargo".to_owned(),
            detail: String::from_utf8_lossy(&output.stderr).into_owned(),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::TempTestDir;

    #[test]
    fn probe_rejects_empty_and_non_directory_roots() {
        assert!(matches!(
            probe_cargo_layout("", None, false),
            Err(CrabinaryError::InvalidInput { .. })
        ));
        let tmp = TempTestDir::new("cargo-non-dir");
        let file = tmp.write("not_a_dir.txt", "hello");
        assert!(matches!(
            probe_cargo_layout(&file.display().to_string(), None, false),
            Err(CrabinaryError::InvalidInput { .. })
        ));
    }

    fn cache_registry_fixture(tmp: &TempTestDir, cargo_home: &Path) -> String {
        let pkg_stage = tmp.path().join("stage");
        tmp.write(
            "stage/demo-dep-0.1.0/src/lib.rs",
            "pub fn dep() -> u32 { 7 }\n",
        );
        tmp.write(
            "stage/demo-dep-0.1.0/Cargo.toml",
            "[package]\nname = \"demo-dep\"\nversion = \"0.1.0\"\n",
        );
        let archive =
            cargo_home.join("registry/cache/index.crates.io-1949cf8c6b5b557f/demo-dep-0.1.0.crate");
        let tar_out = Command::new("/bin/tar")
            .arg("-czf")
            .arg(&archive)
            .arg("-C")
            .arg(&pkg_stage)
            .arg("demo-dep-0.1.0")
            .output()
            .unwrap();
        assert!(tar_out.status.success());
        let checksum = Command::new("sha256sum").arg(archive).output().unwrap();
        assert!(checksum.status.success());
        String::from_utf8(checksum.stdout).unwrap()[..64].to_owned()
    }

    #[test]
    fn probe_discovers_configs_target_vendor_and_extracts_cached_crate() {
        let tmp = TempTestDir::new("cargo-layout");
        let ws = tmp.path().join("ws");
        let cargo_home = tmp.path().join("cargo_home");
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(cargo_home.join("registry/cache/index.crates.io-1949cf8c6b5b557f"))
            .unwrap();
        fs::create_dir_all(cargo_home.join("registry/src")).unwrap();

        tmp.write(
            "ws/.cargo/config.toml",
            "[build]\ntarget-dir = \"custom-target\"\n[source.vendored-sources]\ndirectory = \"vendor-custom\"\n",
        );
        fs::create_dir_all(ws.join("vendor-custom")).unwrap();
        tmp.write(
            "ws/Cargo.toml",
            "[workspace]\n[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        );
        let checksum = cache_registry_fixture(&tmp, &cargo_home);
        tmp.write(
            "ws/Cargo.lock",
            &format!("version = 4\n\n[[package]]\nname = \"demo-dep\"\nversion = \"0.1.0\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\nchecksum = \"{checksum}\"\n"),
        );

        let resp = probe_cargo_layout(
            &ws.display().to_string(),
            Some(&cargo_home.display().to_string()),
            false,
        )
        .unwrap();

        let AdapterResponse::CargoLayout {
            cargo_home: got_home,
            registry_src,
            vendor_dir,
            target_dir,
            config_files,
            manifests,
            ..
        } = resp
        else {
            panic!("expected CargoLayout");
        };

        assert_eq!(
            manifests,
            [DependencyManifestPath {
                name: "demo-dep".to_owned(),
                version: "0.1.0".to_owned(),
                source: "registry+https://github.com/rust-lang/crates.io-index".to_owned(),
                path: cargo_home
                    .join("registry/src/index.crates.io-1949cf8c6b5b557f/demo-dep-0.1.0/Cargo.toml")
                    .display()
                    .to_string()
            }]
        );
        assert_eq!(PathBuf::from(got_home), cargo_home);
        assert_eq!(
            vendor_dir,
            Some(ws.join("vendor-custom").display().to_string())
        );
        assert_eq!(
            CargoConfig::discover(&ws, &cargo_home).unwrap().target_dir,
            ws.join("custom-target")
        );
        assert_eq!(
            PathBuf::from(target_dir),
            ws.join(
                env::var_os("CARGO_TARGET_DIR")
                    .filter(|v| !v.is_empty())
                    .unwrap_or_else(|| "custom-target".into())
            )
        );
        assert!(
            config_files
                .iter()
                .any(|c| c.ends_with(".cargo/config.toml"))
        );

        let ok_file = PathBuf::from(registry_src)
            .join("index.crates.io-1949cf8c6b5b557f/demo-dep-0.1.0/.cargo-ok");
        assert_eq!(
            fs::read(ok_file.parent().unwrap().join("src/lib.rs")).unwrap(),
            b"pub fn dep() -> u32 { 7 }\n".to_vec()
        );
        assert!(ok_file.is_file());
        assert_eq!(fs::read_to_string(&ok_file).unwrap(), r#"{"v":1}"#);
    }

    #[test]
    fn repair_directory_source_accepts_pinned_cargo_vendor_metadata_and_checks_the_lock() {
        let tmp = TempTestDir::new("vendor-generated");
        let ws = tmp.path();
        let home = ws.join("home");
        let cache = home.join("registry/cache/index.crates.io-1949cf8c6b5b557f");
        fs::create_dir_all(&cache).unwrap();
        let checksum = cache_registry_fixture(&tmp, &home);
        tmp.write("Cargo.toml", "[workspace]\n[package]\nname=\"app\"\nversion=\"0.1.0\"\nedition=\"2024\"\n[dependencies]\ndemo-dep=\"=0.1.0\"\n");
        tmp.write("src/lib.rs", "");
        tmp.write("local/index/de/mo/demo-dep", &format!(r#"{{"name":"demo-dep","vers":"0.1.0","deps":[],"cksum":"{checksum}","features":{{}},"yanked":false}}"#));
        fs::rename(
            cache.join("demo-dep-0.1.0.crate"),
            ws.join("local/demo-dep-0.1.0.crate"),
        )
        .unwrap();
        let config = tmp.write(".cargo/config.toml", "[source.crates-io]\nreplace-with=\"local\"\n[source.local]\nlocal-registry=\"local\"\n");
        let vendored = Command::new(env!("CARGO"))
            .current_dir(ws)
            .env("CARGO_HOME", &home)
            .args(["vendor", "--offline", "--respect-source-config"])
            .output()
            .unwrap();
        assert!(
            vendored.status.success(),
            "{}",
            String::from_utf8_lossy(&vendored.stderr)
        );
        fs::write(config, &vendored.stdout).unwrap();
        let probe = || probe_cargo_layout(ws.to_str().unwrap(), home.to_str(), false);
        let is_vendor = |result| {
            matches!(result, Ok(AdapterResponse::CargoLayout { manifests, .. })
            if manifests.len() == 1 && Path::new(&manifests[0].path) == ws.join("vendor/demo-dep/Cargo.toml"))
        };
        assert!(is_vendor(probe()));
        let library = ws.join("vendor/demo-dep/src/lib.rs");
        let original = fs::read(&library).unwrap();
        fs::write(&library, "pub fn dep() -> u32 { 8 }\n").unwrap();
        assert!(
            matches!(probe(), Err(CrabinaryError::InvalidInput { .. })),
            "tampered vendored source"
        );
        fs::write(&library, &original).unwrap();
        assert!(is_vendor(probe()));
        let evidence = ws.join("vendor/demo-dep/.cargo-checksum.json");
        let metadata = fs::read_to_string(&evidence).unwrap();
        let outside = tmp.write("vendor/outside.rs", std::str::from_utf8(&original).unwrap());
        std::os::unix::fs::symlink(&outside, ws.join("vendor/demo-dep/link.rs")).unwrap();
        for path in [
            "../outside.rs",
            outside.to_str().unwrap(),
            "link.rs",
            "src/../src/lib.rs",
        ] {
            fs::write(&evidence, metadata.replace("src/lib.rs", path)).unwrap();
            assert!(
                matches!(probe(), Err(CrabinaryError::InvalidInput { .. })),
                "unsafe path {path}"
            );
        }
        fs::write(&evidence, metadata.replace("src/lib.rs", "Cargo.toml")).unwrap();
        assert!(matches!(probe(), Err(CrabinaryError::InvalidInput { .. })));
        fs::write(
            &evidence,
            format!(r#"{{"package":"{checksum}","files":{{}}}}"#),
        )
        .unwrap();
        assert!(is_vendor(probe()));
        fs::write(
            evidence,
            format!(r#"{{"package":"{}","files":{{}}}}"#, "0".repeat(64)),
        )
        .unwrap();
        assert!(matches!(probe(), Err(CrabinaryError::InvalidInput { .. })));
    }

    #[test]
    fn renewal_lock_discovery_authenticates_the_same_archive_for_all_cargo_versions() {
        let tmp = TempTestDir::new("legacy-checksums");
        let home = tmp.path().join("home");
        fs::create_dir_all(home.join("registry/cache/index.crates.io-1949cf8c6b5b557f")).unwrap();
        let checksum = cache_registry_fixture(&tmp, &home);
        let origin = "registry+https://github.com/rust-lang/crates.io-index";
        let package = format!("[[package]]\nname='demo-dep'\nversion='0.1.0'\nsource='{origin}'\n");
        let legacy = format!(
            "[root]\nname='app'\nversion='0.1.0'\ndependencies=['demo-dep 0.1.0 ({origin})']\n{package}\n[metadata]\n'checksum demo-dep 0.1.0 ({origin})' = '{checksum}'\n"
        );
        let probe = || probe_cargo_layout(tmp.path().to_str().unwrap(), home.to_str(), false);
        for lock in std::iter::once(legacy.clone())
            .chain((2..=4).map(|v| format!("version={v}\n{package}checksum='{checksum}'\n")))
        {
            tmp.write("Cargo.lock", &lock);
            let AdapterResponse::CargoLayout { manifests, .. } = probe().unwrap() else {
                panic!("expected layout")
            };
            assert_eq!(manifests.len(), 1, "{lock}");
            assert_eq!(manifests[0].source, origin);
            assert_eq!(
                Path::new(&manifests[0].path),
                home.join(
                    "registry/src/index.crates.io-1949cf8c6b5b557f/demo-dep-0.1.0/Cargo.toml"
                )
            );
        }
        tmp.write("Cargo.lock", &legacy.replace(&checksum, &"0".repeat(64)));
        assert!(matches!(probe(), Err(CrabinaryError::InvalidInput { .. })));
    }

    #[test]
    fn renewal_source_replacements_merge_by_key_and_use_the_defining_config_directory() {
        let tmp = TempTestDir::new("replacement-precedence");
        let ws = tmp.path().join("ws");
        let home = tmp.path().join("home");
        let digest = "5".repeat(64);
        tmp.write(
            "home/config",
            "[source.crates-io]\nreplace-with='obsolete'\n[source.local]\ndirectory='vendor'\n",
        );
        tmp.write(
            "ws/.cargo/config.toml",
            "source.crates-io.replace-with = 'local'\n",
        );
        tmp.write("ws/Cargo.lock", &format!("version=4\n[[package]]\nname='demo-dep'\nversion='0.1.0'\nsource='registry+https://github.com/rust-lang/crates.io-index'\nchecksum='{digest}'\n"));
        let manifest = tmp.write(
            "vendor/demo-dep/Cargo.toml",
            "[package]\nname='demo-dep'\nversion='0.1.0'\n",
        );
        tmp.write(
            "vendor/demo-dep/.cargo-checksum.json",
            &format!(r#"{{"files":{{}},"package":"{digest}"}}"#),
        );
        let AdapterResponse::CargoLayout { manifests, .. } =
            probe_cargo_layout(ws.to_str().unwrap(), home.to_str(), false).unwrap()
        else {
            panic!("expected layout")
        };
        assert_eq!(manifests.len(), 1);
        assert_eq!(Path::new(&manifests[0].path), manifest);
    }

    #[test]
    fn repair_alternative_registry_paths_on_one_host_follow_cargo_index_identity() {
        let tmp = TempTestDir::new("locked-origins");
        let home = tmp.path().join("home");
        let cache = home.join("registry/cache");
        fs::create_dir_all(cache.join("index.crates.io-1949cf8c6b5b557f")).unwrap();
        let checksum = cache_registry_fixture(&tmp, &home);
        let archive = "demo-dep-0.1.0.crate";
        let staged = cache.join("index.crates.io-1949cf8c6b5b557f").join(archive);
        let origins = [
            (
                "sparse+https://example.invalid/one/",
                "example.invalid-3fb359df3fb5a0f4",
            ),
            (
                "registry+https://example.invalid/two",
                "example.invalid-915e40303cf5571d",
            ),
        ];
        let mut lock = String::new();
        for (source, index) in origins {
            use std::fmt::Write as _;
            fs::create_dir_all(cache.join(index)).unwrap();
            fs::hard_link(&staged, cache.join(index).join(archive)).unwrap();
            write!(lock, "[[package]]\nname = \"demo-dep\"\nversion = \"0.1.0\"\nsource = \"{source}\"\nchecksum = \"{checksum}\"\n").unwrap();
        }
        tmp.write("Cargo.lock", &lock);
        let AdapterResponse::CargoLayout { manifests, .. } =
            probe_cargo_layout(tmp.path().to_str().unwrap(), home.to_str(), false).unwrap()
        else {
            panic!("expected CargoLayout")
        };
        assert_eq!(manifests.len(), origins.len());
        for (source, index) in origins {
            let dep = manifests.iter().find(|dep| dep.source == source).unwrap();
            assert_eq!(
                Path::new(&dep.path),
                home.join("registry/src")
                    .join(index)
                    .join("demo-dep-0.1.0/Cargo.toml")
            );
        }
    }

    #[test]
    fn repair_registry_archive_requires_its_locked_sha256_even_after_extraction() {
        let tmp = TempTestDir::new("registry-checksum");
        let home = tmp.path().join("home");
        fs::create_dir_all(home.join("registry/cache/index.crates.io-1949cf8c6b5b557f")).unwrap();
        let checksum = cache_registry_fixture(&tmp, &home);
        let config = |hash: &str| {
            tmp.write("Cargo.lock", &format!("[[package]]\nname = \"demo-dep\"\nversion = \"0.1.0\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\nchecksum = \"{hash}\"\n"));
            probe_cargo_layout(tmp.path().to_str().unwrap(), home.to_str(), false)
        };
        assert!(
            matches!(config(&checksum), Ok(AdapterResponse::CargoLayout { manifests, .. }) if manifests.len() == 1)
        );
        assert!(matches!(
            config(&"0".repeat(64)),
            Err(CrabinaryError::InvalidInput { .. })
        ));
    }

    #[test]
    fn parse_lock_and_config_helpers_handle_quoted_and_inline_values() {
        let lock = "[[package]]\nname = \"a\"\nversion = \"1.0.0\"\n\n[[package]]\nname = \"b\"\nversion = \"2.3.4\"\nsource = \"registry+https://example.invalid\"\n";
        let parsed = Lockfile::parse(lock).unwrap();
        let pkg = &parsed.packages[parsed
            .find_package("b", Some("2.3.4"), Some("registry+https://example.invalid"))
            .unwrap()];
        assert_eq!(pkg.checksum, None);
        let tmp = TempTestDir::new("inline-layout");
        tmp.write("Cargo.lock", lock);
        let cfg = tmp.write(".cargo/config.toml", "[build]\ntarget-dir = 'out' # cmt\n");
        let AdapterResponse::CargoLayout {
            config_files,
            target_dir,
            manifests,
            ..
        } = probe_cargo_layout(
            tmp.path().to_str().unwrap(),
            tmp.path().join("home").to_str(),
            false,
        )
        .unwrap()
        else {
            panic!("missing layout")
        };
        assert_eq!(manifests, []);
        assert_eq!(Path::new(config_files.last().unwrap()), cfg);
        assert_eq!(
            CargoConfig::discover(tmp.path(), &tmp.path().join("home"))
                .unwrap()
                .target_dir,
            tmp.path().join("out")
        );
        assert_eq!(
            Path::new(&target_dir),
            tmp.path()
                .join(env::var_os("CARGO_TARGET_DIR").unwrap_or_else(|| "out".into()))
        );
    }
}
