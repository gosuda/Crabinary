//! Cargo 1.100.1 directory layout discovery and locked `.crate` extraction.

use std::env;
use std::fs;
use std::io::{self, ErrorKind};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use crabinary_engine::adapter::{AdapterResponse, DependencyManifestPath};
use crabinary_engine::error::CrabinaryError;
use crabinary_engine::plan::{LockPackage, Lockfile, TomlArena, TomlDoc, TomlLimits};
use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat2};
use rustix::io::Errno;

mod checksum;
mod config;
mod extraction;
mod sources;

use config::CargoConfig;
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
    let selected_home = layout_path(invocation.join(resolve_cargo_home(cargo_home_override)?))?;
    let target_override = ["CARGO_TARGET_DIR", "CARGO_BUILD_TARGET_DIR"]
        .into_iter()
        .find_map(|key| env::var_os(key).filter(|value| !value.is_empty()))
        .map(|target| layout_path(invocation.join(target)))
        .transpose()?;
    let home = CargoHome::resolve(Path::new(&selected_home))?;
    let config = CargoConfig::discover(&invocation, home.selected)?;
    let target_dir = match target_override {
        Some(path) => path,
        None => layout_path(config.target_dir.as_path())?,
    };
    let registry = Path::new(&home.storage).join("registry");
    let mut sources = PackageSources {
        config: &config,
        home,
        src: registry.join("src"),
        cache: registry.join("cache"),
    };
    let manifests = sources.discover(&invocation, fetch_if_missing)?;
    sources.check_home()?;
    Ok(AdapterResponse::CargoLayout {
        cargo_home: sources.home.storage,
        registry_src: layout_path(sources.src)?,
        registry_cache: layout_path(sources.cache)?,
        vendor_dir: config.sources.vendor_dir().map(layout_path).transpose()?,
        target_dir,
        config_files: config.files,
        manifests,
    })
}

fn layout_path(path: impl Into<PathBuf>) -> Result<String, CrabinaryError> {
    path.into()
        .into_os_string()
        .into_string()
        .map_err(|_| invalid("Cargo layout path is not UTF-8"))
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

struct CargoHome<'a> {
    selected: &'a Path,
    storage: String,
    identity: Option<(u64, u64)>,
}

impl<'a> CargoHome<'a> {
    fn resolve(selected: &'a Path) -> Result<Self, CrabinaryError> {
        let (path, identity) = match fs::canonicalize(selected) {
            Ok(path) => {
                let metadata = fs::symlink_metadata(&path)
                    .map_err(|err| CrabinaryError::io_path("inspect Cargo home", &path, err))?;
                if !metadata.is_dir() {
                    return Err(invalid("Cargo home is not a directory"));
                }
                (path, Some((metadata.dev(), metadata.ino())))
            }
            Err(err) if err.kind() == ErrorKind::NotFound => (selected.to_owned(), None),
            Err(err) => return Err(CrabinaryError::io_path("resolve Cargo home", selected, err)),
        };
        let storage = layout_path(path)?;
        Ok(Self {
            selected,
            storage,
            identity,
        })
    }
}

#[derive(Default)]
struct Inventory {
    manifests: Vec<DependencyManifestPath>,
    missing_registry: bool,
    missing_directory: bool,
    missing_git: bool,
}

impl Inventory {
    fn needs_fetch(&self) -> Result<bool, CrabinaryError> {
        if self.missing_git {
            return Err(invalid(
                "cannot verify a pinned Git checkout as a Cargo registry source",
            ));
        }
        if self.missing_directory {
            return Err(invalid(
                "local Cargo source has no manifest matching the locked package",
            ));
        }
        Ok(self.missing_registry)
    }
}

struct PackageSources<'a> {
    config: &'a CargoConfig,
    home: CargoHome<'a>,
    src: PathBuf,
    cache: PathBuf,
}

