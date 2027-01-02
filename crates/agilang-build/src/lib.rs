pub use agilang_codegen_native::Target;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[cfg(target_os = "windows")]
pub const RUNTIME_LIB_NAME: &str = "agilang_runtime_abi.lib";
#[cfg(target_os = "windows")]
pub const RUNTIME_DLL_NAME: &str = "agilang_runtime_abi.dll";
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub const RUNTIME_LIB_NAME: &str = "libagilang_runtime_abi.a";
#[cfg(target_os = "linux")]
pub const RUNTIME_DLL_NAME: &str = "libagilang_runtime_abi.so";
#[cfg(target_os = "macos")]
pub const RUNTIME_DLL_NAME: &str = "libagilang_runtime_abi.dylib";
pub const TOOLCHAIN_MANIFEST_NAME: &str = "toolchain.json";
pub const RUNTIME_MANIFEST_NAME: &str = "runtime-manifest.json";
pub const AGILANG_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ToolchainManifest {
    pub toolchain: String,
    pub version: String,
    pub abi_version: String,
    pub target: String,
    pub runtime_library: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runtime_dynamic_library: Option<String>,
    pub compiler: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RuntimeManifest {
    pub toolchain: String,
    pub version: String,
    pub abi_version: String,
    pub target: String,
}

#[derive(Debug, Clone)]
pub struct ToolchainInstallation {
    pub root: PathBuf,
    pub manifest_path: PathBuf,
    pub manifest: ToolchainManifest,
}

pub fn compiler_binary_name() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        "agilang.exe"
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        "agilang"
    }
}

pub fn executable_suffix() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        ".exe"
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        ""
    }
}

pub fn default_toolchain_manifest(target: &str, abi_version: &str) -> ToolchainManifest {
    ToolchainManifest {
        toolchain: "AGILANG Native".to_string(),
        version: AGILANG_VERSION.to_string(),
        abi_version: abi_version.to_string(),
        target: target.to_string(),
        runtime_library: format!("lib/{RUNTIME_LIB_NAME}"),
        runtime_dynamic_library: Some(format!("lib/{RUNTIME_DLL_NAME}")),
        compiler: format!("bin/{}", compiler_binary_name()),
    }
}

pub fn default_runtime_manifest(target: &str, abi_version: &str) -> RuntimeManifest {
    RuntimeManifest {
        toolchain: "AGILANG Native".to_string(),
        version: AGILANG_VERSION.to_string(),
        abi_version: abi_version.to_string(),
        target: target.to_string(),
    }
}

pub fn load_toolchain_manifest(path: &Path) -> Result<ToolchainManifest> {
    serde_json::from_slice(&fs::read(path)?)
        .with_context(|| format!("failed to parse toolchain manifest at {}", path.display()))
}

pub fn write_toolchain_manifest(root: &Path, manifest: &ToolchainManifest) -> Result<PathBuf> {
    fs::create_dir_all(root)?;
    let path = root.join(TOOLCHAIN_MANIFEST_NAME);
    fs::write(&path, serde_json::to_vec_pretty(manifest)?)?;
    Ok(path)
}

pub fn write_runtime_manifest(root: &Path, manifest: &RuntimeManifest) -> Result<PathBuf> {
    let runtime_dir = root.join("runtime");
    fs::create_dir_all(&runtime_dir)?;
    let path = runtime_dir.join(RUNTIME_MANIFEST_NAME);
    fs::write(&path, serde_json::to_vec_pretty(manifest)?)?;
    Ok(path)
}

pub fn discover_toolchain_from_exe(exe_path: &Path) -> Option<ToolchainInstallation> {
    let bin_dir = exe_path.parent()?;
    let root = bin_dir.parent()?.to_path_buf();
    let manifest_path = root.join(TOOLCHAIN_MANIFEST_NAME);
    if !manifest_path.is_file() {
        return None;
    }
    let manifest = load_toolchain_manifest(&manifest_path).ok()?;
    Some(ToolchainInstallation {
        root,
        manifest_path,
        manifest,
    })
}

/// How a program becomes machine code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Backend {
    /// The native backend, or the C one for programs that native cannot build.
    #[default]
    Auto,
    /// AGILANG's own code generator. Needs no other tools.
    Native,
    /// Through generated C and the system's C compiler.
    C,
}

