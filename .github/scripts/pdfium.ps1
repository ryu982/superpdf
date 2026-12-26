# The PDFium of the last release, checked: scripts/setup_pdfium.ps1 takes whatever is newest
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$tmp = New-Item -ItemType Directory -Force "$env:RUNNER_TEMP\pdfium"
Invoke-WebRequest 'https://github.com/bblanchon/pdfium-binaries/releases/download/chromium%2F8206/pdfium-win-x64.tgz' -OutFile "$tmp\pdfium.tgz"
tar -xzf "$tmp\pdfium.tgz" -C $tmp
$hash = (Get-FileHash "$tmp\bin\pdfium.dll").Hash
if ($hash -ne '6cf559f7cfc9b780802a2416494b3b3043f67be8e09b08037a3b35e6a7002f8b') { throw "another PDFium: $hash" }
$to = New-Item -ItemType Directory -Force apps\desktop\src-tauri\resources
Copy-Item "$tmp\bin\pdfium.dll" $to
