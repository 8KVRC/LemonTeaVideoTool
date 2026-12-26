# RX 7900 XTX で、DirectX 12 で読んだ絵がたまに帯の形に壊れる件 (2026-12-26 の結果) が、直した版で出なくなったかを確かめる。check_fx.bat から呼ぶ。
# Windows 標準の PowerShell 5.1 で動くように書く (PowerShell 7 の書き方は使わない)。
#
# 分かっていること: 8K の動画を 3840x2160 に縮めるのを GPU のドライバーに任せると、400 枚に 1 枚ほど、縦横を 64 に割った帯の形に暗く・明るくなる。
# 同時に読んだ 2 本の素材に、同じ帯が出る。取り出し方を変えても減らず、Vulkan で読むと出ない。
#
# 同じ書き出し (0〜8 秒、1 回に約 600 枚) を、読み方を変えながら交互に繰り返し、読んだ絵の中身を 1 枚ずつ比べる。
#   old   前の読み方 (1.0.0 と同じ。ドライバーの縮小)。今日も同じことが起きているかを見る
#   new   DirectX 12 で読み、縮小はこのソフトの計算で行う
#   auto  次の版の「自動」(AMD の GPU では Vulkan で読む)。合成は DirectX 12
# 前の確かめと条件をそろえて、奇数の巡では合成の命令を細かく分け、偶数の巡では分けない。
# 結果は RESULT_FX.txt と、違う絵の RESULT_FX_images.zip。この PC の設定は変えない (設定・キャッシュは展開したフォルダの work の中)。
#   -Rounds 回数  -MaxMinutes この分数を過ぎたら切り上げ  -Only old,new (絞る)  -SelfTest (絵の違いの調べ方の確認。わざと 1 枚違うことにする)
param([int]$Rounds = 12, [double]$MaxMinutes = 18, [string]$Only = '', [switch]$SelfTest)

$ErrorActionPreference = 'Continue'
[Console]::OutputEncoding = New-Object System.Text.UTF8Encoding($false)
$root = Split-Path -Parent $PSScriptRoot
$bin = Join-Path $root 'bin'
$media = Join-Path $root 'media'
$work = Join-Path $root 'work'
$out = Join-Path $work 'out'
$odd = Join-Path $work 'odd'
$img = Join-Path $work 'images'
foreach ($d in @($work, $out, $odd, $img, "$work\appdata", "$work\localappdata")) { New-Item -ItemType Directory -Force $d | Out-Null }
# このフォルダの中の、前に自分で作ったものだけ
Get-ChildItem -File $out, $odd, $img | Remove-Item
$env:APPDATA = "$work\appdata"
$env:LOCALAPPDATA = "$work\localappdata"
$env:PATH = "$bin;$env:PATH"
Get-ChildItem -Recurse -File $root -ErrorAction SilentlyContinue | Unblock-File -ErrorAction SilentlyContinue
Get-ChildItem env: | Where-Object { $_.Name -like 'LEMONTEAVIDEO_*' } | ForEach-Object { Remove-Item "env:$($_.Name)" }

$cli = Join-Path $bin 'lemonteavideo-cli.exe'
$ffmpeg = Join-Path $bin 'ffmpeg.exe'
$report = Join-Path $root 'RESULT_FX.txt'
$zip = Join-Path $root 'RESULT_FX_images.zip'
Remove-Item $zip, (Join-Path $work 'ref_*.txt') -ErrorAction SilentlyContinue
$lines = New-Object System.Collections.Generic.List[string]
$utf8bom = New-Object System.Text.UTF8Encoding($true)
function Log([string]$s) {
    $lines.Add($s)
    Write-Host $s
    [IO.File]::WriteAllLines($report, $lines, $utf8bom)
}

