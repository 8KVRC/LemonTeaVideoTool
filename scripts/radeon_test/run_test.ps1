# LemonTea Video Tool の GPU の確かめ（Radeon・Intel の内蔵 GPU など NVIDIA 以外の GPU 向け）。run_test.bat から呼ぶ。
# Windows 標準の PowerShell 5.1 で動くように書く（PowerShell 7 の書き方は使わない）。
#
# 確かめること:
#   1. デコードの経路（CUDA・D3D12VA・Vulkan）が使えるか（試験用の小さな動画で）
#   2. 各経路のデコードの速さ（8K・4K 10 ビット・H.264・4:4:4、8K を 4 本同時）
#   3. 途中で失敗させたときに CPU に戻るか
#   4. GPU での合成（プレビューと書き出し）が動くか、CPU の合成と比べた速さ
#   5. 動画編集の画面: GPU と CPU の合成で同じ絵か、再生の速さ
#   6. (2026-12-16 に追加) 3 つの画面が起動するか・画面の描画のテクスチャの上限、MPEG-2 の .ts のデコードとシーク、
#      GPU と CPU の合成の一致を書き出したファイルで (通常・色拡張 10-bit・HDR PQ)、GPU のエンコーダーごとの書き出し
#      (AMF・QSV・NVENC の H.264 / HEVC / AV1 と HEVC 10-bit)、音声の出力 (WASAPI 共有・排他。無音)、再生中のシークの反応
#   デコードの行には、使った経路と GPU の名前を出す（GPU が 2 枚以上ある PC では、番号を選んでデコードする項もある）
#   7. (2026-12-18 に追加) GPU が 2 枚以上の PC: タイルの素材をタイルごとに GPU を変えて読む (LEMONTEAVIDEO_TILE_GPUS)。
#      NVIDIA の GPU が 2 枚以上なら、16K の書き出しを GPU ごとに帯を担当する形 (LEMONTEAVIDEO_EXPORT_GPUS) と 1 台で比べる
#   8. (2026-12-30 に追加) 合成の試験のプログラム (gpu_check.exe。トランジション・文字の動き・エフェクト・VR などの全種を GPU と CPU で比べる)、
#      新しい機能の版の書き出しと再生、VP9 と AV1 のデコード、書き出しの種類 (legacy・web・ProRes・FFV1・アルファマット・HTML)、変換、
#      音声編集と録音の画面・100 トラックの曲の重さ。コアが 1 種類だけの CPU では「CPU の使い分け」を飛ばす
#   9. (2027-01-01 に追加) 読んだ絵が伸びたりずれたりしないか (place_check.exe。読み方ごとに、CPU で読んだ絵と比べる)、
#      Vulkan での、GPU とメモリの間の写し方の比べ (読むときと、ProRes を作るとき)。できた動画の大きさ (MB) も書く
#   10. (2027-01-01 に追加) 操作してから画面に出るまでの遅れ (latency_check.exe。前の順と新しい順)
#
# 結果は RESULT.txt（と画像の RESULT_images.zip）にまとめる。
# この PC の設定は変えない: ソフトの設定・キャッシュは展開したフォルダの work の中に作る（APPDATA / LOCALAPPDATA / TEMP をこのスクリプトの中だけ差し替える）。

param(
    # GPU が 2 枚以上ある PC で、合成と画面の描画に使う GPU を名前の一部で選ぶ (例: run_test.bat -Gpu UHD)。省くと、アプリの普段の選び方
    [string]$Gpu = '',
    # シェーダーの準備の速さと、新しい機能の再生 (shader_check.ps1。run_shader_check.bat から)。ほかの項目はしない
    [switch]$Shaders,
    # -Shaders のとき: 合成の試験の全部を 1 つずつと、4K の書き出しも (10 分ほど増える)
    [switch]$All
)
$ErrorActionPreference = 'Continue'
[Console]::OutputEncoding = New-Object System.Text.UTF8Encoding($false)
$root = Split-Path -Parent $PSScriptRoot
$bin = Join-Path $root 'bin'
$media = Join-Path $root 'testmedia'
$work = Join-Path $root 'work'
$shots = Join-Path $work 'images'
# 足りないファイル (展開が途中で終わった・中身だけを写した) があれば、始める前に知らせる。exe は DLL がないと何も言わずに終わる
$need = @('bin\lemonteavideo.exe', 'bin\gpu_check.exe', 'bin\avcodec-*.dll', 'bin\cublasLt64_*.dll', 'bin\msvcp140.dll', 'testmedia\cam1.mov', 'testmedia\Proxies\cam1_Proxy.mov', 'testmedia\compose_new.ltvproj')
if (-not $Shaders) { $need += 'bin\place_check.exe' }
$missing = $need | Where-Object { -not (Test-Path (Join-Path $root $_)) }
if ($missing) {
    Write-Host ''
    Write-Host '足りないファイルがあるので、確かめを始められません:' -ForegroundColor Yellow
    $missing | ForEach-Object { Write-Host "  $_" }
    Write-Host '7z をもう一度、空のフォルダに展開してください (展開が終わるまで待ってから始めてください)。'
    exit 1
}
foreach ($d in @($work, $shots, "$work\appdata", "$work\localappdata", "$work\temp", "$work\out")) { New-Item -ItemType Directory -Force $d | Out-Null }
$env:APPDATA = "$work\appdata"
$env:LOCALAPPDATA = "$work\localappdata"
$temp = $env:TEMP
$env:TEMP = "$work\temp"
$env:TMP = "$work\temp"
$env:PATH = "$bin;$env:PATH"
$env:LTV_TEST_ROOT = $root  # gpu_check.exe が testmedia を探す所
# インターネットから落とした ZIP を展開すると exe に「ブロック」の印が付くことがあるので外す（このフォルダの中だけ）
Get-ChildItem -Recurse -File $root -ErrorAction SilentlyContinue | Unblock-File -ErrorAction SilentlyContinue
foreach ($k in @('LEMONTEAVIDEO_DECODE_PATH', 'LEMONTEAVIDEO_PACE', 'LEMONTEAVIDEO_VULKAN_IMPORT', 'LEMONTEAVIDEO_D3D12_READ', 'LEMONTEAVIDEO_DECODE_DEVICE', 'LEMONTEAVIDEO_HW_FAIL_AT', 'LEMONTEAVIDEO_GPU_FAIL_AT', 'LEMONTEAVIDEO_GPU_LOSE_AT', 'LEMONTEAVIDEO_HW_BLANK_AT', 'LEMONTEAVIDEO_FFMPEG', 'LEMONTEAVIDEO_MAX_TEXTURE', 'LEMONTEAVIDEO_WINDOW_SIZE', 'LEMONTEAVIDEO_CPU_POLICY', 'LEMONTEAVIDEO_PROXY_ENCODER', 'LEMONTEAVIDEO_PROXY_JOBS', 'WGPU_BACKEND', 'LEMONTEAVIDEO_TILE_GPUS', 'LEMONTEAVIDEO_EXPORT_GPUS', 'LEMONTEAVIDEO_TILE_ENCODE', 'LEMONTEAVIDEO_GPU_SHARE', 'LEMONTEAVIDEO_COMPOSE_GPU', 'LEMONTEAVIDEO_SCREEN_GPU', 'LTV_LANG', 'LTV_THEME', 'LTV_TEST_PLUGINS', 'LTV_TEST_OUTPUT', 'LTV_TEST_FILM')) { Remove-Item "env:$k" -ErrorAction SilentlyContinue }
if ($Gpu) { $env:LEMONTEAVIDEO_COMPOSE_GPU = $Gpu; $env:LEMONTEAVIDEO_SCREEN_GPU = $Gpu }

# Windows の表示の倍率 (100% = 96 dpi)。動画編集の画面のプレビューの大きさが変わるので、結果に書き、100% 相当でも見比べる
$uiScale = 100
try {
    $dpi = (Get-ItemProperty 'HKCU:\Control Panel\Desktop\WindowMetrics' -Name AppliedDPI -ErrorAction Stop).AppliedDPI
    if ($dpi -gt 0) { $uiScale = [int][Math]::Round($dpi * 100 / 96) }
} catch {}

