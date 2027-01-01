# NVIDIA 以外の GPU (Radeon・Intel の内蔵 GPU など) で GPU の機能を確かめるための 7z を作る。開発用の PC で実行する。
#   pwsh scripts/radeon_test/make_package.ps1 [-Out dist\xxx.7z] [-NoPack]
#   pwsh scripts/radeon_test/make_package.ps1 -Shaders      # シェーダーの準備と新しい機能の再生だけの、小さいもの (run_shader_check.bat)
#
# 必要なもの:
#   - リリースビルド: cargo build --release --workspace --exclude lemonteavideo-mcp
#     と例 (decode_bench・hw_check・seek_check・compose_bench・pipe_bench・latency_check): cargo build --release --workspace --exclude lemonteavideo-mcp --examples
#   - 合成と、読んだ絵の場所の試験のプログラム: cargo test --workspace --no-run (target\debug の lemonteavideo_render-*.exe と hw_paths-*.exe の
#     いちばん新しいもの。元のファイルより古ければ止まる)
#   - deps/ffmpeg (FFmpeg の共有ビルド)、deps/gm (音声編集の GM の音色)、testmedia/ (scripts/gen_testmedia.ps1 で作った素材と compose_test.ltvproj)
#   - CUDA の DLL (exe が読み込むので Radeon の PC でも必要)、VC++ の DLL
#   - NVENC (4K の試験用の動画を作るのに使う)、7-Zip か NanaZip の 7z.exe (LZMA2 の圧縮レベル 9)
#
# できるもの (ファイル名はすべて英数字):
#   LemonTeaVideo_GPU_Test\
#     run_test.bat  README_JA.txt
#     bin\       exe・DLL・ffmpeg.exe と計測用の小さな exe、合成の試験のプログラム (gpu_check.exe)、読んだ絵の場所の試験のプログラム (place_check.exe)
#     testmedia\ testmedia の素材を 12 秒に切ったもの、4K の試験用の動画、MPEG-2 の .ts、360 度の動画、
#                compose_test.ltvproj と色拡張・HDR・新しい機能の版 (make_variants.py)、100 トラックの曲 (make_song.py)。どれも相対パスで開く
#     tools\     run_test.ps1
#     licenses\  scripts/make_licenses.py で作る
param(
    [string]$Out = '',
    [switch]$NoPack,
    [switch]$Shaders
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
$pkg = Join-Path $stage $(if ($Shaders) { 'LemonTeaVideo_Shader_Test' } else { 'LemonTeaVideo_GPU_Test' })
$date = Get-Date -Format 'yyyyMMdd'
$commit = (& git -C $repo rev-parse --short HEAD).Trim()
if ($Out -eq '') { $Out = Join-Path $repo "dist\LemonTeaVideoTool-$date-$commit-$(if ($Shaders) { 'shader-check' } else { 'gpu-test' }).7z" }
$sevenZip = (Get-Command 7z -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1).Source
if (-not $sevenZip) { $sevenZip = Join-Path $env:ProgramFiles '7-Zip\7z.exe' }
if (-not $NoPack) {
    if (-not (Test-Path $sevenZip)) { throw '7z.exe が見つかりません (7-Zip か NanaZip を入れてください)' }
    if (Test-Path $Out) { throw "もうあります (上書きしません): $Out" }
}

function Need([string]$p) { if (-not (Test-Path $p)) { throw "見つかりません: $p" } }
function FF([string[]]$a) {
    & $ff -hide_banner -loglevel error -y @a
    if ($LASTEXITCODE -ne 0) { throw "ffmpeg が失敗しました: $($a -join ' ')" }
}

# 作り直す (前の作りかけを消すのは target の中だけ)
if (Test-Path $pkg) { Remove-Item -Recurse -Force $pkg }
foreach ($d in @('bin', 'testmedia', 'testmedia\Proxies', 'tools')) { New-Item -ItemType Directory -Force (Join-Path $pkg $d) | Out-Null }
$bin = Join-Path $pkg 'bin'
$media = Join-Path $pkg 'testmedia'

# --- bin -------------------------------------------------------------------
$exes = @('lemonteavideo.exe', 'lemonteavideo-cli.exe', 'examples\pipe_bench.exe') | ForEach-Object { Join-Path $rel $_ }
if (-not $Shaders) {
    $exes += @('lemonteavideo-fast.exe', 'lemonteavideo-convert.exe', 'lemonteavideo-daw.exe') | ForEach-Object { Join-Path $rel $_ }
    $exes += @('decode_bench.exe', 'hw_check.exe', 'compose_bench.exe', 'seek_check.exe', 'latency_check.exe') | ForEach-Object { Join-Path $rel "examples\$_" }
}
foreach ($f in $exes) { Need $f; Copy-Item $f $bin }
# 試験のプログラム。元のファイルより古ければ止まる
function Copy-Check([string]$crate, [string]$name, [string[]]$from, [string]$to) {
    $check = Get-ChildItem (Join-Path $repo "target\debug\build\$crate\*\out\$name-*.exe") -ErrorAction SilentlyContinue | Sort-Object LastWriteTimeUtc | Select-Object -Last 1
    if (-not $check) { throw "試験のプログラムがありません: $name (cargo test --workspace --no-run)" }
    $src = Get-ChildItem -Recurse -File ($from | ForEach-Object { Join-Path $repo "crates\$_" }) | Sort-Object LastWriteTimeUtc | Select-Object -Last 1
    if ($src.LastWriteTimeUtc -gt $check.LastWriteTimeUtc) { throw "試験のプログラムが古い: $name より $($src.FullName) の方が新しい (cargo test --workspace --no-run)" }
    Copy-Item $check.FullName (Join-Path $bin $to)
}
# 合成 (GPU と CPU の絵を、トランジション・文字の動き・エフェクト・VR などの全種で比べる)
Copy-Check 'lemonteavideo-render' 'lemonteavideo_render' @('lemonteavideo-render\src', 'lemonteavideo-core\src') 'gpu_check.exe'
# 読んだ絵が、伸びたりずれたりしないか
if (-not $Shaders) { Copy-Check 'lemonteavideo-media' 'hw_paths' @('lemonteavideo-media\src', 'lemonteavideo-media\tests\hw_paths.rs', 'lemonteavideo-core\src') 'place_check.exe' }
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
# 音声編集の GM の音色 (exe と同じフォルダの soundfonts から読む)
if (-not $Shaders) {
    $gm = Join-Path $bin 'soundfonts'; New-Item -ItemType Directory -Force $gm | Out-Null
    $sf = Join-Path $repo 'deps\gm\MuseScore_General.sf3'; Need $sf; Copy-Item $sf $gm
}
Write-Host 'bin: できました'

# --- media -----------------------------------------------------------------
# 8K のカメラ 4 本とプロキシは 12 秒に切る (タイムラインの 0〜8 秒を書き出すのに足りる。マルチカメラのずれは最大 3.5 秒)。
# シェーダーの確かめはプロキシだけで再生するので、元の素材は開けるだけの長さでよい
for ($i = 1; $i -le 4; $i++) {
    FF @('-i', (Join-Path $tm "cam$i.mov"), '-t', $(if ($Shaders) { '2' } else { '12' }), '-map', '0', '-c', 'copy', (Join-Path $media "cam$i.mov"))
    FF @('-i', (Join-Path $tm "Proxies\cam$($i)_Proxy.mov"), '-t', '12', '-map', '0', '-c', 'copy', (Join-Path $media "Proxies\cam$($i)_Proxy.mov"))
}
foreach ($f in @('logo.png', 'alpha.mov', 'i444.mov', 'master.wav')) { Need (Join-Path $tm $f); Copy-Item (Join-Path $tm $f) $media }
$src = Join-Path $tm 'cam1.mov'
if (-not $Shaders) {
# デコードの速さを見るための 4K の動画 (HEVC 10 ビットと H.264)、6 秒
FF @('-t', '6', '-i', $src, '-vf', 'scale=3840:2160', '-an', '-c:v', 'hevc_nvenc', '-profile:v', 'main10', '-pix_fmt', 'p010le', '-cq', '24', (Join-Path $media 'hevc10_4k.mov'))
FF @('-t', '6', '-i', $src, '-vf', 'scale=3840:2160', '-an', '-c:v', 'h264_nvenc', '-pix_fmt', 'yuv420p', '-cq', '24', (Join-Path $media 'h264_4k.mp4'))
# VP9 (Intel の内蔵 GPU は第 7 世代から GPU で読める) と AV1 (第 12 世代から。古い GPU では CPU で読む)、4 秒。360 度の VR の試験用の動画、6 秒
FF @('-t', '4', '-i', $src, '-vf', 'scale=3840:2160', '-an', '-c:v', 'libvpx-vp9', '-deadline', 'realtime', '-cpu-used', '8', '-row-mt', '1', '-tile-columns', '2', '-b:v', '20M', '-pix_fmt', 'yuv420p', (Join-Path $media 'vp9_4k.webm'))
FF @('-t', '4', '-i', $src, '-vf', 'scale=3840:2160', '-an', '-c:v', 'libsvtav1', '-preset', '10', '-crf', '32', '-pix_fmt', 'yuv420p', (Join-Path $media 'av1_4k.mp4'))
}
FF @('-t', '6', '-i', $src, '-vf', 'scale=3840:1920,fps=30', '-an', '-c:v', 'h264_nvenc', '-pix_fmt', 'yuv420p', '-cq', '22', (Join-Path $media 'vr360.mp4'))
# プロジェクト: 保存時の絶対パスを消して、プロジェクトのフォルダからの相対パスで素材を探させる
# (この PC で試しても元の testmedia を開かないように)
$projText = [IO.File]::ReadAllText((Join-Path $tm 'compose_test.ltvproj'), [Text.Encoding]::UTF8)
$prefix = ($tm.TrimEnd('\') + '\').Replace('\', '\\')
$projText = $projText.Replace('"path": "' + $prefix, '"path": "')
if ($projText.Contains($prefix)) { throw 'プロジェクトに testmedia の絶対パスが残っています' }
[IO.File]::WriteAllText((Join-Path $media 'compose_test.ltvproj'), $projText, (New-Object Text.UTF8Encoding($false)))
# 色拡張 (10-bit・色補正) と HDR (PQ・10-bit)、新しい機能 (トランジション・文字の動き・アニメーション・VR) の版と、100 トラックの曲
& py (Join-Path $PSScriptRoot 'make_variants.py') $media (Join-Path $rel 'lemonteavideo-cli.exe')
if ($LASTEXITCODE -ne 0) { throw '色拡張・HDR・新しい機能のプロジェクトを作れません' }
if (-not $Shaders) {
    & py (Join-Path $PSScriptRoot 'make_song.py') $media
    if ($LASTEXITCODE -ne 0) { throw '曲を作れません' }
}
foreach ($f in @('compose_test', 'compose_color', 'compose_hdr', 'layers4', 'compose_new', 'compose_vr')) {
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
if (-not $Shaders) { FF @('-t', '10', '-i', $src, '-vf', 'scale=1920:1080,fps=30000/1001,setfield=tff', '-c:v', 'mpeg2video', '-b:v', '15M', '-g', '15', '-bf', '2', '-flags', '+ilme+ildct', '-field_order', 'tt', '-c:a', 'mp2', '-b:a', '192k', '-ac', '2', '-output_ts_offset', '1000', '-f', 'mpegts', (Join-Path $media 'mpeg2_1080i.ts')) }
# DirectX 12 で読んで縮めた絵の要約 (どの会社の GPU でも同じになるはず。run_test.ps1 が比べる)
if (-not $Shaders) {
    $right = @()
    $so = Join-Path $stage 'd3d12_out.txt'
    $se = Join-Path $stage 'd3d12_err.txt'
    $env:LEMONTEAVIDEO_DECODE_PATH = 'd3d12va'
    # 名前だけのものは 960x540、「@」の付くものはその大きさ (何度も読む項目で使う)
    foreach ($f in 'cam1.mov', 'hevc10_4k.mov', 'h264_4k.mp4', 'vp9_4k.webm', 'av1_4k.mp4', 'cam1.mov@3840x2160', 'cam3.mov@3840x2160') {
        $name, $size = $f -split '@'
        $size = if ($size) { $size -replace 'x', ' ' } else { '960 540' }
        $p = Start-Process -FilePath (Join-Path $bin 'decode_bench.exe') -ArgumentList ('"' + (Join-Path $media $name) + "`" $size yuv 300") -NoNewWindow -PassThru -Wait -RedirectStandardOutput $so -RedirectStandardError $se
        $t = [IO.File]::ReadAllText($so, [Text.Encoding]::UTF8)
        if ($t -match '最後の経路 DirectX 12' -and $t -match '要約 ([0-9a-f]+)') { $right += "$f $($Matches[1])" } else { Write-Warning "$f は、この PC の DirectX 12 で読めないので、絵を比べません" }
    }
    Remove-Item env:LEMONTEAVIDEO_DECODE_PATH
    Remove-Item $so, $se
    [IO.File]::WriteAllLines((Join-Path $media 'd3d12.txt'), [string[]]$right)
    Write-Host "DirectX 12 の絵の要約: $($right.Count) 本"
}
Write-Host 'media: できました'

# --- tools・説明・ライセンス --------------------------------------------------
Copy-Item (Join-Path $PSScriptRoot 'run_test.ps1'), (Join-Path $PSScriptRoot 'shader_check.ps1') (Join-Path $pkg 'tools')
Copy-Item (Join-Path $PSScriptRoot $(if ($Shaders) { 'run_shader_check.bat' } else { 'run_test.bat' })) $pkg
$readme = [IO.File]::ReadAllText((Join-Path $PSScriptRoot $(if ($Shaders) { 'README_SHADERS_JA.txt' } else { 'README_JA.txt' })), [Text.Encoding]::UTF8)
$appVer = ((& (Join-Path $rel 'lemonteavideo-cli.exe') --version) -split ' ')[-1]
$readme = $readme.Replace('{VERSION}', "$appVer / $date (コミット $commit)").Replace("`r`n", "`n").Replace("`n", "`r`n")
[IO.File]::WriteAllText((Join-Path $pkg 'README_JA.txt'), $readme, (New-Object Text.UTF8Encoding($true)))
& py (Join-Path $repo 'scripts\make_licenses.py') (Join-Path $pkg 'licenses')
if ($LASTEXITCODE -ne 0) { throw 'licenses を作れません' }

# PowerShell 5.1 は BOM のない UTF-8 の .ps1 を正しく読めないので、BOM が付いているか確かめる
foreach ($f in Get-ChildItem (Join-Path $pkg 'tools') -Filter '*.ps1') {
    $head = [IO.File]::ReadAllBytes($f.FullName)[0..2]
    if (-not ($head[0] -eq 0xEF -and $head[1] -eq 0xBB -and $head[2] -eq 0xBF)) { throw "$($f.Name) に BOM がありません" }
}

$size = (Get-ChildItem -Recurse -File $pkg | Measure-Object Length -Sum).Sum
Write-Host ("フォルダ: {0} ({1:N0} MB)" -f $pkg, ($size / 1MB))
if ($NoPack) { return }

# --- 7z --------------------------------------------------------------------
New-Item -ItemType Directory -Force (Split-Path -Parent $Out) | Out-Null
& $sevenZip a -t7z -m0=lzma2 -mx=9 -bso0 -bsp0 $Out $pkg
if ($LASTEXITCODE -ne 0) { throw '7z を作れません' }
Write-Host ("7z: {0} ({1:N0} MB)" -f $Out, ((Get-Item $Out).Length / 1MB))