# 外のプログラムを、終わるまで待って実行する (途中で止めると GPU の仕事が残ることがあるので、時間の上限は長くする)
function Run([string]$exe, [string[]]$argv, [hashtable]$envs = @{}) {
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
        if (-not $p.WaitForExit(900000)) { try { $p.Kill() } catch {} }
        $p.WaitForExit()
        $code = $p.ExitCode
    } catch { [IO.File]::WriteAllText($se, "起動できません: $_") }
    foreach ($k in $envs.Keys) { Remove-Item "env:$k" -ErrorAction SilentlyContinue }
    $o = ''; $e = ''
    if (Test-Path $so) { $o = [IO.File]::ReadAllText($so, [Text.Encoding]::UTF8) }
    if (Test-Path $se) { $e = [IO.File]::ReadAllText($se, [Text.Encoding]::UTF8) }
    return @{ Text = $o + "`n" + $e; Code = $code; Secs = $sw.Elapsed.TotalSeconds }
}

# 記録の集まりから、絵ごとに一番多い中身を選ぶ (同じ読み方なら、正しい絵はいつも同じ)
function Majority($logs) {
    $count = @{}
    foreach ($t in $logs) { foreach ($k in $t.Keys) { if (-not $count.ContainsKey($k)) { $count[$k] = @{} }; $h = $t[$k][0]; $count[$k][$h] = 1 + [int]$count[$k][$h] } }
    $right = @{}
    foreach ($k in $count.Keys) { $right[$k] = ($count[$k].GetEnumerator() | Sort-Object Value -Descending | Select-Object -First 1).Key }
    return $right
}

$cases = @(
    @{ Id = 'old'; Name = 'DirectX 12: 前の読み方 (1.0.0 と同じ)'; Path = 'd3d12va'; Read = 'ffmpeg' },
    @{ Id = 'new'; Name = 'DirectX 12: 縮小をこのソフトの計算にしたもの'; Path = 'd3d12va'; Read = 'own' },
    @{ Id = 'auto'; Name = '次の版の「自動」'; Path = 'auto'; Read = 'own' }
)
$order = 'old', 'new', 'auto', 'new', 'auto', 'new'
$byId = @{}
foreach ($c in $cases) {
    if (-not $c.From) { $c.From = '0' }
    if (-not $c.Len) { $c.Len = '8' }
    $c.Runs = 0; $c.Frames = 0; $c.Secs = 0.0; $c.Fails = 0; $c.Tags = @(); $c.Ref = ''; $c.Dev = ''
    $c.Logs = New-Object System.Collections.Generic.List[object]
    $byId[$c.Id] = $c
}

$started = Get-Date
Log 'LemonTea Video Tool GPU の確かめ 3 (DirectX 12 の縮小を直した版)'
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

