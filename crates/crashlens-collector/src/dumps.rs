//! Crash dump discovery and optional debugger analysis (Phases 4 and 13).
//!
//! * [`scan`] lists dump files (metadata only). Dump contents are never
//!   read, copied or stored by CrashLens itself.
//! * [`analyze`] runs the Windows debugger (`cdb.exe`) on one dump, only
//!   when the user asks for it, read-only (`-z`), at below-normal priority
//!   and with a timeout. The symbol path is a local cache unless the user
//!   opted in to the Microsoft symbol server (a network connection).
//!   Only the bug check code, the faulting module and the failure bucket
//!   are kept from the output.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, UNIX_EPOCH};

/// A dump file found on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundDump {
    pub path: PathBuf,
    pub size_bytes: Option<u64>,
    pub modified_utc_ms: i64,
    /// `minidump`, `kernel` (MEMORY.DMP) or `live_kernel`.
    pub kind: &'static str,
}

fn modified_ms(meta: &std::fs::Metadata) -> Option<i64> {
    let t = meta.modified().ok()?;
    let d = t.duration_since(UNIX_EPOCH).ok()?;
    i64::try_from(d.as_millis()).ok()
}

/// `%SystemRoot%`, or `C:\Windows` if unset.
pub fn system_root() -> PathBuf {
    std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from)
}

/// Lists `*.dmp` files in the minidump folder, `MEMORY.DMP` and live kernel
/// reports. Missing folders are not an error (dumps may be disabled).
pub fn scan(minidump_dir: Option<&Path>) -> Vec<FoundDump> {
    let root = system_root();
    let mini = minidump_dir.map_or_else(|| root.join("Minidump"), Path::to_path_buf);
    let mut out = Vec::new();
    let mut add_dir = |dir: &Path, kind: &'static str| {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            let is_dmp = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("dmp"));
            let Ok(meta) = entry.metadata() else { continue };
            if is_dmp && meta.is_file() {
                if let Some(modified_utc_ms) = modified_ms(&meta) {
                    out.push(FoundDump { path, size_bytes: Some(meta.len()), modified_utc_ms, kind });
                }
            }
        }
    };
    add_dir(&mini, "minidump");
    add_dir(&root.join(r"LiveKernelReports"), "live_kernel");
    let memory = root.join("MEMORY.DMP");
    if let Ok(meta) = std::fs::metadata(&memory) {
        if let Some(modified_utc_ms) = modified_ms(&meta) {
            out.push(FoundDump { path: memory, size_bytes: Some(meta.len()), modified_utc_ms, kind: "kernel" });
        }
    }
    out.sort_by(|a, b| a.modified_utc_ms.cmp(&b.modified_utc_ms).then(a.path.cmp(&b.path)));
    out
}

/// What CrashLens keeps from a debugger run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DumpAnalysis {
    pub bugcheck_code: Option<u32>,
    pub faulting_module: Option<String>,
    pub failure_bucket: Option<String>,
}

impl DumpAnalysis {
    /// Stored in `crash_dumps.analysis_json`.
    pub fn to_json(&self) -> String {
        serde_json::json!({
            "bugcheck_code": self.bugcheck_code,
            "faulting_module": self.faulting_module,
            "failure_bucket": self.failure_bucket,
        })
        .to_string()
    }
}

/// Extracts the fields from `!analyze -v` output.
pub fn parse_analyze_output(text: &str) -> DumpAnalysis {
    let mut a = DumpAnalysis { bugcheck_code: None, faulting_module: None, failure_bucket: None };
    let mut image_name = None;
    for line in text.lines() {
        let line = line.trim();
        let value = |key: &str| {
            line.strip_prefix(key)
                .map(|v| v.trim_start_matches(':').trim().to_owned())
                .filter(|v| !v.is_empty())
        };
        if let Some(v) = value("BUGCHECK_CODE") {
            a.bugcheck_code = u32::from_str_radix(v.trim_start_matches("0x"), 16).ok();
        } else if let Some(v) = value("MODULE_NAME") {
            a.faulting_module.get_or_insert(v);
        } else if let Some(v) = value("IMAGE_NAME") {
            image_name.get_or_insert(v);
        } else if let Some(v) = value("FAILURE_BUCKET_ID") {
            a.failure_bucket.get_or_insert(v);
        }
    }
    // IMAGE_NAME carries the file extension (e.g. nvlddmkm.sys); prefer it.
    if let Some(img) = image_name {
        a.faulting_module = Some(img);
    }
    a
}

