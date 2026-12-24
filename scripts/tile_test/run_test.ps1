# LemonTea Video Tool の 16K〜32K (タイル) とマルチ GPU の確かめ。run_test.bat から呼ぶ。
# Windows 標準の PowerShell 5.1 で動くように書く（PowerShell 7 の書き方は使わない）。
#
# 確かめること (docs/HIGH_RES_16K_32K.md の 8 章):
#   1. GPU の一覧と P2P (nvidia-smi topo)
#   2. 試験の素材を作る: 16K (8192x6144 の 2x2) と 32K (8192x8192 の 4x2) のタイルの MKV。各タイルを NVENC で作り、title に位置
#   3. decode_bench でタイルを 1 枚として読む速さ。LEMONTEAVIDEO_TILE_GPUS で GPU の台数を変える
#   4. FFmpeg だけで、32K のタイルを GPU ごとにデコード → NVENC (-gpu)。GPU の台数を変える
#   5. コマンドライン版で 16K のタイムラインを書き出す (タイルの MKV になるか、速さ)
#   6. 32K を書き出す: 素材を CPU で読むときと、GPU のメモリに入る枚数のタイルだけを GPU で読むとき (自動) の速さと、中身が同じか
#
# 結果は RESULT.txt。設定・キャッシュ・素材は展開したフォルダの work の中に作る。

$ErrorActionPreference = 'Continue'
[Console]::OutputEncoding = New-Object System.Text.UTF8Encoding($false)
$root = Split-Path -Parent $PSScriptRoot
$bin = Join-Path $root 'bin'
$work = Join-Path $root 'work'
$media = Join-Path $work 'media'
foreach ($d in @($work, $media, "$work\appdata", "$work\localappdata", "$work\out")) { New-Item -ItemType Directory -Force $d | Out-Null }
$env:APPDATA = "$work\appdata"
$env:LOCALAPPDATA = "$work\localappdata"
$env:PATH = "$bin;$env:PATH"
Get-ChildItem -Recurse -File $root -ErrorAction SilentlyContinue | Unblock-File -ErrorAction SilentlyContinue
foreach ($k in @('LEMONTEAVIDEO_DECODE_PATH', 'LEMONTEAVIDEO_DECODE_DEVICE', 'LEMONTEAVIDEO_TILE_GPUS', 'LEMONTEAVIDEO_TILES', 'LEMONTEAVIDEO_EXPORT_TILES', 'LEMONTEAVIDEO_FFMPEG', 'LEMONTEAVIDEO_CPU_POLICY')) { Remove-Item "env:$k" -ErrorAction SilentlyContinue }
$ff = Join-Path $bin 'ffmpeg.exe'

$report = Join-Path $root 'RESULT.txt'
$lines = New-Object System.Collections.Generic.List[string]
$utf8bom = New-Object System.Text.UTF8Encoding($true)
function Log([string]$s) {
    $lines.Add($s)
    Write-Host $s
    [IO.File]::WriteAllLines($report, $lines, $utf8bom)
}
$step = 0
$steps = 6
function Section([string]$title) {
    $script:step++
    Log ''
    Log ("==== [{0}/{1}] {2}  ({3:HH:mm:ss})" -f $script:step, $steps, $title, (Get-Date))
}

