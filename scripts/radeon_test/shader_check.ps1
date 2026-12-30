# シェーダー (GPU で絵を作る小さなプログラム) の準備の速さと、合成の試験を 1 つずつ確かめる。run_shader_check.bat から、run_test.ps1 -Shaders として呼ぶ
# (2026-12-30 の UHD 630 の結果で、合成の試験のプログラムが途中で止まったことと、新しいトランジションの再生が進まなかったことの続き)。
# make_package.ps1 -Shaders で作る小さなキットに入っている (前のテストキットは要らない)。

Log 'LemonTea Video Tool のシェーダーの確かめ'
Log ("開始 {0:yyyy-MM-dd HH:mm:ss}" -f $started)
foreach ($c in @(Get-CimInstance Win32_Processor -ErrorAction SilentlyContinue)) { Log ("CPU: {0} ({1} コア {2} スレッド)" -f $c.Name.Trim(), $c.NumberOfCores, $c.NumberOfLogicalProcessors) }
foreach ($g in @(Get-CimInstance Win32_VideoController -ErrorAction SilentlyContinue)) { Log ("GPU: {0} / ドライバー {1}" -f $g.Name, $g.DriverVersion) }

# 出力の最後の方だけ残す (ドライバーの中で止まったとき、何をしていたかを見る)
function Tail([string]$text, [int]$n) {
    $t = $text.TrimEnd()
    if ($t.Length -gt $n) { $t = '...' + $t.Substring($t.Length - $n) }
    return $t
}

# ---------------------------------------------------------------------------
Section 'シェーダーを作る時間 (ミリ秒。配布の exe と同じ、最適化ありの形で)。2 回 (2 回目は、ドライバーが覚えていれば速い)'
# 試験のプログラム (gpu_check.exe) は最適化なしなので、ずっと速く見える。測るのは pipe_bench.exe で
$pipes = Join-Path $bin 'pipe_bench.exe'
foreach ($n in 1, 2) { LogRun "DirectX 12 ($n 回目)" (Run $pipes @() @{ WGPU_BACKEND = 'dx12' } 300) }
# すべての GPU の DirectX 12 と Vulkan で作れるか (Vulkan を使わない GPU は飛ばす)
$one = 'gpu::tests::every_pipeline_builds_on_every_gpu'
$r = Run $gpuCheck @($one, '--exact', '--nocapture', '--test-threads', '1') @{} 300
LogRun 'すべての GPU と API で作れるか' $r '使わない|個のパイプラインを作れた|panicked|GPU がないので'
# 途中で止まったら、最後に書いた名前が、作っている途中だったもの
if ($r.Code -ne 0) { Log ('   止まった所まで: ' + (Tail $r.Err 900)) }

# ---------------------------------------------------------------------------
Section '合成の試験を 1 つずつ (GPU と CPU の絵を比べる。1 つが止まっても、ほかは続ける。ふだんは、前に落ちたものとシェーダーの準備のものだけ)'
$list = @()
$few = 'matches_cpu_grade_program|shaders_are_missing|pipelines_are_lazy'
foreach ($l in ((Run $gpuCheck @('gpu::', '--list') @{} 60).Out -split "`r`n|`n")) { if ($l -match '^(gpu::\S+): test$' -and ($All -or $l -match $few)) { $list += ($l -replace ': test$', '') } }
Log ("-- {0} 個" -f $list.Count)
$ok = 0; $bad = @()
foreach ($t in $list) {
    if ($t -eq $one) { continue }
    $r = Run $gpuCheck @($t, '--exact', '--nocapture', '--test-threads', '1') @{} 300
    $text = $r.Out + "`n" + $r.Err
    if ($r.Code -eq 0 -and -not $r.TimedOut) {
        $ok++
        if ($r.Secs -gt 20) { Log ("   {0}: OK、{1:N0} 秒" -f $t, $r.Secs) }
        Write-Host ("   {0}: OK ({1:N1} 秒)" -f $t, $r.Secs)
    } else {
        $bad += $t
        Log ("-- {0}: {1}、{2:N1} 秒" -f $t, $(if ($r.TimedOut) { '時間切れ' } else { "終了コード $($r.Code)" }), $r.Secs)
        foreach ($l in ((Tail $text 1500) -split "`r`n|`n")) { if ($l.Trim() -ne '') { Log ("   | " + $l.TrimEnd()) } }
    }
}
Log ("-- 通ったもの {0} 個、通らなかったもの {1} 個 {2}" -f $ok, $bad.Count, ($bad -join ' '))

