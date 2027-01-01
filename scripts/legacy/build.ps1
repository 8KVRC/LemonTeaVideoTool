#Requires -Version 7
# LemonTea Video Tool for Legacy (Windows 2000・XP 向けの版) を、Windows 11 の PC で組む。docs/LEGACY.md の「組み立て方」
#
#   pwsh scripts/legacy/build.ps1                      全部のアプリを組んで、古い Windows で読み込めるかを調べる
#   pwsh scripts/legacy/build.ps1 -Package editor      1 つだけ (editor・daw・convert・fast・cli・check)。check だけなら、FFmpeg は要らない
#   pwsh scripts/legacy/build.ps1 -Test                窓・描画・音などの部品の試験
#   pwsh scripts/legacy/build.ps1 -Pack                古い PC へ写す一式を dist\legacy にまとめる (前の中身は消して、作り直す)
#   pwsh scripts/legacy/build.ps1 -XpX64               XP x64 向けの 64 ビット版。上の 3 つと一緒に使える (まとめる先は dist\legacy-x64)
#   pwsh scripts/legacy/build.ps1 -Unlock              依存のクレートを足した・変えたときに、1 回だけ付ける (legacy\Cargo.lock を直す)
#   pwsh scripts/legacy/build.ps1 -X64                 同じものを、本体用の Rust と FFmpeg で 64 ビットに組む (Windows 11 で、本体と並べて測る)
#
# rust9x は deps\legacy\rust9x に、FFmpeg は deps\legacy\ffmpeg (64 ビット版は ffmpeg-x64) に置いておく。どちらも PATH や rustup の設定は変えない
param([string[]]$Package = @(), [switch]$Test, [switch]$Pack, [switch]$X64, [switch]$XpX64, [switch]$Unlock, [int]$Jobs = [Environment]::ProcessorCount)
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new()
$root = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$file = [ordered]@{
    editor = 'lemonteavideo.exe'; daw = 'lemonteavideo-daw.exe'; convert = 'lemonteavideo-convert.exe'
    fast = 'lemonteavideo-fast.exe'; cli = 'lemonteavideo-cli.exe'; check = 'legacy-check.exe'
}
$names = @($Package -split ',' | Where-Object { $_ })
if ($Pack -or -not $names) { $names = @($file.Keys) }
foreach ($n in $names) { if (-not $file.Contains($n)) { throw "-Package に使えるのは $($file.Keys -join '・') です" } }
# (型を書かないと、1 個だけのときに文字列になって、1 文字ずつ渡る)
[string[]]$which = $names | ForEach-Object { '-p', "legacy-$_" }
[string[]]$lock = if ($Unlock) { @() } else { @('--locked') }

if ($X64) {
    if (-not (Test-Path (Join-Path $root 'deps\ffmpeg\bin\ffmpeg.exe'))) { throw '本体用の FFmpeg がありません。pwsh scripts/fetch_ffmpeg.ps1 を動かしてください' }
    # GPU で描かず、CPU と GDI で描く窓のまま。互換レイヤーは空になる
    Push-Location (Join-Path $root 'legacy')
    $ff = $env:FFMPEG_DIR
    try {
        $env:FFMPEG_DIR = Join-Path $root 'deps\ffmpeg'
        & cargo build --release @lock -j $Jobs --target x86_64-pc-windows-msvc @which
        if ($LASTEXITCODE) { throw '組めません' }
        # 組んだ場所のままで動くように、本体用の FFmpeg と画面のフォントを exe の隣に置く
        $out = Join-Path $root 'legacy\target\x86_64-pc-windows-msvc\release'
        New-Item -ItemType Directory -Force (Join-Path $out 'fonts') | Out-Null
        Copy-Item (Join-Path $root 'deps\ffmpeg\bin\*') $out -Include *.dll, *.exe -Force
        Copy-Item (Join-Path $root 'assets\fonts\*') (Join-Path $out 'fonts') -Force
    } finally {
        if ($ff) { $env:FFMPEG_DIR = $ff } else { Remove-Item Env:FFMPEG_DIR }
        Pop-Location
    }
    return
}

$rust = Get-Item (Join-Path $root 'deps\legacy\rust9x\*\bin') -ErrorAction SilentlyContinue | Select-Object -First 1
if (-not $rust) { throw 'rust9x がありません。docs/LEGACY.md の「組み立て方」を見て、deps\legacy\rust9x に展開してください' }
$arch = if ($XpX64) { 'x64' } else { 'x86' }
$target = if ($XpX64) { 'x86_64-rust9x-windows-msvc' } else { 'i686-rust9x-windows-msvc' }
$ffmpeg = Join-Path $root $(if ($XpX64) { 'deps\legacy\ffmpeg-x64' } else { 'deps\legacy\ffmpeg' })
$uses = $Test -or ($names | Where-Object { $_ -ne 'check' })
if ($uses -and -not (Test-Path (Join-Path $ffmpeg 'bin\ffmpeg.exe'))) {
    throw "XP 向けの FFmpeg がありません。Git Bash で、sh legacy/ffmpeg/build.sh$(if ($XpX64) { ' x64' }) を動かしてください"
}

