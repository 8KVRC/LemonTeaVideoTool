# 配布物 (Windows 64 ビット) を作る。動作テスト版と、リリース (.github/workflows/release.yml) で共通に使う。
#
# 使い方:
#   cargo build --release --workspace --exclude lemonteavideo-mcp     # 先にリリースビルド
#   cargo build --release -p lemonteavideo-mcp                         # MCP サーバーも (どれかの exe が元のファイルより古いと止まる)
#   pwsh scripts/package.ps1                                           # 動作テスト版: dist/LemonTeaVideoTool-<日付>-<コミット>-win64.7z
#   pwsh scripts/package.ps1 -Kind release                             # リリース: dist/LemonTeaVideoTool-v<版>-win64.7z
#   pwsh scripts/package.ps1 -SourceRepo <公開用のリポジトリ>            # ソースの ZIP も作る (そのリポジトリの HEAD を git archive)
#   pwsh scripts/package.ps1 -NoCuda                                   # CUDA なしのビルド (--no-default-features など) を包む (名前は …-win64-nocuda)
#   pwsh scripts/package.ps1 -Format zip                               # 形式を選ぶ (7z・zip・both = 両方。決めなければ 7z)
#   pwsh scripts/package.ps1 -NoZip                                    # フォルダ (target/dist_stage/...) まで
#
# 7z は LZMA2 の圧縮レベル 9 (7-Zip か NanaZip の 7z.exe が要る)。ソースの ZIP はいつも zip。
#
# 入れるもの: 5 つの exe と MCP サーバー (lemonteavideo-mcp.exe。cargo build --release -p lemonteavideo-mcp)・ASIO のドライバーを動かすプログラム (asio フォルダ。GPLv3)・FFmpeg の DLL と ffmpeg.exe / ffprobe.exe (deps/ffmpeg)・CUDA の DLL (環境変数 CUDA_PATH の bin\x64)・
#   VC++ の DLL (System32)・画面のフォント (assets/fonts)・音声編集の GM の音色 (deps/gm。scripts/fetch_gm.ps1)・licenses (scripts/make_licenses.py)・はじめにお読みください.txt (scripts/dist/readme_ja.txt)
# 一緒に <ファイル>.sha256 (SHA-256) を作る。既にあるファイルは上書きしない。
param(
    [ValidateSet('test', 'release')]
    [string]$Kind = 'test',
    [string]$Version = '',
    [string]$TargetDir = '',
    [string]$OutDir = '',
    [string]$SourceRepo = '',
    [ValidateSet('', '7z', 'zip', 'both')]
    [string]$Format = '',
    [switch]$NoCuda,
    [switch]$NoZip
)
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
if (-not $TargetDir) { $TargetDir = Join-Path $repo 'target\release' }
if (-not $OutDir) { $OutDir = Join-Path $repo 'dist' }

if (-not $Format) { $Format = '7z' }
$formats = if ($Format -eq 'both') { 'zip', '7z' } else { , $Format }
# 7z.exe は PATH か、7-Zip の標準の場所から
$sevenZip = $null
if ($formats -contains '7z' -and -not $NoZip) {
    $sevenZip = (Get-Command 7z -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1).Source
    if (-not $sevenZip) { $sevenZip = Join-Path $env:ProgramFiles '7-Zip\7z.exe' }
    if (-not (Test-Path $sevenZip)) { throw '7z.exe が見つかりません (7-Zip か NanaZip を入れるか、-Format zip を指定してください)' }
}

function Need([string]$p) { if (-not (Test-Path $p)) { throw "見つかりません: $p" } }

# Cargo.toml の [workspace.package] の version
function Get-WorkspaceVersion {
    $inPkg = $false
    foreach ($line in Get-Content (Join-Path $repo 'Cargo.toml')) {
        if ($line -match '^\s*\[(.+)\]\s*$') { $inPkg = ($Matches[1] -eq 'workspace.package'); continue }
        if ($inPkg -and $line -match '^\s*version\s*=\s*"([^"]+)"') { return $Matches[1] }
    }
    throw 'Cargo.toml に [workspace.package] の version がありません'
}

