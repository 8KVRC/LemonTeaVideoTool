# NVIDIA 以外の GPU (Radeon など) で GPU の機能を確かめるための ZIP を作る。開発用の PC で実行する。
#   pwsh scripts/radeon_test/make_package.ps1 [-OutZip dist\xxx.zip] [-NoZip]
#
# 必要なもの:
#   - リリースビルド: cargo build --release --workspace --exclude lemonteavideo-mcp
#     と例: cargo build --release -p lemonteavideo-media --example decode_bench --example hw_check --example seek_check
#           cargo build --release -p lemonteavideo-render --example compose_bench
#   - deps/ffmpeg (FFmpeg の共有ビルド)、testmedia/ (scripts/gen_testmedia.ps1 で作った素材と compose_test.ltvproj)
#   - CUDA の DLL (exe が読み込むので Radeon の PC でも必要)、VC++ の DLL
#   - NVENC (4K の試験用の動画を作るのに使う)
#
# できるもの (ファイル名はすべて英数字):
#   LemonTeaVideo_GPU_Test\
#     run_test.bat  README_JA.txt
#     bin\       exe・DLL・ffmpeg.exe と計測用の小さな exe
#     media\     testmedia の素材を 12 秒に切ったもの、4K の試験用の動画、MPEG-2 の .ts、
#                compose_test.ltvproj と色拡張・HDR の版 (make_variants.py。どれも相対パスで開く)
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
$ff = Join-Path $ffdir 'ffmpeg.exe'
$env:PATH = "$ffdir;$env:PATH"
$tm = Join-Path $repo 'testmedia'
# CUDA の DLL は環境変数 CUDA_PATH の bin\x64 から (scripts/package.ps1 と同じ。版の決め打ちをしない)
if (-not $env:CUDA_PATH) { throw '環境変数 CUDA_PATH がありません (CUDA Toolkit を入れてください)' }
$cudaBin = Join-Path $env:CUDA_PATH 'bin\x64'
if (-not (Test-Path $cudaBin)) { $cudaBin = Join-Path $env:CUDA_PATH 'bin' }
$stage = Join-Path $repo 'target\radeon_test_pkg'
$pkg = Join-Path $stage 'LemonTeaVideo_GPU_Test'
$date = Get-Date -Format 'yyyyMMdd'
$commit = (& git -C $repo rev-parse --short HEAD).Trim()
if ($OutZip -eq '') { $OutZip = Join-Path $repo "dist\LemonTeaVideoTool-$date-$commit-gpu-test.zip" }

function Need([string]$p) { if (-not (Test-Path $p)) { throw "見つかりません: $p" } }
function FF([string[]]$a) {
    & $ff -hide_banner -loglevel error -y @a
    if ($LASTEXITCODE -ne 0) { throw "ffmpeg が失敗しました: $($a -join ' ')" }
}

# 作り直す (前の作りかけを消すのは target の中だけ)
if (Test-Path $pkg) { Remove-Item -Recurse -Force $pkg }
foreach ($d in @('bin', 'media', 'media\Proxies', 'tools')) { New-Item -ItemType Directory -Force (Join-Path $pkg $d) | Out-Null }
$bin = Join-Path $pkg 'bin'
$media = Join-Path $pkg 'media'

# --- bin -------------------------------------------------------------------
$exes = @('lemonteavideo.exe', 'lemonteavideo-cli.exe', 'lemonteavideo-fast.exe', 'lemonteavideo-convert.exe') | ForEach-Object { Join-Path $rel $_ }
$exes += @('decode_bench.exe', 'hw_check.exe', 'compose_bench.exe', 'seek_check.exe') | ForEach-Object { Join-Path $rel "examples\$_" }
foreach ($f in $exes) { Need $f; Copy-Item $f $bin }
Get-ChildItem $ffdir -Filter '*.dll' | Copy-Item -Destination $bin
foreach ($f in @('ffmpeg.exe', 'ffprobe.exe')) { Copy-Item (Join-Path $ffdir $f) $bin }
foreach ($pat in 'cudart64_*.dll', 'cublas64_*.dll', 'cublasLt64_*.dll') {
    $found = @(Get-ChildItem $cudaBin -Filter $pat)
    if ($found.Count -eq 0) { throw "見つかりません: $cudaBin\$pat" }
    $found | Copy-Item -Destination $bin
}
foreach ($f in @('vcruntime140.dll', 'vcruntime140_1.dll', 'msvcp140.dll')) { $p = Join-Path $env:WINDIR "System32\$f"; Need $p; Copy-Item $p $bin }
# 画面のフォント (Noto Sans CJK。exe と同じフォルダの fonts から読む)
$fonts = Join-Path $bin 'fonts'; New-Item -ItemType Directory -Force $fonts | Out-Null
$ttc = Join-Path $repo 'assets\fonts\NotoSansCJK-Regular.ttc'; Need $ttc; Copy-Item $ttc $fonts
Write-Host 'bin: できました'

