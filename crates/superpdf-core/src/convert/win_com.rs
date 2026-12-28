use crate::error::{Result, SuperPdfError};
use parking_lot::Mutex;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const COM_TIMEOUT: Duration = Duration::from_secs(28);

#[cfg(target_os = "windows")]
static HANCOM: OfficeApp = OfficeApp::new(
    "Hwp.exe",
    r#"
foreach ($progId in @('HWPFrame.HwpObject', 'HWPFrame.HwpObject.2', 'HWPFrame.HwpObject.1')) {
    try {
        $app = New-Object -ComObject $progId
        if ($app -ne $null) { break }
    } catch {}
}
if ($app -eq $null) { throw "HwpObject COM 객체를 생성할 수 없습니다." }
try { $app.RegisterModule("FilePathCheckDLL", "FilePathCheckerModule") } catch {}
try { $app.XHwpWindows.Item(0).Visible = $false } catch {}
"#,
    r#"
$ok = $app.Open($in, $inFormat, "forceopen:true;suspendpassword:true")
if (-not $ok -and $inFormat -ne "") {
    $ok = $app.Open($in, "", "forceopen:true;suspendpassword:true")
}
if (-not $ok) { throw "한글에서 원본 문서를 열지 못했습니다." }
$saved = $app.SaveAs($out, $outFormat, "")
if (-not $saved -and -not (Test-Path -LiteralPath $out)) {
    throw "$outFormat 저장에 실패했습니다."
}
try { $app.Clear(1) } catch {}
"#,
    r#"
try { $app.Clear(1) } catch {}
$app.Quit()
"#,
);

/// Disables macros (`AutomationSecurity = 3`).
#[cfg(target_os = "windows")]
static WORD: OfficeApp = OfficeApp::new(
    "WINWORD.EXE",
    r#"
$app = New-Object -ComObject Word.Application
$app.Visible = $false
$app.DisplayAlerts = 0
try { $app.AutomationSecurity = 3 } catch {}
"#,
    r#"
$doc = $app.Documents.Open($in, $false, $true, $false)
try {
    # 17 = wdExportFormatPDF
    $doc.ExportAsFixedFormat($out, 17, $false, 0, 0, 1, 1, 0, $true, $true, 1, $true, $true, $false)
} finally {
    $doc.Close($false)
}
"#,
    // Documents the reader opens meanwhile end up in this Word as well, which then stays open for them.
    // Without [ref] Quit fails and every conversion leaves a hidden Word behind
    r#"
if ($app.Visible -and ($app.Documents.Count + $app.ProtectedViewWindows.Count)) {
    $app.DisplayAlerts = -1
} else {
    $app.Quit([ref]$false)
}
"#,
);

/// Hancom or Word, hidden, converting the documents handed to it one after another. Starting either takes
/// 3-9 s against about 1 s for a document, and Hancom only ever starts one at a time: with one each,
/// documents opened together bog down the whole PC and miss `COM_TIMEOUT` waiting for their turn.
/// shortcut: a document that hangs holds up the ones behind it for `COM_TIMEOUT`, start a second program if
/// that turns out to happen in practice.
#[cfg(target_os = "windows")]
struct OfficeApp {
    exe: &'static str,
    /// PowerShell steps: start the program as `$app`, convert `$in` to `$out`, quit.
    start: &'static str,
    convert: &'static str,
    quit: &'static str,
    timeout: Duration,
    running: Mutex<Option<OfficeHost>>,
    /// Documents waiting or being converted. The program is closed when none is left.
    jobs: AtomicUsize,
}

#[cfg(target_os = "windows")]
impl OfficeApp {
    const fn new(
        exe: &'static str,
        start: &'static str,
        convert: &'static str,
        quit: &'static str,
    ) -> Self {
        Self {
            exe,
            start,
            convert,
            quit,
            timeout: COM_TIMEOUT,
            running: Mutex::new(None),
            jobs: AtomicUsize::new(0),
        }
    }