# C ランタイムと Windows のライブラリーの場所 (Visual Studio の道具に聞く)
$where = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
$vs = if (Test-Path $where) { & $where -latest -prerelease -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath }
if (-not $vs) { throw 'Visual Studio (C++ によるデスクトップ開発) が見つかりません' }
$lib = cmd /d /c "`"$vs\VC\Auxiliary\Build\vcvarsall.bat`" $arch >nul 2>&1 && set LIB" | Where-Object { $_ -like 'LIB=*' }
if (-not $lib) { throw "$arch のライブラリーが見つかりません (Visual Studio のインストーラーで、C++ の x86/x64 ビルド ツールを入れてください)" }

$keep = @{}
foreach ($k in 'LIB', 'RUSTC', 'RUSTDOC', 'FFMPEG_DIR', 'PATH') { $keep[$k] = [Environment]::GetEnvironmentVariable($k) }
Push-Location (Join-Path $root 'legacy')
try {
    $env:LIB = $lib.Substring(4)
    $env:RUSTC = Join-Path $rust 'rustc.exe'
    $env:RUSTDOC = Join-Path $rust 'rustdoc.exe'
    $env:FFMPEG_DIR = $ffmpeg
    $cargo = Join-Path $rust 'cargo.exe'
    # exe の中に残るソースの場所を、置き換える (組んだ PC のユーザー名が入らないように)
    $crates = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $HOME '.cargo' }
    $paths = Join-Path $root 'legacy\target\paths.toml'
    New-Item -ItemType Directory -Force (Split-Path $paths) | Out-Null
    $map = "--remap-path-prefix=$crates=cargo", "--remap-path-prefix=$root=ltv" | ForEach-Object { ConvertTo-Json $_ }
    Set-Content $paths "[target.$target]`nrustflags = [$($map -join ', ')]"
    if ($Test) {
        $env:PATH = "$(Join-Path $ffmpeg 'bin');$env:PATH"
        & $cargo test --release @lock --config $paths -j $Jobs --target $target -p legacy-compat -p legacy-window -p legacy-paint -p eframe -p rfd -p cpal -p legacy-units-playback
        if ($LASTEXITCODE) { throw '試験が通りません' }
        # WMV・VC-1 の書き出し。Windows Media Player のエンコーダーを使う (--release では、本体の試験の一部が組めない)
        & $cargo test @lock --config $paths -j $Jobs --target $target -p legacy-units-media wmv
        if ($LASTEXITCODE) { throw 'WMV・VC-1 の試験が通りません' }
        return
    }
    & $cargo build --release @lock --config $paths -j $Jobs --target $target @which
    if ($LASTEXITCODE) { throw '組めません (依存のクレートを変えたときは、-Unlock を 1 回だけ付けてください)' }
    $out = Join-Path $root "legacy\target\$target\release"
    [string[]]$exe = $names | ForEach-Object { Join-Path $out $file[$_] }
    # 組んだ場所のままでも動くように、FFmpeg と画面のフォントを exe の隣に置く
    $parts = @(if ($uses) { Get-Item (Join-Path $ffmpeg 'bin\*.dll'), (Join-Path $ffmpeg 'bin\*.exe') })
    $parts | Copy-Item -Destination $out -Force
    if ($uses) {
        New-Item -ItemType Directory -Force (Join-Path $out 'fonts') | Out-Null
        Copy-Item (Join-Path $root 'assets\fonts\*') (Join-Path $out 'fonts') -Force
    }
    # 32 ビットの exe の形を、XP 以前の決まりに合わせる
    if (-not $XpX64) {
        & py -I (Join-Path $PSScriptRoot 'load_config.py') @exe
        if ($LASTEXITCODE) { throw 'exe の形を直せません (動かしたままなら、閉じてください)' }
    }
    [string[]]$files = @($exe) + @($parts | ForEach-Object { $_.FullName })
    [string[]]$os = if ($XpX64) { '--os', 'XPx64' } else { @() }
    & py -I (Join-Path $PSScriptRoot 'check_imports.py') @os @files
    if ($LASTEXITCODE) { throw '古い Windows で読み込めないものか、未確認のものがあります (上の一覧。ない関数は legacy/compat に代わりを足し、未確認のものは資料で確かめて api_since.txt に足してください)' }
    if ($Pack) {
        $dist = Join-Path $root $(if ($XpX64) { 'dist\legacy-x64' } else { 'dist\legacy' })
        # 前にまとめたもの (古い DLL や、そこで動かしてできたファイル) が混ざらないように、作り直す
        if (Test-Path $dist) { Remove-Item $dist -Recurse -Force }
        New-Item -ItemType Directory -Force (Join-Path $dist 'fonts') | Out-Null
        $exe | Copy-Item -Destination $dist -Force
        $parts | Copy-Item -Destination $dist -Force
        Copy-Item (Join-Path $root 'legacy\package-readme.txt') (Join-Path $dist 'README.txt') -Force
        # 画面のフォント (exe の隣の fonts から読む)
        Copy-Item (Join-Path $root 'assets\fonts\*') (Join-Path $dist 'fonts') -Force
        & py -I (Join-Path $PSScriptRoot 'licenses.py') (Join-Path $dist 'licenses') $target $ffmpeg
        if ($LASTEXITCODE) { throw 'ライセンスの文をまとめられません' }
        Write-Host "まとめました: $dist"
    }
} finally {
    Pop-Location
    # (もともとなかったものに $null を入れると、空のまま残る)
    foreach ($k in $keep.Keys) { if ($keep[$k]) { Set-Item "Env:$k" $keep[$k] } else { Remove-Item "Env:$k" -ErrorAction SilentlyContinue } }
}
