# RX 7900 XTX で、GPU で合成した書き出しの 30 フレームのうち 1 フレームだけ絵が違った件 (2026-12-23 のキット) を調べる。
# check_fx.bat から呼ぶ。Windows 標準の PowerShell 5.1 で動くように書く (PowerShell 7 の書き方は使わない)。
#
# 同じ書き出し (色補正とエフェクト、10-bit、1920x1080) を、読み方・合成の仕方を変えて何度も繰り返し、フレームごとの中身を比べる。
#   A   DirectX 12 で読む・GPU で合成 (違いが出たときと同じ)
#   A2  A と同じで、読んだ素材の絵の中身 (ハッシュ) も記録する → 読み込みと合成のどちらの問題か分かる
#   B   CPU で読む・GPU で合成
#   C   DirectX 12 で読む・CPU で合成
#   D   Vulkan で読む・GPU (Vulkan) で合成
#   E   A と同じで、GPU への命令を細かく分けて出す
#   F   A と同じで、長く (0〜8 秒) 書き出す
# 違うフレームがあれば、その絵と正しい絵を PNG で、動画も RESULT_FX_images.zip に入れる。結果は RESULT_FX.txt。
# この PC の設定は変えない (設定・キャッシュは展開したフォルダの work の中)。
param([double]$Scale = 1.0, [string]$Only = '', [int]$TestBlank = 0)

$ErrorActionPreference = 'Continue'
[Console]::OutputEncoding = New-Object System.Text.UTF8Encoding($false)
$root = Split-Path -Parent $PSScriptRoot
$bin = Join-Path $root 'bin'
$media = Join-Path $root 'media'
$work = Join-Path $root 'work'
$out = Join-Path $work 'out'
$shots = Join-Path $work 'images'
foreach ($d in @($work, $out, $shots, "$work\appdata", "$work\localappdata")) { New-Item -ItemType Directory -Force $d | Out-Null }
# 前に実行した分の絵が混ざらないように (このフォルダの中の、自分で作ったものだけ)
Get-ChildItem -File $shots | Remove-Item
Get-ChildItem -File $out | Remove-Item
$env:APPDATA = "$work\appdata"
$env:LOCALAPPDATA = "$work\localappdata"
$env:PATH = "$bin;$env:PATH"
Get-ChildItem -Recurse -File $root -ErrorAction SilentlyContinue | Unblock-File -ErrorAction SilentlyContinue
Get-ChildItem env: | Where-Object { $_.Name -like 'LEMONTEAVIDEO_*' } | ForEach-Object { Remove-Item "env:$($_.Name)" }

$cli = Join-Path $bin 'lemonteavideo-cli.exe'
$ffmpeg = Join-Path $bin 'ffmpeg.exe'
$report = Join-Path $root 'RESULT_FX.txt'
$lines = New-Object System.Collections.Generic.List[string]
$utf8bom = New-Object System.Text.UTF8Encoding($true)
function Log([string]$s) {
    $lines.Add($s)
    Write-Host $s
    [IO.File]::WriteAllLines($report, $lines, $utf8bom)
}

# 外のプログラムを実行する。$envs は一時的に設定する環境変数。作業フォルダは work\out
function Run([string]$exe, [string[]]$argv, [hashtable]$envs = @{}, [int]$timeoutSec = 600) {
    $so = Join-Path $work 'stdout.txt'
    $se = Join-Path $work 'stderr.txt'
    foreach ($k in $envs.Keys) { Set-Item "env:$k" ([string]$envs[$k]) }
    $quoted = @()
    foreach ($a in $argv) { if ($a -match '[\s"]' -or $a -eq '') { $quoted += '"' + ($a -replace '"', '\"') + '"' } else { $quoted += $a } }
    $sw = [Diagnostics.Stopwatch]::StartNew()
    $code = -1
    try {
        $p = Start-Process -FilePath $exe -ArgumentList ($quoted -join ' ') -NoNewWindow -PassThru -WorkingDirectory $out -RedirectStandardOutput $so -RedirectStandardError $se
        $null = $p.Handle
        if (-not $p.WaitForExit($timeoutSec * 1000)) { try { $p.Kill() } catch {} }
        $p.WaitForExit()
        $code = $p.ExitCode
    } catch { [IO.File]::WriteAllText($se, "起動できません: $_") }
    foreach ($k in $envs.Keys) { Remove-Item "env:$k" -ErrorAction SilentlyContinue }
    $o = ''; $e = ''
    if (Test-Path $so) { $o = [IO.File]::ReadAllText($so, [Text.Encoding]::UTF8) }
    if (Test-Path $se) { $e = [IO.File]::ReadAllText($se, [Text.Encoding]::UTF8) }
    return @{ Out = $o; Err = $e; Code = $code; Secs = $sw.Elapsed.TotalSeconds }
}