# 交互に繰り返す (温度やほかの仕事の影響が、どの取り出し方にも同じように入るように)
$shown = @{}
$sw = [Diagnostics.Stopwatch]::StartNew()
for ($round = 1; $round -le $Rounds; $round++) {
    if ($round -gt 2 -and $sw.Elapsed.TotalMinutes -gt $MaxMinutes) { Log ("時間がかかるので {0} 巡で切り上げます" -f ($round - 1)); break }
    # 同じ読み方の結果が 3 回分たまったら、正しい絵の一覧を渡して、違う絵が出たらその中身も残す
    foreach ($c in $cases) {
        if ($c.Ref -or $c.Logs.Count -lt 3) { continue }
        $right = Majority $c.Logs
        $keys = @($right.Keys | Sort-Object)
        if ($SelfTest) { $right[$keys[10]] = '0000000000000000' }
        $c.Ref = Join-Path $work "ref_$($c.Id).txt"
        [IO.File]::WriteAllLines($c.Ref, [string[]]@($keys | ForEach-Object { "$_ $($right[$_])" }))
    }
    foreach ($id in $order) {
        $c = $byId[$id]
        if ($Only -ne '' -and ($Only -split ',') -notcontains $id) { continue }
        $f = "$id.mkv"
        $split = '0'; if ($round % 2) { $split = '1' }
        $tag = "$round 巡目・" + $(if ($split -eq '1') { '分ける' } else { '分けない' })
        $envs = @{ LEMONTEAVIDEO_DECODE_PATH = $c.Path; LEMONTEAVIDEO_D3D12_READ = $c.Read; LEMONTEAVIDEO_GPU_SPLIT = $split; LEMONTEAVIDEO_FRAME_LOG = '1' }
        if ($c.Ref) { $envs['LEMONTEAVIDEO_FRAME_REF'] = $c.Ref }
        $r = Run $cli @('export', $proj, '--from', $c.From, '--duration', $c.Len, '--size', 'fhd', '--args', '-c:v ffv1 -level 3 -an', '-o', (Join-Path $out $f)) $envs
        $text = $r.Text -split "`r`n|`r|`n"
        if (-not $shown[$id]) { foreach ($l in $text) { if ($l -match '^\s*(合成:|デコード)') { Log ("   [{0}] {1}" -f $id, $l.Trim()) } }; $shown[$id] = $true }
        foreach ($l in $text) { if ($l -match '失敗|開き直|応答がありません|panicked|[Ee]rror') { Log ("   [{0} {1} 巡目] {2}" -f $id, $round, $l.Trim()) } }
        if ($r.Code -ne 0) { $c.Fails++; Log ("   [{0} {1} 巡目] 書き出せませんでした (終了コード {2})" -f $id, $round, $r.Code); continue }
        $c.Runs++; $c.Secs += $r.Secs
        # 素材の絵の記録 (FRAME) を「素材 時刻」→ 中身に。進み具合の表示と同じ行に続くことがあるので、行の頭とは限らない
        $t = @{}
        foreach ($x in [regex]::Matches($r.Text, 'FRAME (\S+) (\S+) pts=\S+ (\S+ \S+) hash=(\S+) mean=([\d.]+)( ODD[^\r\n]*)?')) {
            $t[$x.Groups[1].Value + ' ' + $x.Groups[2].Value] = @($x.Groups[4].Value, $x.Groups[5].Value, $x.Groups[6].Value.Trim(), $x.Groups[3].Value)
        }
        if ($SelfTest -and $id -eq 'old' -and $round -eq 2 -and $t.Count -gt 3) { $t[@($t.Keys | Sort-Object)[3]][0] = 'ffffffffffffffff' }
        $c.Frames += $t.Count
        $c.Logs.Add($t)
        $c.Tags += $tag
        Remove-Item (Join-Path $out $f) -ErrorAction SilentlyContinue
        Write-Host ("  {0,2}/{1} 巡目  {2,-8} {3,5:N1} 秒  {4}" -f $round, $Rounds, $id, $r.Secs, $tag)
    }
}

