use crate::error::{Result, SuperPdfError};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const COM_TIMEOUT: Duration = Duration::from_secs(28);

pub fn detect_hancom_installed() -> bool {
    #[cfg(target_os = "windows")]
    {
        Path::new(r"C:\Program Files (x86)\Hnc").exists()
            || Path::new(r"C:\Program Files\Hnc").exists()
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

pub fn detect_word_installed() -> bool {
    #[cfg(target_os = "windows")]
    {
        Path::new(r"C:\Program Files\Microsoft Office").exists()
            || Path::new(r"C:\Program Files (x86)\Microsoft Office").exists()
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

pub fn find_libreoffice_binary() -> Option<PathBuf> {
    let candidates = [
        r"C:\Program Files\LibreOffice\program\soffice.exe",
        r"C:\Program Files (x86)\LibreOffice\program\soffice.exe",
        "/Applications/LibreOffice.app/Contents/MacOS/soffice",
        "/usr/bin/soffice",
    ];
    for c in candidates {
        let p = PathBuf::from(c);
        if p.exists() {
            return Some(p);
        }
    }
    None
}

/// Tier 1: Converts HWP or HWPX to 100% layout-identical vector PDF via Hancom Office COM Automation.
/// Runs inside an isolated hidden PowerShell STA child process with a strict timeout.
pub fn convert_hwp_via_hancom_com(input: &Path, output_pdf: &Path) -> Result<()> {
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (input, output_pdf);
        return Err(SuperPdfError::Conversion {
            format: "HWP".into(),
            message: "Windows 환경에서만 한글 COM 변환을 지원합니다.".into(),
        });
    }

    #[cfg(target_os = "windows")]
    {
        if let Some(parent) = output_pdf.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let in_abs = std::fs::canonicalize(input).unwrap_or_else(|_| input.to_path_buf());
        let in_str = strip_win_verbatim(&in_abs);
        let out_str = strip_win_verbatim(output_pdf);

        let script = r#"
param([string]$InputPath, [string]$OutputPath)
$ErrorActionPreference = 'Stop'
$hwp = $null
try {
    foreach ($progId in @('HWPFrame.HwpObject', 'HWPFrame.HwpObject.2', 'HWPFrame.HwpObject.1')) {
        try {
            $hwp = New-Object -ComObject $progId
            if ($hwp -ne $null) { break }
        } catch {}
    }
    if ($hwp -eq $null) { throw "HwpObject COM 객체를 생성할 수 없습니다." }
    try { [void]$hwp.RegisterModule("FilePathCheckDLL", "FilePathCheckerModule") } catch {}
    try { $hwp.XHwpWindows.Item(0).Visible = $false } catch {}
    $ok = $hwp.Open($InputPath, "", "forceopen:true;suspendpassword:true")
    if (-not $ok) { throw "한글에서 파일을 열지 못했습니다." }
    $saved = $hwp.SaveAs($OutputPath, "PDF", "")
    if (-not $saved -and -not (Test-Path -LiteralPath $OutputPath)) {
        throw "PDF 저장에 실패했습니다."
    }
} finally {
    if ($hwp -ne $null) {
        try { $hwp.Clear(1) } catch {}
        try { $hwp.Quit() } catch {}
        try { [void][System.Runtime.InteropServices.Marshal]::ReleaseComObject($hwp) } catch {}
    }
}
"#;

        run_powershell_sta(script, &in_str, &out_str, "HWP/HWPX")?;
        verify_pdf_created(output_pdf, "HWP/HWPX")
    }
}

/// Tier 1: Converts DOCX to 100% layout-identical vector PDF via Microsoft Word COM Automation.
/// Disables macros (`AutomationSecurity = 3`) and runs hidden in an isolated STA child process.
pub fn convert_docx_via_word_com(input: &Path, output_pdf: &Path) -> Result<()> {
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (input, output_pdf);
        return Err(SuperPdfError::Conversion {
            format: "DOCX".into(),
            message: "Windows 환경에서만 MS Word COM 변환을 지원합니다.".into(),
        });
    }

    #[cfg(target_os = "windows")]
    {
        if let Some(parent) = output_pdf.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let in_abs = std::fs::canonicalize(input).unwrap_or_else(|_| input.to_path_buf());
        let in_str = strip_win_verbatim(&in_abs);
        let out_str = strip_win_verbatim(output_pdf);

        let script = r#"
param([string]$InputPath, [string]$OutputPath)
$ErrorActionPreference = 'Stop'
$word = $null
$doc = $null
try {
    $word = New-Object -ComObject Word.Application
    $word.Visible = $false
    $word.DisplayAlerts = 0
    try { $word.AutomationSecurity = 3 } catch {}
    $doc = $word.Documents.Open($InputPath, $false, $true, $false)
    # 17 = wdExportFormatPDF
    $doc.ExportAsFixedFormat($OutputPath, 17, $false, 0, 0, 1, 1, 0, $true, $true, 1, $true, $true, $false)
} finally {
    if ($doc -ne $null) {
        try { $doc.Close($false) } catch {}
        try { [void][System.Runtime.InteropServices.Marshal]::ReleaseComObject($doc) } catch {}
    }
    if ($word -ne $null) {
        try { $word.Quit($false) } catch {}
        try { [void][System.Runtime.InteropServices.Marshal]::ReleaseComObject($word) } catch {}
    }
}
"#;

        run_powershell_sta(script, &in_str, &out_str, "DOCX")?;
        verify_pdf_created(output_pdf, "DOCX")
    }
}

/// Converts a PDF into an editable Microsoft Word `.docx` via Word COM Automation (`ConfirmConversions = $false`).
#[allow(dead_code)]
pub fn convert_pdf_to_docx_via_word_com(input_pdf: &Path, output_docx: &Path) -> Result<()> {
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (input_pdf, output_docx);
        return Err(SuperPdfError::Conversion {
            format: "DOCX".into(),
            message: "Windows 환경에서만 MS Word COM 변환을 지원합니다.".into(),
        });
    }

    #[cfg(target_os = "windows")]
    {
        if let Some(parent) = output_docx.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let in_abs = std::fs::canonicalize(input_pdf).unwrap_or_else(|_| input_pdf.to_path_buf());
        let in_str = strip_win_verbatim(&in_abs);
        let out_str = strip_win_verbatim(output_docx);

        let script = r#"
param([string]$InputPath, [string]$OutputPath)
$ErrorActionPreference = 'Stop'
$word = $null
$doc = $null
try {
    $word = New-Object -ComObject Word.Application
    $word.Visible = $false
    $word.DisplayAlerts = 0
    try { $word.AutomationSecurity = 3 } catch {}
    # ConfirmConversions = $false, ReadOnly = $true, AddToRecentFiles = $false
    $doc = $word.Documents.Open($InputPath, $false, $true, $false)
    # 16 = wdFormatXMLDocument (.docx)
    $doc.SaveAs2($OutputPath, 16)
} finally {
    if ($doc -ne $null) {
        try { $doc.Close($false) } catch {}
        try { [void][System.Runtime.InteropServices.Marshal]::ReleaseComObject($doc) } catch {}
    }
    if ($word -ne $null) {
        try { $word.Quit($false) } catch {}
        try { [void][System.Runtime.InteropServices.Marshal]::ReleaseComObject($word) } catch {}
    }
}
"#;

        run_powershell_sta(script, &in_str, &out_str, "DOCX")?;
        verify_output_created(output_docx, "DOCX")
    }
}

/// Converts a PDF or DOCX into native `.hwp` or `.hwpx` via Hancom Office COM Automation (`HWPFrame.HwpObject`).
/// `input_format`: `"PDF"`, `"OOXML"`, or `""` (auto-detect).
/// `output_format`: `"HWP"` or `"HWPX"`.
pub fn convert_file_via_hancom_com(
    input_file: &Path,
    input_format: &str,
    output_file: &Path,
    output_format: &str,
) -> Result<()> {
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (input_file, input_format, output_file, output_format);
        return Err(SuperPdfError::Conversion {
            format: output_format.into(),
            message: "Windows 환경에서만 한컴오피스 COM 변환을 지원합니다.".into(),
        });
    }

    #[cfg(target_os = "windows")]
    {
        if let Some(parent) = output_file.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let in_abs = std::fs::canonicalize(input_file).unwrap_or_else(|_| input_file.to_path_buf());
        let in_str = strip_win_verbatim(&in_abs);
        let out_str = strip_win_verbatim(output_file);
        let in_fmt = input_format.to_ascii_uppercase();
        let out_fmt = output_format.to_ascii_uppercase();

        let script = format!(
            r#"
param([string]$InputPath, [string]$OutputPath)
$ErrorActionPreference = 'Stop'
$hwp = $null
try {{
    foreach ($progId in @('HWPFrame.HwpObject', 'HWPFrame.HwpObject.2', 'HWPFrame.HwpObject.1')) {{
        try {{
            $hwp = New-Object -ComObject $progId
            if ($hwp -ne $null) {{ break }}
        }} catch {{}}
    }}
    if ($hwp -eq $null) {{ throw "HwpObject COM 객체를 생성할 수 없습니다." }}
    try {{ [void]$hwp.RegisterModule("FilePathCheckDLL", "FilePathCheckerModule") }} catch {{}}
    try {{ $hwp.XHwpWindows.Item(0).Visible = $false }} catch {{}}
    $ok = $hwp.Open($InputPath, "{in_fmt}", "forceopen:true;suspendpassword:true")
    if (-not $ok -and "{in_fmt}" -ne "") {{
        $ok = $hwp.Open($InputPath, "", "forceopen:true;suspendpassword:true")
    }}
    if (-not $ok) {{ throw "한글에서 원본 문서를 열지 못했습니다." }}
    $saved = $hwp.SaveAs($OutputPath, "{out_fmt}", "")
    if (-not $saved -and -not (Test-Path -LiteralPath $OutputPath)) {{
        throw "{out_fmt} 저장에 실패했습니다."
    }}
}} finally {{
    if ($hwp -ne $null) {{
        try {{ $hwp.Clear(1) }} catch {{}}
        try {{ $hwp.Quit() }} catch {{}}
        try {{ [void][System.Runtime.InteropServices.Marshal]::ReleaseComObject($hwp) }} catch {{}}
    }}
}}
"#
        );

        run_powershell_sta(&script, &in_str, &out_str, &out_fmt)?;
        verify_output_created(output_file, &out_fmt)
    }
}