# 動画のフレームごとの中身 (MD5) の並び
function FrameSums([string]$name) {
    $r = Run $ffmpeg @('-hide_banner', '-v', 'error', '-y', '-i', $name, '-map', '0:v', '-f', 'framemd5', 'sums.txt')
    $s = @()
    if ($r.Code -eq 0) {
        foreach ($l in [IO.File]::ReadAllLines((Join-Path $out 'sums.txt'))) { if (-not $l.StartsWith('#')) { $s += ($l -split ',')[-1].Trim() } }
    }
    return , $s
}

# 2 つの動画のフレームごとの PSNR (dB。同じなら 999)
function FramePsnr([string]$a, [string]$b) {
    $null = Run $ffmpeg @('-hide_banner', '-v', 'error', '-i', $a, '-i', $b, '-lavfi', '[0:v][1:v]psnr=stats_file=psnr.txt', '-f', 'null', '-')
    $v = @()
    $f = Join-Path $out 'psnr.txt'
    if (Test-Path $f) {
        foreach ($l in [IO.File]::ReadAllLines($f)) {
            $m = [regex]::Match($l, 'psnr_avg:(\S+)')
            if ($m.Success) { if ($m.Groups[1].Value -eq 'inf') { $v += 999.0 } else { $v += [double]::Parse($m.Groups[1].Value, [Globalization.CultureInfo]::InvariantCulture) } }
        }
        Remove-Item $f
    }
    return , $v
}

function SavePng([string]$video, [int]$frame, [string]$png) {
    $null = Run $ffmpeg @('-hide_banner', '-v', 'error', '-y', '-i', $video, '-vf', "select=eq(n\,$frame)", '-frames:v', '1', (Join-Path $shots $png))
}

# 素材の絵の記録 (FRAME) を「素材 時刻」→ 中身 (絵がなければ none) の表に。進み具合の表示と同じ行に続くことがあるので、行の頭とは限らない
function FrameLog([string]$err) {
    $t = @{}
    foreach ($m in [regex]::Matches($err, 'FRAME (\S+) (\S+) (none|pts=\S+ \S+ \S+ hash=\S+ mean=[\d.]+)')) {
        $k = $m.Groups[1].Value + ' ' + $m.Groups[2].Value
        $v = $m.Groups[3].Value
        # 同じ時刻の絵を 2 回読んで中身が違えば、両方を残す
        if (-not $t.ContainsKey($k)) { $t[$k] = $v } elseif (-not $t[$k].Contains($v)) { $t[$k] += ' / ' + $v }
    }
    return $t
}

$script:bad = 0        # 絵が違うフレームのあった書き出しの数
$script:kept = 0       # ZIP に入れる動画の数
$refs = [ordered]@{}   # 条件ごとの、多数の書き出しと同じ 1 本