impl PackageSources<'_> {
    fn check_home(&mut self) -> Result<(), CrabinaryError> {
        let current = CargoHome::resolve(self.home.selected)?;
        if self.home.identity.is_some() {
            if current.storage != self.home.storage || current.identity != self.home.identity {
                return Err(invalid("Cargo home changed during layout discovery"));
            }
        } else if current.identity.is_some() {
            let registry = Path::new(&current.storage).join("registry");
            self.src = registry.join("src");
            self.cache = registry.join("cache");
            self.home = current;
        }
        Ok(())
    }

    fn discover(
        &mut self,
        invocation: &Path,
        fetch_if_missing: bool,
    ) -> Result<Vec<DependencyManifestPath>, CrabinaryError> {
        let workspace = self.config.workspace.as_path();
        let path = workspace.join("Cargo.lock");
        if !path.is_file() {
            if fetch_if_missing {
                return Err(invalid(
                    "complete Cargo layout requires an existing Cargo.lock",
                ));
            }
            return Ok(Vec::new());
        }
        let text = fs::read_to_string(&path)
            .map_err(|err| CrabinaryError::io_path("read Cargo.lock", &path, err))?;
        let lock = Lockfile::parse_for_path(&path, &text)?;
        if fetch_if_missing
            && lock.packages.is_empty()
            && (declares_package(invocation)?
                || (workspace != invocation && declares_package(workspace)?))
        {
            return Err(invalid(
                "Cargo.lock contains no packages for a declared package",
            ));
        }
        let inventory = self.resolve(&lock)?;
        if !fetch_if_missing || !inventory.needs_fetch()? {
            return Ok(inventory.manifests);
        }
        let manifest = workspace.join("Cargo.toml");
        if !manifest.is_file() {
            return Err(invalid(
                "cannot fetch a missing registry package without Cargo.toml",
            ));
        }
        for package in &lock.packages {
            if package.source.is_some() {
                locked_checksum(package)?;
            }
        }
        fetch_locked(&manifest, self.home.selected, invocation)?;
        self.check_home()?;
        let inventory = self.resolve(&lock)?;
        if inventory.needs_fetch()? {
            return Err(invalid(
                "locked registry package still missing after cargo fetch",
            ));
        }
        Ok(inventory.manifests)
    }

    fn resolve(&self, lock: &Lockfile) -> Result<Inventory, CrabinaryError> {
        let mut inventory = Inventory::default();
        let mut resolved = std::collections::HashSet::new();
        for package in &lock.packages {
            let Some(source) = package.source.as_deref() else {
                continue;
            };
            if source.starts_with("git+") {
                inventory.missing_git = true;
                continue;
            }
            let location = self.config.sources.location(source)?;
            let Some(path) = self.locate(package, &location)? else {
                match location {
                    Location::Directory(_) => inventory.missing_directory = true,
                    Location::Registry(_) => inventory.missing_registry = true,
                }
                continue;
            };
            let manifest_path = layout_path(path.as_path())?;
            let canonical = match location {
                Location::Registry(_) => path,
                Location::Directory(_) => fs::canonicalize(&path).map_err(|err| {
                    CrabinaryError::io_path("resolve locked manifest", &path, err)
                })?,
            };
            if !resolved.insert(canonical) {
                return Err(invalid(
                    "one manifest was assigned to several locked packages",
                ));
            }
            inventory.manifests.push(DependencyManifestPath {
                name: package.name.clone(),
                version: package.version.clone(),
                source: source.to_owned(),
                path: manifest_path,
            });
        }
        Ok(inventory)
    }

    fn locate(
        &self,
        package: &LockPackage,
        location: &Location<'_>,
    ) -> Result<Option<PathBuf>, CrabinaryError> {
        let dir_name = format!("{}-{}", package.name, package.version);
        match location {
            Location::Directory(vendor) => {
                let mut found = None;
                for name in [&dir_name, &package.name] {
                    let dir = vendor.join(name);
                    let Some(item) = matching_manifest(package, &dir, location)? else {
                        continue;
                    };
                    checksum::verify_directory(&dir, locked_checksum(package)?)?;
                    if found.replace(item).is_some() {
                        return Err(invalid("ambiguous directory source for locked package"));
                    }
                }
                Ok(found)
            }
            Location::Registry(origin) => {
                let Some(dir) = self.registry_package(origin, &dir_name, package)? else {
                    return Ok(None);
                };
                let manifest = matching_manifest(package, &dir, location)?.ok_or_else(|| {
                    invalid("cached registry manifest does not match the locked package")
                })?;
                Ok(Some(manifest))
            }
        }
    }

    fn registry_package(
        &self,
        origin: &str,
        dir_name: &str,
        package: &LockPackage,
    ) -> Result<Option<PathBuf>, CrabinaryError> {
        let mut indices = registry_dirs(origin).peekable();
        if indices.peek().is_none() {
            return Err(invalid("unsupported registry origin"));
        }
        if self.home.identity.is_none() {
            return Ok(None);
        }
        let mut unpacked = None;
        for index in indices {
            let archive = self.cache.join(&index).join(format!("{dir_name}.crate"));
            let destination = self.src.join(index);
            let dir = destination.join(dir_name);
            let extracted = registry_file(&dir.join(".cargo-ok"), OFlags::PATH)?.is_some();
            if !extracted {
                let _ = registry_file(&dir.join("Cargo.toml"), OFlags::PATH)?;
            }
            if let Some(file) = registry_file(&archive, OFlags::RDONLY | OFlags::NONBLOCK)? {
                checksum::verify_digest(&file, &archive, locked_checksum(package)?)?;
                extraction::extract_cached_crate(&destination, &archive, file, dir_name)?;
                return Ok(Some(dir));
            }
            if extracted && unpacked.is_none() {
                unpacked = Some(dir);
            }
        }
        if let Some(dir) = &unpacked {
            checksum::verify_unpacked(dir, locked_checksum(package)?)?;
        }
        Ok(unpacked)
    }
}

fn declares_package(dir: &Path) -> Result<bool, CrabinaryError> {
    let path = dir.join("Cargo.toml");
    if !path.is_file() {
        return Ok(false);
    }
    let text = fs::read_to_string(&path)
        .map_err(|err| CrabinaryError::io_path("read Cargo manifest", &path, err))?;
    let mut arena = TomlArena::new();
    let doc = TomlDoc::parse_into(&text, TomlLimits::CARGO, &mut arena)?;
    Ok(doc.root().get("package").is_some())
}

fn registry_file(path: &Path, flags: OFlags) -> Result<Option<fs::File>, CrabinaryError> {
    let file = match openat2(
        CWD,
        path,
        flags | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    ) {
        Ok(fd) => fs::File::from(fd),
        Err(Errno::NOENT) => return Ok(None),
        Err(Errno::LOOP | Errno::NOTDIR) => return Err(invalid("unsafe registry path")),
        Err(err) => {
            return Err(CrabinaryError::io_path(
                "open registry input",
                path,
                err.into(),
            ));
        }
    };
    if !file
        .metadata()
        .map_err(|err| CrabinaryError::io_path("inspect registry input", path, err))?
        .is_file()
    {
        return Err(invalid("registry input is not a regular file"));
    }
    Ok(Some(file))
}

fn locked_checksum(package: &LockPackage) -> Result<&str, CrabinaryError> {
    package
        .checksum
        .as_deref()
        .ok_or_else(|| invalid("registry package has no SHA-256 checksum in Cargo.lock"))
}

fn matching_manifest(
    package: &LockPackage,
    dir: &Path,
    location: &Location<'_>,
) -> Result<Option<PathBuf>, CrabinaryError> {
    let path = dir.join("Cargo.toml");
    let file = match location {
        Location::Registry(_) => registry_file(&path, OFlags::RDONLY | OFlags::NONBLOCK)?,
        Location::Directory(_) => match fs::File::open(&path) {
            Ok(file) => Some(file),
            Err(err) if err.kind() == ErrorKind::NotFound => None,
            Err(err) => {
                return Err(CrabinaryError::io_path(
                    "open dependency manifest",
                    &path,
                    err,
                ));
            }
        },
    };
    let Some(file) = file else {
        return Ok(None);
    };
    let text = io::read_to_string(file)
        .map_err(|err| CrabinaryError::io_path("read dependency manifest", &path, err))?;
    let mut arena = TomlArena::new();
    let doc = TomlDoc::parse_into(&text, TomlLimits::CARGO, &mut arena)?;
    let mut scratch = String::new();
    let name_matches = doc
        .get_str(&["package", "name"], &mut scratch)?
        .ok_or_else(|| invalid("Cargo source manifest has no package name"))?
        == package.name.as_str();
    let version = doc
        .get_str(&["package", "version"], &mut scratch)?
        .ok_or_else(|| invalid("Cargo source manifest has no package version"))?;
    Ok((name_matches && version == package.version.as_str()).then_some(path))
}