impl std::str::FromStr for Backend {
    type Err = anyhow::Error;
    fn from_str(name: &str) -> Result<Self> {
        match name {
            "auto" => Ok(Self::Auto),
            "native" => Ok(Self::Native),
            "c" => Ok(Self::C),
            other => anyhow::bail!("unknown backend `{other}`; choose auto, native or c"),
        }
    }
}

impl Backend {
    /// The choice in `AGILANG_BACKEND`, or automatic.
    pub fn from_env() -> Result<Self> {
        match std::env::var("AGILANG_BACKEND") {
            Ok(name) if !name.trim().is_empty() => name.trim().parse(),
            _ => Ok(Self::Auto),
        }
    }

    fn resolve(self, options: &BuildOptions) -> Self {
        // Generated C is only there to see or keep if C is used.
        // macOS programs from the native backend are new: automatic still
        // means C there, and `--backend native` asks for them.
        let new_target = Target::host().is_some_and(|t| t.to_string() == "aarch64-macos");
        if self == Self::Auto && (options.keep_generated || Target::host().is_none() || new_target)
        {
            return Self::C;
        }
        self
    }
}

#[derive(Debug, Clone, Default)]
pub struct BuildOptions {
    pub emit_c: bool,
    pub keep_generated: bool,
    pub verbose: bool,
    pub backend: Backend,
    /// Build for another computer. Only the native backend can.
    pub target: Option<Target>,
    /// Programs to build into a kernel, which finds them by file name.
    pub programs: Vec<PathBuf>,
}

pub fn build_project(
    entry_file: &Path,
    out_exe: &Path,
    emit_c: bool,
    keep_generated: bool,
    verbose: bool,
) -> Result<()> {
    build_project_with(
        entry_file,
        out_exe,
        &BuildOptions {
            emit_c,
            keep_generated,
            verbose,
            backend: Backend::from_env()?,
            target: None,
            programs: vec![],
        },
    )
}

pub fn build_project_with(entry_file: &Path, out_exe: &Path, options: &BuildOptions) -> Result<()> {
    let &BuildOptions {
        emit_c,
        keep_generated,
        verbose,
        ..
    } = options;
    if options.target.is_some() && (emit_c || options.backend == Backend::C) {
        anyhow::bail!(
            "the C backend builds for this computer only; use --backend native with --target"
        );
    }
    if verbose {
        println!("Compiling entry file: {}", entry_file.display());
    }

    let source = agilang_source::SourceFile::load(entry_file)
        .with_context(|| format!("failed to load entry file: {}", entry_file.display()))?;

    if verbose {
        println!("Generating typed HIR");
    }
    let hir = agilang_compiler::hir(&source).map_err(|errs| {
        for error in &errs {
            eprintln!("{}", error.render(&source));
        }
        anyhow::anyhow!("HIR compilation failed with {} errors", errs.len())
    })?;

    let backend = options.backend.resolve(options);
    if options.target.is_some() || (!emit_c && backend != Backend::C) {
        let Some(target) = options.target.or_else(Target::host) else {
            anyhow::bail!(
                "the native backend does not run on {} yet; it supports {}",
                native_target_name(),
                Target::NAMES
            );
        };
        if verbose {
            println!("Generating machine code for {target}");
        }
        let mut programs = vec![];
        for path in &options.programs {
            programs.push(build_kernel_program(path, target)?);
        }
        let web = agilang_compiler::hir_with_web(&source);
        let library = find_runtime_library(target);
        match agilang_codegen_native::compile_for(
            web.as_ref().unwrap_or(&hir),
            target,
            &programs,
            &library,
        ) {
            Ok(program) => {
                write_executable(out_exe, &program)?;
                return finish_build(entry_file, out_exe, &target.to_string());
            }
            Err(errors)
                if options.target.is_none()
                    && backend == Backend::Auto
                    && agilang_linker::Linker::new().is_available() =>
            {
                eprintln!("note: using the C backend: {}", errors[0].message);
            }
            Err(errors) => {
                for error in &errors {
                    eprintln!("{}", error.render(&source));
                }
                if options.target.is_some() {
                    anyhow::bail!("cannot build this program for {target}");
                }
                anyhow::bail!(
                    "the native backend cannot build this program yet; install a C compiler and use --backend c"
                );
            }
        }
    }

    if verbose {
        println!("Generating native C");
    }
    let c_code = agilang_codegen_c::generate(&hir);

    let build_dir = out_exe.parent().unwrap_or_else(|| Path::new("build"));
    let gen_dir = build_dir.join("generated");
    fs::create_dir_all(&gen_dir)?;

    let stem = entry_file
        .file_stem()
        .unwrap_or_else(|| std::ffi::OsStr::new("app"));
    let c_file_path = gen_dir.join(format!("{}.c", stem.to_string_lossy()));
    fs::write(&c_file_path, &c_code)?;

    if emit_c {
        println!("Emitted C source: {}", c_file_path.display());
        return Ok(());
    }

    let runtime_lib = find_runtime_lib()?;

    if verbose {
        println!("Compiling native target and linking AGILANG runtime");
        println!("Runtime library: {}", runtime_lib.display());
    }
    let mut libraries: Vec<String> = vec![];
    for function in &hir.externs {
        let name = &function.library;
        let good = |c: char| c.is_ascii_alphanumeric() || "._+-".contains(c);
        if !name.chars().all(good) || name.starts_with('-') {
            anyhow::bail!("`{name}` cannot be the name of a library");
        }
        // The C library and its mathematics are always there. Windows has no
        // library named `m`.
        if !matches!(name.as_str(), "" | "c" | "m") && !libraries.contains(name) {
            libraries.push(name.clone());
        }
    }
    let linker = agilang_linker::Linker::new().with_libraries(libraries);
    linker.compile_and_link(&c_file_path, out_exe, &runtime_lib)?;

    if !keep_generated {
        fs::remove_dir_all(&gen_dir).ok();
        fs::remove_dir_all(build_dir.join("objects")).ok();
    }
    finish_build(entry_file, out_exe, native_target_name())
}

