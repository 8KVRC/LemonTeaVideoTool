# ベンチマークの 7z を作る。
#
# 使い方:
#   cargo build --release -p lemonteavideo-bench
#   py -I -X utf8 scripts/benchmark/make_data.py <元の映像のフォルダ> --credit "..."     # 素材 (target/bench_data)
#   pwsh scripts/benchmark/package.ps1                                                  # dist/LemonTeaVideoTool-Benchmark-v<版>-win64.7z (仮の素材なら名前に -provisional が付く)
#
# LZMA2 の圧縮レベル 9。動画 (data の .mp4 と .mkv) だけは無圧縮で入れる (もう縮まないうえ、展開が速い)。
# 高速編集・変換・MCP・コマンドライン版・文字起こし (CUDA) は入れない。あるファイルは上書きしない
param(
    [string]$Data = '',
    [string]$OutDir = '',
    [switch]$NoArchive
)
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
if (-not $Data) { $Data = Join-Path $repo 'target\bench_data' }
if (-not $OutDir) { $OutDir = Join-Path $repo 'dist' }
# 相対パスでも、途中でフォルダを移る (Push-Location) ので絶対パスにしておく
$Data, $OutDir = $Data, $OutDir | ForEach-Object { $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($_) }
function Need([string]$p) { if (-not (Test-Path $p)) { throw "見つかりません: $p" } }

$sevenZip = (Get-Command 7z -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1).Source
if (-not $sevenZip) { $sevenZip = Join-Path $env:ProgramFiles '7-Zip\7z.exe' }
if (-not $NoArchive -and -not (Test-Path $sevenZip)) { throw '7z.exe が見つかりません (7-Zip か NanaZip を入れてください)' }

$ver = ([regex]'(?ms)^\[workspace\.package\].*?^version\s*=\s*"([^"]+)"').Match([IO.File]::ReadAllText((Join-Path $repo 'Cargo.toml'))).Groups[1].Value
if (-not $ver) { throw 'Cargo.toml に版がありません' }
Need (Join-Path $Data 'data.json')
$manifest = [IO.File]::ReadAllText((Join-Path $Data 'data.json'), [Text.Encoding]::UTF8) | ConvertFrom-Json
$name = "LemonTeaVideoTool-Benchmark-v$ver$(if ($manifest.provisional) { '-provisional' })-win64"
$stage = Join-Path $repo "target\bench_stage\$name"
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }  # target の中だけ
New-Item -ItemType Directory -Force $stage | Out-Null