function RunCase($c) {
    if ($Only -ne '' -and $Only -ne $c.Id) { return }
    $n = [Math]::Max(2, [int][Math]::Round($c.N * $Scale))
    Log ''
    Log ("==== {0}: {1} ({2} 回)  ({3:HH:mm:ss})" -f $c.Id, $c.Name, $n, (Get-Date))
    $files = @(); $sums = @(); $logs = @(); $fails = 0
    $sw = [Diagnostics.Stopwatch]::StartNew()
    for ($i = 1; $i -le $n; $i++) {
        # 遅い PC でも終わるように、条件ごとの時間の上限
        if ($i -gt 2 -and $sw.Elapsed.TotalSeconds -gt $c.Max) { Log ("   時間がかかるので {0} 回で切り上げます" -f ($i - 1)); break }
        $f = "$($c.Id)_$i.mkv"
        $envs = @{ LEMONTEAVIDEO_DECODE_PATH = $c.Path; LEMONTEAVIDEO_GPU_SPLIT = $c.Split }
        if ($c.Log) { $envs['LEMONTEAVIDEO_FRAME_LOG'] = '1' }
        $argv = @('export', $proj, '--from', $c.From, '--duration', $c.Len, '--size', 'fhd', '--args', '-c:v ffv1 -level 3 -an', '-o', (Join-Path $out $f))
        if ($c.Cpu) { $argv += '--cpu-compose' }
        $r = Run $cli $argv $envs
        $text = $r.Out + "`n" + $r.Err
        if ($i -eq 1) { foreach ($l in ($text -split "`r`n|`r|`n")) { if ($l -match '^\s*(合成:|合成した)') { Log "   $($l.Trim())" } } }
        foreach ($l in ($text -split "`r`n|`r|`n")) { if ($l -match '失敗|開き直|panicked|[Ee]rror') { Log "   [$i 回目] $($l.Trim())" } }
        $s = @()
        if ($r.Code -eq 0 -and (Test-Path (Join-Path $out $f))) { $s = FrameSums $f }
        if ($s.Count -eq 0) { $fails++; Log "   [$i 回目] 書き出せませんでした (終了コード $($r.Code))"; continue }
        # 自己テスト: わざと 1 回分の 1 フレームを違うことにする
        if ($TestBlank -gt 0 -and $i -eq 2 -and $c.Id -eq 'A') {
            $null = Run $ffmpeg @('-hide_banner', '-v', 'error', '-y', '-i', $f, '-vf', "drawbox=color=black:t=fill:enable='eq(n\,$TestBlank)'", '-c:v', 'ffv1', '-level', '3', 'blank.mkv')
            Move-Item -Force (Join-Path $out 'blank.mkv') (Join-Path $out $f)
            $s = FrameSums $f
        }
        $files += $f; $sums += , $s
        if ($c.Log) { $logs += , (FrameLog $r.Err) }
        Write-Host ("   {0}/{1}  {2:N1} 秒" -f $i, $n, $r.Secs)
    }
    if ($files.Count -eq 0) { return }
    # フレームごとに、いちばん多い中身を「ふつう」とする
    $frames = ($sums | ForEach-Object { $_.Count } | Measure-Object -Maximum).Maximum
    $usual = @()
    for ($k = 0; $k -lt $frames; $k++) {
        $usual += ($sums | ForEach-Object { if ($k -lt $_.Count) { $_[$k] } else { '-' } } | Group-Object | Sort-Object Count -Descending | Select-Object -First 1).Name
    }
    $odd = @()
    $best = 0; $bestDiff = [int]::MaxValue
    for ($i = 0; $i -lt $files.Count; $i++) {
        $d = 0
        for ($k = 0; $k -lt $frames; $k++) { if ($k -ge $sums[$i].Count -or $sums[$i][$k] -ne $usual[$k]) { $d++ } }
        if ($d -gt 0) { $odd += $i }
        if ($d -lt $bestDiff) { $bestDiff = $d; $best = $i }
    }
    Log ("   {0} 回、{1} フレームずつ、かかった時間 {2:N0} 秒。ほかと中身の違う書き出し: {3} 回{4}" -f $files.Count, $frames, $sw.Elapsed.TotalSeconds, $odd.Count, $(if ($fails) { "、失敗 $fails 回" } else { '' }))
    foreach ($i in $odd) {
        if ($i -eq $best) { continue }
        $p = FramePsnr $files[$i] $files[$best]
        $lo = @()
        for ($k = 0; $k -lt $p.Count; $k++) { if ($p[$k] -lt 40) { $lo += $k } }
        $min = ($p | Measure-Object -Minimum).Minimum
        Log ("   [{0}] 一番低いフレーム {1:N2} dB、絵の違うフレーム (40 dB より下): {2}" -f $files[$i], $min, $(if ($lo.Count) { ($lo | Select-Object -First 12 | ForEach-Object { '{0} 番 ({1:N1} dB)' -f $_, $p[$_] }) -join '、' } else { 'なし (ごくわずかな違い)' }))
        if ($lo.Count -gt 0) {
            $script:bad++
            if ($script:kept -lt 6) {
                $script:kept++
                foreach ($k in ($lo | Select-Object -First 3)) {
                    SavePng $files[$i] $k ("{0}_{1:D3}_bad.png" -f [IO.Path]::GetFileNameWithoutExtension($files[$i]), $k)
                    SavePng $files[$best] $k ("{0}_{1:D3}_good.png" -f [IO.Path]::GetFileNameWithoutExtension($files[$i]), $k)
                }
                # 長い書き出しは大きいので、違うフレームの前後だけにする
                $st = [Math]::Max(0, $lo[0] - 5)
                $null = Run $ffmpeg @('-hide_banner', '-v', 'error', '-y', '-i', $files[$i], '-vf', "trim=start_frame=${st}:end_frame=$($lo[0] + 6)", '-c:v', 'ffv1', '-level', '3', (Join-Path $shots ("{0}_from{1}.mkv" -f [IO.Path]::GetFileNameWithoutExtension($files[$i]), $st)))
            }
        }
    }
    # 読んだ素材の絵が、ほかの回と違うか
    if ($logs.Count -gt 0) {
        $keys = $logs | ForEach-Object { $_.Keys } | Sort-Object -Unique
        $diff = 0
        foreach ($key in $keys) {
            $g = @($logs | ForEach-Object { if ($_.ContainsKey($key)) { $_[$key] } else { '(なし)' } } | Group-Object | Sort-Object Count -Descending)
            if ($g.Count -gt 1) {
                $diff++
                if ($diff -le 12) { Log ("   読んだ絵の違い: {0}" -f $key); foreach ($x in ($g | Select-Object -First 4)) { Log ("      {0} 回: {1}" -f $x.Count, $x.Name) } }
            }
        }
        Log ("   読んだ素材の絵 {0} 枚のうち、回によって中身の違うもの: {1} 枚" -f @($keys).Count, $diff)
    }
    # 多数と同じ 1 本だけ残す
    $keep = "ref_$($c.Id).mkv"
    Move-Item -Force (Join-Path $out $files[$best]) (Join-Path $out $keep)
    foreach ($f in $files) { $x = Join-Path $out $f; if (Test-Path $x) { Remove-Item $x } }
    if ($c.Len -eq '0.5') { $refs[$c.Id] = $keep }
}

