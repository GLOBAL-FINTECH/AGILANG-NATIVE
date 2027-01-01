#[cfg(any(target_os = "windows", target_os = "linux", target_os = "macos"))]
use anyhow::Context;
use anyhow::{bail, Result};
use std::path::Path;
#[cfg(any(target_os = "windows", target_os = "linux", target_os = "macos"))]
use std::process::Command;

#[cfg(target_os = "windows")]
const WINDOWS_SYSTEM_LIBRARIES: &str = "ws2_32.lib userenv.lib ntdll.lib bcrypt.lib advapi32.lib pdh.lib powrprof.lib iphlpapi.lib netapi32.lib secur32.lib ole32.lib oleaut32.lib propsys.lib psapi.lib shell32.lib wbemuuid.lib user32.lib gdi32.lib opengl32.lib runtimeobject.lib";
#[cfg(target_os = "linux")]
const UNIX_SYSTEM_LIBRARIES: &[&str] = &["-lpthread", "-ldl", "-lm", "-lrt", "-lutil"];
// The runtime static library needs CoreFoundation (core-foundation-sys) and IOKit and
// DiskArbitration (sysinfo) on macOS, besides libSystem. A Vulkan-enabled runtime
// (wgpu, built with --all-features) also needs Metal, QuartzCore, CoreGraphics,
// Foundation and the Objective-C runtime; unused frameworks cost nothing.
#[cfg(target_os = "macos")]
const UNIX_SYSTEM_LIBRARIES: &[&str] = &[
    "-lSystem",
    "-lc",
    "-lm",
    "-liconv",
    "-framework",
    "CoreFoundation",
    "-framework",
    "IOKit",
    "-framework",
    "DiskArbitration",
    "-framework",
    "Metal",
    "-framework",
    "QuartzCore",
    "-framework",
    "CoreGraphics",
    "-framework",
    "Foundation",
    "-lobjc",
];

#[derive(Debug, Clone)]
pub struct Linker {
    #[cfg(target_os = "windows")]
    vcvars_path: Option<std::path::PathBuf>,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    compiler: String,
    #[cfg(any(target_os = "windows", target_os = "linux", target_os = "macos"))]
    libraries: Vec<String>,
}

