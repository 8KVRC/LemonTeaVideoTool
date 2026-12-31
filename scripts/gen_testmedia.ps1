# 合成マルチカメラ素材の生成 (試験の素材 testmedia/)
# 共通の「マスター音声」を各カメラが異なる開始時刻で録ったものとして切り出し、
# テストパターン映像と組み合わせる。画面にはマスター時刻を表示するので、
# 同期が正しければ全カメラで同じ時刻表示が並ぶ。
#
# 使い方:
#   pwsh scripts/gen_testmedia.ps1                         # 8K (7680x4320)。GPU の H.265 があれば使う
#   pwsh scripts/gen_testmedia.ps1 -Small                  # 小さい素材 (1280x720)。CI や GPU のない PC 向け
#   pwsh scripts/gen_testmedia.ps1 -Encoder libkvazaar     # エンコーダーを決める (auto・hevc_nvenc・hevc_amf・hevc_qsv・libkvazaar・libx265)
#   pwsh scripts/gen_testmedia.ps1 -Ffmpeg C:\ffmpeg\bin\ffmpeg.exe -OutDir D:\tm
#
# 作るもの: cam1〜4.mov (H.265 + PCM)、master.wav、truth.json (各カメラの開始のずれ。同期の試験の答え)、
#   Proxies/cam1〜4_Proxy.mov (640x360 の H.265 + AAC)、alpha.mov (ProRes 4444。透明あり)、logo.png (透明あり)、
#   two_audio.mp4 (音声 2 本)、i444.mov (H.265 の 4:4:4。GPU のエンコーダーのときだけ。Kvazaar は 4:4:4 を作れない)
# 作らないもの: test.ltvproj・compose_test.ltvproj (動画編集で素材を読み込んで保存したもの)
#
# ffmpeg は既定で deps/ffmpeg (scripts/fetch_ffmpeg.ps1) のもの。GPL の x264 / x265 は入っていないので、
# CPU では Kvazaar (H.265) を使う (Kvazaar のない ffmpeg では x265)。8K を CPU で作ると長くかかるので、そのときは -Small を勧める。
# -Small の素材では、8K を前提にした一部の試験 (VRAM の見積もりなど) の確かめ方が変わる。
# Linux と macOS でも PowerShell (pwsh) で動く
param(
    [string]$Ffmpeg = '',
    [ValidateSet('auto', 'hevc_nvenc', 'hevc_amf', 'hevc_qsv', 'libkvazaar', 'libx265')]
    [string]$Encoder = 'auto',
    [switch]$Small,
    [int]$Width = 0,
    [int]$Height = 0,
    [int]$Fps = 60,
    [double]$Duration = 20,
    [string]$OutDir = "$PSScriptRoot/../testmedia"
)
$ErrorActionPreference = 'Stop'
$win = $IsWindows -ne $false # Windows PowerShell 5.1 には $IsWindows がない
if (-not $Ffmpeg) { $Ffmpeg = "$PSScriptRoot/../deps/ffmpeg/bin/ffmpeg$(if ($win) { '.exe' })" }
if (-not (Test-Path $Ffmpeg)) {
    $Ffmpeg = 'C:\ffmpeg\bin\ffmpeg.exe'
    if (-not (Test-Path $Ffmpeg)) { throw 'ffmpeg が見つかりません。scripts/fetch_ffmpeg.ps1 (Linux・macOS は setup_unix.sh) で deps/ffmpeg を入れるか、-Ffmpeg で指定してください' }
}
if ($Width -le 0) { $Width = if ($Small) { 1280 } else { 7680 } }
if ($Height -le 0) { $Height = if ($Small) { 720 } else { 4320 } }
New-Item -ItemType Directory -Force $OutDir | Out-Null
$OutDir = (Resolve-Path $OutDir).Path

# 同梱の ffmpeg (n9.1) の Kvazaar は AVX2 版の 4×4 の変換で落ちるので、その 4 つだけ C の版にする
# (lemonteavideo_media::ffmpeg_exe::KVAZAAR_SAFE_ENV と同じ)
foreach ($f in 'fast_forward_dst_4x4', 'dct_4x4', 'fast_inverse_dst_4x4', 'idct_4x4') {
    Set-Item -Path "Env:KVAZAAR_OVERRIDE_$f" -Value 'generic'
}