    fn convert(
        &self,
        input: &Path,
        input_format: &str,
        output: &Path,
        output_format: &str,
    ) -> Result<()> {
        if let Some(parent) = output.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let in_abs = std::fs::canonicalize(input).unwrap_or_else(|_| input.to_path_buf());
        // Not in its place yet: a document given up on may still get written long after the caller moved on
        let written = std::env::temp_dir().join(format!(
            "superpdf_com_{}.{}",
            uuid::Uuid::new_v4(),
            output_format.to_ascii_lowercase()
        ));
        let job = format!(
            "{}\t{input_format}\t{}\t{output_format}\n",
            strip_win_verbatim(&in_abs),
            strip_win_verbatim(&written)
        );

        self.jobs.fetch_add(1, Ordering::SeqCst);
        let mut running = self.running.lock();
        let result = match running.take().map_or_else(|| self.start_host(), Ok) {
            Ok(host) => running.insert(host).convert(&job, &written, self.timeout),
            Err(e) => Err(e.to_string()),
        };
        let was_last = self.jobs.fetch_sub(1, Ordering::SeqCst) == 1;
        // One that failed is not trusted with the next document
        if was_last || result.is_err() {
            // The document need not wait for the program to close
            let closing = running.take();
            std::thread::spawn(move || drop(closing));
        }
        drop(running);

        let result = result
            .map_err(|message| SuperPdfError::Conversion {
                format: output_format.into(),
                message,
            })
            .and_then(|()| verify_output_created(&written, output_format))
            .and_then(|()| Ok(std::fs::copy(&written, output).map(|_| ())?));
        let _ = std::fs::remove_file(&written);
        result
    }

    fn start_host(&self) -> Result<OfficeHost> {
        let script = format!(
            r#"
$ErrorActionPreference = 'Stop'
$utf8 = New-Object Text.UTF8Encoding $false
$jobs = New-Object IO.StreamReader([Console]::OpenStandardInput(), $utf8)
$replies = New-Object IO.StreamWriter([Console]::OpenStandardOutput(), $utf8)
$replies.AutoFlush = $true
$app = $null
try {{
    while (($job = $jobs.ReadLine()) -ne $null) {{
        $in, $inFormat, $out, $outFormat = $job.Split("`t")
        try {{
            if ($app -eq $null) {{ . {{ {} }} | Out-Null }}
            . {{ {} }} | Out-Null
            $replies.WriteLine('ok')
        }} catch {{
            $replies.WriteLine(($_.Exception.Message -replace '\s+', ' '))
        }}
    }}
}} finally {{
    if ($app -ne $null) {{
        try {{ . {{ {} }} | Out-Null }} catch {{}}
        try {{ [void][System.Runtime.InteropServices.Marshal]::ReleaseComObject($app) }} catch {{}}
    }}
}}
"#,
            self.start, self.convert, self.quit
        );
        // Write ephemeral helper script to temp; the BOM ensures Windows PowerShell 5.1 parses Korean strings cleanly
        let script_file =
            std::env::temp_dir().join(format!("superpdf_com_{}.ps1", uuid::Uuid::new_v4()));
        std::fs::write(&script_file, format!("\u{feff}{script}"))?;

        let spawned = Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-STA"])
            // Leaves standard input to the script
            .args(["-InputFormat", "None"])
            .args(["-ExecutionPolicy", "Bypass", "-File"])
            .arg(&script_file)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
        if spawned.is_err() {
            let _ = std::fs::remove_file(&script_file);
        }
        let mut process = spawned?;

        let (tx, replies) = channel();
        if let Some(stdout) = process.stdout.take() {
            std::thread::spawn(move || {
                for line in BufReader::new(stdout).lines().map_while(|l| l.ok()) {
                    if tx.send(line).is_err() {
                        break;
                    }
                }
            });
        }
        Ok(OfficeHost {
            exe: self.exe,
            started: SystemTime::now(),
            jobs: process.stdin.take(),
            process,
            replies,
            script_file,
            given_up_on: None,
        })
    }
}

/// The hidden PowerShell that holds on to the running office program.
#[cfg(target_os = "windows")]
struct OfficeHost {
    exe: &'static str,
    started: SystemTime,
    process: Child,
    jobs: Option<ChildStdin>,
    replies: Receiver<String>,
    script_file: PathBuf,
    /// Where the document that took too long would still be written to, and the programs it is stuck in.
    given_up_on: Option<(PathBuf, Vec<u32>)>,
}