function Run([string]$exe, [string[]]$argv, [hashtable]$envs = @{}, [int]$timeoutSec = 1200) {
    $so = Join-Path $work 'stdout.txt'
    $se = Join-Path $work 'stderr.txt'
    foreach ($k in $envs.Keys) { Set-Item "env:$k" ([string]$envs[$k]) }
    $quoted = @()
    foreach ($a in $argv) { if ($a -match '[\s"]' -or $a -eq '') { $quoted += '"' + ($a -replace '"', '\"') + '"' } else { $quoted += $a } }
    $sw = [Diagnostics.Stopwatch]::StartNew()
    $timedOut = $false
    $code = $null
    try {
        $p = Start-Process -FilePath $exe -ArgumentList ($quoted -join ' ') -NoNewWindow -PassThru -RedirectStandardOutput $so -RedirectStandardError $se
        $null = $p.Handle
        if (-not $p.WaitForExit($timeoutSec * 1000)) { $timedOut = $true; try { $p.Kill() } catch {} }
        $p.WaitForExit()
        $code = $p.ExitCode
    } catch {
        foreach ($k in $envs.Keys) { Remove-Item "env:$k" -ErrorAction SilentlyContinue }
        return @{ Out = ''; Err = "起動できません: $_"; Code = -1; Secs = 0; TimedOut = $false }
    }
    $sw.Stop()
    foreach ($k in $envs.Keys) { Remove-Item "env:$k" -ErrorAction SilentlyContinue }
    $o = ''; $e = ''
    if (Test-Path $so) { $o = [IO.File]::ReadAllText($so, [Text.Encoding]::UTF8) }
    if (Test-Path $se) { $e = [IO.File]::ReadAllText($se, [Text.Encoding]::UTF8) }
    return @{ Out = $o; Err = $e; Code = $code; Secs = $sw.Elapsed.TotalSeconds; TimedOut = $timedOut }
}

function LogRun([string]$label, $r, [string]$filter = '') {
    $status = if ($r.TimedOut) { '時間切れ' } elseif ($r.Code -eq 0) { 'OK' } else { "終了コード $($r.Code)" }
    Log ("-- {0}: {1}、{2:N1} 秒" -f $label, $status, $r.Secs)
    $n = 0
    foreach ($l in (($r.Out + "`n" + $r.Err) -split "`r`n|`r|`n")) {
        $t = $l.Trim()
        if ($t -eq '') { continue }
        if ($t -match '^映像 \d+/\d+ フレーム' -or $t -match '^音声(の書き込み)? \d+/\d+ フレーム') { continue }
        if ($filter -ne '' -and $t -notmatch $filter -and $r.Code -eq 0) { continue }
        Log "   $t"
        $n++
        if ($n -ge 40) { Log '   (以下略)'; break }
    }
}