# --- media -----------------------------------------------------------------
# 8K のカメラ 4 本とプロキシは 12 秒に切る (タイムラインの 0〜8 秒を書き出すのに足りる。マルチカメラのずれは最大 3.5 秒)
for ($i = 1; $i -le 4; $i++) {
    FF @('-i', (Join-Path $tm "cam$i.mov"), '-t', '12', '-map', '0', '-c', 'copy', (Join-Path $media "cam$i.mov"))
    FF @('-i', (Join-Path $tm "Proxies\cam$($i)_Proxy.mov"), '-t', '12', '-map', '0', '-c', 'copy', (Join-Path $media "Proxies\cam$($i)_Proxy.mov"))
}
foreach ($f in @('logo.png', 'alpha.mov', 'i444.mov')) { Need (Join-Path $tm $f); Copy-Item (Join-Path $tm $f) $media }
# デコードの速さを見るための 4K の動画 (HEVC 10 ビットと H.264)、6 秒
$src = Join-Path $tm 'cam1.mov'
FF @('-t', '6', '-i', $src, '-vf', 'scale=3840:2160', '-an', '-c:v', 'hevc_nvenc', '-profile:v', 'main10', '-pix_fmt', 'p010le', '-cq', '24', (Join-Path $media 'hevc10_4k.mov'))
FF @('-t', '6', '-i', $src, '-vf', 'scale=3840:2160', '-an', '-c:v', 'h264_nvenc', '-pix_fmt', 'yuv420p', '-cq', '24', (Join-Path $media 'h264_4k.mp4'))
# プロジェクト: 保存時の絶対パスを消して、プロジェクトのフォルダからの相対パスで素材を探させる
# (この PC で試しても元の testmedia を開かないように)
$projText = [IO.File]::ReadAllText((Join-Path $tm 'compose_test.ltvproj'), [Text.Encoding]::UTF8)
$prefix = ($tm.TrimEnd('\') + '\').Replace('\', '\\')
$projText = $projText.Replace('"path": "' + $prefix, '"path": "')
if ($projText.Contains($prefix)) { throw 'プロジェクトに testmedia の絶対パスが残っています' }
[IO.File]::WriteAllText((Join-Path $media 'compose_test.ltvproj'), $projText, (New-Object Text.UTF8Encoding($false)))
# 色拡張 (10-bit・色補正) と HDR (PQ・10-bit) の版
& py (Join-Path $PSScriptRoot 'make_variants.py') $media
if ($LASTEXITCODE -ne 0) { throw '色拡張・HDR のプロジェクトを作れません' }
foreach ($f in @('compose_test', 'compose_color', 'compose_hdr', 'layers4')) {
    & (Join-Path $rel 'lemonteavideo-cli.exe') validate (Join-Path $media "$f.ltvproj") | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "プロジェクトが読めません: $f.ltvproj" }
}
# compose_fx は LUT のパスが "__MEDIA__/…" (run_test.ps1 が置き換える) なので、置き換えた写しで確かめる
$fxText = [IO.File]::ReadAllText((Join-Path $media 'compose_fx.ltvproj'), [Text.Encoding]::UTF8)
$fxCheck = Join-Path $media 'compose_fx_check.ltvproj'
[IO.File]::WriteAllText($fxCheck, $fxText.Replace('__MEDIA__', $media.Replace('\', '/')), (New-Object Text.UTF8Encoding($false)))
& (Join-Path $rel 'lemonteavideo-cli.exe') validate $fxCheck | Out-Null
$fxOk = $LASTEXITCODE -eq 0
Remove-Item $fxCheck
if (-not $fxOk) { throw 'プロジェクトが読めません: compose_fx.ltvproj' }
# 地デジの録画に近い MPEG-2 の .ts (1080i 29.97・長い GOP・MP2、開始時刻 1000 秒)、10 秒。D3D12VA の MPEG-2 とシークの確かめ用
FF @('-t', '10', '-i', $src, '-vf', 'scale=1920:1080,fps=30000/1001,setfield=tff', '-c:v', 'mpeg2video', '-b:v', '15M', '-g', '15', '-bf', '2', '-flags', '+ilme+ildct', '-field_order', 'tt', '-c:a', 'mp2', '-b:a', '192k', '-ac', '2', '-output_ts_offset', '1000', '-f', 'mpegts', (Join-Path $media 'mpeg2_1080i.ts'))
Write-Host 'media: できました'

# --- tools・説明・ライセンス --------------------------------------------------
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

# --- ZIP -------------------------------------------------------------------
Add-Type -AssemblyName System.IO.Compression.FileSystem
if (Test-Path $OutZip) { throw "もうあります (上書きしません): $OutZip" }
New-Item -ItemType Directory -Force (Split-Path -Parent $OutZip) | Out-Null
[IO.Compression.ZipFile]::CreateFromDirectory($pkg, $OutZip, [IO.Compression.CompressionLevel]::Optimal, $true)
Write-Host ("ZIP: {0} ({1:N0} MB)" -f $OutZip, ((Get-Item $OutZip).Length / 1MB))
