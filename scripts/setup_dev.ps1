# 開発の環境を確かめる (何も入れない・書き換えない。足りないものと入れ方を出すだけ)。
#
# 使い方:
#   pwsh scripts/setup_dev.ps1          # 最小のビルド (cargo build --workspace --no-default-features。文字起こしは CPU) に要るものを確かめる
#   pwsh scripts/setup_dev.ps1 -Full    # 配布と同じビルド (CUDA・Vulkan の文字起こし付き) に要るものも確かめる
#
# 足りないものがあれば終了コード 1。説明は docs/DEVELOPMENT.md
param([switch]$Full)
$ErrorActionPreference = 'Continue'
$repo = (Resolve-Path "$PSScriptRoot\..").Path
$script:missing = 0

function Report([string]$name, [bool]$ok, [string]$detail, [string]$hint, [bool]$required = $true) {
    if ($ok) {
        Write-Host ("[OK]   {0}: {1}" -f $name, $detail)
    } elseif ($required) {
        $script:missing++
        Write-Host ("[NG]   {0}: {1}" -f $name, $detail) -ForegroundColor Red
        if ($hint) { Write-Host ("       → {0}" -f $hint) }
    } else {
        Write-Host ("[--]   {0}: {1}" -f $name, $detail) -ForegroundColor Yellow
        if ($hint) { Write-Host ("       → {0}" -f $hint) }
    }
}

function Find-Exe([string]$name) {
    $c = Get-Command $name -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($c) { return $c.Source }
    return $null
}

Write-Host "LemonTea Video Tool の開発環境 ($(if ($Full) { '配布と同じビルド' } else { '最小のビルド' }))"
Write-Host "リポジトリ: $repo"
Write-Host ''

# ---- Rust
$cargo = Find-Exe 'cargo'
if (-not $cargo -and (Test-Path "$env:USERPROFILE\.cargo\bin\cargo.exe")) { $cargo = "$env:USERPROFILE\.cargo\bin\cargo.exe" }
if ($cargo) {
    Push-Location $repo
    $v = (& $cargo -V 2>&1 | Out-String).Trim()
    $tc = (& (Join-Path (Split-Path $cargo) 'rustup.exe') show active-toolchain 2>&1 | Out-String).Trim()
    Pop-Location
    Report 'Rust' ($LASTEXITCODE -eq 0) "$v / $tc" 'rustup を入れて、このフォルダで cargo -V を実行する (rust-toolchain.toml のツールチェーンが入る)'
} else {
    Report 'Rust' $false 'cargo が見つかりません' 'https://rustup.rs から rustup を入れる (MSVC 版)'
}

# ---- Visual Studio (C++ のデスクトップ開発)
$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
$vsPath = $null
if (Test-Path $vswhere) {
    $vsPath = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath 2>$null | Select-Object -First 1
}
$msvcVers = @()
if ($vsPath) { $msvcVers = @(Get-ChildItem "$vsPath\VC\Tools\MSVC" -Directory -ErrorAction SilentlyContinue | ForEach-Object Name) }
Report 'Visual Studio (C++)' ([bool]$vsPath) ($(if ($vsPath) { "$vsPath (MSVC: $($msvcVers -join ', '))" } else { '見つかりません' })) 'Visual Studio 2026 (Community 可) の「C++ によるデスクトップ開発」を入れる'

# ---- LLVM (bindgen の libclang)
$libclang = $null
if ($env:LIBCLANG_PATH -and (Test-Path (Join-Path $env:LIBCLANG_PATH 'libclang.dll'))) { $libclang = Join-Path $env:LIBCLANG_PATH 'libclang.dll' }
foreach ($p in @("$env:ProgramFiles\LLVM\bin\libclang.dll", 'C:\LLVM\bin\libclang.dll')) { if (-not $libclang -and (Test-Path $p)) { $libclang = $p } }
Report 'LLVM (libclang)' ([bool]$libclang) ($(if ($libclang) { $libclang } else { '見つかりません' })) 'LLVM を C:\Program Files\LLVM に入れる (ほかの場所なら環境変数 LIBCLANG_PATH にその bin を設定する)'

# ---- CMake・Ninja (whisper.cpp)
$cmake = Find-Exe 'cmake'
Report 'CMake' ([bool]$cmake) ($(if ($cmake) { ((& $cmake --version | Select-Object -First 1) + " ($cmake)") } else { '見つかりません' })) 'CMake を入れて PATH に入れる'
$ninja = Find-Exe 'ninja'
# VS の中の Ninja は、開発者用のプロンプトの外では PATH になく、CMake から見つからない (あれば PATH に足すよう案内する)
$ninjaHint = 'Ninja を入れて PATH に入れる (.cargo/config.toml の CMAKE_GENERATOR)'
$ninjaDetail = if ($ninja) { $ninja } else { '見つかりません' }
if (-not $ninja -and $vsPath) {
    $vsNinja = "$vsPath\Common7\IDE\CommonExtensions\Microsoft\CMake\Ninja\ninja.exe"
    if (Test-Path $vsNinja) {
        $ninjaDetail = "PATH にありません (Visual Studio の中にはあります: $vsNinja)"
        $ninjaHint = "PATH に $(Split-Path $vsNinja) を足すか、Ninja を別に入れて PATH に入れる (.cargo/config.toml の CMAKE_GENERATOR)"
    }
}
Report 'Ninja' ([bool]$ninja) $ninjaDetail $ninjaHint