/// Compiles a program that will be part of a kernel. Returns its name too.
fn build_kernel_program(path: &Path, kernel: Target) -> Result<(String, Vec<u8>)> {
    if kernel.to_string() != "x86_64-kernel" {
        anyhow::bail!("--with adds programs to a kernel; use it with --target x86_64-kernel");
    }
    let name = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default();
    if name.is_empty() || name.len() > 15 || !name.bytes().all(|b| b.is_ascii_graphic()) {
        anyhow::bail!("`{name}` cannot be a program name: use 1 to 15 letters, digits or signs");
    }
    let source = agilang_source::SourceFile::load(path)
        .with_context(|| format!("failed to load program: {}", path.display()))?;
    let target: Target = "x86_64-agi"
        .parse()
        .map_err(|e: String| anyhow::anyhow!(e))?;
    let bytes = agilang_compiler::hir(&source)
        .and_then(|hir| agilang_codegen_native::compile(&hir, target))
        .map_err(|errors| {
            for error in &errors {
                eprintln!("{}", error.render(&source));
            }
            anyhow::anyhow!("cannot build the program {}", path.display())
        })?;
    Ok((name, bytes))
}

/// Replaces the file instead of rewriting it, so that a running copy of the
/// program keeps its own.
fn write_executable(out_exe: &Path, program: &[u8]) -> Result<()> {
    if let Some(parent) = out_exe.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::remove_file(out_exe).ok();
    fs::write(out_exe, program)
        .with_context(|| format!("failed to write {}", out_exe.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = fs::metadata(out_exe)?.permissions();
        permissions.set_mode(permissions.mode() | ((permissions.mode() & 0o444) >> 2));
        fs::set_permissions(out_exe, permissions)?;
    }
    Ok(())
}

fn finish_build(entry_file: &Path, out_exe: &Path, target: &str) -> Result<()> {
    let build_dir = out_exe.parent().unwrap_or_else(|| Path::new("build"));
    let stem = entry_file
        .file_stem()
        .unwrap_or_else(|| std::ffi::OsStr::new("app"));

    let manifests_dir = build_dir.join("manifests");
    fs::create_dir_all(&manifests_dir)?;
    let manifest_path = manifests_dir.join("build-manifest.json");
    let manifest_json = format!(
        "{{\n  \"project\": \"{}\",\n  \"target\": \"{}\",\n  \"executable\": \"{}\"\n}}\n",
        stem.to_string_lossy(),
        target,
        out_exe.to_string_lossy().replace('\\', "/")
    );
    fs::write(manifest_path, manifest_json)?;

    if let Some(project_root) = find_project_root(entry_file) {
        agilang_framework_server::write_framework_manifest(&project_root)?;
    }

    println!("Finished release build");
    println!("Output: {}", out_exe.display());

    Ok(())
}

pub fn diagnose_runtime_lib() -> Result<PathBuf> {
    find_runtime_lib()
}

pub fn native_target_name() -> &'static str {
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        "x86_64-pc-windows-msvc"
    }
    #[cfg(all(target_os = "windows", target_arch = "aarch64"))]
    {
        "aarch64-pc-windows-msvc"
    }
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        "x86_64-unknown-linux-gnu"
    }
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    {
        "aarch64-unknown-linux-gnu"
    }
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    {
        "x86_64-apple-darwin"
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        "aarch64-apple-darwin"
    }
    #[cfg(not(any(
        all(target_os = "windows", target_arch = "x86_64"),
        all(target_os = "windows", target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64")
    )))]
    {
        "unsupported-native-target"
    }
}