# 読み方ごとに、一番多い中身を正しい絵とする (同じ読み方なら、正しい絵はいつも同じ)
Log ''
Log '==== 結果: 読んだ絵の中身'
$bad = @{}
foreach ($c in $cases) {
    if (-not $c.Logs.Count) { continue }
    $right = Majority $c.Logs
    $mean = @{}
    foreach ($t in $c.Logs) { foreach ($k in $t.Keys) { if (-not $mean.ContainsKey($k) -and $t[$k][0] -eq $right[$k]) { $mean[$k] = $t[$k][1] } } }
    $list = @(); $n = 0
    foreach ($t in $c.Logs) {
        $n++
        foreach ($k in ($t.Keys | Sort-Object)) { if ($t[$k][0] -ne $right[$k]) { $list += ("{0}  {1}  明るさ {2} (正しい絵 {3}) {4} ({5})" -f $c.Tags[$n - 1], $k, $t[$k][1], $mean[$k], $t[$k][2], $t[$k][3]) } }
    }
    $bad[$c.Id] = $list
    # 開発用の PC で読んだ絵の一覧があれば、それとも比べる (GPU が違っても同じ絵になるか)
    $dev = Join-Path $media "dev_$($c.Id).txt"
    if (Test-Path $dev) {
        $same = 0; $all = 0
        foreach ($l in [IO.File]::ReadAllLines($dev)) { $i = $l.LastIndexOf(' '); if ($i -le 0) { continue }; $k = $l.Substring(0, $i); if ($right.ContainsKey($k)) { $all++; if ($right[$k] -eq $l.Substring($i + 1)) { $same++ } } }
        $c.Dev = "開発用の PC の絵とまったく同じ $same / $all"
    }
}
foreach ($c in $cases) {
    if (-not $c.Logs.Count) { continue }
    $list = @($bad[$c.Id])
    Log ("{0}: {1} 回・{2} 枚のうち、中身の違う絵 {3} 枚  (1 回 {4:N1} 秒{5})  {6}" -f $c.Id, $c.Runs, $c.Frames, $list.Count, ($c.Secs / [Math]::Max(1, $c.Runs)), $(if ($c.Fails) { "、失敗 $($c.Fails) 回" } else { '' }), $c.Name)
    if ($c.Dev) { Log "     $($c.Dev)" }
    foreach ($l in ($list | Select-Object -First 40)) { Log "     $l" }
    if ($list.Count -gt 40) { Log ("     … ほか {0} 枚" -f ($list.Count - 40)) }
}
Log ''
Log 'まとめ (中身の違う絵の割合)'
foreach ($c in $cases) {
    if (-not $c.Logs.Count) { continue }
    $n = @(0, 0); $all = @(0, 0)
    for ($k = 0; $k -lt $c.Logs.Count; $k++) { $all[[int]($c.Tags[$k] -like '*分けない')] += $c.Logs[$k].Count }
    foreach ($l in @($bad[$c.Id])) { if ($l) { $n[[int](($l -split '  ')[0] -like '*分けない')]++ } }
    Log ("  {0,-8} {1:N3} %  合成の命令を細かく分ける {2} / {3}・分けない {4} / {5}" -f $c.Id, (100.0 * ($n[0] + $n[1]) / [Math]::Max(1, $c.Frames)), $n[0], $all[0], $n[1], $all[1])
}

# 違う絵: 全体の縮小と、はじめの 8 枚は中身そのまま (圧縮で変わらない形式)
$dumps = @(Get-ChildItem $odd -Filter '*.yuv' | Sort-Object LastWriteTime)
$n = 0
foreach ($d in $dumps) {
    $size = [regex]::Match($d.Name, '_(\d+x\d+)\.yuv$').Groups[1].Value
    $in = @('-hide_banner', '-v', 'error', '-y', '-f', 'rawvideo', '-pixel_format', 'yuv420p', '-video_size', $size, '-i', $d.FullName, '-frames:v', '1')
    $null = Run $ffmpeg ($in + @('-vf', 'scale=1280:-2:flags=neighbor', (Join-Path $img ($d.BaseName + '.png'))))
    if ($n -lt 8) { $null = Run $ffmpeg ($in + @('-c:v', 'ffv1', '-level', '3', (Join-Path $img ($d.BaseName + '.mkv')))) }
    $n++
    Remove-Item $d.FullName -ErrorAction SilentlyContinue
}
if (@(Get-ChildItem -File $img).Count) {
    Compress-Archive -Path (Join-Path $img '*') -DestinationPath $zip -Force
    Log ("中身の違う絵 {0} 枚を {1} に入れました" -f $n, $zip)
} else { Log '中身の違う絵の画像はありません (RESULT_FX_images.zip は作りません)' }
Remove-Item $proj -ErrorAction SilentlyContinue
Log ("終了 {0:yyyy-MM-dd HH:mm:ss} (かかった時間 {1:N1} 分)" -f (Get-Date), ((Get-Date) - $started).TotalMinutes)