fn fetch_locked(
    manifest_path: &Path,
    cargo_home: &Path,
    invocation: &Path,
) -> Result<(), CrabinaryError> {
    let output = Command::new("cargo")
        .current_dir(invocation)
        .args(["fetch", "--locked", "--offline", "--manifest-path"])
        .arg(
            fs::canonicalize(manifest_path)
                .map_err(|err| CrabinaryError::io_path("resolve manifest", manifest_path, err))?,
        )
        .env("CARGO_HOME", cargo_home)
        .env("CARGO_NET_OFFLINE", "true")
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
    use std::fs::File;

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

    fn locked_registry(tmp: &TempTestDir) -> (PathBuf, String) {
        let home = tmp.path().join("home");
        fs::create_dir_all(home.join("registry/cache/index.crates.io-1949cf8c6b5b557f")).unwrap();
        let checksum = cache_registry_fixture(tmp, &home);
        tmp.write(".cargo/config.toml", "[net]\noffline=true\n");
        tmp.write(
            "Cargo.toml",
            "[workspace]\n[package]\nname='app'\nversion='0.1.0'\n[dependencies]\ndemo-dep='=0.1.0'\n",
        );
        tmp.write("src/lib.rs", "");
        tmp.write("Cargo.lock", &format!("version=4\n[[package]]\nname='app'\nversion='0.1.0'\ndependencies=['demo-dep']\n[[package]]\nname='demo-dep'\nversion='0.1.0'\nsource='registry+https://github.com/rust-lang/crates.io-index'\nchecksum='{checksum}'\n"));
        (home, checksum)
    }

    #[test]
    fn pinned_empty_workspace_allows_inventory_but_not_complete_layout() {
        let tmp = TempTestDir::new("empty-workspace");
        let probe = |fetch| probe_cargo_layout(tmp.path().to_str().unwrap(), Some("home"), fetch);
        let AdapterResponse::CargoLayout { manifests, .. } = probe(false).unwrap() else {
            panic!("expected inventory")
        };
        assert_eq!(manifests, []);
        assert!(matches!(
            probe(true),
            Err(CrabinaryError::InvalidInput { .. })
        ));
        assert!(!tmp.path().join("Cargo.lock").try_exists().unwrap());
        assert!(!tmp.path().join("home").try_exists().unwrap());
    }

    #[test]
    fn discovery_never_generates_a_missing_lock_for_a_valid_project() {
        let tmp = TempTestDir::new("missing-project-lock");
        tmp.write(
            "Cargo.toml",
            "[workspace]\n[package]\nname='app'\nversion='0.1.0'\nedition='2024'\n",
        );
        tmp.write("src/lib.rs", "pub fn run() {}\n");
        fs::create_dir(tmp.path().join("home")).unwrap();
        let lock = tmp.path().join("Cargo.lock");
        let probe = |fetch| probe_cargo_layout(tmp.path().to_str().unwrap(), Some("home"), fetch);

        let AdapterResponse::CargoLayout { manifests, .. } = probe(false).unwrap() else {
            panic!("expected inventory")
        };
        assert_eq!(manifests, []);
        assert!(!lock.try_exists().unwrap());

        let required = probe(true);
        assert!(!lock.try_exists().unwrap());
        assert!(matches!(
            required,
            Err(CrabinaryError::InvalidInput {
                context: "Cargo source",
                detail,
            }) if detail.contains("Cargo.lock")
        ));
    }

    fn marked_registry(tmp: &TempTestDir) -> PathBuf {
        let (home, _) = locked_registry(tmp);
        let dir = home.join("registry/src/index.crates.io-1949cf8c6b5b557f/demo-dep-0.1.0");
        assert!(!dir.try_exists().unwrap());
        let AdapterResponse::CargoLayout { manifests, .. } =
            probe_cargo_layout(tmp.path().to_str().unwrap(), home.to_str(), false).unwrap()
        else {
            panic!("expected extracted registry source")
        };
        assert_eq!(manifests.len(), 1);
        assert_eq!(Path::new(&manifests[0].path), dir.join("Cargo.toml"));
        assert_eq!(
            fs::read(dir.join("src/lib.rs")).unwrap(),
            b"pub fn dep() -> u32 { 7 }\n"
        );
        assert_eq!(fs::read(dir.join(".cargo-ok")).unwrap(), br#"{"v":1}"#);
        dir
    }

    fn reject_marked_tree(tmp: &TempTestDir, dir: &Path) {
        let marker = dir.join(".cargo-ok");
        let original = fs::metadata(&marker).unwrap().ino();
        for fetch in [false, true] {
            assert!(
                matches!(
                    probe_cargo_layout(tmp.path().to_str().unwrap(), Some("home"), fetch),
                    Err(CrabinaryError::InvalidInput { .. })
                ),
                "fetch={fetch}, {dir:?}"
            );
            assert_eq!(fs::metadata(&marker).unwrap().ino(), original);
            assert_eq!(fs::read(&marker).unwrap(), br#"{"v":1}"#);
        }
    }

    #[test]
    fn pinned_intact_archive_reuses_the_marked_source_in_place() {
        let tmp = TempTestDir::new("reuse-marked");
        let dir = marked_registry(&tmp);
        let library = dir.join("src/lib.rs");
        let original = fs::metadata(&library).unwrap().ino();
        for fetch in [false, true] {
            let AdapterResponse::CargoLayout { manifests, .. } =
                probe_cargo_layout(tmp.path().to_str().unwrap(), Some("home"), fetch).unwrap()
            else {
                panic!("expected warm registry source")
            };
            assert_eq!(manifests.len(), 1);
            assert_eq!(Path::new(&manifests[0].path), dir.join("Cargo.toml"));
            assert_eq!(fs::metadata(&library).unwrap().ino(), original);
            assert_eq!(fs::read(&library).unwrap(), b"pub fn dep() -> u32 { 7 }\n");
        }
    }

    #[test]
    fn resolve_symlinked_tmpdir_preserves_warm_registry_files() {
        const WORKSPACE: &str = "CRABINARY_TEST_LINKED_TMPDIR_WORKSPACE";
        const PACKAGE: &str = "home/registry/src/index.crates.io-1949cf8c6b5b557f/demo-dep-0.1.0";

        if let Some(root) = env::var_os(WORKSPACE) {
            let root = PathBuf::from(root);
            assert!(env::temp_dir().is_symlink());
            let dir = root.join(PACKAGE);
            let probe = || {
                let AdapterResponse::CargoLayout { manifests, .. } =
                    probe_cargo_layout(root.to_str().unwrap(), Some("home"), false).unwrap()
                else {
                    panic!("expected registry layout")
                };
                assert_eq!(manifests.len(), 1);
                assert_eq!(Path::new(&manifests[0].path), dir.join("Cargo.toml"));
            };
            assert!(!dir.try_exists().unwrap());
            probe();
            let library = dir.join("src/lib.rs");
            let original = File::open(&library).unwrap();
            probe();
            let before = original.metadata().unwrap();
            let after = fs::symlink_metadata(&library).unwrap();
            assert_eq!((after.dev(), after.ino()), (before.dev(), before.ino()));
            return;
        }

        let tmp = TempTestDir::new("linked-tmpdir");
        locked_registry(&tmp);
        let root = tmp.path().canonicalize().unwrap();
        let scratch = root.join("scratch");
        fs::create_dir(&scratch).unwrap();
        let alias = root.join("linked-scratch");
        std::os::unix::fs::symlink(&scratch, &alias).unwrap();
        let status = Command::new(env::current_exe().unwrap())
            .arg("--exact")
            .arg(std::thread::current().name().unwrap())
            .env(WORKSPACE, &root)
            .env("TMPDIR", alias)
            .status()
            .unwrap();
        assert!(status.success());
        assert_eq!(
            fs::read(root.join(PACKAGE).join("src/lib.rs")).unwrap(),
            b"pub fn dep() -> u32 { 7 }\n"
        );
        assert_eq!(fs::read_dir(scratch).unwrap().count(), 0);
    }

    #[test]
    fn pinned_marked_archive_rejects_an_added_build_script_without_removing_it() {
        let tmp = TempTestDir::new("marked-build-script");
        let dir = marked_registry(&tmp);
        let script = dir.join("build.rs");
        fs::write(&script, b"fn main() {}\n").unwrap();
        reject_marked_tree(&tmp, &dir);
        assert_eq!(fs::read(script).unwrap(), b"fn main() {}\n");
    }

    #[test]
    fn pinned_marked_archive_rejects_same_size_source_edits_without_repair() {
        let tmp = TempTestDir::new("marked-edited");
        let dir = marked_registry(&tmp);
        let library = dir.join("src/lib.rs");
        let changed = b"pub fn dep() -> u32 { 8 }\n";
        fs::write(&library, changed).unwrap();
        reject_marked_tree(&tmp, &dir);
        assert_eq!(fs::read(library).unwrap(), changed);
    }

    #[test]
    fn pinned_marked_archive_requires_each_file_with_its_original_kind() {
        let tmp = TempTestDir::new("marked-missing");
        let dir = marked_registry(&tmp);
        let library = dir.join("src/lib.rs");
        fs::remove_file(&library).unwrap();
        reject_marked_tree(&tmp, &dir);
        assert!(!library.try_exists().unwrap());
        fs::create_dir(&library).unwrap();
        reject_marked_tree(&tmp, &dir);
        assert!(library.is_dir());
    }

    #[test]
    fn pinned_marked_archive_rejects_hidden_nested_links_and_empty_directories() {
        let tmp = TempTestDir::new("marked-hidden");
        let dir = marked_registry(&tmp);
        let hidden = dir.join("src/.hidden");
        let outside = tmp.write("outside", "unrelated");
        std::os::unix::fs::symlink(&outside, &hidden).unwrap();
        reject_marked_tree(&tmp, &dir);
        assert_eq!(fs::read_link(&hidden).unwrap(), outside);
        fs::remove_file(&hidden).unwrap();
        fs::create_dir(&hidden).unwrap();
        reject_marked_tree(&tmp, &dir);
        assert!(hidden.is_dir());
    }

    #[test]
    fn contract_non_utf8_physical_home_is_rejected_before_extraction_or_layout() {
        use std::ffi::OsStr;
        use std::mem::DropGuard;
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::{DirBuilderExt, symlink};

        let tmp = TempTestDir::new("non-utf8-storage");
        let (home, _) = locked_registry(&tmp);
        let private = Path::new("/tmp").join(format!("crabinary-byte-home-{}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&private).unwrap();
        let _cleanup = DropGuard::new(&private, |dir| fs::remove_dir_all(dir).unwrap());
        let physical = private.join(OsStr::from_bytes(b"home-\xff"));
        let cache = "registry/cache/index.crates.io-1949cf8c6b5b557f";
        fs::create_dir_all(physical.join(cache)).unwrap();
        let archive = Path::new(cache).join("demo-dep-0.1.0.crate");
        fs::copy(home.join(&archive), physical.join(&archive)).unwrap();
        symlink(&physical, tmp.path().join("linked-home")).unwrap();

        let probe = || probe_cargo_layout(tmp.path().to_str().unwrap(), Some("linked-home"), false);
        let result = probe();
        assert!(!physical.join("registry/src").try_exists().unwrap());
        assert!(matches!(result, Err(CrabinaryError::InvalidInput { .. })));
        fs::remove_file(tmp.path().join("Cargo.lock")).unwrap();
        assert!(matches!(probe(), Err(CrabinaryError::InvalidInput { .. })));
    }

    #[test]
    fn contract_missing_home_below_a_logical_parent_is_not_a_bad_registry_entry() {
        let tmp = TempTestDir::new("missing-logical-home");
        let (home, _) = locked_registry(&tmp);
        std::os::unix::fs::symlink(&home, tmp.path().join("logical")).unwrap();
        let result = probe_cargo_layout(
            tmp.path().to_str().unwrap(),
            Some("logical/not-created"),
            false,
        );
        assert!(
            matches!(result, Ok(AdapterResponse::CargoLayout { manifests, .. }) if manifests.is_empty())
        );
        assert!(!home.join("not-created").try_exists().unwrap());
        let registry = home.join("not-created/registry");
        fs::create_dir_all(&registry).unwrap();
        std::os::unix::fs::symlink("absent", registry.join("cache")).unwrap();
        assert!(matches!(
            probe_cargo_layout(
                tmp.path().to_str().unwrap(),
                Some("logical/not-created"),
                false
            ),
            Err(CrabinaryError::InvalidInput { .. })
        ));
    }

    #[test]
    fn contract_warm_registry_never_follows_links_even_with_a_matching_archive() {
        use std::os::unix::fs::symlink;

        let tmp = TempTestDir::new("warm-links");
        let (home, _) = locked_registry(&tmp);
        symlink(&home, tmp.path().join("linked-home")).unwrap();
        let probe = || probe_cargo_layout(tmp.path().to_str().unwrap(), Some("linked-home"), false);
        let registry = home.join("registry");
        let cache = registry.join("cache/index.crates.io-1949cf8c6b5b557f");
        let src = registry.join("src/index.crates.io-1949cf8c6b5b557f");
        let package = src.join("demo-dep-0.1.0");
        let manifest = package.join("Cargo.toml");
        let outside = tmp.path().join("outside");
        assert!(
            matches!(probe(), Ok(AdapterResponse::CargoLayout { manifests, .. })
            if manifests.len() == 1 && Path::new(&manifests[0].path) == manifest)
        );
        for entry in [
            manifest,
            package.join(".cargo-ok"),
            package,
            src,
            registry.join("src"),
            cache.join("demo-dep-0.1.0.crate"),
            cache,
            registry.join("cache"),
            registry,
        ] {
            fs::rename(&entry, &outside).unwrap();
            symlink(&outside, &entry).unwrap();
            assert!(
                matches!(probe(), Err(CrabinaryError::InvalidInput { .. })),
                "{entry:?}"
            );
            fs::remove_file(&entry).unwrap();
            fs::rename(&outside, &entry).unwrap();
        }
    }

    #[test]
    fn contract_cold_registry_rejects_linked_inputs_instead_of_replacing_or_fetching_them() {
        use std::os::unix::fs::symlink;

        let tmp = TempTestDir::new("cold-links");
        let (home, _) = locked_registry(&tmp);
        let probe = || probe_cargo_layout(tmp.path().to_str().unwrap(), home.to_str(), false);
        let registry = home.join("registry");
        let cache = registry.join("cache/index.crates.io-1949cf8c6b5b557f");
        let src = registry.join("src/index.crates.io-1949cf8c6b5b557f");
        let package = src.join("demo-dep-0.1.0");
        fs::create_dir_all(&package).unwrap();
        let outside = tmp.path().join("absent");
        for entry in [package.join(".cargo-ok"), package.join("Cargo.toml")] {
            symlink(&outside, &entry).unwrap();
            assert!(
                matches!(probe(), Err(CrabinaryError::InvalidInput { .. })),
                "{entry:?}"
            );
            assert_eq!(fs::read_link(&entry).unwrap(), outside);
            fs::remove_file(entry).unwrap();
        }
        for entry in [
            package.clone(),
            src,
            registry.join("src"),
            cache.join("demo-dep-0.1.0.crate"),
            cache,
            registry.join("cache"),
            registry,
        ] {
            fs::rename(&entry, &outside).unwrap();
            symlink(&outside, &entry).unwrap();
            assert!(
                matches!(probe(), Err(CrabinaryError::InvalidInput { .. })),
                "{entry:?}"
            );
            fs::remove_file(&entry).unwrap();
            fs::rename(&outside, &entry).unwrap();
            assert!(!package.join(".cargo-ok").try_exists().unwrap());
        }
    }

    #[test]
    fn source_membership_symlinked_cargo_home_extracts_and_reuses_a_locked_crate_offline() {
        let tmp = TempTestDir::new("linked-cargo-home");
        let (home, _) = locked_registry(&tmp);
        let home = home.canonicalize().unwrap();
        std::os::unix::fs::symlink(&home, tmp.path().join("linked-home")).unwrap();
        let dir = home.join("registry/src/index.crates.io-1949cf8c6b5b557f/demo-dep-0.1.0");
        let workspace = tmp.path().to_str().unwrap();
        assert!(!dir.try_exists().unwrap());
        for _ in 0..2 {
            let AdapterResponse::CargoLayout {
                cargo_home,
                manifests,
                ..
            } = probe_cargo_layout(workspace, Some("linked-home"), false).unwrap()
            else {
                panic!("expected layout")
            };
            assert_eq!(Path::new(&cargo_home), home);
            assert_eq!(manifests.len(), 1);
            assert_eq!(Path::new(&manifests[0].path), dir.join("Cargo.toml"));
            assert_eq!(fs::read(dir.join(".cargo-ok")).unwrap(), br#"{"v":1}"#);
        }
    }

    #[test]
    fn symlinked_cargo_home_uses_logical_config_base_and_canonical_registry() {
        let tmp = TempTestDir::new("linked-home-config-base");
        let (home, checksum) = locked_registry(&tmp);
        let canonical_parent = tmp.path().join("canonical");
        fs::create_dir_all(&canonical_parent).unwrap();
        let canonical_home = canonical_parent.join("real-home");
        fs::rename(&home, &canonical_home).unwrap();
        let canonical_home = canonical_home.canonicalize().unwrap();
        fs::write(
            canonical_home.join("config"),
            "[build]\ntarget-dir = \"logical-target\"\n[source.crates-io]\nreplace-with = \"local\"\n[source.local]\ndirectory = \"vendor\"\n",
        )
        .unwrap();
        let logical_parent = tmp.path().join("logical");
        fs::create_dir_all(&logical_parent).unwrap();
        let logical_parent = logical_parent.canonicalize().unwrap();
        let logical_home = logical_parent.join("linked-home");
        std::os::unix::fs::symlink(&canonical_home, &logical_home).unwrap();
        assert_ne!(
            canonical_home.parent(),
            Some(logical_parent.as_path()),
            "logical and canonical homes must have different parents"
        );
        let vendor = logical_parent.join("vendor/demo-dep");
        fs::create_dir_all(&vendor).unwrap();
        let manifest = vendor.join("Cargo.toml");
        fs::write(
            &manifest,
            "[package]\nname = \"demo-dep\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        fs::write(
            vendor.join(".cargo-checksum.json"),
            format!(r#"{{"files":{{}},"package":"{checksum}"}}"#),
        )
        .unwrap();
        let AdapterResponse::CargoLayout {
            cargo_home,
            registry_src,
            registry_cache,
            vendor_dir,
            target_dir,
            manifests,
            ..
        } = probe_cargo_layout(
            tmp.path().to_str().unwrap(),
            Some("logical/linked-home"),
            false,
        )
        .unwrap()
        else {
            panic!("expected layout")
        };
        assert_eq!(Path::new(&cargo_home), canonical_home);
        assert_eq!(
            Path::new(&registry_src),
            canonical_home.join("registry/src")
        );
        assert_eq!(
            Path::new(&registry_cache),
            canonical_home.join("registry/cache")
        );
        assert_eq!(
            vendor_dir,
            Some(logical_parent.join("vendor").display().to_string())
        );
        assert_eq!(manifests.len(), 1);
        assert_eq!(Path::new(&manifests[0].path), manifest);
        let target_overridden = ["CARGO_TARGET_DIR", "CARGO_BUILD_TARGET_DIR"]
            .into_iter()
            .any(|key| env::var_os(key).is_some_and(|value| !value.is_empty()));
        if !target_overridden {
            assert_eq!(
                Path::new(&target_dir),
                logical_parent.join("logical-target")
            );
        }
    }

    #[test]
    fn source_membership_mixed_lock_preserves_local_packages_and_blocks_fetch() {
        let tmp = TempTestDir::new("mixed-lock");
        let (home, checksum) = locked_registry(&tmp);
        let revision = "0123456789abcdef0123456789abcdef01234567";
        let url = format!("file://{}", tmp.path().join("unavailable").display());
        let origin = "registry+https://github.com/rust-lang/crates.io-index";
        tmp.write(
            "Cargo.toml",
            &format!(
                "[workspace]\n[package]\nname='app'\nversion='0.1.0'\n[dependencies]\n\
                 demo-dep='=0.1.0'\ndep={{git='{url}',rev='{revision}'}}\n"
            ),
        );
        let app = "version=4\n[[package]]\nname='app'\nversion='0.1.0'\ndependencies=['demo-dep','dep']\n";
        let git = format!(
            "[[package]]\nname='dep'\nversion='1.0.0'\nsource='git+{url}?rev={revision}#{revision}'\n"
        );
        let registry = format!(
            "[[package]]\nname='demo-dep'\nversion='0.1.0'\nsource='{origin}'\nchecksum='{checksum}'\n"
        );
        let dir = home.join("registry/src/index.crates.io-1949cf8c6b5b557f/demo-dep-0.1.0");
        let probe = |fetch| probe_cargo_layout(tmp.path().to_str().unwrap(), home.to_str(), fetch);
        for available in [true, false] {
            if !available {
                fs::remove_file(
                    home.join(
                        "registry/cache/index.crates.io-1949cf8c6b5b557f/demo-dep-0.1.0.crate",
                    ),
                )
                .unwrap();
                fs::remove_dir_all(&dir).unwrap();
            }
            for (first, second) in [(&registry, &git), (&git, &registry)] {
                tmp.write("Cargo.lock", &format!("{app}{first}{second}"));
                let AdapterResponse::CargoLayout { manifests, .. } = probe(false).unwrap() else {
                    panic!("expected layout")
                };
                if available {
                    assert_eq!(manifests.len(), 1);
                    assert_eq!(manifests[0].name, "demo-dep");
                    assert_eq!(manifests[0].version, "0.1.0");
                    assert_eq!(manifests[0].source, origin);
                    assert_eq!(Path::new(&manifests[0].path), dir.join("Cargo.toml"));
                } else {
                    assert_eq!(
                        manifests,
                        [] as [crabinary_engine::adapter::DependencyManifestPath; 0]
                    );
                }
                assert!(matches!(
                    probe(true),
                    Err(CrabinaryError::InvalidInput {
                        context: "Cargo source",
                        ..
                    })
                ));
                assert!(!home.join(".package-cache").try_exists().unwrap());
            }
        }
    }

    #[test]
    fn source_membership_unpacked_registry_rejects_an_unlisted_library() {
        use crabinary_engine::adapter::SnapshotHash;
        use rustc_span::{SourceFileHash, SourceFileHashAlgorithm};

        let tmp = TempTestDir::new("unlisted-library");
        let (home, checksum) = locked_registry(&tmp);
        let probe = |fetch| probe_cargo_layout(tmp.path().to_str().unwrap(), home.to_str(), fetch);
        let AdapterResponse::CargoLayout { manifests, .. } = probe(false).unwrap() else {
            panic!("expected layout")
        };
        let dir = home.join("registry/src/index.crates.io-1949cf8c6b5b557f/demo-dep-0.1.0");
        assert_eq!(Path::new(&manifests[0].path), dir.join("Cargo.toml"));
        fs::remove_file(
            home.join("registry/cache/index.crates.io-1949cf8c6b5b557f/demo-dep-0.1.0.crate"),
        )
        .unwrap();
        let digest = |name: &str| {
            let file = File::open(tmp.path().join("stage/demo-dep-0.1.0").join(name)).unwrap();
            let hash = SourceFileHash::new(SourceFileHashAlgorithm::Sha256, file).unwrap();
            SnapshotHash::from_bytes(hash.hash_bytes().try_into().unwrap())
        };
        let manifest = digest("Cargo.toml");
        let library = digest("src/lib.rs");
        let evidence = dir.join(".cargo-checksum.json");
        fs::write(
            &evidence,
            format!(r#"{{"package":"{checksum}","files":{{"Cargo.toml":"{manifest}","src/lib.rs":"{library}"}}}}"#),
        )
        .unwrap();
        for fetch in [false, true] {
            assert!(
                matches!(probe(fetch), Ok(AdapterResponse::CargoLayout { manifests: local, .. }) if local == manifests)
            );
        }
        fs::write(
            evidence,
            format!(r#"{{"package":"{checksum}","files":{{"Cargo.toml":"{manifest}"}}}}"#),
        )
        .unwrap();
        fs::write(dir.join("src/lib.rs"), "pub fn dep() -> u32 { 8 }\n").unwrap();
        for fetch in [false, true] {
            assert!(matches!(
                probe(fetch),
                Err(CrabinaryError::InvalidInput { .. })
            ));
        }
    }

    #[test]
    fn source_membership_interrupted_extraction_discards_a_stale_build_script() {
        let tmp = TempTestDir::new("stale-build-script");
        let (home, _) = locked_registry(&tmp);
        let dir = home.join("registry/src/index.crates.io-1949cf8c6b5b557f/demo-dep-0.1.0");
        fs::create_dir_all(&dir).unwrap();
        let partial = dir.join(".cargo-ok.tmp");
        let stray = dir.join("build.rs");
        fs::write(&partial, b"{").unwrap();
        fs::write(&stray, "fn main() {}\n").unwrap();
        for fetch in [false, true] {
            let AdapterResponse::CargoLayout { manifests, .. } =
                probe_cargo_layout(tmp.path().to_str().unwrap(), home.to_str(), fetch).unwrap()
            else {
                panic!("expected layout")
            };
            assert_eq!(manifests.len(), 1);
            assert_eq!(Path::new(&manifests[0].path), dir.join("Cargo.toml"));
            assert_eq!(
                fs::read(dir.join("src/lib.rs")).unwrap(),
                b"pub fn dep() -> u32 { 7 }\n"
            );
            assert_eq!(fs::read(dir.join(".cargo-ok")).unwrap(), br#"{"v":1}"#);
            assert!(!partial.try_exists().unwrap());
            assert!(!stray.try_exists().unwrap());
        }
    }

    #[test]
    fn local_sources_pinned_git_cannot_be_verified_by_fetching_a_registry() {
        let tmp = TempTestDir::new("locked-git");
        let home = tmp.path().join("home");
        let revision = "0123456789abcdef0123456789abcdef01234567";
        let url = format!("file://{}", tmp.path().join("dep").display());
        tmp.write(".cargo/config.toml", "[net]\noffline=true\n");
        tmp.write("dep/Cargo.toml", "[package]\nname='dep'\nversion='1.0.0'\n");
        tmp.write("dep/src/lib.rs", "");
        tmp.write("Cargo.toml", &format!("[workspace]\n[package]\nname='app'\nversion='0.1.0'\n[dependencies]\ndep={{git='{url}',rev='{revision}'}}\n"));
        tmp.write("src/lib.rs", "");
        tmp.write("Cargo.lock", &format!("version=4\n[[package]]\nname='app'\nversion='0.1.0'\ndependencies=['dep']\n[[package]]\nname='dep'\nversion='1.0.0'\nsource='git+{url}?rev={revision}#{revision}'\n"));
        for _ in 0..2 {
            assert!(matches!(
                probe_cargo_layout(tmp.path().to_str().unwrap(), home.to_str(), true),
                Err(CrabinaryError::InvalidInput {
                    context: "Cargo source",
                    ..
                })
            ));
        }
    }

    #[test]
    fn local_sources_missing_directory_replacement_cannot_fall_back_to_the_cache() {
        let tmp = TempTestDir::new("missing-directory-package");
        let (home, _) = locked_registry(&tmp);
        tmp.write(".cargo/config.toml", "[net]\noffline=true\n[source.crates-io]\nreplace-with='local'\n[source.local]\ndirectory='vendor'\n");
        fs::create_dir(tmp.path().join("vendor")).unwrap();
        assert!(matches!(
            probe_cargo_layout(tmp.path().to_str().unwrap(), home.to_str(), true),
            Err(CrabinaryError::InvalidInput {
                context: "Cargo source",
                ..
            })
        ));
    }

    #[test]
    fn local_sources_unpacked_registry_needs_file_checksums_without_an_archive() {
        use crabinary_engine::adapter::SnapshotHash;
        use rustc_span::{SourceFileHash, SourceFileHashAlgorithm};

        let tmp = TempTestDir::new("unpacked-registry");
        let (home, checksum) = locked_registry(&tmp);
        let probe = || probe_cargo_layout(tmp.path().to_str().unwrap(), home.to_str(), true);
        let AdapterResponse::CargoLayout { manifests, .. } = probe().unwrap() else {
            panic!("expected layout")
        };
        let dir = home.join("registry/src/index.crates.io-1949cf8c6b5b557f/demo-dep-0.1.0");
        assert_eq!(Path::new(&manifests[0].path), dir.join("Cargo.toml"));
        fs::remove_file(
            home.join("registry/cache/index.crates.io-1949cf8c6b5b557f/demo-dep-0.1.0.crate"),
        )
        .unwrap();
        assert!(matches!(probe(), Err(CrabinaryError::InvalidInput { .. })));
        let evidence = dir.join(".cargo-checksum.json");
        fs::write(
            &evidence,
            format!(r#"{{"package":"{checksum}","files":{{}}}}"#),
        )
        .unwrap();
        assert!(matches!(probe(), Err(CrabinaryError::InvalidInput { .. })));

        let digest = |name: &str| {
            let file = File::open(dir.join(name)).unwrap();
            let hash = SourceFileHash::new(SourceFileHashAlgorithm::Sha256, file).unwrap();
            SnapshotHash::from_bytes(hash.hash_bytes().try_into().unwrap())
        };
        let manifest = digest("Cargo.toml");
        let library = digest("src/lib.rs");
        fs::write(evidence, format!(r#"{{"package":"{checksum}","files":{{"Cargo.toml":"{manifest}","src/lib.rs":"{library}"}}}}"#)).unwrap();
        for _ in 0..2 {
            assert!(
                matches!(probe(), Ok(AdapterResponse::CargoLayout { manifests: local, .. }) if local == manifests)
            );
        }
        fs::write(dir.join("src/lib.rs"), "pub fn dep() -> u32 { 8 }\n").unwrap();
        assert!(matches!(probe(), Err(CrabinaryError::InvalidInput { .. })));
    }

    #[test]
    fn interrupted_marker_is_replaced_before_two_probes_publish_the_same_package() {
        let tmp = TempTestDir::new("interrupted-marker");
        let (home, _) = locked_registry(&tmp);
        let dir = home.join("registry/src/index.crates.io-1949cf8c6b5b557f/demo-dep-0.1.0");
        fs::create_dir_all(&dir).unwrap();
        let partial = dir.join(".cargo-ok.tmp");
        fs::write(&partial, b"{").unwrap();
        for _ in 0..2 {
            let AdapterResponse::CargoLayout { manifests, .. } =
                probe_cargo_layout(tmp.path().to_str().unwrap(), home.to_str(), true).unwrap()
            else {
                panic!("expected layout")
            };
            assert_eq!(manifests.len(), 1);
            assert_eq!(Path::new(&manifests[0].path), dir.join("Cargo.toml"));
            assert_eq!(
                fs::read(dir.join("src/lib.rs")).unwrap(),
                b"pub fn dep() -> u32 { 7 }\n"
            );
            assert_eq!(fs::read(dir.join(".cargo-ok")).unwrap(), br#"{"v":1}"#);
            assert!(!partial.try_exists().unwrap());
        }
    }

    fn expected_target_dir(invocation: &Path, configured: &str) -> PathBuf {
        for key in ["CARGO_TARGET_DIR", "CARGO_BUILD_TARGET_DIR"] {
            if let Some(target) = env::var_os(key).filter(|value| !value.is_empty()) {
                return invocation.join(target);
            }
        }
        invocation.join(configured)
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
            expected_target_dir(&ws, "custom-target")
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
            .env("CARGO_NET_OFFLINE", "true")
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
            expected_target_dir(tmp.path(), "out")
        );
    }

    fn assert_empty_cargo_inventory(result: Result<AdapterResponse, CrabinaryError>) {
        let Ok(AdapterResponse::CargoLayout { manifests, .. }) = result else {
            panic!("expected a successful Cargo layout, got {result:?}");
        };
        assert_eq!(manifests, []);
    }

    #[test]
    fn complete_discovery_rejects_zero_package_lock_for_a_standalone_package() {
        let tmp = TempTestDir::new("zero-package-standalone");
        let home = tmp.path().join("home");
        fs::create_dir(&home).unwrap();
        tmp.write("src/lib.rs", "");
        tmp.write(".cargo/config.toml", "[net]\noffline=true\n");
        tmp.write(
            "Cargo.toml",
            "[package]\nname='app'\nversion='0.1.0'\nedition='2024'\n",
        );
        let valid_lock = "version = 4\n\n[[package]]\nname = \"app\"\nversion = \"0.1.0\"\n";
        let lock_path = tmp.write("Cargo.lock", valid_lock);
        let package = tmp.path().to_str().unwrap();
        let home = Some(home.to_str().unwrap());
        assert_empty_cargo_inventory(probe_cargo_layout(package, home, true));
        assert_eq!(fs::read(&lock_path).unwrap(), valid_lock.as_bytes());

        tmp.write(
            "Cargo.toml",
            "[package]\nname='app'\nversion='0.1.0'\nedition='2024'\n[dependencies]\ndemo-dep='=0.1.0'\n",
        );
        for lock in ["", "version = 4\n"] {
            tmp.write("Cargo.lock", lock);
            assert_empty_cargo_inventory(probe_cargo_layout(package, home, false));
            std::assert_matches!(
                probe_cargo_layout(package, home, true),
                Err(CrabinaryError::InvalidInput {
                    context: "Cargo source",
                    detail,
                }) if detail.contains("Cargo.lock")
            );
            assert_eq!(fs::read(&lock_path).unwrap(), lock.as_bytes());
            assert_empty_cargo_inventory(probe_cargo_layout(package, home, false));
        }
    }

    #[test]
    fn complete_discovery_rejects_zero_package_lock_at_a_virtual_workspace_member() {
        let tmp = TempTestDir::new("zero-package-virtual");
        tmp.write(
            "ws/Cargo.toml",
            "[workspace]\nmembers = [\"member\"]\nresolver = \"2\"\n",
        );
        tmp.write(
            "ws/member/Cargo.toml",
            "[package]\nname = \"member\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[dependencies]\ndemo-dep = \"=0.1.0\"\n",
        );
        tmp.write("ws/member/src/lib.rs", "");
        tmp.write("ws/.cargo/config.toml", "[net]\noffline=true\n");
        let ws = tmp.path().join("ws");
        let member = ws.join("member");
        let home = ws.join("home");
        fs::create_dir(&home).unwrap();
        let root_lock = ws.join("Cargo.lock");
        let member_lock = member.join("Cargo.lock");
        let root = ws.to_str().unwrap();
        let member = member.to_str().unwrap();
        let home = Some(home.to_str().unwrap());

        for lock in ["", "version = 4\n"] {
            fs::write(&root_lock, lock).unwrap();
            assert_empty_cargo_inventory(probe_cargo_layout(member, home, false));
            assert_empty_cargo_inventory(probe_cargo_layout(root, home, false));
            assert_empty_cargo_inventory(probe_cargo_layout(root, home, true));
            std::assert_matches!(
                probe_cargo_layout(member, home, true),
                Err(CrabinaryError::InvalidInput {
                    context: "Cargo source",
                    detail,
                }) if detail.contains("Cargo.lock")
            );
            assert_eq!(fs::read(&root_lock).unwrap(), lock.as_bytes());
            assert!(!member_lock.try_exists().unwrap());
            assert_empty_cargo_inventory(probe_cargo_layout(member, home, false));
            assert_empty_cargo_inventory(probe_cargo_layout(root, home, false));
        }
    }
}
