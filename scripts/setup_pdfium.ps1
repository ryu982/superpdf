$ErrorActionPreference = 'Stop'
$ResDir = Join-Path $PSScriptRoot '..\apps\desktop\src-tauri\resources'
New-Item -ItemType Directory -Force -Path $ResDir | Out-Null
$TargetDll = Join-Path $ResDir 'pdfium.dll'

if (Test-Path $TargetDll) {
    Write-Host "pdfium.dll already exists at $TargetDll"
    exit 0
}

$Url = 'https://github.com/bblanchon/pdfium-binaries/releases/latest/download/pdfium-win-x64.tgz'
$TmpDir = Join-Path $env:TEMP ('superpdf_pdfium_' + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force -Path $TmpDir | Out-Null
$Archive = Join-Path $TmpDir 'pdfium-win-x64.tgz'

Write-Host "Downloading PDFium Windows x64 from $Url ..."
Invoke-WebRequest -Uri $Url -OutFile $Archive -UseBasicParsing
Write-Host "Extracting pdfium.dll ..."
tar -xzf $Archive -C $TmpDir

$ExtractedDll = Join-Path $TmpDir 'bin\pdfium.dll'
if (-not (Test-Path $ExtractedDll)) {
    throw "bin\pdfium.dll not found inside archive"
}
Copy-Item -Path $ExtractedDll -Destination $TargetDll -Force
Remove-Item -Recurse -Force $TmpDir
Write-Host "Installed pdfium.dll ($([math]::Round((Get-Item $TargetDll).Length / 1MB, 2)) MB) -> $TargetDll"