$commit = (& git -C $repo rev-parse --short HEAD).Trim()
$date = Get-Date -Format 'yyyyMMdd'
if ($Kind -eq 'release') {
    if (-not $Version) { $Version = Get-WorkspaceVersion }
    $base = "LemonTeaVideoTool-v$Version"
    $title = $Version
    $projectNote = 'プロジェクトファイル (動画編集の .ltvproj は 1.0.0 から、音声編集の .ltvsong は 1.1.0 から) は、公開した版で保存したものを、この先のすべての版で読み込めます'
} else {
    $base = "LemonTeaVideoTool-$date-$commit"
    $title = "動作テスト版 $((Get-Date).ToString('yyyy-MM-dd')) / $commit"
    $projectNote = 'プロジェクトファイル (.ltvproj・.ltvsong) は、動作テスト版で保存したものを公開版で読めないことがあります'
}
# CUDA なしの版は名前で分かるようにする
$flavor = if ($NoCuda) { 'win64-nocuda' } else { 'win64' }
# 配布物の名前。あるファイルは上書きしない (包む前に確かめる)
$archives = @($formats | ForEach-Object { Join-Path $OutDir "$base-$flavor.$_" })
if (-not $NoZip) { foreach ($a in $archives) { if (Test-Path $a) { throw "もうあります (上書きしません): $a" } } }

$stage = Join-Path $repo "target\dist_stage\$base-$flavor"
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }  # target の中だけ
New-Item -ItemType Directory -Force $stage | Out-Null