# ---------------------------------------------------------------------------
Section '動画編集の画面: 新しい機能の再生 (GPU で合成、3 秒ずつ)'
# exe の名前を変えた写しで始めると、ドライバーがシェーダーを覚えていない、はじめて使うときの状態に近い (1 回目)。同じ写しでもう 1 回 (2 回目)。
# どちらも、開いてすぐに再生する (シェーダーの準備と重なる、いちばん厳しい形)。3 回目は、開いて 6 秒待ってから再生する (ふだんの使い方に近い形)
$cold = Join-Path $bin ("lemonteavideo_{0:HHmmss}.exe" -f (Get-Date))
Copy-Item $editor $cold
foreach ($p in @(@{ Name = '飾りのあるトランジション'; Proj = $projNew; At = '10'; Tag = 'decor' }, @{ Name = '形で切り替えるトランジション'; Proj = $projNew; At = '24'; Tag = 'shape' }, @{ Name = 'VR から普通の画面への切り出し'; Proj = $projNew; At = '36.5'; Tag = 'cutout' }, @{ Name = 'VR のタイムライン'; Proj = $projVr; At = '0.5'; Tag = 'vr' }, @{ Name = 'いつもの合成'; Proj = $proj; At = '4.0'; Tag = 'test' })) {
    foreach ($n in 1, 2, 3) {
        $argv = @($p.Proj, '--autotest', (Join-Path $shots "shader_$($p.Tag)$n.png"), '--at', $p.At, '--play', '3', '--no-live-switch')
        if ($n -eq 3) { $argv += @('--play-after', '6') }
        $r = Run $cold $argv @{ LEMONTEAVIDEO_DEBUG_PIPES = '1'; LEMONTEAVIDEO_DEBUG_PREVIEW = '1' } 180
        LogRun ("{0} ({1})" -f $p.Name, $(if ($n -eq 3) { '開いて 6 秒待ってから' } else { "$n 回目" })) $r '再生中のプレビュー更新|経過|プレビュー: |panicked|GPU のエラー|サーフェス'
        # シェーダーごとの時間と、プレビューの 1 枚ごとの時間を 1 行ずつに
        $made = @(); $shown = @()
        foreach ($l in ($r.Err -split "`r`n|`n")) {
            if ($l -match '^\[シェーダー\] (.*) ms') { $made += $matches[1] }
            if ($l -match '^\[プレビュー\] ([\d.]+) 秒: (\S+) (\d+) ms \(シェーダー待ち (\d+)、読み込み (-?\d+)、命令 (-?\d+)、GPU (-?\d+)') { $shown += "$($matches[1]) $($matches[2]) $($matches[3])($($matches[4])/$($matches[5])/$($matches[6])/$($matches[7]))" }
        }
        Log ("   シェーダー {0} 個: {1}" -f $made.Count, ($made -join ', '))
        Log ("   プレビュー {0} 枚 (位置・何で合成したか・ミリ秒 (シェーダー待ち/読み込み/命令/GPU)): {1}" -f $shown.Count, (($shown | Select-Object -First 30) -join ', '))
    }
}
Remove-Item $cold -ErrorAction SilentlyContinue

# ---------------------------------------------------------------------------
Section '新しい機能の書き出し (4K、GPU で合成、エンコードなし。-All のときだけ)'
$o = Join-Path $work 'out\null.mov'
if (-not $All) { Log '-- 飛ばします' } else { LogRun '新しい機能を 4K で' (Run $cli @('export', $projNew, '-o', $o, '--proxy', '--fps', '15', '--args', '-f null') @{ LEMONTEAVIDEO_PROFILE = '1' } 600) '合成|計測|書き出しました|失敗|panicked' }

Log ''
$zip = Join-Path $root 'RESULT_shaders_images.zip'
Remove-Item $zip -ErrorAction SilentlyContinue
Compress-Archive -Path (Join-Path $shots 'shader_*.png') -DestinationPath $zip -ErrorAction SilentlyContinue
Log ("終了 {0:yyyy-MM-dd HH:mm:ss} (かかった時間 {1:N0} 分)" -f (Get-Date), ((Get-Date) - $started).TotalMinutes)
Log ("結果のファイル: {0} と {1}" -f $report, $zip)