#[cfg(target_os = "windows")]
impl OfficeHost {
    fn convert(
        &mut self,
        job: &str,
        output: &Path,
        timeout: Duration,
    ) -> std::result::Result<(), String> {
        if let Some(jobs) = &mut self.jobs {
            // A write only fails when the script is gone, which the missing reply shows as well
            let _ = jobs.write_all(job.as_bytes());
        }
        match self.replies.recv_timeout(timeout) {
            Ok(reply) if reply == "ok" => Ok(()),
            Ok(message) => Err(message),
            Err(RecvTimeoutError::Timeout) => {
                // Now, as the one started for the next document must not be taken for this one
                self.given_up_on = Some((output.to_path_buf(), self.hidden_programs()));
                Err("변환 시간이 초과되었습니다 (보안 팝업 또는 손상된 파일).".into())
            }
            Err(RecvTimeoutError::Disconnected) => {
                Err("변환을 맡은 PowerShell이 중단되었습니다.".into())
            }
        }
    }

    /// The office programs Windows started for a script, not the reader, since this one asked for it.
    fn hidden_programs(&self) -> Vec<u32> {
        let started = self.started.duration_since(UNIX_EPOCH).unwrap_or_default();
        let query = format!(
            "(Get-CimInstance Win32_Process -Filter \"Name='{}' AND CommandLine LIKE '%-Embedding%'\" | \
             Where-Object {{ $_.CreationDate -ge [DateTimeOffset]::FromUnixTimeSeconds({}).LocalDateTime }}).ProcessId",
            self.exe,
            started.as_secs()
        );
        Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", &query])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map(|found| {
                String::from_utf8_lossy(&found.stdout)
                    .split_whitespace()
                    .filter_map(|id| id.parse().ok())
                    .collect()
            })
            .unwrap_or_default()
    }
}

#[cfg(target_os = "windows")]
impl Drop for OfficeHost {
    fn drop(&mut self) {
        // PowerShell has read it by now
        let _ = std::fs::remove_file(&self.script_file);
        // The script closes the office program once its input ends and the document at hand is done. Neither is ever
        // killed: without the script the program stays behind, and a killed Word holds the document responsible,
        // asking about it whenever it is opened again
        self.jobs = None;
        if let Some((output, programs)) = &self.given_up_on {
            while let Ok(None) = self.process.try_wait() {
                close_dialogs(programs);
                std::thread::sleep(Duration::from_millis(500));
            }
            let _ = std::fs::remove_file(output);
        }
    }
}

/// Closes what the hidden `programs` ask, as the X button would. Nobody answers there, and documents the reader opens
/// in Word would wait behind the question.
#[cfg(target_os = "windows")]
fn close_dialogs(programs: &[u32]) {
    #[link(name = "user32")]
    extern "system" {
        fn EnumWindows(each: unsafe extern "system" fn(isize, isize) -> i32, param: isize) -> i32;
        fn GetWindowThreadProcessId(window: isize, process: *mut u32) -> u32;
        fn IsWindowVisible(window: isize) -> i32;
        fn GetWindow(window: isize, which: u32) -> isize;
        fn PostMessageW(window: isize, message: u32, wparam: usize, lparam: isize) -> i32;
    }
    const GW_OWNER: u32 = 4;
    const WM_CLOSE: u32 = 0x0010;

    unsafe extern "system" fn each(window: isize, programs: isize) -> i32 {
        let programs = &*(programs as *const &[u32]);
        let mut process = 0;
        GetWindowThreadProcessId(window, &mut process);
        // A dialog belongs to another window, unlike the window of a document
        if programs.contains(&process)
            && IsWindowVisible(window) != 0
            && GetWindow(window, GW_OWNER) != 0
        {
            PostMessageW(window, WM_CLOSE, 0, 0);
        }
        1
    }
    unsafe { EnumWindows(each, &programs as *const &[u32] as isize) };
}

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
pub fn convert_hwp_via_hancom_com(input: &Path, output_pdf: &Path) -> Result<()> {
    convert_file_via_hancom_com(input, "", output_pdf, "PDF")
}

/// Tier 1: Converts DOCX to 100% layout-identical vector PDF via Microsoft Word COM Automation.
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
    WORD.convert(input, "", output_pdf, "PDF")
}