$report = Join-Path $root $(if ($Shaders) { 'RESULT_shaders.txt' } else { 'RESULT.txt' })
$lines = New-Object System.Collections.Generic.List[string]
$utf8bom = New-Object System.Text.UTF8Encoding($true)
# 結果のファイルには、フォルダの場所 (ユーザー名が入る) と、音声の機器の名前 (付けた名前が入ることがある) を書かない。黒い画面にはそのまま出す
$hide = New-Object System.Collections.Generic.List[object]
function Hide([string]$from, [string]$to) {
    if (-not $from -or $from.Length -lt 4) { return }
    # Rust の書き方 (\\) と、/ で区切ったものも
    foreach ($f in @($from.Replace('\', '\\'), $from, $from.Replace('\', '/'))) { $hide.Add(@([regex]::Escape($f), $to.Replace('$', '$$'))) }
}
Hide $root '(展開したフォルダ)'
Hide $temp '(一時フォルダ)'
Hide $env:USERPROFILE '(ユーザーのフォルダ)'
try {
    $k = 0
    foreach ($d in @(Get-CimInstance Win32_PnPEntity -Filter "PNPClass='AudioEndpoint'" -ErrorAction Stop | ForEach-Object { $_.Name } | Sort-Object -Unique | Sort-Object Length -Descending)) { $k++; Hide $d "(音声の機器 $k)" }
} catch {}
function Log([string]$s) {
    $t = $s
    foreach ($h in $hide) { $t = [regex]::Replace($t, $h[0], $h[1], 'IgnoreCase') }
    $lines.Add($t)
    Write-Host $s
    [IO.File]::WriteAllLines($report, $lines, $utf8bom)
}
$started = Get-Date
$step = 0
$steps = @(Select-String -LiteralPath $(if ($Shaders) { Join-Path $PSScriptRoot 'shader_check.ps1' } else { $PSCommandPath }) -Pattern '^Section ').Count
function Section([string]$title) {
    $script:step++
    Log ''
    Log ("==== [{0}/{1}] {2}  ({3:HH:mm:ss})" -f $script:step, $steps, $title, (Get-Date))
}

# 外のプログラムを実行して、出力（標準出力と標準エラー）と時間を返す。$envs は一時的に設定する環境変数
function Run([string]$exe, [string[]]$argv, [hashtable]$envs = @{}, [int]$timeoutSec = 900) {
    $so = Join-Path $work 'stdout.txt'
    $se = Join-Path $work 'stderr.txt'
    foreach ($k in $envs.Keys) { Set-Item "env:$k" ([string]$envs[$k]) }
    $quoted = @()
    foreach ($a in $argv) { if ($a -match '[\s"]' -or $a -eq '') { $quoted += '"' + ($a -replace '"', '\"') + '"' } else { $quoted += $a } }
    $sw = [Diagnostics.Stopwatch]::StartNew()
    $timedOut = $false
    $code = $null
    try {
        if ($quoted.Count -gt 0) {
            $p = Start-Process -FilePath $exe -ArgumentList ($quoted -join ' ') -NoNewWindow -PassThru -RedirectStandardOutput $so -RedirectStandardError $se
        } else {
            $p = Start-Process -FilePath $exe -NoNewWindow -PassThru -RedirectStandardOutput $so -RedirectStandardError $se
        }
        $null = $p.Handle
        if (-not $p.WaitForExit($timeoutSec * 1000)) { $timedOut = $true; try { $p.Kill() } catch { $Error.RemoveAt(0) } }
        $p.WaitForExit()
        $code = $p.ExitCode
    } catch {
        $sw.Stop()
        foreach ($k in $envs.Keys) { Remove-Item "env:$k" -ErrorAction SilentlyContinue }
        return @{ Out = ''; Err = "起動できません: $_"; Code = -1; Secs = 0; TimedOut = $false }
    }
    $sw.Stop()
    foreach ($k in $envs.Keys) { Remove-Item "env:$k" -ErrorAction SilentlyContinue }
    $o = ''
    $e = ''
    if (Test-Path $so) { $o = [IO.File]::ReadAllText($so, [Text.Encoding]::UTF8) }
    if (Test-Path $se) { $e = [IO.File]::ReadAllText($se, [Text.Encoding]::UTF8) }
    return @{ Out = $o; Err = $e; Code = $code; Secs = $sw.Elapsed.TotalSeconds; TimedOut = $timedOut }
}

# 出力を行に分けて、進み具合の行（「映像 12/840 フレーム ...」）は最後の 1 行だけ残す
function CleanLines([string]$text) {
    $out = New-Object System.Collections.Generic.List[string]
    $lastProgress = @{}
    foreach ($l in ($text -split "`r`n|`r|`n")) {
        $t = $l.Trim()
        if ($t -eq '') { continue }
        if ($t -match '^(\S+) \d+/\d+ フレーム') { $lastProgress[$matches[1]] = $t; continue }
        $out.Add($t)
    }
    foreach ($k in $lastProgress.Keys) { $out.Add($lastProgress[$k]) }
    return $out
}

# 気になる所。その場に書いて、まとめにもう一度並べる (結果を読む人が見落とさないように)
$marks = New-Object System.Collections.Generic.List[string]
function Mark([string]$label, [string]$s) {
    Log "   ★ $s"
    $marks.Add(("[{0}] {1}: {2}" -f $script:step, $label, $s))
}
# できた動画 (VideoInfo の行) が、頼んだ大きさとフレームの数か。エラーを出さずに違う大きさで作るエンコーダーがある (Radeon RX 7000 の AV1 の 1080 など)
function CheckVideo([string]$label, [string]$info, [string]$size, [int]$frames = 0) {
    $m = [regex]::Match($info, 'width=(\d+) height=(\d+)')
    if (-not $m.Success) { Mark $label '動画ができていません'; return }
    $got = "$($m.Groups[1].Value)x$($m.Groups[2].Value)"
    if ($got -ne $size) { Mark $label "大きさが違います: $got ($size のはず)" }
    $n = [regex]::Match($info, 'nb_read_packets=(\d+)')
    if ($frames -gt 0 -and $n.Success -and [int]$n.Groups[1].Value -ne $frames) { Mark $label "フレームの数が違います: $($n.Groups[1].Value) ($frames のはず)" }
}

function LogRun([string]$label, $r, [string]$filter = '') {
    $status = if ($r.TimedOut) { '時間切れ' } elseif ($r.Code -eq 0) { 'OK' } else { "終了コード $($r.Code)" }
    Log ("-- {0}: {1}、{2:N1} 秒" -f $label, $status, $r.Secs)
    if ($status -ne 'OK') { $marks.Add(("[{0}] {1}: {2}" -f $script:step, $label, $status)) }
    # 画面の自己テストの記録: 「エラー Some(...)」「GPU の失敗 Some(...)」「設定の失敗 n 回、GPU のエラー … n 回」。音の途切れ
    $x = [regex]::Match("$($r.Out)`n$($r.Err)", 'エラー Some\(.*|GPU の失敗 Some\(.*|設定の失敗 [1-9]\d* 回.*|GPU のエラー \(失敗を含む\) [1-9]\d* 回|.*途切れ [1-9]\d*')
    if ($x.Success) { $marks.Add(("[{0}] {1}: {2}" -f $script:step, $label, $x.Value.Trim())) }
    # GPU のデコーダーが途中で失敗して、CPU で開き直したもの (最後まで読めるので、終了コードは 0)。わざと失敗させる項目は除く
    $x = [regex]::Match("$($r.Out)`n$($r.Err)", '.*でのデコードに失敗したので、CPU で開き直します.*')
    if ($x.Success -and "$($r.Out)$($r.Err)" -match 'は、このあと開く素材には使いません' -and $x.Value -notmatch '試験用の失敗') { $marks.Add(("[{0}] {1}: {2}" -f $script:step, $label, $x.Value.Trim())) }
    # GPU でするはずの合成が CPU になった・画面の中の変換や書き出しが失敗した (どれも、終了コードは 0)。わざと失敗させる項目は除く
    $x = [regex]::Matches("$($r.Out)`n$($r.Err)", '.*(?:から CPU \(GPU|GPU で合成できません|フレームは CPU|GPU が使えないので|autotest: 失敗|書き出せませんでした|GPU がないので).*') | Where-Object { $_.Value -notmatch '試験用の失敗' } | Select-Object -First 1
    if ($x) { $marks.Add(("[{0}] {1}: {2}" -f $script:step, $label, $x.Value.Trim())) }
    elseif ("$($r.Out)`n$($r.Err)" -match 'プレビューの合成: CPU|autotest: 合成 CPU' -and "$($r.Out)`n$($r.Err)" -notmatch '--cpu-compose') { $marks.Add(("[{0}] {1}: プレビューを GPU でなく CPU で合成しています" -f $script:step, $label)) }
    # パニックしたら、その続きの行 (エラーの中身。複数行) も絞らずに残す (最大 40 行)
    $tail = 0
    foreach ($l in (CleanLines ($r.Out + "`n" + $r.Err))) {
        if ($l -match 'panicked') { $tail = 40; Log "   $l"; continue }
        if ($tail -gt 0) { $tail--; Log "   | $l"; continue }
        # NVIDIA の GPU がない PC では、CUDA がないという ffmpeg のお知らせが何行も出る (それで正しい)
        if ($filter -ne '' -and $l -match '\[CUDA @|nvcuda') { continue }
        if ($filter -eq '' -or $l -match $filter) { Log "   $l" }
    }
}

$cli = Join-Path $bin 'lemonteavideo-cli.exe'
$editor = Join-Path $bin 'lemonteavideo.exe'
$decode = Join-Path $bin 'decode_bench.exe'
$check = Join-Path $bin 'hw_check.exe'
$cbench = Join-Path $bin 'compose_bench.exe'
$ffmpeg = Join-Path $bin 'ffmpeg.exe'
$proj = Join-Path $media 'compose_test.ltvproj'
$projColor = Join-Path $media 'compose_color.ltvproj'
$projHdr = Join-Path $media 'compose_hdr.ltvproj'
# 色補正 (色相環・トーンカーブ・3D LUT) とエフェクトの版。LUT のパス "__MEDIA__" を展開した場所に置き換えた写しを使う
$projFx = Join-Path $media 'compose_fx_run.ltvproj'
$fxText = [IO.File]::ReadAllText((Join-Path $media 'compose_fx.ltvproj'), [Text.Encoding]::UTF8)
[IO.File]::WriteAllText($projFx, $fxText.Replace('__MEDIA__', $media.Replace('\', '/')), (New-Object Text.UTF8Encoding($false)))
$fast = Join-Path $bin 'lemonteavideo-fast.exe'
$convert = Join-Path $bin 'lemonteavideo-convert.exe'
$daw = Join-Path $bin 'lemonteavideo-daw.exe'
$gpuCheck = Join-Path $bin 'gpu_check.exe'
$projNew = Join-Path $media 'compose_new.ltvproj'
$projVr = Join-Path $media 'compose_vr.ltvproj'
$song = Join-Path $media 'song_100.ltvsong'
$seek = Join-Path $bin 'seek_check.exe'
$place = Join-Path $bin 'place_check.exe'
$latency = Join-Path $bin 'latency_check.exe'
$ffprobe = Join-Path $bin 'ffprobe.exe'
if ($Shaders) { . (Join-Path $PSScriptRoot 'shader_check.ps1'); return }
# DirectX 12 で読んで縮めた絵は、どの会社の GPU でも 1 ビットも違わない (縮小は自前のシェーダー)。開発用の PC で読んだ絵の要約 (d3d12.txt) と比べる
$right = @{}
$rightFile = Join-Path $media 'd3d12.txt'
if (Test-Path $rightFile) { foreach ($l in [IO.File]::ReadAllLines($rightFile)) { $w = $l -split ' '; if ($w.Count -eq 2) { $right[$w[0]] = $w[1] } } }

# 2 つの動画を ffmpeg の PSNR で比べる (inf なら同じ。10-bit も)。フレーム数も
function CompareVideo([string]$a, [string]$b) {
    if (-not ((Test-Path $a) -and (Test-Path $b))) { return '動画ができませんでした' }
    $r = Run $ffmpeg @('-hide_banner', '-i', $a, '-i', $b, '-lavfi', '[0:v][1:v]psnr', '-f', 'null', '-')
    $m = [regex]::Match($r.Err, 'PSNR y:(\S+) u:(\S+) v:(\S+) average:(\S+) min:(\S+) max:(\S+)')
    $f = [regex]::Matches($r.Err, 'frame=\s*(\d+)')
    $frames = if ($f.Count -gt 0) { $f[$f.Count - 1].Groups[1].Value } else { '?' }
    if (-not $m.Success) { return "比べられません ($frames フレーム)" }
    return ("PSNR 平均 {0} dB (Y {1} / U {2} / V {3})、一番低いフレーム {4} dB、{5} フレーム (inf は同じ。今までの GPU では、いちばん低いフレームで 45〜57 dB。40 dB を下回るなら絵が違う)" -f $m.Groups[4].Value, $m.Groups[1].Value, $m.Groups[2].Value, $m.Groups[3].Value, $m.Groups[5].Value, $frames)
}
# 絵の違うフレーム (40 dB より下。今までの Radeon・Intel では、いちばん低いもので 46〜57 dB) があれば、その番号を書いて、一番違うフレームの両方の絵を画像に入れる (あとから原因を調べられるように)
function KeepBadFrame([string]$a, [string]$b, [string]$tag, [string]$cmp) {
    $m = [regex]::Match($cmp, '一番低いフレーム ([\d.]+|inf) dB')
    if (-not $m.Success) { Mark "GPU と CPU の絵の見比べ ($tag)" '比べられません'; return }
    if ($m.Groups[1].Value -eq 'inf' -or [double]::Parse($m.Groups[1].Value, [Globalization.CultureInfo]::InvariantCulture) -ge 40) { return }
    Mark "GPU と CPU の絵の見比べ ($tag)" "絵が違います (一番低いフレーム $($m.Groups[1].Value) dB)"
    # フレームごとの PSNR (ffmpeg の stats_file はパスの「:」を扱いにくいので、標準出力に書かせる)
    $r = Run $ffmpeg @('-hide_banner', '-v', 'error', '-i', $a, '-i', $b, '-lavfi', '[0:v][1:v]psnr=stats_file=-', '-f', 'null', '-')
    $worst = -1; $low = 1000.0; $list = @()
    foreach ($x in [regex]::Matches($r.Out, 'n:(\d+) .*?psnr_avg:([\d.]+)')) {
        $n = [int]$x.Groups[1].Value - 1
        $v = [double]::Parse($x.Groups[2].Value, [Globalization.CultureInfo]::InvariantCulture)
        if ($v -lt 40) { $list += ('{0} 番 ({1:N1} dB)' -f $n, $v) }
        if ($v -lt $low) { $low = $v; $worst = $n }
    }
    Log ("   絵の違うフレーム: {0}" -f (($list | Select-Object -First 12) -join '、'))
    if ($worst -lt 0) { return }
    foreach ($p in @(@{ F = $a; T = 'gpu' }, @{ F = $b; T = 'cpu' })) {
        $null = Run $ffmpeg @('-hide_banner', '-v', 'error', '-y', '-i', $p.F, '-vf', "select=eq(n\,$worst)", '-frames:v', '1', (Join-Path $shots ("match_{0}_{1:D3}_{2}.png" -f $tag, $worst, $p.T)))
    }
}
# 動画の形式 (コーデック・画素の形式・プロファイル)・フレーム数・ファイルの大きさ (画質の設定が、別のエンコーダーに替わっても引き継がれたかの目安)
function VideoInfo([string]$f) {
    if (-not (Test-Path $f)) { return '動画ができませんでした' }
    $p = Run $ffprobe @('-v', 'error', '-select_streams', 'v:0', '-count_packets', '-show_entries', 'stream=codec_name,profile,pix_fmt,width,height,nb_read_packets:stream_tags=encoder', '-of', 'compact=p=0:nk=0', $f)
    return (($p.Out.Trim() -replace '\|', ' ' -replace 'tag:encoder=Lavc[\d.]+ ', '使ったエンコーダー ') + (' {0:N2} MB' -f ((Get-Item -LiteralPath $f).Length / 1MB)))
}

$cards = try { @(Get-CimInstance Win32_VideoController | ForEach-Object { $_.Name }) -join ' / ' } catch { '' }

Log 'LemonTea Video Tool GPU の確かめの結果'
Log ("開始 {0:yyyy-MM-dd HH:mm:ss}  フォルダ {1}" -f $started, $root)
if ($Gpu) { Log "合成と画面の描画の GPU: 名前に「$Gpu」を含むもの (-Gpu)" }

# ---------------------------------------------------------------------------
Section 'この PC の情報'
try {
    $os = Get-CimInstance Win32_OperatingSystem
    Log ("Windows: {0} ({1})" -f $os.Caption, $os.Version)
    $cpu = Get-CimInstance Win32_Processor | Select-Object -First 1
    Log ("CPU: {0} ({1} コア / {2} スレッド)" -f $cpu.Name.Trim(), $cpu.NumberOfCores, $cpu.NumberOfLogicalProcessors)
    Log ("メモリ: {0:N0} GB" -f ((Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory / 1GB))
    Log ("画面の表示の倍率: {0}%" -f $uiScale)
    foreach ($g in (Get-CimInstance Win32_VideoController)) {
        $dd = ''
        if ($g.DriverDate) { $dd = $g.DriverDate.ToString('yyyy-MM-dd') }
        $res = ''
        if ($g.CurrentHorizontalResolution) { $res = (" / 画面 {0}x{1} {2} Hz" -f $g.CurrentHorizontalResolution, $g.CurrentVerticalResolution, $g.CurrentRefreshRate) }
        Log ("GPU: {0} / ドライバー {1} ({2}){3}" -f $g.Name, $g.DriverVersion, $dd, $res)
    }
} catch { Log "情報を読めません: $_" }

# ---------------------------------------------------------------------------
Section 'デコードの経路が使えるか (試験用の小さな動画で)'
$r = Run $check @()
LogRun '経路の確かめ' $r
# コアの種類が 1 つだけの CPU (全部のコアが「前面の計算の候補」) では、あとの「CPU の使い分け」は比べても同じなので飛ばす
$uniform = $false
$mc = [regex]::Match($r.Out, '物理コア (\d+)')
$mf = [regex]::Match($r.Out, '前面の計算の候補: \S+(?: コア)? (\d+) 個')
if ($mc.Success -and $mf.Success) { $uniform = $mc.Groups[1].Value -eq $mf.Groups[1].Value }

# ---------------------------------------------------------------------------
Section '画面が起動するか (動画編集・高速編集・変換・音声編集・録音。画面の描画の GPU とテクスチャの上限)'
# 画面の描画 (wgpu) は GPU の上限までテクスチャを使う。動画編集は起動時に「画面の描画: GPU の名前 (API)、テクスチャの上限 …」を出す
LogRun '動画編集 (起動時の選択画面)' (Run $editor @('--autotest', (Join-Path $shots 'launcher.png'), '--autotest-launcher') @{} 120) '画面の描画|autotest|失敗|panicked|error'
LogRun '高速編集 (4K HEVC 10 ビットを開いて、無劣化の切り出しまで)' (Run $fast @((Join-Path $media 'hevc10_4k.mov'), '--autotest', (Join-Path $shots 'fast.png')) @{} 180) '画面の描画|起動から|読み込みの大きさ|書き出し |失敗|panicked|error'
LogRun '変換 (8K の素材を開くだけ。変換はしない)' (Run $convert @((Join-Path $media 'cam1.mov'), '--autotest', (Join-Path $shots 'convert.png')) @{} 120) '画面の描画|autotest|失敗|panicked|error'
# 音声編集は、曲を作る・描く・ミックスする画面を順に開く (音は出さない)。録音は画面を開くだけ (マイクの音の大きさを見るために数秒だけマイクを開く。録音はしない)
# スライサーは、8K の動画を音で切り分けて、音符に合わせて映像も出す (映像はこの PC の GPU で読む)
$r = Run $daw @('--autotest', (Join-Path $shots 'daw.png')) @{ LTV_TEST_FILM = (Join-Path $media 'cam1.mov'); LEMONTEAVIDEO_DEBUG_PREVIEW = '1' } 300
LogRun '音声編集 (画面を順に開く。8K の動画をスライサーで鳴らす)' $r '画面の描画|autotest: .*(秒|失敗|エラー)|スライス |途切れ|進まなくなった|失敗|panicked|error'
$x = [regex]::Matches($r.Out, 'スライサーの映像: \d+ を (\d+) ms \((.*)\)')
if ($x.Count -gt 0) {
    $ms = @($x | ForEach-Object { [int]$_.Groups[1].Value } | Sort-Object)
    Log ("   スライサーの映像: {0} 回読んで、1 回に {1} ms (真ん中)・{2} ms (最大)。読み方 {3}" -f $ms.Count, $ms[[Math]::Floor($ms.Count / 2)], $ms[-1], (($x | ForEach-Object { $_.Groups[2].Value } | Sort-Object -Unique) -join '、'))
} else { Mark '音声編集' 'スライサーの映像を読んでいません' }
LogRun '録音 (画面だけ)' (Run $daw @('--record', '--autotest', (Join-Path $shots 'record.png')) @{} 120) '画面の描画|失敗|panicked|error'
foreach ($f in @('launcher.png', 'fast.png', 'convert.png', 'daw.png', 'daw_slicer.png', 'daw_film.png', 'record.png')) {
    if (-not (Test-Path (Join-Path $shots $f))) { Mark '画面の画像' "できていません: $f" }
}

# ---------------------------------------------------------------------------
Section 'デコードの速さ (経路ごと)'
$clips = @(
    @{ Name = '8K HEVC 4:2:0 8 ビット'; File = 'cam1.mov'; W = 960; H = 540 },
    @{ Name = '4K HEVC 4:2:0 10 ビット'; File = 'hevc10_4k.mov'; W = 960; H = 540 },
    @{ Name = '4K H.264 4:2:0'; File = 'h264_4k.mp4'; W = 960; H = 540 },
    @{ Name = '4K VP9'; File = 'vp9_4k.webm'; W = 960; H = 540 },
    @{ Name = '4K AV1 (第 11 世代までの Intel・RX 5000 までの Radeon は CPU で読むはず)'; File = 'av1_4k.mp4'; W = 960; H = 540 },
    @{ Name = '1080 HEVC 4:4:4 (D3D12VA・Vulkan では CPU で読むはず)'; File = 'i444.mov'; W = 960; H = 540 }
)
# この PC では、その経路で 1 枚も読めないもの (下の 4 本同時のときに、失敗と数えない)
$never = @{}
foreach ($c in $clips) {
    foreach ($path in @('cuda', 'd3d12va', 'vulkan', 'cpu')) {
        $r = Run $decode @((Join-Path $media $c.File), "$($c.W)", "$($c.H)", 'yuv', '300') @{ LEMONTEAVIDEO_DECODE_PATH = $path }
        $name = "{0} → {1}x{2} / 設定 {3}" -f $c.Name, $c.W, $c.H, $path
        LogRun $name $r '経路|fps|飛び|失敗|panicked|error'
        if ($r.Out -match '最後の経路 CPU / GPU で処理 0 枚') { $never["$($c.File) $path"] = $true }
        if ($path -eq 'd3d12va' -and $right[$c.File] -and $r.Out -match '最後の経路 DirectX 12') {
            if ($r.Out -match "要約 $($right[$c.File])") { Log '   絵: 開発用の PC と 1 ビットも違わない' } else { Mark $name '絵が、開発用の PC で読んだものと違います' }
        }
    }
}
# 8K を 4 本同時に（マルチカメラの再生に近い）
foreach ($path in @('cuda', 'd3d12va', 'vulkan', 'cpu')) {
    Set-Item env:LEMONTEAVIDEO_DECODE_PATH $path
    $sw = [Diagnostics.Stopwatch]::StartNew()
    $ps = @()
    for ($i = 1; $i -le 4; $i++) {
        $o = Join-Path $work "par$i.txt"
        $ps += Start-Process -FilePath $decode -ArgumentList ('"' + (Join-Path $media "cam$i.mov") + '" 960 540 yuv 300') -NoNewWindow -PassThru -RedirectStandardOutput $o -RedirectStandardError (Join-Path $work "par$i.err.txt")
    }
    # 終了コードを、あとで読めるように
    foreach ($p in $ps) { $null = $p.Handle }
    foreach ($p in $ps) { $p.WaitForExit(900000) | Out-Null }
    $sw.Stop()
    Remove-Item env:LEMONTEAVIDEO_DECODE_PATH -ErrorAction SilentlyContinue
    $fps = @()
    for ($i = 1; $i -le 4; $i++) {
        $t = [IO.File]::ReadAllText((Join-Path $work "par$i.txt"), [Text.Encoding]::UTF8)
        $m = [regex]::Match($t, '([\d.]+) fps')
        $k = [regex]::Match($t, '最後の経路 (.+?) / GPU')
        $fps += ("{0} fps ({1})" -f $m.Groups[1].Value, $k.Groups[1].Value)
        $e = [IO.File]::ReadAllText((Join-Path $work "par$i.err.txt"), [Text.Encoding]::UTF8)
        $name = "8K を 4 本同時に / 設定 $path / $i 本目"
        if ($ps[$i - 1].ExitCode -ne 0 -or -not $k.Success) { Mark $name "読めませんでした (終了コード $($ps[$i - 1].ExitCode))" }
        elseif ("$t$e" -match 'でのデコードに失敗したので、CPU で開き直します' -and -not $never["cam1.mov $path"]) { Mark $name 'GPU のデコーダーが途中で失敗して、CPU で開き直しました' }
    }
    Log ("-- 8K を 4 本同時に 960x540 / 設定 {0}: {1:N1} 秒 / 1 本ずつ {2}" -f $path, $sw.Elapsed.TotalSeconds, ($fps -join '、'))
}

# ---------------------------------------------------------------------------
Section '読んだ絵が、伸びたりずれたりしないか (読み方ごとに、CPU で読んだ絵と比べる。H.264・H.265・VP9・AV1)'
# 開発で使っている試験のプログラム。右下へなだらかに明るくなる絵を、いろいろな大きさで読む: 場所が少しでもずれると、明るさが違ってくる。
# NVIDIA の GPU では、Vulkan で読むと、大きさによって絵が 0.7 % ほど伸びて端が切れていた (1.1.1 で直した)。GPU の会社で絵の置き方が違うので、ほかの GPU でも見る
# 1 つずつ読む (Intel の UHD 630 は、DirectX 12 で同時に読むと、GPU ごと使えなくなったことがある)。形式ごとに別のプログラムとして動かす: ドライバーの中で落ちても、残りは分かる
# 幅か高さが奇数のもの (画面の録画など) は、GPU を使わずに CPU で読む (「は読めない」と出て正しい。落ちないことを見る)
$out = ''
$tests = [ordered]@{ 'H.264' = 'h264_keeps'; 'H.265' = 'h265_keeps'; 'VP9' = 'vp9_keeps'; 'AV1' = 'av1_keeps'; '幅か高さが奇数 (VP9・AV1)' = 'odd_sizes' }
foreach ($f in $tests.Keys) {
    $r = Run $place @($tests[$f], '--test-threads', '1', '--nocapture') @{ LEMONTEAVIDEO_FFMPEG = $ffmpeg } 120
    LogRun $f $r '^test .*FAILED|panicked|試験を飛ばす|でのデコードに失敗した'
    # 要るものが見つからないと、試験は何もせずに「ok」で終わる
    if ("$($r.Out)$($r.Err)" -match '試験を飛ばす' -or $r.Out -notmatch 'test result: (?:ok\. 1|FAILED\. 0) passed') { Mark "絵の場所の試験 ($f)" '最後まで試していません' }
    $out += "$($r.Out)`n"
}
$x = [regex]::Matches($out, '(\S+) (\d+x\d+) → (\d+x\d+) (CUDA|DirectX 12|Vulkan): (?:最大 (\d+) 平均 ([\d.]+)|GPU で読めない)')
foreach ($k in 'CUDA', 'DirectX 12', 'Vulkan') {
    $tried = @($x | Where-Object { $_.Groups[4].Value -eq $k })
    $m = @($tried | Where-Object { $_.Groups[5].Success })
    if ($m.Count -eq 0) { Log "   ${k}: この PC では、どれも読めない"; continue }
    # 形式ごとに、読めた数。その形式を GPU が読めないのはふつう。大きさによって読めないのは、おかしい
    $of = @(foreach ($g in ($tried | Group-Object { $_.Groups[1].Value } | Sort-Object Name)) {
        $n = @($g.Group | Where-Object { $_.Groups[5].Success }).Count
        if ($n -gt 0 -and $n -lt $g.Count) {
            $first = @($g.Group | Where-Object { -not $_.Groups[5].Success })[0]
            Mark "絵の場所の試験 ($k)" "$($g.Name) を、途中から GPU で読めなくなりました (はじめは $($first.Groups[2].Value) → $($first.Groups[3].Value)。$($g.Count) 通りのうち $n 通りだけ読めた)"
        }
        if ($n -eq 0) { "$($g.Name) は読めない" } else { "$($g.Name) $n 通り" }
    }) -join '、'
    $same = ($m | Where-Object { $_.Groups[2].Value -eq $_.Groups[3].Value } | ForEach-Object { [int]$_.Groups[5].Value } | Measure-Object -Maximum).Maximum
    $worst = ($m | ForEach-Object { [int]$_.Groups[5].Value } | Measure-Object -Maximum).Maximum
    $mean = ($m | ForEach-Object { [double]::Parse($_.Groups[6].Value, [Globalization.CultureInfo]::InvariantCulture) } | Measure-Object -Maximum).Maximum
    Log ("   {0} ({1}): {2}。0〜255 の差は、同じ大きさで 最大 {3} (0 のはず)、縮めたものも入れて 最大 {4}・平均の最大 {5:N3} (4 と 0.6 まで)" -f $k, [regex]::Match($out, "$k の GPU: (.+)").Groups[1].Value.Trim(), $of, $same, $worst, $mean)
}

# ---------------------------------------------------------------------------
Section 'Vulkan での、GPU からメモリへの写し方を比べる (読むとき)'
# FFmpeg の PR 24816: Windows の Radeon では、host import (メモリを GPU から直に見えるようにする。NVIDIA 以外の GPU では、FFmpeg のはじめのやり方) が遅いという
# 報告。大きな絵では逆だという測定もある。送る方は、書き出しの種類のあとで。交互に 2 回ずつ。Vulkan で読めない PC では、CPU で読んだ速さになる (括弧の中に出る)
$vkGpu = ''  # Vulkan で使う GPU (ffmpeg も同じ 0 番の GPU を使う)
foreach ($size in @(@(960, 540), @(3840, 2160), @(7680, 4320))) {
    $got = @{ '1' = @(); '0' = @() }
    foreach ($way in @('1', '0', '1', '0')) {
        $r = Run $decode @((Join-Path $media 'cam1.mov'), "$($size[0])", "$($size[1])", 'yuv', '150') @{ LEMONTEAVIDEO_DECODE_PATH = 'vulkan'; LEMONTEAVIDEO_VULKAN_IMPORT = $way; LEMONTEAVIDEO_BENCH_NOHASH = '1' }
        $m = [regex]::Match($r.Out, '([\d.]+) fps')
        $k = [regex]::Match($r.Out, '最後の経路 (.+?) / GPU')
        $got[$way] += ("{0} fps ({1})" -f $m.Groups[1].Value, $k.Groups[1].Value)
        if ($k.Groups[1].Value -match '^Vulkan \((.+)\)$') { $vkGpu = $matches[1] }
    }
    Log ("-- 8K → {0}x{1}: host import {2} / 写しを挟む {3}" -f $size[0], $size[1], ($got['1'] -join '、'), ($got['0'] -join '、'))
}

# ---------------------------------------------------------------------------
Section 'DirectX 12 で同じ動画を何度も読む (絵がたまに壊れないか。3 分まで)'
# 1.0.0 は縮小をドライバーに任せていて、RX 7900 XTX では、縮めた絵がごくまれに (数百枚に 1 枚) 帯の形に壊れた。今の読み方 (自前の縮小) で壊れないかを、
# そのときと同じ形 (8K を 2 本同時に 4K へ) で何度も読んで確かめる。4 回に 1 回は前の読み方で: 前の読み方だけが壊れれば、直っている証拠になる。
# どちらも壊れなければ、この日は起きなかっただけかもしれない
$pair = @('cam1.mov', 'cam3.mov')
$seen = @{ new = @{}; old = @{} }
$runs = @{ new = 0; old = 0 }
$noOld = $false
$fails = 0
$sw = [Diagnostics.Stopwatch]::StartNew()
for ($i = 1; $i -le 40 -and $sw.Elapsed.TotalSeconds -lt 180; $i++) {
    $way = if ($i % 4 -eq 0 -and -not $noOld) { 'old' } else { 'new' }
    $e = @{ LEMONTEAVIDEO_DECODE_PATH = 'd3d12va'; LEMONTEAVIDEO_BENCH_FILES = (($pair | ForEach-Object { Join-Path $media $_ }) -join ';') }
    if ($way -eq 'old') { $e['LEMONTEAVIDEO_D3D12_READ'] = 'ffmpeg' }
    $r = Run $decode @((Join-Path $media 'cam1.mov'), '3840', '2160', 'yuv', '300', '2') $e 180
    $found = [regex]::Matches($r.Out, '\d+: (\d+) frames .*経路 DirectX 12 .*要約 ([0-9a-f]{16}) (\S+)')
    if ($r.Code -ne 0 -or $found.Count -ne $pair.Count) {
        if ($way -eq 'old') { $noOld = $true; Log '   前の読み方では読めないので、今の読み方だけで続けます'; continue }
        LogRun "DirectX 12 で 2 本同時に ($i 回目)" $r '経路|frames|失敗|panicked|error'
        # たまに失敗するだけのこともあるので (アプリは CPU に切り替えて続ける)、3 回までは続ける
        $fails++
        if ($fails -lt 3) { continue }
        if ($runs.new -eq 0) { Log '   この GPU では、DirectX 12 で読めないので飛ばします' }
        break
    }
    $runs[$way]++
    foreach ($m in $found) { $k = "$($m.Groups[3].Value) $($m.Groups[2].Value)"; $seen[$way][$k] = 1 + $seen[$way][$k] }
}
if ($fails -gt 0 -and $fails -lt 3 -and $runs.new -eq 0) { Log "   $fails 回とも、DirectX 12 では読めませんでした" }
if ($fails -gt 0 -and $runs.new -gt 0) { Mark 'DirectX 12 で何度も読む' "$($runs.new + $fails) 回のうち $fails 回、DirectX 12 で読めずに CPU に切り替わりました" }
foreach ($way in @('new', 'old')) {
    $name = if ($way -eq 'new') { '今の読み方' } else { '前の読み方 (1.0.0。比べる用)' }
    $bad = 0
    foreach ($f in $pair) {
        $got = @($seen[$way].GetEnumerator() | Where-Object { $_.Key.StartsWith("$f ") } | Sort-Object Value -Descending)
        # 正しい絵: 今の読み方は開発用の PC の要約 (なければ、いちばん多いもの)。前の読み方は GPU の会社で違うので、いちばん多いもの
        $ok = if ($way -eq 'new' -and $right["$f@3840x2160"]) { $right["$f@3840x2160"] } elseif ($got.Count) { ($got[0].Key -split ' ')[1] } else { '' }
        foreach ($g in $got) { if (($g.Key -split ' ')[1] -ne $ok) { $bad += $g.Value } }
    }
    Log ("-- {0}: 2 本を {1} 回 ({2:N0} 枚)、絵の違うもの {3} 本" -f $name, $runs[$way], (600 * $runs[$way]), $bad)
    if ($way -eq 'new' -and $bad -gt 0) { Mark 'DirectX 12 で何度も読む' "絵の違うものが $bad 本あります (前の読み方だけの問題のはず)" }
}

# ---------------------------------------------------------------------------
Section '途中で失敗させたときに CPU に戻るか (30 枚目を失敗にする)'
foreach ($path in @('cuda', 'd3d12va', 'vulkan')) {
    $r = Run $decode @((Join-Path $media 'cam1.mov'), '960', '540', 'yuv', '120') @{ LEMONTEAVIDEO_DECODE_PATH = $path; LEMONTEAVIDEO_HW_FAIL_AT = '30' }
    LogRun ("設定 {0}" -f $path) $r '経路|fps|飛び|開き直|panicked|error'
}

# ---------------------------------------------------------------------------
Section 'GPU を番号で選んでデコード (D3D12VA・Vulkan、8K HEVC)'
# GPU が 2 枚以上ある PC で、内蔵 GPU と単体の GPU のどちらでも読めるか・速さを確かめる。
# 番号は D3D12VA が DXGI のアダプターの順、Vulkan が Vulkan の装置の順（同じ GPU が 2 度出ることや、範囲の外で既定の GPU になることがある。行の GPU の名前で見分ける）
$gpuCount = 1
try { $gpuCount = @(Get-CimInstance Win32_VideoController).Count } catch {}
if ($gpuCount -lt 2) {
    Log '-- GPU が 1 枚なので飛ばします'
} else {
    foreach ($path in @('d3d12va', 'vulkan')) {
        for ($i = 0; $i -lt [Math]::Min($gpuCount + 1, 4); $i++) {
            $r = Run $decode @((Join-Path $media 'cam1.mov'), '960', '540', 'yuv', '300') @{ LEMONTEAVIDEO_DECODE_PATH = $path; LEMONTEAVIDEO_DECODE_DEVICE = "$i" }
            LogRun ("設定 {0} / GPU の番号 {1}" -f $path, $i) $r '経路|fps|飛び|失敗|panicked|error'
        }
    }
}

# ---------------------------------------------------------------------------
Section 'GPU が 2 枚以上のとき: タイルを GPU ごとに読む・GPU ごとに帯を担当する書き出し'
# (a) どの GPU でも: 8K (7680x4320) を 2x2 のタイル (3840x2160 の映像トラック 4 本) にした素材を、使える GPU のエンコーダーで作り、
#     タイルごとに読む GPU を変えて (LEMONTEAVIDEO_TILE_GPUS) 1 枚として読む速さを比べる (D3D12VA・Vulkan・CUDA)。
# (b) NVIDIA の GPU が 2 枚以上: 16K (16384x12288、2x2 の 8192x6144) の素材を NVENC で作り、16K のタイムラインの書き出しを
#     GPU 1 台と、GPU ごとに帯 (タイルの行) を担当する形 (LEMONTEAVIDEO_EXPORT_GPUS。担当の GPU でタイルを読み・組み・
#     NVENC で符号化する。合成が要る場面は 1 台で合成して、帯をシステムメモリ経由で担当の GPU へ送る) で比べる。
#     書き出したタイルの中身が GPU の台数で変わらないこと (framemd5)、速さ、合成が要る場面 (縮小・回転) も。
$gpuAll = @(Get-CimInstance Win32_VideoController)
$smi = Join-Path $env:WINDIR 'System32\nvidia-smi.exe'
$nvCount = 0
if (Test-Path $smi) {
    $r = Run $smi @('-L')
    $nvCount = @(($r.Out -split "`r`n|`n") | Where-Object { $_ -match '^GPU \d+' }).Count
    if ($nvCount -ge 2) { LogRun 'NVIDIA の GPU の一覧' $r; LogRun 'GPU のつながり (topo -m)' (Run $smi @('topo', '-m')) }
}
Log ("-- GPU {0} 枚 (うち NVIDIA {1} 枚)" -f $gpuAll.Count, $nvCount)
if ($gpuAll.Count -lt 2 -and $nvCount -lt 2) {
    Log '-- GPU が 1 枚なので飛ばします'
} else {
    $mg = Join-Path $work 'multigpu'
    New-Item -ItemType Directory -Force $mg | Out-Null
    # タイルの素材を作る: testsrc2 を split / crop でタイルに分け、映像トラックごとに位置 (title) を付ける
    function MakeTiles([string]$out, [int]$W, [int]$H, [string]$enc, [string[]]$encArgs, [int]$secs) {
        $tw = $W / 2; $th = $H / 2
        $names = @('TL', 'TR', 'BL', 'BR')
        $fc = "[0]split=4[a][b][c][d];[a]crop=${tw}:${th}:0:0[t0];[b]crop=${tw}:${th}:${tw}:0[t1];[c]crop=${tw}:${th}:0:${th}[t2];[d]crop=${tw}:${th}:${tw}:${th}[t3]"
        $argv = @('-hide_banner', '-loglevel', 'error', '-y', '-f', 'lavfi', '-i', "testsrc2=s=${W}x${H}:r=30:d=$secs", '-f', 'lavfi', '-i', "sine=f=440:d=$secs", '-filter_complex', $fc)
        for ($k = 0; $k -lt 4; $k++) {
            $argv += @('-map', "[t$k]", "-metadata:s:v:$k", ("title={0} 2x2 {1}x{2} {3}x{4}+{5}+{6}" -f $names[$k], $W, $H, $tw, $th, (($k % 2) * $tw), ([Math]::Floor($k / 2) * $th)))
        }
        $argv += @('-map', '1:a', '-c:v', $enc) + $encArgs + @('-c:a', 'flac', $out)
        return (Run $ffmpeg $argv @{} 900)
    }
    # (a) 8K のタイルを GPU ごとに読む
    $enc8 = $null
    foreach ($e in @('hevc_nvenc', 'hevc_amf', 'hevc_qsv')) {
        $t = Run $ffmpeg @('-hide_banner', '-loglevel', 'error', '-f', 'lavfi', '-i', 'color=c=gray:s=3840x2160:r=30', '-frames:v', '2', '-c:v', $e, '-f', 'null', '-')
        if ($t.Code -eq 0) { $enc8 = $e; break }
    }
    $t8 = Join-Path $mg 'tiles8k.mkv'
    if (-not $enc8) {
        Log '-- 8K のタイルの素材を作れる GPU のエンコーダーがないので (a) を飛ばします'
    } else {
        $r = MakeTiles $t8 7680 4320 $enc8 @('-g', '30', '-bf', '0') 4
        LogRun ("8K のタイルの素材を作る ({0})" -f $enc8) $r
        if (Test-Path $t8) {
            $assign = @('0', '0,1')
            if ($gpuAll.Count -ge 3) { $assign += '0,1,2' }
            foreach ($path in @('d3d12va', 'vulkan', 'cuda')) {
                if ($path -eq 'cuda' -and $nvCount -lt 1) { continue }
                foreach ($a in $assign) {
                    $r = Run $decode @($t8, '7680', '4320', 'yuv', '90') @{ LEMONTEAVIDEO_DECODE_PATH = $path; LEMONTEAVIDEO_TILE_GPUS = $a; LEMONTEAVIDEO_BENCH_NOHASH = '1' }
                    LogRun ("8K のタイル 7680x4320 / 設定 {0} / タイルの GPU {1}" -f $path, $a) $r '経路|first frame|fps|飛び|失敗|panicked|error'
                }
            }
        }
    }
    # (b) NVIDIA が 2 枚以上: 16K の書き出しを GPU ごとに帯で
    if ($nvCount -lt 2) {
        Log '-- NVIDIA の GPU が 2 枚未満なので (b) GPU ごとに帯を担当する書き出しは飛ばします'
    } else {
        $t16 = Join-Path $mg 'tiles16k.mkv'
        $r = MakeTiles $t16 16384 12288 'hevc_nvenc' @('-preset', 'p1', '-cq', '24', '-g', '30', '-bf', '0') 3
        LogRun '16K のタイルの素材を作る (NVENC)' $r
        if (Test-Path $t16) {
            $p16 = Join-Path $mg 'tiles16k.ltvproj'
            LogRun 'プロジェクトを作る' (Run $cli @('multicam', '--no-sync', '-o', $p16, $t16)) 'error|失敗'
            # 合成が要る場面: 編集のタイムラインのクリップを縮小・回転 (PowerShell 5.1 の ConvertTo-Json は深さを指定する)
            $p16r = Join-Path $mg 'tiles16k_rot.ltvproj'
            try {
                $j = Get-Content $p16 -Raw -Encoding UTF8 | ConvertFrom-Json
                foreach ($tl in $j.timelines) {
                    if ($tl.kind -ne 'multicam') {
                        foreach ($tr in $tl.tracks) {
                            foreach ($c in $tr.clips) {
                                if ($tr.kind -eq 'video') { $c | Add-Member -NotePropertyName transform -NotePropertyValue ([pscustomobject]@{ x = 500; y = -300; scale = 0.7; rotation_deg = 7; opacity = 1.0 }) -Force }
                            }
                        }
                    }
                }
                [IO.File]::WriteAllText($p16r, ($j | ConvertTo-Json -Depth 64), (New-Object System.Text.UTF8Encoding($false)))
            } catch { Log "縮小・回転のプロジェクトを作れません: $_"; $p16r = $null }
            $sets = @(@{ Label = 'GPU 1 台'; Value = '' }, @{ Label = 'GPU 2 台 (0,1)'; Value = '0,1' })
            if ($nvCount -ge 4) { $sets += @{ Label = 'GPU 4 台 (0,1,2,3)'; Value = '0,1,2,3' } }
            foreach ($scene in @(@{ Name = '全画面 (合成なし)'; Proj = $p16; Tag = 'full' }, @{ Name = '縮小・回転 (合成あり)'; Proj = $p16r; Tag = 'rot' })) {
                if (-not $scene.Proj) { continue }
                $md5 = @{}
                foreach ($s in $sets) {
                    $o = Join-Path $mg ("export_{0}_{1}.mkv" -f $scene.Tag, ($s.Value -replace ',', ''))
                    $envs = @{}
                    if ($s.Value -ne '') { $envs['LEMONTEAVIDEO_EXPORT_GPUS'] = $s.Value }
                    $r = Run $cli @('export', $scene.Proj, '-o', $o, '--args', '-c:v hevc_nvenc -preset p1 -cq 24 -b:v 0 -c:a flac', '--duration', '3') $envs 1200
                    LogRun ("16K の書き出し {0} / {1}" -f $scene.Name, $s.Label) $r '映像 \d+/|^合成|NVENC|台の GPU|タイル|書き出しました|失敗|Error|error|panicked'
                    if (Test-Path $o) {
                        # つないだ 1 本の HEVC をタイルに戻して、タイルごとの中身の要約を比べる
                        $sp = $o -replace '\.mkv$', '_tiles.mkv'
                        $null = Run $cli @('split-tiles', $o, '-o', $sp)
                        $sum = @()
                        for ($k = 0; $k -lt 4; $k++) {
                            $fm = Run $ffmpeg @('-hide_banner', '-loglevel', 'error', '-i', $sp, '-map', "0:v:$k", '-f', 'framemd5', '-')
                            $sum += [string](($fm.Out -split "`r`n|`n") | Where-Object { $_ -notmatch '^#' -and $_ -ne '' } | ForEach-Object { ($_ -split ',')[-1].Trim() }) -join ''
                        }
                        $md5[$s.Label] = ($sum -join '|')
                    }
                }
                $base = $md5['GPU 1 台']
                foreach ($k in $md5.Keys) {
                    if ($k -eq 'GPU 1 台') { continue }
                    Log ("-- {0}: {1} と GPU 1 台の書き出しのタイルの中身: {2}" -f $scene.Name, $k, $(if ($md5[$k] -eq $base -and $base) { '同じ' } else { '違う' }))
                }
            }
        }
    }
}

# ---------------------------------------------------------------------------
Section 'MPEG-2 の .ts (地デジの録画に近い 1080i、開始時刻 1000 秒): デコードとシーク'
# D3D12VA は MPEG-2 を GPU で読めるはず (Vulkan は MPEG-2 がないので CPU で読む)。シークは索引のない .ts で、目標の手前のフレームから出るか
$ts = Join-Path $media 'mpeg2_1080i.ts'
foreach ($path in @('d3d12va', 'vulkan', 'cpu')) {
    $r = Run $decode @($ts, '960', '540', 'yuv', '200') @{ LEMONTEAVIDEO_DECODE_PATH = $path }
    LogRun ("デコード / 設定 {0}" -f $path) $r '経路|fps|飛び|失敗|panicked|error'
}
foreach ($path in @('d3d12va', 'cpu')) {
    $r = Run $seek @($ts, '0', '7.5', '2.2', '9.0', '4.0') @{ LEMONTEAVIDEO_DECODE_PATH = $path } 180
    LogRun ("シーク (0・7.5・2.2・9.0・4.0 秒) / 設定 {0}" -f $path) $r
}

# ---------------------------------------------------------------------------
Section 'GPU の合成の試験 (トランジション・文字の動き・エフェクト・色補正・VR・アニメーションなどの全種を、GPU と CPU で比べる。数分)'
# 開発で使っている試験のプログラムをそのまま動かす。全部のシェーダーを、この PC の GPU ごとに DirectX 12 と Vulkan の両方で作れるかも見る。
# 「max」は 0〜255 の一番大きな差、「mean」は平均の差、「over」は差の大きい所の割合。落ちたものは名前と理由を出す
LogRun '合成の試験' (Run $gpuCheck @('gpu::', '--test-threads', '2', '--nocapture') @{} 1500) 'パイプラインを作れた|^test .*FAILED|^test result|panicked|GPU がないので'

# ---------------------------------------------------------------------------
Section 'プレビューの合成の速さ (CPU と GPU)'
LogRun 'プロキシ 1280x720' (Run $cbench @($proj, '1280', '4.5', '3', 'proxy')) 'CPU|GPU|panicked|error'
LogRun 'プロキシ 3840x2160' (Run $cbench @($proj, '3840', '4.5', '3', 'proxy')) 'CPU|GPU|panicked|error'
LogRun '元素材 (8K) 3840x2160' (Run $cbench @($proj, '3840', '4.5', '2', 'original')) 'CPU|GPU|panicked|error'

# ---------------------------------------------------------------------------
Section 'CPU の使い分け (CPU Sets での載せ分け。CPU の構成は「経路の確かめ」の最初の行)'
# 合成 (CPU) を、載せ分けなし / 前面の候補 (P コア・V-Cache の CCD・CCD0) だけに載せる、で比べる
# (compose_bench の結果の行は「CPU (n フレーム): ...」。スレッドの数の最大と、載せ分けをするときは載り方 (前面 / 裏 / 指定なし) も出る)
$cpuFilt = '^(CPU|GPU) \(|^CPU:|スレッドの数|載り方|panicked|error'
if ($uniform) {
    Log '-- コアの種類が 1 つだけの CPU なので飛ばします'
} else {
    LogRun '合成 3840x2160 プロキシ / 載せ分けなし' (Run $cbench @($proj, '3840', '4.5', '3', 'proxy') @{ LEMONTEAVIDEO_CPU_POLICY = 'off' }) $cpuFilt
    LogRun '合成 3840x2160 プロキシ / 合成を前面の候補だけに' (Run $cbench @($proj, '3840', '4.5', '3', 'proxy') @{ LEMONTEAVIDEO_CPU_POLICY = 'auto'; LEMONTEAVIDEO_COMPOSE_FOREGROUND = '1' }) $cpuFilt
    # 裏で CPU デコード (8K を 4 本) を走らせながら合成する。裏を載せ分けない / 裏を前面の候補の外に載せる / さらに合成を前面の候補に
    $bgCases = @(
        @{ Name = '裏も合成も載せ分けなし'; Bg = ''; Fg = @{ LEMONTEAVIDEO_CPU_POLICY = 'off' } },
        @{ Name = '裏を候補の外に'; Bg = 'background'; Fg = @{ LEMONTEAVIDEO_CPU_POLICY = 'off' } },
        @{ Name = '裏を候補の外に、合成を候補に'; Bg = 'background'; Fg = @{ LEMONTEAVIDEO_CPU_POLICY = 'auto'; LEMONTEAVIDEO_COMPOSE_FOREGROUND = '1' } }
    )
    foreach ($c in $bgCases) {
        Set-Item env:LEMONTEAVIDEO_DECODE_PATH 'cpu'
        if ($c.Bg -ne '') { Set-Item env:LEMONTEAVIDEO_BENCH_CPUS $c.Bg }
        $o = Join-Path $work 'bg_decode.txt'
        $bg = Start-Process -FilePath $decode -ArgumentList ('"' + (Join-Path $media 'cam1.mov') + '" 640 360 yuv 400 4') -NoNewWindow -PassThru -RedirectStandardOutput $o -RedirectStandardError (Join-Path $work 'bg_decode.err.txt')
        Remove-Item env:LEMONTEAVIDEO_DECODE_PATH -ErrorAction SilentlyContinue
        Remove-Item env:LEMONTEAVIDEO_BENCH_CPUS -ErrorAction SilentlyContinue
        Start-Sleep -Seconds 2
        LogRun ("合成 3840x2160 プロキシ、裏で CPU デコード / {0}" -f $c.Name) (Run $cbench @($proj, '3840', '4.5', '3', 'proxy') $c.Fg) $cpuFilt
        $bg.WaitForExit(900000) | Out-Null
        $t = [IO.File]::ReadAllText($o, [Text.Encoding]::UTF8)
        Log ("   裏のデコード: {0}" -f ([regex]::Match($t, '合計[^\r\n]*').Value))
    }

    # プレビューと同じ載せ方 (合成するスレッド・素材の先読みのスレッド・FFmpeg が作るデコードとフィルタのスレッドを前面に。
    # LEMONTEAVIDEO_BENCH_PREVIEW=1) で、8K を 4 層重ねたものを、載せ分けなし / あり で比べる。デコードは auto (画面と同じ選び方。内蔵 GPU なら CPU) と CPU。
    # 1 回 1 分ほど。止まっても 5 分で次へ進む
    $layers = Join-Path $media 'layers4.ltvproj'
    if (Test-Path $layers) {
        foreach ($path in @('auto', 'cpu')) {
            foreach ($pol in @('off', 'auto')) {
                LogRun ("8K を 4 層 1920x1080 元素材 / デコード {0} / 載せ分け {1}" -f $path, $pol) (Run $cbench @($layers, '1920', '0', '3', 'original') @{ LEMONTEAVIDEO_CPU_POLICY = $pol; LEMONTEAVIDEO_BENCH_PREVIEW = '1'; LEMONTEAVIDEO_DECODE_PATH = $path } 300) $cpuFilt
            }
        }
        # 裏で CPU デコード (8K を 4 本) を走らせながら: 載せ分けなし / 裏を候補の外に・プレビューを前面に
        foreach ($c in @(@{ Name = '載せ分けなし'; Bg = ''; P = 'off' }, @{ Name = '裏を候補の外に、プレビューを前面に'; Bg = 'background'; P = 'auto' })) {
            Set-Item env:LEMONTEAVIDEO_DECODE_PATH 'cpu'
            if ($c.Bg -ne '') { Set-Item env:LEMONTEAVIDEO_BENCH_CPUS $c.Bg }
            $o = Join-Path $work 'bg_decode.txt'
            $bg = Start-Process -FilePath $decode -ArgumentList ('"' + (Join-Path $media 'cam1.mov') + '" 640 360 yuv 400 4') -NoNewWindow -PassThru -RedirectStandardOutput $o -RedirectStandardError (Join-Path $work 'bg_decode.err.txt')
            Remove-Item env:LEMONTEAVIDEO_DECODE_PATH -ErrorAction SilentlyContinue
            Remove-Item env:LEMONTEAVIDEO_BENCH_CPUS -ErrorAction SilentlyContinue
            Start-Sleep -Seconds 2
            LogRun ("8K を 4 層、裏で CPU デコード / {0}" -f $c.Name) (Run $cbench @($layers, '1920', '0', '3', 'original') @{ LEMONTEAVIDEO_CPU_POLICY = $c.P; LEMONTEAVIDEO_BENCH_PREVIEW = '1' } 300) $cpuFilt
            $bg.WaitForExit(900000) | Out-Null
            $t = [IO.File]::ReadAllText($o, [Text.Encoding]::UTF8)
            Log ("   裏のデコード: {0}" -f ([regex]::Match($t, '合計[^\r\n]*').Value))
        }
    } else {
        Log '-- 8K を 4 層: layers4.ltvproj がないので飛ばしました (古いキット)'
    }

    # CPU デコード (8K を 4 本) を、載せ分けなし / 前面の候補だけ / 候補の外だけ、で比べる (FFmpeg の中のスレッドもデコーダーを開いたスレッドと同じ集合に載る)
    foreach ($c in @(@{ Name = '載せ分けなし'; P = 'off'; T = '' }, @{ Name = '前面の候補だけ'; P = 'auto'; T = 'foreground' }, @{ Name = '候補の外だけ'; P = 'auto'; T = 'background' })) {
        $r = Run $decode @((Join-Path $media 'cam1.mov'), '640', '360', 'yuv', '120', '4') @{ LEMONTEAVIDEO_DECODE_PATH = 'cpu'; LEMONTEAVIDEO_CPU_POLICY = $c.P; LEMONTEAVIDEO_BENCH_THREAD = $c.T }
        LogRun ("CPU デコード 8K を 4 本 / {0}" -f $c.Name) $r '合計|panicked|error'
    }
    # CPU のエンコーダー (SVT-AV1) での書き出し: 載せ分けをすると、エンコードの ffmpeg を前面の候補の外に載せる
    $svtOut = Join-Path $work 'out\svt.mkv'
    foreach ($pol in @('off', 'auto')) {
        foreach ($cc in @(@(), @('--cpu-compose'))) {
            Remove-Item $svtOut -ErrorAction SilentlyContinue
            $label = if ($cc.Count -gt 0) { 'CPU で合成' } else { 'GPU で合成' }
            LogRun ("SVT-AV1 で書き出し (0〜4 秒) / {0} / 載せ分け {1}" -f $label, $pol) (Run $cli (@('export', $proj, '-o', $svtOut, '--from', '0', '--duration', '4', '--args', '-c:v libsvtav1 -preset 8 -crf 35 -an') + $cc) @{ LEMONTEAVIDEO_CPU_POLICY = $pol }) '書き出しました|失敗|Error|error|panicked'
        }
    }
}

# ---------------------------------------------------------------------------
Section 'プロキシの作成 (使える GPU のエンコーダーに割り振って同時に作る)'
LogRun '使えるエンコーダー' (Run $cli @('proxy', '--list-encoders'))
$pxCases = @(
    @{ Name = '全部のエンコーダーで同時に'; Env = @{} },
    @{ Name = '1 本ずつ'; Env = @{ LEMONTEAVIDEO_PROXY_JOBS = '1' } },
    @{ Name = 'QSV だけ'; Env = @{ LEMONTEAVIDEO_PROXY_ENCODER = 'qsv' } },
    @{ Name = 'AMF だけ'; Env = @{ LEMONTEAVIDEO_PROXY_ENCODER = 'amf' } },
    @{ Name = 'CPU だけ'; Env = @{ LEMONTEAVIDEO_PROXY_ENCODER = 'cpu' } }
)
$n = 0
foreach ($c in $pxCases) {
    $n++
    $dir = Join-Path $work "proxy$n"
    New-Item -ItemType Directory -Force $dir | Out-Null
    $files = @()
    for ($i = 1; $i -le 4; $i++) {
        Copy-Item (Join-Path $media "cam$i.mov") (Join-Path $dir "cam$i.mov") -Force
        $files += (Join-Path $dir "cam$i.mov")
    }
    LogRun $c.Name (Run $cli (@('proxy') + $files) $c.Env) 'エンコーダー|開始|作成|失敗|全体|panicked|error'
}
# 作ったものの中身 (最初の組の cam1 と、ロスレス・720 で作り直したもの)
$px = Join-Path $work 'proxy1\Proxies\cam1_Proxy.mkv'
LogRun 'できたプロキシの中身 (360・圧縮)' (Run $cli @('probe', $px)) '"codec"|"width"|"height"|"sample_rate"'
LogRun 'ロスレス・720 で作り直す' (Run $cli @('proxy', '--force', '--resolution', '720', '--audio', 'lossless', (Join-Path $work 'proxy1\cam1.mov'))) 'エンコーダー|作成|失敗|panicked|error'
LogRun 'できたプロキシの中身 (720・ロスレス)' (Run $cli @('probe', $px)) '"codec"|"width"|"height"|"sample_rate"'

# ---------------------------------------------------------------------------
Section '書き出しの合成 (0〜8 秒、4K、元素材 8K)'
$filt = '^合成|合成した|計測|書き出しました|^映像|失敗|Error|error|panicked|使えない'
$nullOut = Join-Path $work 'out\null.mov'
LogRun 'GPU で合成 (エンコードなし)' (Run $cli @('export', $proj, '-o', $nullOut, '--from', '0', '--duration', '8', '--args', '-f null') @{ LEMONTEAVIDEO_PROFILE = '1' }) $filt
LogRun 'CPU で合成 (エンコードなし)' (Run $cli @('export', $proj, '-o', $nullOut, '--from', '0', '--duration', '8', '--args', '-f null', '--cpu-compose') @{ LEMONTEAVIDEO_PROFILE = '1' }) $filt
LogRun 'GPU で合成、200 フレーム目で GPU を失敗させる (CPU に切り替わるはず)' (Run $cli @('export', $proj, '-o', $nullOut, '--from', '0', '--duration', '8', '--args', '-f null') @{ LEMONTEAVIDEO_GPU_FAIL_AT = '200' }) $filt

# ---------------------------------------------------------------------------
Section 'GPU と CPU の合成の一致 (書き出したファイルで比べる。1920x1080、4.5〜5.0 秒)'
# 通常 (8-bit)、色拡張 (10-bit・色補正。GPU は Rgba32Float の合成)、HDR (BT.2020 PQ・10-bit。ロゴと 1000 nits の文字を HDR に変換)
# 色補正とエフェクト (色相環・トーンカーブ・3D LUT、グロー・ブラー・グラデーションマップ・色ずれ・レンズ・走査線など。GPU のシェーダーと CPU の一致)
# 無圧縮に近い FFV1 で書き出して、GPU と CPU の絵を PSNR で比べる。GPU の機能が足りないと CPU に切り替わる (「合成:」の行)
$mCases = @(
    @{ Name = '通常 (8-bit)'; Proj = $proj; Tag = 'sdr' },
    @{ Name = '色拡張 (10-bit・色補正)'; Proj = $projColor; Tag = 'color' },
    @{ Name = 'HDR (PQ・10-bit)'; Proj = $projHdr; Tag = 'hdr' },
    @{ Name = '色補正 (色相環・カーブ・LUT) とエフェクト (10-bit)'; Proj = $projFx; Tag = 'fx' }
)
foreach ($c in $mCases) {
    $g = Join-Path $work "out\match_$($c.Tag)_gpu.mkv"
    $u = Join-Path $work "out\match_$($c.Tag)_cpu.mkv"
    Remove-Item $g, $u -ErrorAction SilentlyContinue
    $mArgs = @('export', $c.Proj, '--from', '4.5', '--duration', '0.5', '--size', 'fhd', '--args', '-c:v ffv1 -level 3 -an')
    LogRun ("{0} / GPU で合成" -f $c.Name) (Run $cli ($mArgs + @('-o', $g))) '^合成|書き出しました|失敗|Error|error|panicked'
    LogRun ("{0} / CPU で合成" -f $c.Name) (Run $cli ($mArgs + @('-o', $u, '--cpu-compose'))) '^合成|書き出しました|失敗|Error|error|panicked'
    Log ("   形式: {0}" -f (VideoInfo $g))
    $cmp = CompareVideo $g $u
    Log ("   見比べ: {0}" -f $cmp)
    KeepBadFrame $g $u $c.Tag $cmp
    Remove-Item $g, $u -ErrorAction SilentlyContinue
}

# ---------------------------------------------------------------------------
Section '新しい機能の書き出し (トランジション・文字の出し方と消し方・アニメーション・VR の全種)'
# GPU と CPU の絵を、書き出したファイルで比べる (1920x1080・毎秒 10 コマ・プロキシから)。トランジション 39 種を 0.9 秒ずつ、文字の動き 25 種を 1.3 秒ずつ、
# 最後の 3 秒は 360 度の映像から普通の画面への切り出し。VR は 360 度のタイムライン (空間に置いた文字・ハートのトランジション)
$nCases = @(
    @{ Name = 'トランジション・文字・アニメーション・VR の切り出し'; Proj = $projNew; Tag = 'new'; Size = 'fhd'; Fps = '10' },
    @{ Name = '360 度の VR のタイムライン'; Proj = $projVr; Tag = 'vr'; Size = '3840x1920'; Fps = '5' }
)
foreach ($c in $nCases) {
    $g = Join-Path $work "out\match_$($c.Tag)_gpu.mkv"
    $u = Join-Path $work "out\match_$($c.Tag)_cpu.mkv"
    Remove-Item $g, $u -ErrorAction SilentlyContinue
    $nArgs = @('export', $c.Proj, '--proxy', '--size', $c.Size, '--fps', $c.Fps, '--args', '-c:v ffv1 -level 3 -an')
    LogRun ("{0} / GPU で合成" -f $c.Name) (Run $cli ($nArgs + @('-o', $g))) '^合成|書き出しました|切り替|失敗|Error|error|panicked'
    LogRun ("{0} / CPU で合成" -f $c.Name) (Run $cli ($nArgs + @('-o', $u, '--cpu-compose'))) '^合成|書き出しました|失敗|Error|error|panicked'
    $cmp = CompareVideo $g $u
    Log ("   見比べ: {0}" -f $cmp)
    KeepBadFrame $g $u $c.Tag $cmp
    Remove-Item $g, $u -ErrorAction SilentlyContinue
}
# 大きな絵での速さと、GPU の 1 回の仕事が長くなりすぎて止まらないか (4K を毎秒 15 コマで、VR は 8K を 1 秒分)
LogRun '新しい機能を 4K で (GPU で合成、エンコードなし)' (Run $cli @('export', $projNew, '-o', $nullOut, '--proxy', '--fps', '15', '--args', '-f null') @{ LEMONTEAVIDEO_PROFILE = '1' }) ($filt + '|切り替')
LogRun 'VR を 8K で 1 秒分 (GPU で合成、エンコードなし)' (Run $cli @('export', $projVr, '-o', $nullOut, '--from', '1.5', '--duration', '1', '--args', '-f null') @{ LEMONTEAVIDEO_PROFILE = '1' }) ($filt + '|切り替')

# ---------------------------------------------------------------------------
Section '書き出しの種類 (legacy・web・master の全部の形式、1080、2 秒。HTML も)'
# 使えない GPU のエンコーダーは、使えるもの (なければ CPU) に替わる。「使ったエンコーダー」で分かる
$fCases = @(
    @{ Name = 'legacy MP4 (H.264 + AAC)'; Args = @('--preset', 'legacy'); Ext = 'mp4' },
    @{ Name = 'legacy AVI (MPEG-4 + MP3)'; Args = @('--preset', 'legacy', '--format', 'avi'); Ext = 'avi'; Size = '480'; Fps = '30' },
    @{ Name = 'legacy MPG (MPEG-1 + MP2)'; Args = @('--preset', 'legacy', '--format', 'mpg'); Ext = 'mpg'; Size = '240'; Fps = '30' },
    @{ Name = 'web AV1 + Opus'; Args = @('--preset', 'web'); Ext = 'webm' },
    @{ Name = 'web VP9 + Opus'; Args = @('--preset', 'web', '--format', 'vp9'); Ext = 'webm' },
    @{ Name = 'master H.265'; Args = @('--preset', 'master'); Ext = 'mov' },
    @{ Name = 'master H.265 とアルファマットの 2 本を同時に'; Args = @('--preset', 'master', '--alpha', 'matte'); Ext = 'mov'; Alpha = $true },
    @{ Name = 'master ProRes 422 HQ'; Args = @('--preset', 'master', '--format', 'prores-hq'); Ext = 'mov' },
    @{ Name = 'master ProRes 4444 (透過を中に入れる)'; Args = @('--preset', 'master', '--format', 'prores-4444', '--alpha', 'inside'); Ext = 'mov' },
    @{ Name = 'master FFV1 (透過を中に入れる)'; Args = @('--preset', 'master', '--format', 'ffv1', '--alpha', 'inside'); Ext = 'mkv' }
)
$k = 0
foreach ($c in $fCases) {
    $k++
    $o = Join-Path $work ("out\kind_{0}.{1}" -f $k, $c.Ext)
    $a = Join-Path $work ("out\kind_{0}.alpha.{1}" -f $k, $c.Ext)
    Remove-Item $o, $a -ErrorAction SilentlyContinue
    $size = if ($c.Size) { $c.Size } else { 'fhd' }
    $want = @{ 'fhd' = '1920x1080'; '480' = '720x400'; '240' = '352x198' }[$size]
    $more = if ($c.Fps) { @('--fps', $c.Fps) } else { @() }
    LogRun $c.Name (Run $cli (@('export', $proj, '-o', $o, '--from', '4', '--duration', '2', '--proxy', '--size', $size) + $more + $c.Args) @{ LEMONTEAVIDEO_PROFILE = '1' }) '使えないので|にしてしまうので|作ってみて|書き出しました|失敗|Error|error|panicked'
    $info = VideoInfo $o
    Log ("   形式: {0}" -f $info)
    CheckVideo $c.Name $info $want $(if ($c.Fps) { 60 } else { 120 })
    if ($c.Name -eq 'master ProRes 422 HQ') { $onGpu = $info -match 'prores_ks_vulkan' }
    # Intel の新しいドライバーでは、ProRes のシェーダーの準備が終わらないので、CPU で作る (それで正しい)
    if ($info -match 'prores_ks(?!_vulkan)' -and $vkGpu -match 'AMD|Radeon|NVIDIA') { Mark $c.Name "GPU ($vkGpu) で作れるはずの ProRes が、CPU になりました" }
    if ($c.Alpha) {
        $info = VideoInfo $a
        Log ("   アルファマット: {0}" -f $info)
        CheckVideo "$($c.Name) のアルファマット" $info $want 120
    }
    Remove-Item $o, $a -ErrorAction SilentlyContinue
}
# 8K の ProRes (VR のタイムライン、0.2 秒)。試すときのメモリの上限 (4 GB + 1 画素に 200 バイト。RTX 5090 の測定から決めた) が、大きな絵でも、この GPU で足りるか
$o = Join-Path $work 'out\prores8k.mov'
LogRun 'master ProRes 4444 を 8K で' (Run $cli @('export', $projVr, '-o', $o, '--from', '1.5', '--duration', '0.2', '--preset', 'master', '--format', 'prores-4444') @{ LEMONTEAVIDEO_PROFILE = '1' }) '作ってみて|書き出しました|失敗|Error|error|panicked'
$info = VideoInfo $o
Log ("   形式: {0}" -f $info)
CheckVideo 'master ProRes 4444 を 8K で' $info '7680x3840' 6
if ($onGpu -and $info -match 'prores_ks(?!_vulkan)') { Mark 'master ProRes 4444 を 8K で' '1920x1080 では GPU で作れたのに、CPU になりました' }
Remove-Item $o -ErrorAction SilentlyContinue
# HTML への書き出し: 映像は WebM (AV1 か VP9。GPU で作れなければ CPU)、文字とアニメーションはベクターのまま
foreach ($h in @(@{ Name = 'HTML (動画は AV1、全体)'; Set = '{"video_cap":1920}' }, @{ Name = 'HTML (動画は VP9、全体)'; Set = '{"video_cap":1920,"video":"vp9"}' })) {
    $dir = Join-Path $work 'out\html'
    Remove-Item -Recurse -Force $dir -ErrorAction SilentlyContinue
    LogRun $h.Name (Run $cli @('html', $proj, '-o', $dir, '--proxy', '--settings', $h.Set)) '使えないので|書き出しました|失敗|Error|error|panicked'
    foreach ($f in (Get-ChildItem -File -Recurse $dir -Include '*.webm' -ErrorAction SilentlyContinue)) {
        $info = VideoInfo $f.FullName
        Log ("   {0}: {1}" -f $f.Name, $info)
        CheckVideo $h.Name $info '1920x1080'
    }
    Remove-Item -Recurse -Force $dir -ErrorAction SilentlyContinue
}

# ---------------------------------------------------------------------------
Section 'Vulkan での、メモリから GPU への写し方を比べる (ProRes を GPU で作るとき)'
# FFmpeg の PR 24816 の、送る方 (Radeon で 1920x1080 を送る測定では、108 → 525 fps)。アプリが ffmpeg に渡すのと同じ引数で、生の絵 8 枚をくり返して渡す。
# 交互に 2 回ずつ。シェーダーの準備の時間も入る。「読むだけ」は、生の絵をファイルから読むだけの速さ (これより速くはならない)
if (-not $onGpu) {
    Log '-- ProRes を GPU で作れないので飛ばします'
} else {
    $raw = Join-Path $work 'out\raw.yuv'
    foreach ($s in @(@{ W = 1920; H = 1080; N = 480 }, @{ W = 3840; H = 2160; N = 192 })) {
        $null = Run $ffmpeg @('-hide_banner', '-v', 'error', '-y', '-i', (Join-Path $media 'cam1.mov'), '-frames:v', '8', '-vf', "scale=$($s.W):$($s.H),format=yuv422p10le", '-f', 'rawvideo', $raw)
        $in = @('-stream_loop', "$($s.N / 8 - 1)", '-f', 'rawvideo', '-pix_fmt', 'yuv422p10le', '-s', "$($s.W)x$($s.H)", '-r', '60', '-i', $raw)
        $got = @{ read = @(); '0' = @(); '1' = @() }
        foreach ($way in @('read', '0', '1', '0', '1')) {
            $argv = if ($way -eq 'read') { $in } else { @('-init_hw_device', "vulkan=vk:,avoid_host_import=$way", '-filter_hw_device', 'vk') + $in + @('-vf', 'hwupload', '-c:v', 'prores_ks_vulkan', '-profile:v', '3') }
            $r = Run $ffmpeg (@('-hide_banner', '-benchmark', '-nostats') + $argv + @('-f', 'null', '-')) @{} 120
            $t = [regex]::Match($r.Err, 'rtime=([\d.]+)s')
            if ($r.Code -eq 0 -and $t.Success) { $got[$way] += '{0:N0} fps' -f ($s.N / [double]::Parse($t.Groups[1].Value, [Globalization.CultureInfo]::InvariantCulture)) }
            else {
                $got[$way] += '失敗'
                Mark "ProRes $($s.W)x$($s.H) ($(@{ read = '読むだけ'; '0' = 'host import'; '1' = '写しを挟む' }[$way]))" $(if ($r.TimedOut) { '時間切れ' } else { "終了コード $($r.Code)" })
                foreach ($l in (CleanLines $r.Err | Select-Object -Last 3)) { Log "   $l" }
            }
        }
        Log ("-- ProRes 422 HQ {0}x{1} を {2} 枚: host import {3} / 写しを挟む {4} / 読むだけ {5}" -f $s.W, $s.H, $s.N, ($got['0'] -join '、'), ($got['1'] -join '、'), ($got['read'] -join '、'))
    }
    Remove-Item $raw -ErrorAction SilentlyContinue
}

# ---------------------------------------------------------------------------
Section '変換 (4K の動画を、することごとに変換する。画面が開いて自動で閉じます)'
$vCases = @(
    @{ Name = '小さくして保存 (AV1)'; Args = @('--purpose', 'web'); File = 'h264_4k.mp4'; Size = '3840x2160'; Frames = 360 },
    @{ Name = '小さくして保存 (VP9)'; Args = @('--purpose', 'web', '--format', 'vp9'); File = 'h264_4k.mp4'; Size = '3840x2160'; Frames = 360 },
    @{ Name = 'どこでも再生 (H.264)'; Args = @('--purpose', 'legacy'); File = 'hevc10_4k.mov'; Size = '1920x1080'; Frames = 360 },
    @{ Name = '動画サイトに投稿'; Args = @('--purpose', 'site', '--site', 'niconico,premium'); File = 'hevc10_4k.mov'; Size = '1920x1080'; Frames = 360 },
    @{ Name = '地デジの録画に近い .ts を、どこでも再生に'; Args = @('--purpose', 'legacy'); File = 'mpeg2_1080i.ts'; Size = '1920x1080'; Frames = 600 }
)
$k = 0
foreach ($c in $vCases) {
    $k++
    $dir = Join-Path $work "convert$k"
    New-Item -ItemType Directory -Force $dir | Out-Null
    LogRun $c.Name (Run $convert (@((Join-Path $media $c.File), '--autotest', (Join-Path $shots "convert_$k.png"), '--autotest-run', '--out-dir', $dir) + $c.Args) @{} 600) '完了|失敗|変換できない|見込み|使えない|panicked|GPU のエラー'
    $made = @(Get-ChildItem -File $dir)
    if ($made.Count -eq 0) { Mark $c.Name '動画ができていません' }
    foreach ($f in $made) {
        $info = VideoInfo $f.FullName
        Log ("   {0}: {1}" -f $f.Extension, $info)
        CheckVideo $c.Name $info $c.Size $c.Frames
    }
    Remove-Item -Recurse -Force $dir -ErrorAction SilentlyContinue
}

# ---------------------------------------------------------------------------
Section 'GPU のエンコーダーでの書き出し (AMF・QSV・NVENC、0〜2 秒、元素材 8K → 4K)'
# 使えない GPU のエンコーダーは、ソフトが同じ形式の使えるエンコーダーに差し替えて書き出す (「使ったエンコーダー」と「差し替え」の行で分かる)。
# Radeon なら AMF、Intel なら QSV、NVIDIA なら NVENC がそのまま使えるはず。できた動画は 120 フレームなら正しい。HEVC 10-bit は Main 10 になっているか
$eCases = @()
foreach ($v in @('amf', 'qsv', 'nvenc')) {
    foreach ($codec in @('h264', 'hevc', 'av1')) { $eCases += @{ Enc = "$($codec)_$v"; Depth = '8' } }
    $eCases += @{ Enc = "hevc_$v"; Depth = '10' }
}
$eCases += @{ Enc = 'vp9_qsv'; Depth = '8' }
# その PC の GPU の会社のエンコーダーが替わったら、気になる所に (AV1・VP9 は、作れない世代の GPU があるので除く)
$maker = @{ amf = 'AMD|Radeon'; qsv = 'Intel'; nvenc = 'NVIDIA' }
foreach ($c in $eCases) {
    $o = Join-Path $work ("out\enc_{0}_{1}.mp4" -f $c.Enc, $c.Depth)
    Remove-Item $o -ErrorAction SilentlyContinue
    $r = Run $cli @('export', $proj, '-o', $o, '--from', '0', '--duration', '2', '--bit-depth', $c.Depth, '--args', "-c:v $($c.Enc) -c:a aac -b:a 192k")
    $status = if ($r.TimedOut) { '時間切れ' } elseif ($r.Code -eq 0) { 'OK' } else { "失敗 (終了コード $($r.Code))" }
    $info = VideoInfo $o
    Log ("-- {0} {1}-bit: {2}、{3:N1} 秒 / {4}" -f $c.Enc, $c.Depth, $status, $r.Secs, $info)
    CheckVideo "$($c.Enc) $($c.Depth)-bit" $info '3840x2160' 120
    foreach ($l in @(CleanLines ($r.Out + "`n" + $r.Err) | Where-Object { $_ -match '使えないので|にしてしまうので' } | Select-Object -Last 1)) {
        Log ("   差し替え: {0}" -f ($l -replace '^.*映像のエンコーダー', '映像のエンコーダー'))
        if ($c.Enc -match '^(?:h264|hevc)_(\w+)$' -and $cards -match $maker[$matches[1]]) { Mark "$($c.Enc) $($c.Depth)-bit" 'この PC の GPU のエンコーダーなのに、使えません' }
    }
    if ($r.Code -ne 0) {
        # 失敗の理由 (最後の数行)
        $why = @(CleanLines ($r.Out + "`n" + $r.Err) | Where-Object { $_ -match 'Error|error|失敗|not|unsupported|No device|panicked' })
        foreach ($l in ($why | Select-Object -Last 3)) { Log "   $l" }
    }
    Remove-Item $o -ErrorAction SilentlyContinue
}

# ---------------------------------------------------------------------------
Section '動画編集の画面: GPU と CPU の合成の見比べ (画面が開いて自動で閉じます)'
Add-Type -ReferencedAssemblies System.Drawing -TypeDefinition @"
using System;
using System.Drawing;
using System.Drawing.Imaging;
using System.Runtime.InteropServices;
public static class ImgDiff {
    public static string Compare(string a, string b) {
        using (var x = new Bitmap(a)) using (var y = new Bitmap(b)) {
            if (x.Width != y.Width || x.Height != y.Height) return "大きさが違う";
            var r = new Rectangle(0, 0, x.Width, x.Height);
            var dx = x.LockBits(r, ImageLockMode.ReadOnly, PixelFormat.Format32bppArgb);
            var dy = y.LockBits(r, ImageLockMode.ReadOnly, PixelFormat.Format32bppArgb);
            int n = dx.Stride * x.Height;
            var bx = new byte[n]; var by = new byte[n];
            Marshal.Copy(dx.Scan0, bx, 0, n); Marshal.Copy(dy.Scan0, by, 0, n);
            x.UnlockBits(dx); y.UnlockBits(dy);
            long d1 = 0, d8 = 0, d32 = 0, all = (long)x.Width * x.Height;
            for (int i = 0; i < n; i += 4) {
                int m = Math.Max(Math.Abs(bx[i] - by[i]), Math.Max(Math.Abs(bx[i + 1] - by[i + 1]), Math.Abs(bx[i + 2] - by[i + 2])));
                if (m > 2) d1++;
                if (m > 8) d8++;
                if (m > 32) d32++;
            }
            return string.Format("違う画素: 差が 2 を超える {0:F3}%、8 を超える {1:F3}%、32 を超える {2:F3}%", d1 * 100.0 / all, d8 * 100.0 / all, d32 * 100.0 / all);
        }
    }
}
"@
# 画面の画像を 2 枚見比べる。はっきり違う画素 (差が 32 を超える) が 0.5% を超えたら、気になる所に (今までの Radeon・Intel では 0.0〜0.1%)
function CompareShots([string]$label, [string]$g, [string]$c) {
    if (-not ((Test-Path $g) -and (Test-Path $c))) { Mark "画面の見比べ ($label)" '画像ができていません'; return }
    $d = [ImgDiff]::Compare($g, $c)
    Log "   見比べ (${label}): $d"
    $m = [regex]::Match($d, '32 を超える ([\d.]+)%')
    if (-not $m.Success -or [double]::Parse($m.Groups[1].Value, [Globalization.CultureInfo]::InvariantCulture) -gt 0.5) { Mark "画面の見比べ ($label)" "GPU と CPU の絵が違います ($d)" }
}
foreach ($at in @('2.5', '5.6')) {
    $g = Join-Path $shots "still_$($at)_gpu.png"
    $c = Join-Path $shots "still_$($at)_cpu.png"
    LogRun ("{0} 秒 GPU" -f $at) (Run $editor @($proj, '--autotest', $g, '--autotest-still', '--at', $at) @{} 180) 'autotest|画面の描画|失敗|panicked'
    LogRun ("{0} 秒 CPU" -f $at) (Run $editor @($proj, '--autotest', $c, '--autotest-still', '--at', $at, '--cpu-compose') @{} 180) 'autotest|画面の描画|失敗|panicked'
    CompareShots "$at 秒" $g $c
}
# 表示の倍率が 100% でない PC では、100% の PC と同じ画素数の窓・プレビューでも見比べる (--ui-zoom)
if ($uiScale -ne 100) {
    $z = ([double]100 / $uiScale).ToString([Globalization.CultureInfo]::InvariantCulture)
    foreach ($at in @('2.5', '5.6')) {
        $g = Join-Path $shots "still_$($at)_100_gpu.png"
        $c = Join-Path $shots "still_$($at)_100_cpu.png"
        LogRun ("{0} 秒 GPU (100% 相当)" -f $at) (Run $editor @($proj, '--autotest', $g, '--autotest-still', '--at', $at, '--ui-zoom', $z) @{} 180) 'autotest|失敗|panicked'
        LogRun ("{0} 秒 CPU (100% 相当)" -f $at) (Run $editor @($proj, '--autotest', $c, '--autotest-still', '--at', $at, '--ui-zoom', $z, '--cpu-compose') @{} 180) 'autotest|失敗|panicked'
        CompareShots "$at 秒、100% 相当" $g $c
    }
}
$g = Join-Path $shots 'still_original_gpu.png'
$c = Join-Path $shots 'still_original_cpu.png'
LogRun '元素材 (プロキシ OFF) 2.5 秒 GPU' (Run $editor @($proj, '--autotest', $g, '--autotest-still', '--at', '2.5', '--proxy-off') @{} 180) 'autotest|失敗|panicked'
LogRun '元素材 (プロキシ OFF) 2.5 秒 CPU' (Run $editor @($proj, '--autotest', $c, '--autotest-still', '--at', '2.5', '--proxy-off', '--cpu-compose') @{} 180) 'autotest|失敗|panicked'
CompareShots '元素材' $g $c
# 色拡張 (10-bit・色補正。GPU は Rgba32Float) と HDR (PQ) のタイムラインのプレビュー
foreach ($v in @(@{ Name = '色拡張'; Proj = $projColor; Tag = 'color' }, @{ Name = 'HDR (PQ)'; Proj = $projHdr; Tag = 'hdr' })) {
    $g = Join-Path $shots "still_$($v.Tag)_gpu.png"
    $c = Join-Path $shots "still_$($v.Tag)_cpu.png"
    LogRun ("{0} 4.5 秒 GPU" -f $v.Name) (Run $editor @($v.Proj, '--autotest', $g, '--autotest-still', '--at', '4.5') @{} 180) 'autotest|色拡張|失敗|panicked'
    LogRun ("{0} 4.5 秒 CPU" -f $v.Name) (Run $editor @($v.Proj, '--autotest', $c, '--autotest-still', '--at', '4.5', '--cpu-compose') @{} 180) 'autotest|失敗|panicked'
    CompareShots $v.Name $g $c
}
# 新しい画面: 作画 (アニメーション)・自作のトランジション・VR の見回し。画面ごとに何枚か撮る
LogRun 'アニメーションの作画の画面' (Run $editor @($proj, '--autotest', (Join-Path $shots 'draw.png'), '--autotest-animation') @{} 240) '失敗|panicked|GPU のエラー|サーフェス'
LogRun '自作のトランジションの画面' (Run $editor @($proj, '--autotest', (Join-Path $shots 'own.png'), '--autotest-own-transition') @{} 240) '失敗|panicked|GPU のエラー|サーフェス'
LogRun 'VR のタイムラインを見回す' (Run $editor @($projVr, '--autotest', (Join-Path $shots 'vr.png'), '--autotest-look') @{} 240) '失敗|panicked|GPU のエラー|サーフェス'
# 書き出しの画面から GPU で合成して書き出す
$ge = Join-Path $work 'out\gui_export.mov'
LogRun '画面からの書き出し (GPU で合成)' (Run $editor @($proj, '--autotest', (Join-Path $shots 'export.png'), '--autotest-still', '--at', '4.5', '--autotest-export', $ge) @{} 300) 'autotest|失敗|panicked'
$info = VideoInfo $ge
Log ("   形式: {0}" -f $info)
CheckVideo '画面からの書き出し' $info '3840x2160' 120

# ---------------------------------------------------------------------------
Section '動画編集の画面: 再生の速さ (3 秒)'
LogRun 'GPU で合成' (Run $editor @($proj, '--autotest', (Join-Path $shots 'play_gpu.png'), '--at', '4.0', '--play', '3', '--no-live-switch') @{} 180) '再生中のプレビュー|再生中のマルチカメラ|経過|panicked'
LogRun 'CPU で合成' (Run $editor @($proj, '--autotest', (Join-Path $shots 'play_cpu.png'), '--at', '4.0', '--play', '3', '--no-live-switch', '--cpu-compose') @{} 180) '再生中のプレビュー|再生中のマルチカメラ|経過|panicked'
# プロキシを使わずに、8K の元素材を読みながら (つなぎ目のない所。読み方は「自動」)。はじめに 8K を開き直す時間も入る
LogRun '元素材 (プロキシ OFF、8K) を GPU で合成' (Run $editor @($proj, '--autotest', (Join-Path $shots 'play_original.png'), '--at', '6.0', '--play', '3', '--no-live-switch', '--proxy-off') @{} 180) '再生中のプレビュー|経過|panicked'
# 新しい機能の再生 (GPU で合成): 飾りのあるトランジション (10〜13 秒)、形で切り替えるもの (24〜27 秒)、VR の切り出し (37〜40 秒)、VR のタイムライン
foreach ($p in @(@{ Name = '飾りのあるトランジション'; Proj = $projNew; At = '10'; Tag = 'decor' }, @{ Name = '形で切り替えるトランジション'; Proj = $projNew; At = '24'; Tag = 'shape' }, @{ Name = 'VR から普通の画面への切り出し'; Proj = $projNew; At = '36.5'; Tag = 'cutout' }, @{ Name = 'VR のタイムライン'; Proj = $projVr; At = '0.5'; Tag = 'vr' })) {
    LogRun ("{0} (GPU で合成)" -f $p.Name) (Run $editor @($p.Proj, '--autotest', (Join-Path $shots "play_$($p.Tag).png"), '--at', $p.At, '--play', '3', '--no-live-switch') @{} 180) '再生中のプレビュー|経過|panicked|GPU のエラー|サーフェス'
}
# 再生中に目盛りを押して、再生位置が動くまで・その位置の絵が出るまでの時間 (試験用の素材は 12 秒までなので、その中の、マーカーのない 11 秒を押す)
LogRun '再生中のシークの反応' (Run $editor @($proj, '--autotest', (Join-Path $shots 'play_seek.png'), '--autotest-play-seek', '--at', '1', '--autotest-seek-to', '11') @{} 180) 'autotest|シーク|押して|ms|panicked|サーフェス|GPU のエラー'

# ---------------------------------------------------------------------------
Section '操作してから画面に出るまでの遅れ (画面の右下に小さな窓が出て、自動で閉じます。20 秒ほど)'
Log '前の順は 1.1.0 までの描き方、新しい順は今の描き方 (小さいほど速い。モニターそのものの遅れは入らない)。マウスは動かさず、窓の中の 1 行だけを読む'
$r = Run $latency @() @{} 120
LogRun '画面の遅れ' $r
if ($r.Out -match '新しい順: 真ん中 ([\d.]+) ms') {
    $new = [double]$Matches[1]
    if ($r.Out -match '前の順: 真ん中 ([\d.]+) ms' -and $new -gt [double]$Matches[1] + 2) { Mark '画面の遅れ' '新しい順のほうが遅い' }
} elseif ($r.Out -notmatch 'この画面では測れません') { Mark '画面の遅れ' '測れませんでした' }

Section '音声の出力 (WASAPI の排他モード → 共有モード、無音で 2 秒ずつ。音は出ません)'
# 既定の出力デバイスを排他モードで開けるか (Windows の設定で排他モードを許可していなければ共有モードに戻るのが正しい)。この PC の設定は変えない
LogRun '既定のデバイス' (Run $editor @($proj, '--autotest', (Join-Path $shots 'audio_output.png'), '--autotest-audio-output') @{} 180) 'autotest|出力|排他|共有|kHz|途切れ|注意|失敗|panicked'

# ---------------------------------------------------------------------------
Section '音声編集の重さ (100 トラックの曲を流しながら画面を動かす。音は聞こえない大きさにしてあります)'
# 音声 50 本と楽器 50 本に、イコライザー・コンプレッサー・リバーブを掛けた曲。「エンジン」は音を作る計算が使った時間の割合 (100% に近いと途切れる)、
# 「途切れ」は間に合わなかった回数。コマ/秒は画面の描画
LogRun '再生しながら画面を動かす' (Run $daw @($song, '--autotest-bench') @{} 240) '画面の描画|^bench|失敗|panicked|GPU のエラー'
$o = Join-Path $work 'out\song.wav'
Remove-Item $o -ErrorAction SilentlyContinue
LogRun '書き出し (1 分の曲を WAV に)' (Run $daw @('--render', $song, $o) @{} 300) '失敗|panicked|error|できません'
if (Test-Path $o) { Log ("   できたファイル {0:N0} MB" -f ((Get-Item $o).Length / 1MB)) } else { Mark '曲の書き出し' 'ファイルができていません' }
Remove-Item $o -ErrorAction SilentlyContinue

# ---------------------------------------------------------------------------
Section 'まとめ'
# この手順そのものの誤り (黒い画面にしか出ない)。この手順の関数への渡し方の誤りも。Get-ChildItem などの命令が出したものは除く
# $Error は新しい順なので、起きた順に直し、同じ行のものは 1 つだけ
# 調べている間の命令の失敗も $Error に足されて、列挙が途中で止まるので、先に写しを取り、失敗を残さない形 (Ignore) で調べる
$errors = @($Error)
$own = @($errors | Where-Object { $_ -is [Management.Automation.ErrorRecord] -and (-not $_.CategoryInfo.Activity -or (Get-Command $_.CategoryInfo.Activity -CommandType Function -ErrorAction Ignore | Where-Object { -not $_.Source })) })
[array]::Reverse($own)
$told = @{}
foreach ($e in $own) {
    $n = $e.InvocationInfo.ScriptLineNumber
    if ($told[$n] -or $told.Count -ge 5) { continue }
    $told[$n] = $true
    Mark "手順の誤り ($n 行目)" "$e"
}
if ($marks.Count -eq 0) { Log '気になる所: なし' } else { Log "気になる所: $($marks.Count) 件"; foreach ($m in $marks) { Log "  ★ $m" } }
$zip = Join-Path $root 'RESULT_images.zip'
Remove-Item $zip -ErrorAction SilentlyContinue
try { Compress-Archive -Path (Join-Path $shots '*.png') -DestinationPath $zip -ErrorAction Stop; Log "画面の画像: $zip" } catch { Log "画像をまとめられません: $_" }
Log ("終了 {0:yyyy-MM-dd HH:mm:ss} (かかった時間 {1:N0} 分)" -f (Get-Date), ((Get-Date) - $started).TotalMinutes)
Log "結果のファイル: $report"
