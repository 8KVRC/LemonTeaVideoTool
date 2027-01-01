# LemonTea Video Tool for Legacy (Windows 2000・XP 向けの 32 ビット版) を、Windows 11 の PC で組む。docs/LEGACY.md の「組み立て方」
#
#   .\scripts\legacy\build.ps1                      全部のアプリを組んで、古い Windows で読み込めるかを調べる
#   .\scripts\legacy\build.ps1 -Package editor      1 つだけ (editor・daw・convert・fast・cli・check)
#   .\scripts\legacy\build.ps1 -Test                窓・描画・音などの部品の試験
#   .\scripts\legacy\build.ps1 -Pack                古い PC へ写す一式を dist\legacy にまとめる
#   .\scripts\legacy\build.ps1 -X64                 同じものを、ふつうの Rust で 64 ビットに組む (Windows 11 で、本体と並べて測る)
#
# rust9x は deps\legacy\rust9x に、FFmpeg は deps\legacy\ffmpeg に置いておく。どちらも PATH や rustup の設定は変えない
param([string[]]$Package = @(), [switch]$Test, [switch]$Pack, [switch]$X64, [int]$Jobs = [Environment]::ProcessorCount)
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new()
$root = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$names = if ($Package) { $Package } else { 'editor', 'daw', 'convert', 'fast', 'cli', 'check' }
$which = $names | ForEach-Object { '-p', "legacy-$_" }

if ($X64) {
    # GPU で描かず、CPU と GDI で描く窓のまま。互換レイヤーは空になる
    Push-Location (Join-Path $root 'legacy')
    $ff = $env:FFMPEG_DIR
    try {
        $env:FFMPEG_DIR = Join-Path $root 'deps\ffmpeg'
        & cargo build --release --locked -j $Jobs --target x86_64-pc-windows-msvc @which
        if ($LASTEXITCODE) { throw '組めません' }
    } finally {
        $env:FFMPEG_DIR = $ff
        Pop-Location
    }
    return
}

$rust = Get-Item (Join-Path $root 'deps\legacy\rust9x\*\bin') -ErrorAction SilentlyContinue | Select-Object -First 1
if (-not $rust) { throw 'rust9x がありません。docs/LEGACY.md の「組み立て方」を見て、deps\legacy\rust9x に展開してください' }
$ffmpeg = Join-Path $root 'deps\legacy\ffmpeg'
if (-not (Test-Path (Join-Path $ffmpeg 'bin\ffmpeg.exe'))) { throw 'XP 向けの FFmpeg がありません。Git Bash で sh legacy/ffmpeg/build.sh を動かしてください' }

# x86 のライブラリーの場所 (Visual Studio の道具に聞く)
$where = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
$vs = if (Test-Path $where) { & $where -latest -prerelease -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath }
if (-not $vs) { throw 'Visual Studio (C++ によるデスクトップ開発) が見つかりません' }
$lib = cmd /d /c "`"$vs\VC\Auxiliary\Build\vcvarsall.bat`" x86 >nul 2>&1 && set LIB" | Where-Object { $_ -like 'LIB=*' }
if (-not $lib) { throw 'x86 のライブラリーが見つかりません (Visual Studio のインストーラーで、C++ の x86/x64 ビルド ツールを入れてください)' }

$keep = @{}
foreach ($k in 'LIB', 'RUSTC', 'RUSTDOC') { $keep[$k] = [Environment]::GetEnvironmentVariable($k) }
Push-Location (Join-Path $root 'legacy')
try {
    $env:LIB = $lib.Substring(4)
    $env:RUSTC = Join-Path $rust 'rustc.exe'
    $env:RUSTDOC = Join-Path $rust 'rustdoc.exe'
    $cargo = Join-Path $rust 'cargo.exe'
    if ($Test) {
        & $cargo test --release --locked -j $Jobs -p legacy-compat -p legacy-window -p legacy-paint -p eframe -p rfd -p cpal
        if ($LASTEXITCODE) { throw '試験が通りません' }
        return
    }
    & $cargo build --release --locked -j $Jobs @which
    if ($LASTEXITCODE) { throw '組めません' }
    $out = Join-Path $root 'legacy\target\i686-rust9x-windows-msvc\release'
    $exe = Get-ChildItem $out -Filter *.exe
    # 32 ビットの exe の形を、XP 以前の決まりに合わせる
    & py -I (Join-Path $PSScriptRoot 'load_config.py') @($exe.FullName)
    & py -I (Join-Path $PSScriptRoot 'check_imports.py') @($exe.FullName)
    if ($LASTEXITCODE) { throw '古い Windows で読み込めないものがあります (legacy/compat に代わりを足してください)' }
    if ($Pack) {
        $dist = Join-Path $root 'dist\legacy'
        New-Item -ItemType Directory -Force $dist | Out-Null
        $exe | Copy-Item -Destination $dist -Force
        foreach ($f in (Join-Path $ffmpeg 'bin\*.dll'), (Join-Path $ffmpeg 'bin\*.exe'), (Join-Path $root 'LICENSE')) { Copy-Item $f $dist -Force }
        Copy-Item (Join-Path $root 'legacy\README.txt') $dist -Force
        # 画面のフォント (exe の隣の fonts から読む)
        New-Item -ItemType Directory -Force (Join-Path $dist 'fonts') | Out-Null
        Copy-Item (Join-Path $root 'assets\fonts\*') (Join-Path $dist 'fonts') -Force
        foreach ($f in 'licenses', 'BUILD.txt') { Copy-Item (Join-Path $ffmpeg $f) $dist -Recurse -Force }
        Write-Host "まとめました: $dist"
    }
} finally {
    Pop-Location
    foreach ($k in $keep.Keys) { [Environment]::SetEnvironmentVariable($k, $keep[$k]) }
}