$started = Get-Date
Log 'LemonTea Video Tool GPU の確かめ (色補正とエフェクトの 1 フレームの違い)'
Log ("開始 {0:yyyy-MM-dd HH:mm:ss}  フォルダ {1}" -f $started, $root)
try {
    $os = Get-CimInstance Win32_OperatingSystem
    Log ("Windows: {0} ({1})" -f $os.Caption, $os.Version)
    Log ("CPU: {0}" -f (Get-CimInstance Win32_Processor | Select-Object -First 1).Name.Trim())
    Log ("メモリ: {0:N0} GB" -f ((Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory / 1GB))
    foreach ($g in (Get-CimInstance Win32_VideoController)) { Log ("GPU: {0} / ドライバー {1}" -f $g.Name, $g.DriverVersion) }
} catch { Log "情報を読めません: $_" }

$proj = Join-Path $media 'compose_fx_run.ltvproj'
$fxText = [IO.File]::ReadAllText((Join-Path $media 'compose_fx.ltvproj'), [Text.Encoding]::UTF8)
[IO.File]::WriteAllText($proj, $fxText.Replace('__MEDIA__', $media.Replace('\', '/')), (New-Object Text.UTF8Encoding($false)))

$cases = @(
    @{ Id = 'A'; Name = 'DirectX 12 で読む・GPU で合成 (違いが出たときと同じ)'; Path = 'd3d12va'; N = 25; Max = 210 },
    @{ Id = 'A2'; Name = 'A と同じ・読んだ素材の絵も記録'; Path = 'd3d12va'; N = 25; Max = 210; Log = $true },
    @{ Id = 'B'; Name = 'CPU で読む・GPU で合成'; Path = 'cpu'; N = 12; Max = 120; Log = $true },
    @{ Id = 'C'; Name = 'DirectX 12 で読む・CPU で合成'; Path = 'd3d12va'; N = 8; Max = 120; Log = $true; Cpu = $true },
    @{ Id = 'D'; Name = 'Vulkan で読む・GPU で合成'; Path = 'vulkan'; N = 12; Max = 120; Log = $true },
    @{ Id = 'E'; Name = 'A と同じ・GPU への命令を細かく分ける'; Path = 'd3d12va'; N = 12; Max = 120; Split = '1' },
    @{ Id = 'F'; Name = 'A と同じ・長い書き出し (0〜8 秒)'; Path = 'd3d12va'; N = 4; Max = 120; From = '0'; Len = '8'; Log = $true }
)
foreach ($c in $cases) {
    if (-not $c.Split) { $c.Split = '0' }
    if (-not $c.From) { $c.From = '4.5' }
    if (-not $c.Len) { $c.Len = '0.5' }
    RunCase $c
}

Log ''
Log '==== 条件どうしの見比べ (ふつうは 40 dB 以上。読み方と合成の仕方でわずかに違うのは正しい)'
$ids = @($refs.Keys)
$base = if ($refs.Contains('C')) { 'C' } elseif ($ids.Count) { $ids[0] } else { '' }
foreach ($id in $ids) {
    if ($id -eq $base) { continue }
    $p = FramePsnr $refs[$id] $refs[$base]
    if ($p.Count -eq 0) { Log "   $id と ${base}: 比べられません"; continue }
    $min = ($p | Measure-Object -Minimum).Minimum
    $at = [array]::IndexOf($p, $min)
    Log ("   {0} と {1}: 平均 {2:N2} dB、一番低いフレーム {3:N2} dB ({4} 番)" -f $id, $base, ($p | Measure-Object -Average).Average, $min, $at)
    # いつも同じフレームが違うなら、上の「ほかの回との違い」には出ないので、ここで絵を残す
    if ($min -lt 40) {
        $script:bad++
        SavePng $refs[$id] $at ("case_{0}_{1:D3}.png" -f $id, $at)
        SavePng $refs[$base] $at ("case_{0}_{1:D3}.png" -f $base, $at)
    }
}

Log ''
if ($script:bad -gt 0) { Log ("まとめ: 絵の違うフレームが見つかりました ({0} 件)" -f $script:bad) } else { Log 'まとめ: 絵の違うフレームは見つかりませんでした' }
$zip = Join-Path $root 'RESULT_FX_images.zip'
Remove-Item $zip -ErrorAction SilentlyContinue
# 違いがなくても、条件ごとの 1 枚を入れておく
foreach ($id in $ids) { SavePng $refs[$id] 8 ("ref_{0}_008.png" -f $id) }
try { Compress-Archive -Path (Join-Path $shots '*') -DestinationPath $zip -ErrorAction Stop; Log "画像: $zip" } catch { Log "画像をまとめられません: $_" }
Log ("終了 {0:yyyy-MM-dd HH:mm:ss} (かかった時間 {1:N1} 分)" -f (Get-Date), ((Get-Date) - $started).TotalMinutes)
