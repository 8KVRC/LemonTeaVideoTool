# Radeon で 1 フレームだけ絵が違った件を調べる、小さなテストの ZIP を作る (check_fx.ps1)。開発用の PC で実行する。
#   pwsh scripts/radeon_test/make_fx_package.ps1 -Cli <lemonteavideo-cli.exe> [-OutZip dist\xxx.zip] [-NoZip]
#
# -Cli: CUDA・Vulkan の文字起こしなしで作った CLI (CUDA の DLL を入れずに済み、ZIP が小さくなる。合成とデコードは同じ):
#   cargo build --release --offline -p lemonteavideo-cli --no-default-features  でできた exe を、別の名前で写しておく
param(
    [Parameter(Mandatory = $true)][string]$Cli,
    [string]$OutZip = '',
    [switch]$NoZip
)
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$ffdir = Join-Path $repo 'deps\ffmpeg\bin'
$ff = Join-Path $ffdir 'ffmpeg.exe'
$env:PATH = "$ffdir;$env:PATH"
$tm = Join-Path $repo 'testmedia'
$pkg = Join-Path $repo 'target\radeon_fx_pkg\LemonTeaVideo_FX_Check'
$date = Get-Date -Format 'yyyyMMdd'
$commit = (& git -C $repo rev-parse --short HEAD).Trim()
if ($OutZip -eq '') { $OutZip = Join-Path $repo "dist\LemonTeaVideoTool-$date-$commit-fx-check.zip" }
if ((-not $NoZip) -and (Test-Path $OutZip)) { throw "もうあります (上書きしません): $OutZip" }
function Need([string]$p) { if (-not (Test-Path $p)) { throw "見つかりません: $p" } }
function FF([string[]]$a) {
    & $ff -hide_banner -loglevel error -y @a
    if ($LASTEXITCODE -ne 0) { throw "ffmpeg が失敗しました: $($a -join ' ')" }
}

# 作り直す (前の作りかけを消すのは target の中だけ)
if (Test-Path $pkg) { Remove-Item -Recurse -Force $pkg }
foreach ($d in @('bin\fonts', 'media', 'tools')) { New-Item -ItemType Directory -Force (Join-Path $pkg $d) | Out-Null }
$bin = Join-Path $pkg 'bin'
$media = Join-Path $pkg 'media'

Need $Cli; Copy-Item $Cli (Join-Path $bin 'lemonteavideo-cli.exe')
Get-ChildItem $ffdir -Filter '*.dll' | Copy-Item -Destination $bin
Copy-Item $ff $bin
foreach ($f in @('vcruntime140.dll', 'vcruntime140_1.dll', 'msvcp140.dll')) { $p = Join-Path $env:WINDIR "System32\$f"; Need $p; Copy-Item $p $bin }
$ttc = Join-Path $repo 'assets\fonts\NotoSansCJK-Regular.ttc'; Need $ttc; Copy-Item $ttc (Join-Path $bin 'fonts')

# 使うのは cam1 と cam3 の映像 (前のキットと同じ切り方)。cam2 と cam4 は 0〜8 秒では映らないので、小さな映像と音だけにする
foreach ($i in 1, 3) { FF @('-i', (Join-Path $tm "cam$i.mov"), '-t', '12', '-map', '0', '-c', 'copy', (Join-Path $media "cam$i.mov")) }
foreach ($i in 2, 4) { FF @('-i', (Join-Path $tm "cam$i.mov"), '-t', '12', '-map', '0:v:0', '-map', '0:a?', '-vf', 'scale=256:-2', '-c:v', 'mpeg4', '-q:v', '8', '-c:a', 'copy', (Join-Path $media "cam$i.mov")) }
Need (Join-Path $tm 'logo.png'); Copy-Item (Join-Path $tm 'logo.png') $media
$projText = [IO.File]::ReadAllText((Join-Path $tm 'compose_test.ltvproj'), [Text.Encoding]::UTF8)
$prefix = ($tm.TrimEnd('\') + '\').Replace('\', '\\')
$projText = $projText.Replace('"path": "' + $prefix, '"path": "')
if ($projText.Contains($prefix)) { throw 'プロジェクトに testmedia の絶対パスが残っています' }
[IO.File]::WriteAllText((Join-Path $media 'compose_test.ltvproj'), $projText, (New-Object Text.UTF8Encoding($false)))
& py (Join-Path $PSScriptRoot 'make_variants.py') $media
if ($LASTEXITCODE -ne 0) { throw 'プロジェクトを作れません' }
foreach ($f in @('compose_test', 'compose_color', 'compose_hdr', 'layers4')) { Remove-Item (Join-Path $media "$f.ltvproj") }

Copy-Item (Join-Path $PSScriptRoot 'check_fx.ps1') (Join-Path $pkg 'tools')
Copy-Item (Join-Path $PSScriptRoot 'check_fx.bat') $pkg
$readme = [IO.File]::ReadAllText((Join-Path $PSScriptRoot 'README_FX_JA.txt'), [Text.Encoding]::UTF8)
[IO.File]::WriteAllText((Join-Path $pkg 'README_JA.txt'), $readme.Replace('{VERSION}', "$date (コミット $commit)"), (New-Object Text.UTF8Encoding($true)))
& py (Join-Path $repo 'scripts\make_licenses.py') (Join-Path $pkg 'licenses')
if ($LASTEXITCODE -ne 0) { throw 'licenses を作れません' }
$head = [IO.File]::ReadAllBytes((Join-Path $pkg 'tools\check_fx.ps1'))[0..2]
if (-not ($head[0] -eq 0xEF -and $head[1] -eq 0xBB -and $head[2] -eq 0xBF)) { throw 'check_fx.ps1 に BOM がありません' }

$size = (Get-ChildItem -Recurse -File $pkg | Measure-Object Length -Sum).Sum
Write-Host ("フォルダ: {0} ({1:N0} MB)" -f $pkg, ($size / 1MB))
if ($NoZip) { return }
Add-Type -AssemblyName System.IO.Compression.FileSystem
New-Item -ItemType Directory -Force (Split-Path -Parent $OutZip) | Out-Null
[IO.Compression.ZipFile]::CreateFromDirectory($pkg, $OutZip, [IO.Compression.CompressionLevel]::Optimal, $true)
Write-Host ("ZIP: {0} ({1:N0} MB)" -f $OutZip, ((Get-Item $OutZip).Length / 1MB))