function Get-VideoArgs([string]$enc, [string]$pixFmt = 'yuv420p') {
    switch ($enc) {
        'hevc_nvenc' { return @('-c:v', 'hevc_nvenc', '-preset', 'p4', '-cq', '28', '-pix_fmt', $pixFmt) }
        'hevc_amf' { return @('-c:v', 'hevc_amf', '-quality', 'balanced', '-rc', 'cqp', '-qp_i', '28', '-qp_p', '28', '-pix_fmt', $pixFmt) }
        'hevc_qsv' { return @('-c:v', 'hevc_qsv', '-global_quality', '28', '-pix_fmt', $(if ($pixFmt -eq 'yuv420p') { 'nv12' } else { $pixFmt })) }
        'libkvazaar' { return @('-c:v', 'libkvazaar', '-kvazaar-params', 'preset=ultrafast,qp=28,gop=0', '-pix_fmt', $pixFmt) }
        'libx265' { return @('-c:v', 'libx265', '-preset', 'ultrafast', '-x265-params', 'log-level=error', '-qp', '28', '-pix_fmt', $pixFmt) }
    }
}

# 1 フレームだけ作ってみて、使えるエンコーダーを選ぶ
function Test-Encoder([string]$enc, [string]$pixFmt = 'yuv420p') {
    $tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("ltv-enc-" + [guid]::NewGuid().ToString('N') + '.mkv')
    $a = @('-hide_banner', '-loglevel', 'quiet', '-y', '-f', 'lavfi', '-i', 'testsrc2=s=640x360:r=30:d=0.1') + (Get-VideoArgs $enc $pixFmt) + @($tmp)
    & $Ffmpeg @a 2>$null
    $ok = ($LASTEXITCODE -eq 0) -and (Test-Path $tmp) -and ((Get-Item $tmp).Length -gt 0)
    Remove-Item $tmp -ErrorAction SilentlyContinue
    return $ok
}

if ($Encoder -eq 'auto') {
    $Encoder = 'libx265'
    foreach ($e in 'hevc_nvenc', 'hevc_amf', 'hevc_qsv', 'libkvazaar') {
        if (Test-Encoder $e) { $Encoder = $e; break }
    }
} elseif (-not (Test-Encoder $Encoder)) {
    throw "エンコーダー $Encoder を使えません"
}
Write-Host "エンコーダー: $Encoder / 大きさ: $($Width)x$($Height) / 出力: $OutDir"
$venc = Get-VideoArgs $Encoder

# カメラ k の開始オフセット(秒)。真値として sync テストで使う
$offsets = @(0.000, 1.234, 3.500, 0.517)
$colors = @('0x204060', '0x602040', '0x206040', '0x605020')