# ---- exe (元のファイルより古ければ止まる)
$exe = Join-Path $repo 'target\release\lemonteavideo-benchmark.exe'; Need $exe
$dep = ([IO.File]::ReadAllText([IO.Path]::ChangeExtension($exe, '.d')) -split '\r?\n')[0]
$built = (Get-Item $exe).LastWriteTimeUtc
foreach ($f in ($dep.Substring($dep.IndexOf('.exe: ') + 6) -replace '\\ ', "`0" -split ' ')) {
    $f = $f -replace "`0", ' '
    if ($f -and (Get-Item -LiteralPath $f).LastWriteTimeUtc -gt $built) { throw "exe が古い: $f の方が新しい。cargo build --release -p lemonteavideo-bench" }
}
Copy-Item $exe $stage
# ---- FFmpeg・VC++・フォント・ライセンス
$ff = Join-Path $repo 'deps\ffmpeg\bin'
Get-ChildItem $ff -Filter '*.dll' | Copy-Item -Destination $stage
foreach ($f in 'ffmpeg.exe', 'ffprobe.exe') { $p = Join-Path $ff $f; Need $p; Copy-Item $p $stage }
foreach ($f in 'vcruntime140.dll', 'vcruntime140_1.dll', 'msvcp140.dll') { $p = Join-Path $env:WINDIR "System32\$f"; Need $p; Copy-Item $p $stage }
New-Item -ItemType Directory -Force (Join-Path $stage 'fonts') | Out-Null
Copy-Item (Join-Path $repo 'assets\fonts\NotoSansCJK-Regular.ttc') (Join-Path $stage 'fonts')
& py -I (Join-Path $repo 'scripts\make_licenses.py') (Join-Path $stage 'licenses') '--no-cuda'
if ($LASTEXITCODE -ne 0) { throw 'licenses を作れません' }
# ---- 素材 (使うファイルだけ)
New-Item -ItemType Directory -Force (Join-Path $stage 'data\proxies') | Out-Null
Copy-Item (Join-Path $Data 'data.json') (Join-Path $stage 'data')
foreach ($c in $manifest.cams) {
    Copy-Item (Join-Path $Data "proxies\$($c.proxy)") (Join-Path $stage 'data\proxies')
    foreach ($m in '2K', '2.5K', '4K', '8K') {
        New-Item -ItemType Directory -Force (Join-Path $stage "data\$m") | Out-Null
        Copy-Item (Join-Path $Data "$m\$($c.file)") (Join-Path $stage "data\$m")
    }
}
# ---- 説明 (UTF-8 の BOM 付き・CRLF)
$credit = if ($manifest.provisional) { '(仮の素材です。点数は参考です)' } else { [IO.File]::ReadAllText((Join-Path $PSScriptRoot 'credit_ja.txt'), [Text.Encoding]::UTF8).TrimEnd() }
$t = [IO.File]::ReadAllText((Join-Path $PSScriptRoot 'readme_ja.txt'), [Text.Encoding]::UTF8).Replace('{TITLE}', $ver).Replace('{CREDIT}', $credit)
[IO.File]::WriteAllText((Join-Path $stage 'はじめにお読みください.txt'), $t.Replace("`r`n", "`n").Replace("`n", "`r`n"), (New-Object Text.UTF8Encoding($true)))
Write-Host ("フォルダ: {0} ({1:N0} MB)" -f $stage, ((Get-ChildItem -Recurse -File $stage | Measure-Object Length -Sum).Sum / 1MB))
if ($NoArchive) { return }

New-Item -ItemType Directory -Force $OutDir | Out-Null
$out = Join-Path $OutDir "$name.7z"
if (Test-Path $out) { throw "もうあります (上書きしません): $out" }
& $sevenZip a -t7z -m0=lzma2 -mx=9 -bso0 -bsp0 '-xr!*.mp4' '-xr!*.mkv' $out $stage
if ($LASTEXITCODE -ne 0) { throw "7z を作れません (終了コード $LASTEXITCODE)" }
Push-Location (Split-Path $stage)
try { & $sevenZip a -t7z -mx=0 -bso0 -bsp0 -r $out "$name\*.mp4" "$name\*.mkv" } finally { Pop-Location }
if ($LASTEXITCODE -ne 0) { throw "動画を入れられません (終了コード $LASTEXITCODE)" }
& $sevenZip t -bso0 -bsp0 $out
if ($LASTEXITCODE -ne 0) { throw "作った 7z が壊れています (終了コード $LASTEXITCODE)" }
$want = @(Get-ChildItem -Recurse -File $stage -Include '*.mp4', '*.mkv').Count
$got = @(& $sevenZip l -ba -slt $out | Select-String '^Path = .*\.(mp4|mkv)$').Count
if ($got -ne $want) { throw "7z に入った動画が $got 本しかありません ($want 本のはず)" }
$size = (Get-Item $out).Length
Write-Host ("配布物: {0} ({1:N0} MB)" -f $out, ($size / 1MB))
if ($size -ge 2GB) { Write-Warning 'GitHub のリリースに添付できる大きさ (1 ファイル 2 GB 未満) を超えています' }
$h = (Get-FileHash -Algorithm SHA256 $out).Hash.ToLowerInvariant()
[IO.File]::WriteAllText("$out.sha256", "$h *$(Split-Path -Leaf $out)`n", (New-Object Text.UTF8Encoding($false)))
Write-Host "SHA-256: $h"
