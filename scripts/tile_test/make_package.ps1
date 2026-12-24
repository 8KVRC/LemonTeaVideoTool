# 16K〜32K (タイル) とマルチ GPU の確かめの ZIP を作る (協力者に送る)。開発用の PC で実行する。
#   pwsh scripts/tile_test/make_package.ps1 [-OutZip dist\xxx.zip] [-NoZip]
#
# 必要なもの:
#   - cargo build --release -p lemonteavideo-cli と cargo build --release -p lemonteavideo-media --example decode_bench
#   - deps/ffmpeg (FFmpeg の共有ビルド)、CUDA の DLL (exe が読み込む)、VC++ の DLL
# 試験の素材は ZIP に入れない (協力者の PC の NVENC で作る。run_test.ps1 の 2)。
#
# できるもの:
#   LemonTeaVideo_Tile_Test\
#     run_test.bat  README_JA.txt
#     bin\       lemonteavideo-cli.exe・decode_bench.exe・ffmpeg.exe・ffprobe.exe と DLL
#     tools\     run_test.ps1
#     licenses\  scripts/make_licenses.py で作る
param(
    [string]$OutZip = '',
    [switch]$NoZip
)
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$rel = Join-Path $repo 'target\release'
$ffdir = Join-Path $repo 'deps\ffmpeg\bin'
# CUDA の DLL は環境変数 CUDA_PATH の bin\x64 から (scripts/package.ps1 と同じ。版の決め打ちをしない)
if (-not $env:CUDA_PATH) { throw '環境変数 CUDA_PATH がありません (CUDA Toolkit を入れてください)' }
$cudaBin = Join-Path $env:CUDA_PATH 'bin\x64'
if (-not (Test-Path $cudaBin)) { $cudaBin = Join-Path $env:CUDA_PATH 'bin' }
$stage = Join-Path $repo 'target\tile_test_pkg'
$pkg = Join-Path $stage 'LemonTeaVideo_Tile_Test'
$date = Get-Date -Format 'yyyyMMdd'
$commit = (& git -C $repo rev-parse --short HEAD).Trim()
if ($OutZip -eq '') { $OutZip = Join-Path $repo "dist\LemonTeaVideoTool-$date-$commit-tile-test.zip" }

function Need([string]$p) { if (-not (Test-Path $p)) { throw "見つかりません: $p" } }

# 作り直す (前の作りかけを消すのは target の中だけ)
if (Test-Path $pkg) { Remove-Item -Recurse -Force $pkg }
foreach ($d in @('bin', 'tools')) { New-Item -ItemType Directory -Force (Join-Path $pkg $d) | Out-Null }
$bin = Join-Path $pkg 'bin'

$exes = @((Join-Path $rel 'lemonteavideo-cli.exe'), (Join-Path $rel 'examples\decode_bench.exe'))
foreach ($f in $exes) { Need $f; Copy-Item $f $bin }
Get-ChildItem $ffdir -Filter '*.dll' | Copy-Item -Destination $bin
foreach ($f in @('ffmpeg.exe', 'ffprobe.exe')) { Copy-Item (Join-Path $ffdir $f) $bin }
foreach ($pat in 'cudart64_*.dll', 'cublas64_*.dll', 'cublasLt64_*.dll') {
    $found = @(Get-ChildItem $cudaBin -Filter $pat)
    if ($found.Count -eq 0) { throw "見つかりません: $cudaBin\$pat" }
    $found | Copy-Item -Destination $bin
}
foreach ($f in @('vcruntime140.dll', 'vcruntime140_1.dll', 'msvcp140.dll')) { $p = Join-Path $env:WINDIR "System32\$f"; Need $p; Copy-Item $p $bin }

Copy-Item (Join-Path $PSScriptRoot 'run_test.ps1') (Join-Path $pkg 'tools')
Copy-Item (Join-Path $PSScriptRoot 'run_test.bat') $pkg
$readme = [IO.File]::ReadAllText((Join-Path $PSScriptRoot 'README_JA.txt'), [Text.Encoding]::UTF8)
$readme = $readme.Replace('{VERSION}', "$date (コミット $commit)").Replace("`r`n", "`n").Replace("`n", "`r`n")
[IO.File]::WriteAllText((Join-Path $pkg 'README_JA.txt'), $readme, (New-Object Text.UTF8Encoding($true)))
& py (Join-Path $repo 'scripts\make_licenses.py') (Join-Path $pkg 'licenses')
if ($LASTEXITCODE -ne 0) { throw 'licenses を作れません' }

# PowerShell 5.1 は BOM のない UTF-8 の .ps1 を正しく読めないので、BOM が付いているか確かめる
$head = [IO.File]::ReadAllBytes((Join-Path $pkg 'tools\run_test.ps1'))[0..2]
if (-not ($head[0] -eq 0xEF -and $head[1] -eq 0xBB -and $head[2] -eq 0xBF)) { throw 'run_test.ps1 に BOM がありません' }

$size = (Get-ChildItem -Recurse -File $pkg | Measure-Object Length -Sum).Sum
Write-Host ("フォルダ: {0} ({1:N0} MB)" -f $pkg, ($size / 1MB))
if ($NoZip) { return }

Add-Type -AssemblyName System.IO.Compression.FileSystem
if (Test-Path $OutZip) { throw "もうあります (上書きしません): $OutZip" }
New-Item -ItemType Directory -Force (Split-Path -Parent $OutZip) | Out-Null
[IO.Compression.ZipFile]::CreateFromDirectory($pkg, $OutZip, [IO.Compression.CompressionLevel]::Optimal, $true)
Write-Host ("ZIP: {0} ({1:N0} MB)" -f $OutZip, ((Get-Item $OutZip).Length / 1MB))