/// Known `cdb.exe` locations (Windows SDK / WinDbg classic).
pub fn find_cdb(configured: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = configured {
        return p.is_file().then(|| p.to_path_buf());
    }
    let pf86 = std::env::var_os("ProgramFiles(x86)").map_or_else(|| PathBuf::from(r"C:\Program Files (x86)"), PathBuf::from);
    let pf = std::env::var_os("ProgramFiles").map_or_else(|| PathBuf::from(r"C:\Program Files"), PathBuf::from);
    [
        pf86.join(r"Windows Kits\10\Debuggers\x64\cdb.exe"),
        pf.join(r"Windows Kits\10\Debuggers\x64\cdb.exe"),
    ]
    .into_iter()
    .find(|p| p.is_file())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnalyzeError {
    ToolUnavailable,
    TimedOut,
    Failed(String),
}

/// Symbol path: a local cache only, unless the user opted in.
pub fn symbol_path(cache: &Path, allow_symbol_server: bool) -> String {
    if allow_symbol_server {
        format!("srv*{}*https://msdl.microsoft.com/download/symbols", cache.display())
    } else {
        format!("cache*{};srv*{}", cache.display(), cache.display())
    }
}

/// Runs `cdb -z <dump> -c "!analyze -v; q"` with a timeout. Below-normal
/// priority; stdin closed; output kept in memory only long enough to
/// parse it.
pub fn analyze(
    cdb: &Path,
    dump: &Path,
    symbol_cache: &Path,
    allow_symbol_server: bool,
    timeout: Duration,
) -> Result<DumpAnalysis, AnalyzeError> {
    if !cdb.is_file() {
        return Err(AnalyzeError::ToolUnavailable);
    }
    let mut cmd = Command::new(cdb);
    cmd.arg("-z")
        .arg(dump)
        .arg("-y")
        .arg(symbol_path(symbol_cache, allow_symbol_server))
        .arg("-c")
        .arg("!analyze -v; q")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(BELOW_NORMAL_PRIORITY_CLASS | CREATE_NO_WINDOW);
    }
    let mut child = cmd.spawn().map_err(|e| AnalyzeError::Failed(e.to_string()))?;
    let Some(mut stdout) = child.stdout.take() else {
        let _ = child.kill();
        return Err(AnalyzeError::Failed("no debugger output".into()));
    };
    // Read output on a helper thread so the timeout can be enforced.
    let reader = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = std::io::Read::read_to_string(&mut stdout, &mut s);
        s
    });
    #[cfg(windows)]
    let finished = {
        use std::os::windows::io::AsRawHandle;
        crashlens_platform_windows::system::wait_for_process(child.as_raw_handle() as isize, timeout)
    };
    #[cfg(not(windows))]
    let finished = false;
    if !finished {
        // Only the debugger this function started is ended.
        let _ = child.kill();
        let _ = child.wait();
        let _ = reader.join();
        return Err(AnalyzeError::TimedOut);
    }
    let status = child.wait();
    let output = reader.join().map_err(|_| AnalyzeError::Failed("reader panicked".into()))?;
    if !status.map(|s| s.success()).unwrap_or(false) && output.is_empty() {
        return Err(AnalyzeError::Failed("debugger exited with an error".into()));
    }
    Ok(parse_analyze_output(&output))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "
*******************************************************************************
*                        Bugcheck Analysis                                    *
*******************************************************************************

VIDEO_TDR_FAILURE (116)
BUGCHECK_CODE:  116
BUGCHECK_P1: ffffa50c1c2f8028
MODULE_NAME: nvlddmkm
IMAGE_NAME:  nvlddmkm.sys
FAILURE_BUCKET_ID:  0x116_IMAGE_nvlddmkm.sys
";

    #[test]
    fn parses_analyze_output() {
        let a = parse_analyze_output(SAMPLE);
        assert_eq!(a.bugcheck_code, Some(0x116));
        assert_eq!(a.faulting_module.as_deref(), Some("nvlddmkm.sys"));
        assert_eq!(a.failure_bucket.as_deref(), Some("0x116_IMAGE_nvlddmkm.sys"));
        let v: serde_json::Value = serde_json::from_str(&a.to_json()).unwrap();
        assert_eq!(v["bugcheck_code"], 0x116);
        assert_eq!(parse_analyze_output("nothing useful"), DumpAnalysis { bugcheck_code: None, faulting_module: None, failure_bucket: None });
    }

    #[test]
    fn symbol_server_is_opt_in() {
        let p = symbol_path(Path::new(r"C:\ProgramData\CrashLens\symbols"), false);
        assert!(!p.contains("http"), "{p}");
        assert!(symbol_path(Path::new("x"), true).contains("https://msdl.microsoft.com"));
    }

    #[test]
    fn scan_finds_dmp_files_only() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("112026-01.dmp"), b"x").unwrap();
        std::fs::write(dir.path().join("notes.txt"), b"x").unwrap();
        let found = scan(Some(dir.path()));
        let mine: Vec<_> = found.iter().filter(|d| d.path.starts_with(dir.path())).collect();
        assert_eq!(mine.len(), 1);
        assert_eq!(mine[0].kind, "minidump");
        assert_eq!(mine[0].size_bytes, Some(1));
    }

    #[test]
    fn missing_debugger_is_reported() {
        assert_eq!(find_cdb(Some(Path::new(r"Z:\no\cdb.exe"))), None);
        let err = analyze(Path::new(r"Z:\no\cdb.exe"), Path::new("a.dmp"), Path::new("."), false, Duration::from_secs(1));
        assert_eq!(err, Err(AnalyzeError::ToolUnavailable));
    }
}