fn find_project_root(entry_file: &Path) -> Option<PathBuf> {
    let mut dir = entry_file.parent()?.to_path_buf();
    loop {
        if dir.join("agilang.toml").exists() {
            return Some(dir);
        }
        if !dir.pop() {
            return None;
        }
    }
}

/// The runtime library that native programs load, or "" if there is none for
/// this target. They also look beside themselves first.
fn find_runtime_library(target: Target) -> String {
    if Some(target) != Target::host() {
        return String::new();
    }
    let place = find_runtime_lib().ok().map(|lib| {
        // The installed DLL can be in the folder for programs.
        let near = lib.with_file_name(RUNTIME_DLL_NAME);
        let programs = near.parent().and_then(Path::parent);
        let other = programs.map(|p| p.join("bin").join(RUNTIME_DLL_NAME));
        [Some(near), other]
            .into_iter()
            .flatten()
            .find(|p| p.is_file())
    });
    match place.flatten().map(std::path::absolute) {
        Some(Ok(path)) => path.to_string_lossy().into_owned(),
        _ => String::new(),
    }
}

fn find_runtime_lib() -> Result<PathBuf> {
    resolve_runtime_lib(
        std::env::var_os("AGILANG_RUNTIME_LIB").map(PathBuf::from),
        std::env::current_exe().ok(),
        std::env::current_dir()?,
    )
}