/// Converts a PDF or DOCX into native `.hwp` or `.hwpx` via Hancom Office COM Automation (`HWPFrame.HwpObject`).
/// `input_format`: `"PDF"`, `"OOXML"`, or `""` (auto-detect).
/// `output_format`: `"HWP"`, `"HWPX"` or `"PDF"`.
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
    HANCOM.convert(
        input_file,
        &input_format.to_ascii_uppercase(),
        output_file,
        &output_format.to_ascii_uppercase(),
    )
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

    // Two at once would fight over the same LibreOffice user profile
    static TURN: Mutex<()> = Mutex::new(());
    let turn = TURN.lock();
    let mut child = cmd.spawn()?;
    wait_with_timeout(&mut child, COM_TIMEOUT, "LibreOffice")?;
    drop(turn);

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

/// Undoes what `canonicalize` puts in front of a path, which neither Office nor Explorer takes.
#[cfg(target_os = "windows")]
pub fn strip_win_verbatim(p: &Path) -> String {
    let s = p.to_string_lossy();
    match s.strip_prefix(r"\\?\UNC\") {
        Some(shared) => format!(r"\\{shared}"),
        None => s.strip_prefix(r"\\?\").unwrap_or(&s).to_string(),
    }
}

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use super::*;

    #[test]
    fn documents_opened_together_share_one_office_program() {
        // Stands in for Hancom: writes down which process converted the document
        static FAKE: OfficeApp = OfficeApp::new(
            "fake.exe",
            "$app = 'office'",
            "if ($inFormat -eq 'BAD') { throw '열 수 없는 문서' }; 'stray output'; Set-Content -LiteralPath $out ([string]$PID * 50)",
            "",
        );
        let dir = tempfile::tempdir().unwrap();
        let convert = |name: &str, format: &str| {
            let out = dir.path().join(name);
            FAKE.convert(&dir.path().join("원본 ①.hwp"), format, &out, "PDF")
                .map(|()| std::fs::read_to_string(out).unwrap())
        };
        let made_by: Vec<String> = std::thread::scope(|scope| {
            let jobs: Vec<_> = (0..6)
                .map(|i| scope.spawn(move || convert(&format!("문서 ⑧ {i}.pdf"), "")))
                .collect();
            jobs.into_iter().map(|job| job.join().unwrap().unwrap()).collect()
        });
        assert!(made_by.iter().all(|process| *process == made_by[0]));
        assert!(FAKE.running.lock().is_none(), "closed when nothing is left");

        let error = convert("bad.pdf", "BAD").unwrap_err().to_string();
        assert!(error.contains("열 수 없는 문서"), "{error}");
        assert_ne!(convert("next.pdf", "").unwrap(), made_by[0]);
    }

    #[test]
    fn files_in_shared_folders_keep_a_path_that_opens() {
        for (canonical, plain) in [
            (r"\\?\UNC\nas\사건\계약서.hwp", r"\\nas\사건\계약서.hwp"),
            (r"\\?\C:\사건\계약서.hwp", r"C:\사건\계약서.hwp"),
            (r"\\nas\사건\계약서.hwp", r"\\nas\사건\계약서.hwp"),
        ] {
            assert_eq!(strip_win_verbatim(Path::new(canonical)), plain);
        }
    }

    #[test]
    fn a_document_that_takes_too_long_is_given_up_but_the_program_still_closes() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("slow.pdf");
        let slow = OfficeApp {
            timeout: Duration::from_secs(4),
            ..OfficeApp::new(
                "fake.exe",
                "$app = 'office'",
                "Start-Sleep 6; Set-Content -LiteralPath $out ('late ' * 50)",
                "Set-Content -LiteralPath \"$in.closed\" $out",
            )
        };
        let input = dir.path().join("slow.docx");
        let error = slow
            .convert(&input, "", &out, "PDF")
            .unwrap_err()
            .to_string();
        assert!(error.contains("시간이 초과"), "{error}");

        let closed = dir.path().join("slow.docx.closed");
        let since = Instant::now();
        while !closed.exists() && since.elapsed() < Duration::from_secs(20) {
            std::thread::sleep(Duration::from_millis(100));
        }
        let late = std::fs::read_to_string(&closed).expect("the program was left running");
        std::thread::sleep(Duration::from_millis(1500));
        assert!(
            !Path::new(late.trim()).exists(),
            "the late result is thrown away"
        );
        assert!(
            !out.exists(),
            "and never takes the place of what the caller made instead"
        );
    }
}