/// Tier 3: Optional LibreOffice headless conversion fallback.
pub fn convert_via_libreoffice(input: &Path, output_pdf: &Path) -> Result<()> {
    let soffice = find_libreoffice_binary().ok_or_else(|| SuperPdfError::Conversion {
        format: "DOCX".into(),
        message: "LibreOffice가 설치되어 있지 않습니다.".into(),
    })?;
    let out_dir = output_pdf
        .parent()
        .ok_or_else(|| SuperPdfError::Conversion {
            format: "DOCX".into(),
            message: "출력 경로가 잘못되었습니다.".into(),
        })?;
    std::fs::create_dir_all(out_dir)?;

    let mut cmd = Command::new(soffice);
    cmd.arg("--headless")
        .arg("--convert-to")
        .arg("pdf")
        .arg("--outdir")
        .arg(out_dir)
        .arg(input)
        .stdout(Stdio::null())
        .stderr(Stdio::piped());

    #[cfg(target_os = "windows")]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let mut child = cmd.spawn()?;
    wait_with_timeout(&mut child, COM_TIMEOUT, "LibreOffice")?;

    let stem = input
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("converted");
    let generated = out_dir.join(format!("{stem}.pdf"));
    if generated.exists() && generated != output_pdf {
        let _ = std::fs::rename(&generated, output_pdf);
    }
    verify_pdf_created(output_pdf, "LibreOffice")
}