# ---- exe
# 古い exe・CUDA の有無が違う exe を包まないように確かめる
function Test-Exe([string]$path) {
    # cargo が書く <名前>.d (元のファイルの一覧) と比べて、exe より新しい元のファイルがあれば作り直していない
    $dep = [IO.Path]::ChangeExtension($path, '.d')
    Need $dep
    $text = ([IO.File]::ReadAllText($dep) -split '\r?\n')[0]
    $list = $text.Substring($text.IndexOf('.exe: ') + 6) -replace '\\ ', "`0" -split ' ' | ForEach-Object { $_ -replace "`0", ' ' }
    $built = (Get-Item $path).LastWriteTimeUtc
    foreach ($f in $list) {
        if (-not $f) { continue }
        if (-not (Test-Path -LiteralPath $f)) { throw "$(Split-Path -Leaf $path) が古い: 元のファイル $f がもうありません。作り直してください (cargo build --release)" }
        if ((Get-Item -LiteralPath $f).LastWriteTimeUtc -gt $built) { throw "$(Split-Path -Leaf $path) が古い: $f の方が新しい。作り直してください (cargo build --release)" }
    }
    # CUDA 入りの exe は cublas64_*.dll を直接読み込む (ないと起動しない)
    $cuda = [Text.Encoding]::GetEncoding(28591).GetString([IO.File]::ReadAllBytes($path)) -match 'cublas64_\d+\.dll'
    if ($cuda -and $NoCuda) { throw "$(Split-Path -Leaf $path) は CUDA 入りのビルドです (-NoCuda を外すか、CUDA なしで作り直してください)" }
    if ($cuda) { $script:cudaExe++ }
}
$cudaExe = 0
foreach ($e in 'lemonteavideo.exe', 'lemonteavideo-cli.exe', 'lemonteavideo-fast.exe', 'lemonteavideo-convert.exe', 'lemonteavideo-daw.exe', 'lemonteavideo-mcp.exe') {
    $p = Join-Path $TargetDir $e; Need $p; Test-Exe $p; Copy-Item $p $stage
}
# ---- ASIO のドライバーを動かす、GPLv3 の別のプログラム (asio フォルダにまとめる。ASIO is a registered trademark of Steinberg Media Technologies GmbH.)
$asio = Join-Path $stage 'asio'
New-Item -ItemType Directory -Force $asio | Out-Null
$p = Join-Path $TargetDir 'lemonteavideo-for-asio.exe'; Need $p; Test-Exe $p; Copy-Item $p $asio
foreach ($f in @('LICENSE', 'LICENSE.txt'), @('sdk\LICENSE.txt', 'ASIO-SDK-LICENSE.txt'), @('logo\ASIO-compatible-logo-Steinberg-TM-BW.png', '')) {
    $p = Join-Path $repo "asio\$($f[0])"; Need $p; Copy-Item $p (Join-Path $asio $f[1])
}
# 対応するソース (GPLv3)。動作テスト版でも、どの版を渡しても、その版のものが一緒にあるように。これだけで組み立てられる形にする
Add-Type -AssemblyName System.IO.Compression, System.IO.Compression.FileSystem
$zip = [IO.Compression.ZipFile]::Open((Join-Path $asio 'source.zip'), [IO.Compression.ZipArchiveMode]::Create)
try {
    $list = @(& git -C $repo ls-files asio) + 'Cargo.lock' + 'rust-toolchain.toml' + 'assets/icon/lemontea.ico'
    if ($LASTEXITCODE -ne 0 -or $list.Count -lt 10) { throw 'asio フォルダのファイルの一覧を取れません' }
    foreach ($f in $list) {
        [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, (Join-Path $repo $f), "source/$f", [IO.Compression.CompressionLevel]::Optimal)
    }
    $w = New-Object IO.StreamWriter($zip.CreateEntry('source/Cargo.toml').Open(), (New-Object Text.UTF8Encoding($false)))
    $w.Write(@"
# lemonteavideo-for-asio.exe のソース (GPL-3.0-only。asio/README.md)。このフォルダで ``cargo build --release`` とすると作れます
[workspace]
resolver = "3"
members = ["asio"]

[workspace.package]
version = "$(Get-WorkspaceVersion)"
edition = "2024"
authors = ["LemonKaju"]
publish = false
"@.Replace("`r`n", "`n") + "`n")
    $w.Dispose()
} finally { $zip.Dispose() }
# ---- FFmpeg (DLL と ffmpeg.exe・ffprobe.exe。ffplay は入れない)
$ff = Join-Path $repo 'deps\ffmpeg\bin'
Need $ff
Get-ChildItem $ff -Filter '*.dll' | Copy-Item -Destination $stage
foreach ($f in 'ffmpeg.exe', 'ffprobe.exe') { $p = Join-Path $ff $f; Need $p; Copy-Item $p $stage }
if (-not $NoCuda -and $cudaExe -eq 0) { throw 'CUDA 入りの exe がありません (CUDA なしのビルドなら -NoCuda)' }
# ---- CUDA (文字起こしの CUDA 版。exe が直接読み込むので NVIDIA の GPU がない PC でも要る)
if (-not $NoCuda) {
    if (-not $env:CUDA_PATH) { throw '環境変数 CUDA_PATH がありません (CUDA なしのビルドなら -NoCuda)' }
    $cudaBin = Join-Path $env:CUDA_PATH 'bin\x64'
    if (-not (Test-Path $cudaBin)) { $cudaBin = Join-Path $env:CUDA_PATH 'bin' }
    foreach ($pat in 'cudart64_*.dll', 'cublas64_*.dll', 'cublasLt64_*.dll') {
        $found = @(Get-ChildItem $cudaBin -Filter $pat)
        if ($found.Count -eq 0) { throw "見つかりません: $cudaBin\$pat" }
        $found | Copy-Item -Destination $stage
    }
}
# ---- VC++ の実行時のライブラリ
foreach ($f in 'vcruntime140.dll', 'vcruntime140_1.dll', 'msvcp140.dll') {
    $p = Join-Path $env:WINDIR "System32\$f"; Need $p; Copy-Item $p $stage
}
# ---- 画面のフォント (exe と同じフォルダの fonts から読む)
New-Item -ItemType Directory -Force (Join-Path $stage 'fonts') | Out-Null
$ttc = Join-Path $repo 'assets\fonts\NotoSansCJK-Regular.ttc'; Need $ttc; Copy-Item $ttc (Join-Path $stage 'fonts')
# ---- 音声編集の GM の音色 (exe と同じフォルダの soundfonts から読む)
New-Item -ItemType Directory -Force (Join-Path $stage 'soundfonts') | Out-Null
$gm = Join-Path $repo 'deps\gm\MuseScore_General.sf3'
if (-not (Test-Path $gm)) { throw "見つかりません: $gm (先に pwsh scripts/fetch_gm.ps1)" }
Copy-Item $gm (Join-Path $stage 'soundfonts')
# ---- ライセンス
$py = Get-Command py -ErrorAction SilentlyContinue
$pyArgs = @('-I')
if (-not $py) { $py = Get-Command python -ErrorAction SilentlyContinue; $pyArgs = @() }
if (-not $py) { throw 'Python (py か python) が見つかりません' }
& $py.Source @pyArgs (Join-Path $repo 'scripts\make_licenses.py') (Join-Path $stage 'licenses') @(if ($NoCuda) { '--no-cuda' })
if ($LASTEXITCODE -ne 0) { throw 'licenses を作れません' }
# ---- はじめにお読みください.txt (UTF-8 の BOM 付き・CRLF。メモ帳で文字化けしないように)
$transcribeNote = if ($NoCuda) {
    '  - 自動文字起こしは、Vulkan の使える GPU では Vulkan、使えなければ CPU で動きます (Intel の UHD / HD Graphics だけの PC では CPU。この版には CUDA を入れていません)'
} else {
    "  - 自動文字起こしは、NVIDIA の対応する GPU では CUDA、ほかの GPU では Vulkan、どちらも使えなければ CPU で動きます (Intel の UHD / HD Graphics だけの PC では、CPU のほうが速いので CPU)`n" +
    '  - フォルダの中の CUDA の DLL (cudart64_*・cublas64_*・cublasLt64_*) は、NVIDIA の GPU がない PC でも消さないでください (起動に使います)'
}
$readme = [IO.File]::ReadAllText((Join-Path $PSScriptRoot 'dist\readme_ja.txt'), [Text.Encoding]::UTF8)
$readme = $readme.Replace('{TITLE}', $title).Replace('{PROJECT_NOTE}', $projectNote).Replace('{TRANSCRIBE_NOTE}', $transcribeNote).Replace('{CUDA_PART}', $(if ($NoCuda) { '' } else { 'NVIDIA CUDA と ' }))
if ($readme -match '\{[A-Z_]+\}') { throw "説明書のひな形に埋めていない所があります: $($Matches[0])" }
$readme = $readme.Replace("`r`n", "`n").Replace("`n", "`r`n")
[IO.File]::WriteAllText((Join-Path $stage 'はじめにお読みください.txt'), $readme, (New-Object Text.UTF8Encoding($true)))

# asio フォルダの説明
$source = 'https://github.com/8KVRC/LemonTeaVideoTool' + $(if ($Kind -eq 'release') { "/tree/v$Version/asio" } else { ' の asio フォルダ' })
$note = [IO.File]::ReadAllText((Join-Path $PSScriptRoot 'dist\asio_ja.txt'), [Text.Encoding]::UTF8).Replace('{SOURCE}', $source)
[IO.File]::WriteAllText((Join-Path $asio 'README.txt'), $note.Replace("`r`n", "`n").Replace("`n", "`r`n"), (New-Object Text.UTF8Encoding($true)))

$files = @(Get-ChildItem -Recurse -File $stage)
$size = ($files | Measure-Object Length -Sum).Sum
Write-Host ("フォルダ: {0} ({1} 個、{2:N0} MB)" -f $stage, $files.Count, ($size / 1MB))
if ($NoZip) { return }

function Write-Sha256([string]$path) {
    $h = (Get-FileHash -Algorithm SHA256 $path).Hash.ToLowerInvariant()
    # sha256sum と同じ形 (「ハッシュ *ファイル名」)
    [IO.File]::WriteAllText("$path.sha256", "$h *$(Split-Path -Leaf $path)`n", (New-Object Text.UTF8Encoding($false)))
    Write-Host "SHA-256: $h"
}

New-Item -ItemType Directory -Force $OutDir | Out-Null
foreach ($out in $archives) {
    if ($out.EndsWith('.7z')) {
        & $sevenZip a -t7z -m0=lzma2 -mx=9 -bso0 -bsp0 $out $stage
        if ($LASTEXITCODE -ne 0) { throw "7z を作れません (終了コード $LASTEXITCODE)" }
        & $sevenZip t -bso0 -bsp0 $out
        if ($LASTEXITCODE -ne 0) { throw "作った 7z が壊れています (終了コード $LASTEXITCODE)" }
    } else {
        Add-Type -AssemblyName System.IO.Compression.FileSystem
        [IO.Compression.ZipFile]::CreateFromDirectory($stage, $out, [IO.Compression.CompressionLevel]::Optimal, $true)
    }
    $len = (Get-Item $out).Length
    Write-Host ("配布物: {0} ({1:N0} MB)" -f $out, ($len / 1MB))
    if ($len -ge 2GB) { Write-Warning 'GitHub のリリースに添付できる大きさ (1 ファイル 2 GB 未満) を超えています' }
    Write-Sha256 $out
}

# ---- ソース (公開用のリポジトリの HEAD をそのまま)
if ($SourceRepo) {
    $src = Join-Path $OutDir "$base-src.zip"
    if (Test-Path $src) { throw "もうあります (上書きしません): $src" }
    & git -C $SourceRepo archive --format=zip "--prefix=$base-src/" -o $src HEAD
    if ($LASTEXITCODE -ne 0) { throw 'ソースの ZIP を作れません' }
    Write-Host ("ソース: {0} ({1:N1} MB)" -f $src, ((Get-Item $src).Length / 1MB))
    Write-Sha256 $src
}