# ---- FFmpeg (deps/ffmpeg)
$ffdir = Join-Path $repo 'deps\ffmpeg'
$ffexe = Join-Path $ffdir 'bin\ffmpeg.exe'
$ffok = (Test-Path (Join-Path $ffdir 'include\libavcodec')) -and (Test-Path $ffexe)
$ffver = if ($ffok) { (& $ffexe -hide_banner -version | Select-Object -First 1) } else { 'deps\ffmpeg がありません' }
Report 'FFmpeg (deps\ffmpeg)' $ffok $ffver 'pwsh scripts/fetch_ffmpeg.ps1 で展開する'

# ---- 音声編集の GM の音色 (なければ OS のもので鳴る。配布物には要る)
$gm = Join-Path $repo 'deps\gm\MuseScore_General.sf3'
$gmOk = Test-Path $gm
Report 'GM の音色 (deps\gm)' $gmOk ($(if ($gmOk) { $gm } else { 'ありません (OS に入っている音色で鳴る)' })) 'pwsh scripts/fetch_gm.ps1 で取る' $false

# ---- Python (ライセンスの一覧・配布物)
$py = Find-Exe 'py'
Report 'Python (py)' ([bool]$py) ($(if ($py) { (& $py -V 2>&1 | Out-String).Trim() } else { '見つかりません' })) 'Python 3 を入れる (scripts/make_licenses.py・配布物を作るときに使う)' $false

# ---- CUDA (文字起こしの CUDA 版)
$cudaPath = $env:CUDA_PATH
$nvcc = if ($cudaPath) { Join-Path $cudaPath 'bin\nvcc.exe' } else { $null }
$cudaOk = $nvcc -and (Test-Path $nvcc)
$cudaDetail = if ($cudaOk) { ((& $nvcc --version | Select-String 'release') -as [string]).Trim() + " ($cudaPath)" } else { '環境変数 CUDA_PATH の nvcc が見つかりません' }
Report 'CUDA Toolkit' $cudaOk $cudaDetail 'CUDA Toolkit 13 を入れる (使わないなら --no-default-features か --no-default-features --features vulkan で作る)' $Full

# CUDA のホストのコンパイラー (MSVC 14.44。%USERPROFILE%\.cargo\config.toml の [env])
$userCfg = Join-Path $env:USERPROFILE '.cargo\config.toml'
$hostCl = $null
if (Test-Path $userCfg) {
    $m = Select-String -Path $userCfg -Pattern '^\s*CMAKE_CUDA_HOST_COMPILER\s*=\s*"(.*)"' | Select-Object -First 1
    if ($m) { $hostCl = $m.Matches[0].Groups[1].Value -replace '\\\\', '\' }
}
$hostOk = $hostCl -and (Test-Path $hostCl)
$hostDetail = if ($hostOk) { $hostCl } elseif ($hostCl) { "指定はあるが見つかりません: $hostCl" } else { "$userCfg に CMAKE_CUDA_HOST_COMPILER がありません" }
Report 'CUDA のホストのコンパイラー' $hostOk $hostDetail 'docs/DEVELOPMENT.md の「CUDA のホストのコンパイラー」のとおり %USERPROFILE%\.cargo\config.toml に書く (MSVC v14.44 ビルド ツールが要る)' $Full

# ---- Vulkan SDK (文字起こしの Vulkan 版)
$vk = $env:VULKAN_SDK
$glslc = if ($vk) { Join-Path $vk 'Bin\glslc.exe' } else { $null }
$vkOk = $glslc -and (Test-Path $glslc)
Report 'Vulkan SDK' $vkOk ($(if ($vkOk) { $vk } else { '環境変数 VULKAN_SDK の glslc が見つかりません' })) 'Vulkan SDK を入れる (インストーラーが VULKAN_SDK を設定する。入れたら端末を開き直す)' $Full

# ---- 試験の素材 (なくてもよい。なければ一部の試験が飛ばされる)
$tm = Join-Path $repo 'testmedia'
$tmOk = Test-Path (Join-Path $tm 'cam1.mov')
Report '試験の素材 (testmedia)' $tmOk ($(if ($tmOk) { $tm } else { 'ありません (素材を使う試験は飛ばされる)' })) 'pwsh scripts/gen_testmedia.ps1 -Small で作れる' $false

Write-Host ''
if ($script:missing -gt 0) {
    Write-Host "足りないもの: $($script:missing) 個" -ForegroundColor Red
    exit 1
}
if ($Full) {
    Write-Host '揃っています。cargo build --release --workspace --exclude lemonteavideo-mcp で作れます'
} else {
    Write-Host '揃っています。cargo build --workspace --no-default-features で作れます (配布と同じビルドを確かめるなら -Full)'
}