# --- 1. PC と GPU ----------------------------------------------------------
Section 'PC と GPU (P2P)'
try {
    $cpu = Get-CimInstance Win32_Processor | Select-Object -First 1
    $mem = (Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory
    Log ("CPU: {0} ({1} コア / {2} スレッド)、メモリ {3:N0} GB" -f $cpu.Name.Trim(), $cpu.NumberOfCores, $cpu.NumberOfLogicalProcessors, ($mem / 1GB))
    Log ("Windows: {0} {1}" -f (Get-CimInstance Win32_OperatingSystem).Caption, (Get-CimInstance Win32_OperatingSystem).Version)
} catch { Log "PC の情報を読めません: $_" }
$smi = (Get-Command nvidia-smi.exe -ErrorAction SilentlyContinue).Source
if (-not $smi) { $smi = 'C:\Windows\System32\nvidia-smi.exe' }
$gpuCount = 0
if (Test-Path $smi) {
    $r = Run $smi @('--query-gpu=index,name,driver_version,memory.total,pcie.link.gen.max,pcie.link.width.max,pci.bus_id', '--format=csv')
    LogRun 'GPU の一覧' $r
    $gpuCount = @(($r.Out -split "`r`n|`n") | Where-Object { $_ -match '^\d+,' }).Count
    LogRun 'GPU のつながり (topo -m)' (Run $smi @('topo', '-m'))
    LogRun 'P2P の読み (topo -p2p r)' (Run $smi @('topo', '-p2p', 'r'))
    LogRun 'P2P の書き (topo -p2p w)' (Run $smi @('topo', '-p2p', 'w'))
} else {
    Log 'nvidia-smi が見つかりません'
}
if ($gpuCount -lt 1) { $gpuCount = 1 }
Log "NVIDIA の GPU: $gpuCount 台"

# --- 2. 素材 ---------------------------------------------------------------
Section '試験の素材を作る (NVENC)'
# タイル k を作る: testsrc2 の色相をタイルごとに変え、HEVC (NVENC) で 5 秒。GOP は 30 フレーム (そろえる)
function MakeTiled([string]$name, [int]$tw, [int]$th, [int]$cols, [int]$rows) {
    $out = Join-Path $media "$name.mkv"
    if (Test-Path $out) { Log "$name.mkv: もうあります"; return $out }
    $W = $tw * $cols; $H = $th * $rows
    $parts = @()
    for ($r = 0; $r -lt $rows; $r++) {
        for ($c = 0; $c -lt $cols; $c++) {
            $k = $r * $cols + $c
            $p = Join-Path $media ("{0}_tile{1}.mkv" -f $name, $k)
            $gpu = $k % $script:gpuCount
            $res = Run $ff @('-hide_banner', '-loglevel', 'error', '-y', '-f', 'lavfi', '-i', "testsrc2=s=${tw}x${th}:r=30:d=5,hue=h=$($k * 40)", '-c:v', 'hevc_nvenc', '-gpu', "$gpu", '-preset', 'p1', '-cq', '24', '-g', '30', '-bf', '0', '-forced-idr', '1', $p)
            if ($res.Code -ne 0) { LogRun "タイル $k" $res; return $null }
            $parts += $p
        }
    }
    $argv = @('-hide_banner', '-loglevel', 'error', '-y')
    foreach ($p in $parts) { $argv += @('-i', $p) }
    $argv += @('-f', 'lavfi', '-i', 'sine=f=440:d=5')
    for ($k = 0; $k -lt $parts.Count; $k++) { $argv += @('-map', "${k}:v") }
    $argv += @('-map', "$($parts.Count):a", '-c:v', 'copy', '-c:a', 'flac')
    for ($r = 0; $r -lt $rows; $r++) {
        for ($c = 0; $c -lt $cols; $c++) {
            $k = $r * $cols + $c
            $argv += @("-metadata:s:v:$k", ("title=r{0}c{1} {2}x{3} {4}x{5} {6}x{7}+{8}+{9}" -f $r, $c, $cols, $rows, $W, $H, $tw, $th, ($c * $tw), ($r * $th)))
        }
    }
    $argv += $out
    $res = Run $ff $argv
    LogRun "$name.mkv (${W}x${H}、${cols}x${rows} タイル)" $res
    foreach ($p in $parts) { Remove-Item $p -ErrorAction SilentlyContinue }
    if ($res.Code -ne 0) { return $null }
    return $out
}
$f16 = MakeTiled 'tiles16k' 8192 6144 2 2
$f32 = MakeTiled 'tiles32k' 8192 8192 4 2

# --- 3. このアプリでデコード ---------------------------------------------------
Section 'タイルを 1 枚として読む速さ (decode_bench)'
$bench = Join-Path $bin 'decode_bench.exe'
# GPU の割り当ての組み合わせ: 既定 (GPU 0 だけ)、2 台、4 台 (ある分だけ)
$assign = @(@{ Label = 'GPU 0'; Value = '0' })
if ($gpuCount -ge 2) { $assign += @{ Label = 'GPU 2 台'; Value = '0,1' } }
if ($gpuCount -ge 4) { $assign += @{ Label = 'GPU 4 台'; Value = '0,1,2,3' } }
elseif ($gpuCount -eq 3) { $assign += @{ Label = 'GPU 3 台'; Value = '0,1,2' } }
foreach ($f in @($f16, $f32)) {
    if (-not $f) { continue }
    $name = [IO.Path]::GetFileNameWithoutExtension($f)
    foreach ($a in $assign) {
        foreach ($sz in @(@('4096', '4096', 'yuv', '150'), @('16384', '16384', 'yuv', '60'), @('32768', '32768', 'yuv', '30'))) {
            if ($name -eq 'tiles16k' -and $sz[0] -eq '32768') { continue }
            $envs = @{ LEMONTEAVIDEO_DECODE_PATH = 'cuda'; LEMONTEAVIDEO_TILE_GPUS = $a.Value; LEMONTEAVIDEO_BENCH_NOHASH = '1' }
            LogRun ("{0} {1} 収める大きさ {2} ({3})" -f $name, $a.Label, $sz[0], $sz[2]) (Run $bench @($f, $sz[0], $sz[1], $sz[2], $sz[3]) $envs) '経路|first frame|fps|飛び|panicked|エラー'
        }
    }
}

# --- 4. FFmpeg だけで 32K のタイルを GPU ごとに ---------------------------------
Section 'FFmpeg: 32K のタイルを GPU ごとにデコード → NVENC'
if ($f32) {
    foreach ($n in @(1, 2, 4)) {
        if ($n -gt $gpuCount) { continue }
        foreach ($preset in @('p1', 'p4')) {
            # ファイルは 1 回だけ開き、タイル k を GPU (k mod n) でデコード (名前を付けた CUDA の装置を GPU ごとに 1 つ作り、
            # 映像トラックごとに選ぶ)。エンコーダーはフレームと同じ GPU の NVENC を使う。
            # (同じファイルを 8 回開く形・装置をトラックごとに作る形は、この PC (RTX 5090 1 枚) で 3〜5 コマ/秒と遅かった)
            $argv = @('-hide_banner', '-loglevel', 'error', '-y')
            for ($g = 0; $g -lt $n; $g++) { $argv += @('-init_hw_device', "cuda=g${g}:$g") }
            for ($k = 0; $k -lt 8; $k++) { $argv += @("-hwaccel:v:$k", 'cuda', "-hwaccel_device:v:$k", "g$($k % $n)", "-hwaccel_output_format:v:$k", 'cuda') }
            $argv += @('-i', $f32)
            for ($k = 0; $k -lt 8; $k++) { $argv += @('-map', "0:v:$k", '-c:v', 'hevc_nvenc', '-preset', $preset, '-cq', '24', '-f', 'null', '-') }
            $r = Run $ff $argv
            $fps = if ($r.Code -eq 0 -and $r.Secs -gt 0) { '{0:N1}' -f (150 / $r.Secs) } else { '-' }
            LogRun ("32K (8 タイル) GPU $n 台 HEVC $preset : 32K で約 $fps コマ/秒 (起動の時間を含む)") $r
        }
    }
} else { Log '32K の素材がないので飛ばします' }

# --- 5. 16K を書き出す ----------------------------------------------------------
Section 'コマンドライン版: 16K のタイムラインをタイルに分けて書き出す'
$cli = Join-Path $bin 'lemonteavideo-cli.exe'
if ($f16) {
    $proj = Join-Path $work 'tiles16k.ltvproj'
    LogRun 'プロジェクトを作る' (Run $cli @('multicam', '--no-sync', '-o', $proj, $f16))
    LogRun '素材の情報 (16384x12288 の 1 本になること)' (Run $cli @('probe', $f16)) 'width|height|codec'
    $out = Join-Path $work 'out\export16k.mkv'
    $r = Run $cli @('export', $proj, '-o', $out, '--args', '-c:v hevc_nvenc -preset p4 -cq 20 -b:v 0 -c:a flac', '--duration', '5')
    LogRun '16K を書き出す (HEVC p4)' $r
    if (Test-Path $out) { LogRun '書き出したファイル' (Run (Join-Path $bin 'ffprobe.exe') @('-v', 'error', '-show_entries', 'stream=index,codec_name,width,height:stream_tags=title', '-of', 'compact', $out)) }
    # (2026-12-18 に追加) GPU ごとに帯 (タイルの行) を担当する書き出し (LEMONTEAVIDEO_EXPORT_GPUS)。タイルの中身が 1 台と同じか
    if ($gpuCount -ge 2) {
        $sets = @(@{ Label = 'GPU 1 台'; Value = '' }, @{ Label = 'GPU 2 台'; Value = '0,1' })
        if ($gpuCount -ge 4) { $sets += @{ Label = 'GPU 4 台'; Value = '0,1,2,3' } }
        $md5 = @{}
        foreach ($s in $sets) {
            $o = Join-Path $work ("out\export16k_p1_{0}.mkv" -f ($s.Value -replace ',', ''))
            $envs = @{}
            if ($s.Value -ne '') { $envs['LEMONTEAVIDEO_EXPORT_GPUS'] = $s.Value }
            LogRun ("16K を書き出す (HEVC p1) {0}" -f $s.Label) (Run $cli @('export', $proj, '-o', $o, '--args', '-c:v hevc_nvenc -preset p1 -cq 24 -b:v 0 -c:a flac', '--duration', '5') $envs)
            if (Test-Path $o) {
                $sp = $o -replace '\.mkv$', '_tiles.mkv'
                $null = Run $cli @('split-tiles', $o, '-o', $sp)
                $sum = @()
                for ($k = 0; $k -lt 4; $k++) {
                    $fm = Run $ff @('-hide_banner', '-loglevel', 'error', '-i', $sp, '-map', "0:v:$k", '-f', 'framemd5', '-')
                    $sum += [string](($fm.Out -split "`r`n|`n") | Where-Object { $_ -notmatch '^#' -and $_ -ne '' } | ForEach-Object { ($_ -split ',')[-1].Trim() }) -join ''
                }
                $md5[$s.Label] = ($sum -join '|')
            }
        }
        foreach ($k in $md5.Keys) {
            if ($k -ne 'GPU 1 台') { Log ("-- {0} と GPU 1 台の書き出しのタイルの中身: {1}" -f $k, $(if ($md5[$k] -eq $md5['GPU 1 台'] -and $md5[$k]) { '同じ' } else { '違う' })) }
        }
    }
}

# --- 6. 32K を書き出す ----------------------------------------------------------
# (2026-12-24 に追加) GPU のメモリが 32 GB より少ない GPU で、自動が何枚のタイルを GPU で読むか
Section '32K のタイムラインを書き出す (素材を CPU で読む / 自動)'
if ($f32) {
    $proj = Join-Path $work 'tiles32k.ltvproj'
    LogRun 'プロジェクトを作る' (Run $cli @('multicam', '--no-sync', '-o', $proj, $f32))
    $sum = @{}
    foreach ($d in @('cpu', 'auto')) {
        $o = Join-Path $work "out\export32k_$d.mkv"
        $r = Run $cli @('export', $proj, '-o', $o, '--args', '-c:v hevc_nvenc -preset p4 -b:v 200M -g 30 -c:a flac', '--duration', '2', '--decode', $d)
        LogRun "32K を書き出す (HEVC p4、デコード $d)" $r
        if ($r.Code -eq 0 -and (Test-Path $o)) {
            $h = Run (Join-Path $bin 'ffprobe.exe') @('-v', 'quiet', '-select_streams', 'v', '-show_packets', '-show_data_hash', 'md5', '-show_entries', 'packet=data_hash', '-of', 'csv=p=0', $o)
            $sum[$d] = $h.Out.Trim()
        }
    }
    if ($sum.Count -eq 2) { Log ("-- CPU と自動の書き出しの中身: {0}" -f $(if ($sum['cpu'] -eq $sum['auto'] -and $sum['cpu']) { '同じ' } else { '違う' })) }
} else { Log '32K の素材がないので飛ばします' }

Log ''
Log ("終わり ({0:HH:mm:ss})" -f (Get-Date))