#[cfg(target_os = "windows")]
fn run_powershell_sta(script: &str, in_str: &str, out_str: &str, label: &str) -> Result<()> {
    // Write ephemeral helper script to temp so paths with spaces/Korean characters pass safely via args
    let tmp_script = std::env::temp_dir().join(format!("superpdf_com_{}.ps1", uuid::Uuid::new_v4()));
    // UTF-8 BOM ensures Windows PowerShell 5.1 parses Korean strings cleanly
    let mut bytes = vec![0xEF, 0xBB, 0xBF];
    bytes.extend_from_slice(script.as_bytes());
    std::fs::write(&tmp_script, bytes)?;

    let mut cmd = Command::new("powershell.exe");
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-STA",
        "-ExecutionPolicy",
        "Bypass",
        "-File",
    ])
    .arg(&tmp_script)
    .arg(in_str)
    .arg(out_str)
    .stdout(Stdio::null())
    .stderr(Stdio::piped())
    .creation_flags(CREATE_NO_WINDOW);

    let spawn_res = cmd.spawn();
    let res = match spawn_res {
        Ok(mut child) => wait_with_timeout(&mut child, COM_TIMEOUT, label),
        Err(e) => Err(SuperPdfError::Io(e)),
    };
    let _ = std::fs::remove_file(&tmp_script);
    res
}

fn wait_with_timeout(child: &mut std::process::Child, timeout: Duration, label: &str) -> Result<()> {
    let start = Instant::now();
    loop {
        match child.try_wait()? {
            Some(status) => {
                if status.success() {
                    return Ok(());
                }
                let mut err_buf = String::new();
                if let Some(mut stderr) = child.stderr.take() {
                    use std::io::Read;
                    let _ = stderr.read_to_string(&mut err_buf);
                }
                return Err(SuperPdfError::Conversion {
                    format: label.into(),
                    message: err_buf.trim().to_string(),
                });
            }
            None => {
                if start.elapsed() > timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(SuperPdfError::Conversion {
                        format: label.into(),
                        message: "변환 시간이 초과되었습니다 (보안 팝업 또는 손상된 파일).".into(),
                    });
                }
                std::thread::sleep(Duration::from_millis(80));
            }
        }
    }
}

fn verify_pdf_created(output_pdf: &Path, label: &str) -> Result<()> {
    verify_output_created(output_pdf, label)
}

fn verify_output_created(output_path: &Path, label: &str) -> Result<()> {
    let meta = std::fs::metadata(output_path).map_err(|_| SuperPdfError::Conversion {
        format: label.into(),
        message: format!("변환된 {label} 파일이 생성되지 않았습니다."),
    })?;
    if meta.len() < 100 {
        return Err(SuperPdfError::Conversion {
            format: label.into(),
            message: format!("생성된 {label} 파일이 비어 있습니다."),
        });
    }
    Ok(())
}

#[cfg(target_os = "windows")]
fn strip_win_verbatim(p: &Path) -> String {
    let s = p.to_string_lossy().to_string();
    s.strip_prefix(r"\\?\").unwrap_or(&s).to_string()
}