fn resolve_runtime_lib(
    env_override: Option<PathBuf>,
    current_exe: Option<PathBuf>,
    current_dir: PathBuf,
) -> Result<PathBuf> {
    if let Some(path) = env_override {
        if path.is_file() {
            return Ok(path);
        }
    }

    if let Some(exe_path) = current_exe {
        if let Some(toolchain) = discover_toolchain_from_exe(&exe_path) {
            let manifest_runtime = toolchain.root.join(&toolchain.manifest.runtime_library);
            if manifest_runtime.is_file() {
                return Ok(manifest_runtime);
            }
        }

        for candidate in installed_runtime_candidates(&exe_path) {
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }

    for candidate in workspace_runtime_candidates(&current_dir) {
        if candidate.is_file() {
            return Ok(candidate);
        }
    }

    bail!(
        "AGILANG runtime library not found. Set AGILANG_RUNTIME_LIB or install {RUNTIME_LIB_NAME} beside the agilang binary, ../lib, ../runtime, or a workspace target directory."
    )
}

fn installed_runtime_candidates(exe_path: &Path) -> Vec<PathBuf> {
    let Some(bin_dir) = exe_path.parent() else {
        return Vec::new();
    };
    #[cfg_attr(not(target_os = "linux"), allow(unused_mut))]
    let mut candidates = vec![
        bin_dir.join(RUNTIME_LIB_NAME),
        bin_dir.join("..").join("lib").join(RUNTIME_LIB_NAME),
        bin_dir.join("..").join("runtime").join(RUNTIME_LIB_NAME),
        bin_dir
            .join("..")
            .join("target")
            .join("release")
            .join(RUNTIME_LIB_NAME),
        bin_dir
            .join("..")
            .join("target")
            .join("debug")
            .join(RUNTIME_LIB_NAME),
    ];

    #[cfg(target_os = "linux")]
    {
        candidates.extend([
            PathBuf::from("/usr/local/lib/agilang").join(RUNTIME_LIB_NAME),
            PathBuf::from("/usr/local/lib/agilang/lib").join(RUNTIME_LIB_NAME),
            PathBuf::from("/usr/lib/agilang").join(RUNTIME_LIB_NAME),
        ]);
        if let Some(home) = std::env::var_os("HOME") {
            candidates.push(
                PathBuf::from(home)
                    .join(".local/share/agilang/lib")
                    .join(RUNTIME_LIB_NAME),
            );
        }
    }

    candidates
}

fn workspace_runtime_candidates(current_dir: &Path) -> Vec<PathBuf> {
    let mut dir = current_dir.to_path_buf();
    let mut candidates = Vec::new();
    loop {
        candidates.push(dir.join("target").join("release").join(RUNTIME_LIB_NAME));
        candidates.push(dir.join("target").join("debug").join(RUNTIME_LIB_NAME));
        if !dir.pop() {
            break;
        }
    }
    candidates
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_dir(name: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("agilang-build-{name}-{stamp}"))
    }

    fn touch(path: &Path) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, b"runtime").unwrap();
    }

    #[test]
    fn runtime_resolver_prefers_environment_override() {
        let root = unique_temp_dir("env");
        let env_lib = root.join("custom").join(RUNTIME_LIB_NAME);
        let exe_lib = root.join("bin").join(RUNTIME_LIB_NAME);
        touch(&env_lib);
        touch(&exe_lib);

        let resolved = resolve_runtime_lib(
            Some(env_lib.clone()),
            Some(root.join("bin").join(compiler_binary_name())),
            root.clone(),
        )
        .unwrap();

        assert_eq!(resolved, env_lib);
        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn runtime_resolver_uses_toolchain_manifest_when_present() {
        let root = unique_temp_dir("manifest");
        let exe_path = root
            .join("toolchain")
            .join("bin")
            .join(compiler_binary_name());
        let runtime_lib = root.join("toolchain").join("lib").join(RUNTIME_LIB_NAME);
        touch(&runtime_lib);
        write_toolchain_manifest(
            &root.join("toolchain"),
            &default_toolchain_manifest(native_target_name(), "1.3.0"),
        )
        .unwrap();

        let resolved = resolve_runtime_lib(None, Some(exe_path), root.clone()).unwrap();

        assert_eq!(
            resolved.canonicalize().unwrap(),
            runtime_lib.canonicalize().unwrap()
        );
        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn runtime_resolver_finds_library_beside_executable_installation() {
        let root = unique_temp_dir("exe");
        let exe_path = root
            .join("toolchain")
            .join("bin")
            .join(compiler_binary_name());
        let runtime_lib = root.join("toolchain").join("lib").join(RUNTIME_LIB_NAME);
        // The installed lookup traverses bin/../lib. POSIX requires bin to exist.
        touch(&exe_path);
        touch(&runtime_lib);

        let resolved = resolve_runtime_lib(None, Some(exe_path), root.clone()).unwrap();

        assert_eq!(
            resolved.canonicalize().unwrap(),
            runtime_lib.canonicalize().unwrap()
        );
        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn runtime_resolver_finds_workspace_target_parent() {
        let root = unique_temp_dir("workspace");
        let current_dir = root.join("examples").join("computation").join("src");
        let runtime_lib = root.join("target").join("release").join(RUNTIME_LIB_NAME);
        touch(&runtime_lib);
        fs::create_dir_all(&current_dir).unwrap();

        let resolved = resolve_runtime_lib(None, None, current_dir).unwrap();

        assert_eq!(resolved, runtime_lib);
        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn runtime_resolver_returns_clear_error_when_missing() {
        let root = unique_temp_dir("missing");
        fs::create_dir_all(&root).unwrap();

        let error = resolve_runtime_lib(None, None, root.clone()).unwrap_err();

        assert!(error.to_string().contains("AGILANG runtime library"));
        assert!(error.to_string().contains(RUNTIME_LIB_NAME));
        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn native_target_matches_host_platform() {
        assert_ne!(native_target_name(), "unsupported-native-target");
    }
}