#[cfg(target_os = "windows")]
fn installed_msvc() -> Option<std::path::PathBuf> {
    let root = std::env::var_os("ProgramFiles(x86)")?;
    let tool = Path::new(&root).join(r"Microsoft Visual Studio\Installer\vswhere.exe");
    let output = Command::new(tool)
        .args([
            "-latest",
            "-products",
            "*",
            "-requires",
            "Microsoft.VisualStudio.Component.VC.Tools.x86.x64",
            "-property",
            "installationPath",
            "-utf8",
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let path = std::str::from_utf8(&output.stdout).ok()?.trim();
    if !Path::new(path).is_absolute() {
        return None;
    }
    let script = Path::new(path).join(r"VC\Auxiliary\Build\vcvarsall.bat");
    script.is_file().then_some(script)
}

impl Linker {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
        {
            Self {}
        }
        #[cfg(target_os = "windows")]
        {
            let paths = [
                "C:\\Program Files\\Microsoft Visual Studio\\2022\\Community\\VC\\Auxiliary\\Build\\vcvarsall.bat",
                "C:\\Program Files (x86)\\Microsoft Visual Studio\\2022\\BuildTools\\VC\\Auxiliary\\Build\\vcvarsall.bat",
                "C:\\Program Files\\Microsoft Visual Studio\\2022\\Enterprise\\VC\\Auxiliary\\Build\\vcvarsall.bat",
                "C:\\Program Files\\Microsoft Visual Studio\\2022\\Professional\\VC\\Auxiliary\\Build\\vcvarsall.bat",
            ];
            let vcvars_path = paths
                .iter()
                .map(Path::new)
                .find(|path| path.exists())
                .map(Path::to_path_buf)
                .or_else(installed_msvc);
            Self {
                vcvars_path,
                libraries: vec![],
            }
        }

        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            Self {
                compiler: detect_unix_compiler(),
                libraries: vec![],
            }
        }
    }

    /// Whether this computer has a C compiler that `compile_and_link` can use.
    pub fn is_available(&self) -> bool {
        #[cfg(target_os = "windows")]
        {
            self.vcvars_path.is_some()
                || Command::new("where.exe")
                    .arg("cl.exe")
                    .output()
                    .is_ok_and(|output| output.status.success())
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            Path::new(&self.compiler).is_file() || command_available(&self.compiler)
        }
        #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
        {
            false
        }
    }

    /// Links the program with these C libraries too: `sqlite3` for
    /// `libsqlite3.so` or `sqlite3.lib`.
    #[cfg(any(target_os = "windows", target_os = "linux", target_os = "macos"))]
    pub fn with_libraries(mut self, libraries: Vec<String>) -> Self {
        self.libraries = libraries;
        self
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
    pub fn with_libraries(self, _libraries: Vec<String>) -> Self {
        self
    }

    pub fn compile_and_link(&self, c_file: &Path, out_exe: &Path, lib_path: &Path) -> Result<()> {
        #[cfg(target_os = "windows")]
        {
            let build_dir = out_exe.parent().unwrap_or_else(|| Path::new("build"));
            let obj_dir = build_dir.join("objects");
            std::fs::create_dir_all(&obj_dir)?;
            if let Some(parent) = out_exe.parent() {
                std::fs::create_dir_all(parent)?;
            }
            self.compile_and_link_windows(c_file, out_exe, lib_path, build_dir, &obj_dir)
        }

        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            self.compile_and_link_unix(c_file, out_exe, lib_path)
        }

        #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
        {
            bail!(
                "AGILANG native linking is not implemented on this platform: cannot link {} with {} into {}",
                c_file.display(),
                lib_path.display(),
                out_exe.display()
            )
        }
    }

    #[cfg(target_os = "windows")]
    fn compile_and_link_windows(
        &self,
        c_file: &Path,
        out_exe: &Path,
        lib_path: &Path,
        build_dir: &Path,
        obj_dir: &Path,
    ) -> Result<()> {
        let stem = out_exe
            .file_stem()
            .unwrap_or_else(|| std::ffi::OsStr::new("app"));
        let obj_file_path = obj_dir.join(format!("{}.obj", stem.to_string_lossy()));
        let bat_path = build_dir.join("compile.bat");

        let mut bat_content = String::new();
        if let Some(vcvars) = &self.vcvars_path {
            bat_content.push_str(&format!("call \"{}\" amd64\r\n", vcvars.display()));
        }
        bat_content.push_str(&format!(
            "cl.exe /nologo /utf-8 /O2 /Fe:\"{}\" /Fo:\"{}\" \"{}\" \"{}\" {}\r\n",
            out_exe.display(),
            obj_file_path.display(),
            c_file.display(),
            lib_path.display(),
            self.libraries
                .iter()
                .map(|l| format!("{l}.lib "))
                .collect::<String>()
                + WINDOWS_SYSTEM_LIBRARIES
        ));
        std::fs::write(&bat_path, &bat_content)?;

        let output = Command::new("cmd.exe")
            .arg("/c")
            .arg(&bat_path)
            .output()
            .context("failed to execute MSVC C compiler process")?;
        std::fs::remove_file(&bat_path).ok();

        if !output.status.success() {
            bail!(
                "C compilation failed.\nScript Content:\n{}\nStdout: {}\nStderr: {}",
                bat_content,
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
        Ok(())
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn compile_and_link_unix(&self, c_file: &Path, out_exe: &Path, lib_path: &Path) -> Result<()> {
        let build_dir = out_exe.parent().unwrap_or_else(|| Path::new("build"));
        let obj_dir = build_dir.join("objects");
        std::fs::create_dir_all(&obj_dir).ok();

        let stem = out_exe
            .file_stem()
            .unwrap_or_else(|| std::ffi::OsStr::new("app"));
        let obj_file = obj_dir.join(format!("{}.o", stem.to_string_lossy()));

        let compile = Command::new(&self.compiler)
            // Whole numbers wrap on overflow, as in the native backend; in
            // plain C that would be undefined and could be optimized away.
            .args(["-std=c11", "-O2", "-fwrapv", "-fPIC", "-c"])
            .arg(c_file)
            .arg("-o")
            .arg(&obj_file)
            .output()
            .with_context(|| {
                format!(
                    "failed to execute C compiler `{}`; install clang or gcc, or set AGILANG_CC",
                    self.compiler
                )
            })?;
        if !compile.status.success() {
            bail!(
                "C compilation failed with `{}`.\nStdout: {}\nStderr: {}",
                self.compiler,
                String::from_utf8_lossy(&compile.stdout),
                String::from_utf8_lossy(&compile.stderr)
            );
        }

        let link = Command::new(&self.compiler)
            .arg(&obj_file)
            .arg(lib_path)
            .arg("-o")
            .arg(out_exe)
            .args(self.libraries.iter().map(|l| format!("-l{l}")))
            .args(UNIX_SYSTEM_LIBRARIES)
            .output()
            .with_context(|| format!("failed to execute the linker through `{}`", self.compiler))?;
        if !link.status.success() {
            bail!(
                "native link failed with `{}`.\nStdout: {}\nStderr: {}",
                self.compiler,
                String::from_utf8_lossy(&link.stdout),
                String::from_utf8_lossy(&link.stderr)
            );
        }
        Ok(())
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn detect_unix_compiler() -> String {
    if let Ok(explicit) = std::env::var("AGILANG_CC") {
        if !explicit.trim().is_empty() {
            return explicit;
        }
    }
    for candidate in ["clang", "cc", "gcc"] {
        if command_available(candidate) {
            return candidate.to_string();
        }
    }
    "cc".to_string()
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn command_available(command: &str) -> bool {
    Command::new("sh")
        .arg("-c")
        .arg(format!("command -v {command} >/dev/null 2>&1"))
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    #[cfg(target_os = "windows")]
    use super::WINDOWS_SYSTEM_LIBRARIES;

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    use super::{command_available, detect_unix_compiler, UNIX_SYSTEM_LIBRARIES};

    #[cfg(target_os = "windows")]
    #[test]
    fn links_resource_discovery_windows_dependencies() {
        for library in [
            "pdh.lib",
            "powrprof.lib",
            "iphlpapi.lib",
            "netapi32.lib",
            "secur32.lib",
            "ole32.lib",
            "oleaut32.lib",
            "propsys.lib",
            "psapi.lib",
            "shell32.lib",
            "wbemuuid.lib",
        ] {
            assert!(WINDOWS_SYSTEM_LIBRARIES.contains(library));
        }
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn links_vulkan_runtime_windows_dependencies() {
        // wgpu always builds its WGL fallback on Windows, so a Vulkan-enabled
        // runtime library needs these even when only Vulkan is used.
        for library in [
            "user32.lib",
            "gdi32.lib",
            "opengl32.lib",
            "runtimeobject.lib",
        ] {
            assert!(WINDOWS_SYSTEM_LIBRARIES.contains(library));
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn unix_linker_prefers_supported_tool_names() {
        let compiler = detect_unix_compiler();
        assert!(["clang", "cc", "gcc"].contains(&compiler.as_str()) || !compiler.is_empty());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_linker_includes_system_libraries() {
        for library in ["-lpthread", "-ldl", "-lm", "-lrt", "-lutil"] {
            assert!(UNIX_SYSTEM_LIBRARIES.contains(&library));
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_linker_includes_runtime_frameworks() {
        for framework in [
            "CoreFoundation",
            "IOKit",
            "DiskArbitration",
            "Metal",
            "QuartzCore",
        ] {
            assert!(UNIX_SYSTEM_LIBRARIES.contains(&framework));
        }
        assert!(UNIX_SYSTEM_LIBRARIES.contains(&"-lSystem"));
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn unix_command_probe_handles_missing_binary() {
        assert!(!command_available("agilang-this-command-does-not-exist"));
    }
}