$master = Join-Path $OutDir 'master.wav'
& $Ffmpeg -hide_banner -loglevel error -y -f lavfi -i "anoisesrc=d=30:c=pink:r=48000:a=0.4:seed=42" `
    -af "volume='0.1+0.9*abs(sin(t*1.7)*sin(t*0.31+0.5))':eval=frame" -c:a pcm_s16le $master
if ($LASTEXITCODE -ne 0) { throw 'master.wav を作れません' }

# 文字を描けない ffmpeg (Homebrew のものなど) では、文字なしで作る (文字は、人が見て確かめるためのもの)
$canDraw = [bool]((& $Ffmpeg -hide_banner -filters 2>$null) -match ' drawtext ')
if (-not $canDraw) { Write-Warning 'この ffmpeg には drawtext がないので、映像に時刻の文字を入れません' }

$truth = [ordered]@{}
# filtergraph 内でドライブ文字のエスケープを避けるため、フォントを作業フォルダに置いて相対指定する
Copy-Item $(if ($win) { 'C:\Windows\Fonts\arial.ttf' } else { "$PSScriptRoot/../assets/fonts/NotoSansCJK-Regular.ttc" }) (Join-Path $OutDir 'font.ttf') -Force
$proxies = Join-Path $OutDir 'Proxies'
New-Item -ItemType Directory -Force $proxies | Out-Null
Push-Location $OutDir
try {
    for ($i = 0; $i -lt $offsets.Count; $i++) {
        $k = $i + 1
        $off = $offsets[$i]
        $out = Join-Path $OutDir ("cam{0}.mov" -f $k)
        $label = "CAM $k"
        $font = 'font.ttf'
        $fs = [int]($Height / 12)
        $vf = "drawtext=fontfile=$($font):text='$label':x=w/20:y=h/20:fontsize=$($fs):fontcolor=white:box=1:boxcolor=black@0.6," +
              "drawtext=fontfile=$($font):text='master %{pts\:hms\:$off}':x=w/20:y=h/20+$([int]($fs*1.3)):fontsize=$($fs):fontcolor=yellow:box=1:boxcolor=black@0.6," +
              "drawtext=fontfile=$($font):text='frame %{eif\:n+$([int][math]::Round($off*$Fps))\:d}':x=w/20:y=h/20+$([int]($fs*2.6)):fontsize=$($fs):fontcolor=cyan:box=1:boxcolor=black@0.6"
        if (-not $canDraw) { $vf = 'null' }
        $a = @('-hide_banner', '-loglevel', 'error', '-y',
            '-f', 'lavfi', '-i', "testsrc2=s=$($Width)x$($Height):r=$($Fps):d=$($Duration)",
            '-f', 'lavfi', '-i', "color=c=$($colors[$i]):s=$($Width)x$($Height):r=$($Fps):d=$($Duration)",
            '-ss', $off, '-t', $Duration, '-i', $master,
            '-f', 'lavfi', '-i', "anoisesrc=d=$($Duration):c=white:r=48000:a=0.03:seed=$($k*7)",
            '-filter_complex', "[0:v][1:v]blend=all_mode=average,$vf[v];[2:a][3:a]amix=inputs=2:normalize=0[a]",
            '-map', '[v]', '-map', '[a]') + $venc + @('-c:a', 'pcm_s16le', '-ac', '1', '-t', $Duration, $out)
        & $Ffmpeg @a
        if ($LASTEXITCODE -ne 0) { throw "$out を作れません" }
        $truth["cam$k"] = $off
        Write-Host "generated $out (offset $off s)"

        # プロキシ (動画編集が作るものと同じ名前・形式: 640x360 の H.265 + AAC)
        $px = Join-Path $proxies ("cam{0}_Proxy.mov" -f $k)
        $a = @('-hide_banner', '-loglevel', 'error', '-y', '-i', $out, '-vf', 'scale=640:360') + $venc + @('-c:a', 'aac', '-b:a', '128k', $px)
        & $Ffmpeg @a
        if ($LASTEXITCODE -ne 0) { throw "$px を作れません" }
        Write-Host "generated $px"
    }

    # 透明のある静止画と動画 (GPU の合成の試験)
    & $Ffmpeg -hide_banner -loglevel error -y -f lavfi -i "testsrc2=s=480x270:r=1:d=1,format=rgba,geq=r='r(X,Y)':g='g(X,Y)':b='b(X,Y)':a='if(lt(hypot(X-240,Y-135),120),255,0)'" `
        -frames:v 1 (Join-Path $OutDir 'logo.png')
    if ($LASTEXITCODE -ne 0) { throw 'logo.png を作れません' }
    & $Ffmpeg -hide_banner -loglevel error -y -f lavfi -i "testsrc2=s=640x360:r=30:d=2,format=yuva444p12le,geq=lum='lum(X,Y)':cb='cb(X,Y)':cr='cr(X,Y)':a='if(lt(X,320),4095,1024)'" `
        -c:v prores_ks -profile:v 4444 -pix_fmt yuva444p12le (Join-Path $OutDir 'alpha.mov')
    if ($LASTEXITCODE -ne 0) { throw 'alpha.mov を作れません' }

    # 音声が 2 本の素材 (高速編集の試験)
    $a = @('-hide_banner', '-loglevel', 'error', '-y', '-f', 'lavfi', '-i', 'testsrc2=s=1280x720:r=30:d=5',
        '-f', 'lavfi', '-i', 'sine=f=440:r=48000:d=5', '-f', 'lavfi', '-i', 'sine=f=660:r=48000:d=5',
        '-map', '0:v', '-map', '1:a', '-map', '2:a') + $venc + @('-c:a', 'aac', '-ac', '1', (Join-Path $OutDir 'two_audio.mp4'))
    & $Ffmpeg @a
    if ($LASTEXITCODE -ne 0) { throw 'two_audio.mp4 を作れません' }

    # 4:4:4 の H.265 (GPU のデコードの経路の試験)。Kvazaar は 4:4:4 を作れないので、GPU のエンコーダーのときだけ
    if ($Encoder -ne 'libkvazaar' -and (Test-Encoder $Encoder 'yuv444p')) {
        $a = @('-hide_banner', '-loglevel', 'error', '-y', '-f', 'lavfi', '-i', 'testsrc2=s=1920x1080:r=30:d=3') + (Get-VideoArgs $Encoder 'yuv444p') + @((Join-Path $OutDir 'i444.mov'))
        & $Ffmpeg @a
        if ($LASTEXITCODE -ne 0) { throw 'i444.mov を作れません' }
    } else {
        Write-Warning "i444.mov は作りません ($Encoder は 4:4:4 の H.265 を作れない)"
    }
} finally {
    Pop-Location
}
$truth | ConvertTo-Json | Set-Content (Join-Path $OutDir 'truth.json') -Encoding utf8
Write-Host "done: $OutDir"
