# リリースの説明文 (Markdown) を作る: CHANGELOG.md のその版の節に、ダウンロードするファイルの選び方を付ける。
#
# 使い方:
#   pwsh scripts/release_notes.ps1 -Version 1.0.0 -Out target/release_notes.md
#
# .github/workflows/release.yml が、下書きのリリースの本文に使う。CHANGELOG.md にその版の節がなければ止まる。
param(
    [Parameter(Mandatory)][string]$Version,
    [Parameter(Mandatory)][string]$Out
)
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path

# 「## [版] - 日付」から、次の「## [」の手前まで
$lines = [IO.File]::ReadAllText((Join-Path $repo 'CHANGELOG.md'), [Text.Encoding]::UTF8) -split '\r?\n'
$head = "^## \[$([regex]::Escape($Version))\]"
$start = -1
for ($i = 0; $i -lt $lines.Count; $i++) { if ($lines[$i] -match $head) { $start = $i; break } }
if ($start -lt 0) { throw "CHANGELOG.md に版 $Version の節 (## [$Version] - 日付) がありません" }
if ($lines[$start] -notmatch '\d{4}-\d{2}-\d{2}') { Write-Warning "CHANGELOG.md の版 $Version に日付がありません: $($lines[$start])" }
$end = $start + 1
while ($end -lt $lines.Count -and $lines[$end] -notmatch '^## \[') { $end++ }
$changes = ($lines[($start + 1)..($end - 1)] -join "`n").Trim()
if (-not $changes) { throw "CHANGELOG.md の版 $Version の節が空です" }
# リリースの画面では相対パスのリンクが切れるので、その版のファイルへのリンクにする
$changes = [regex]::Replace($changes, '\]\((?!https?://|#)([^)]+)\)', "](https://github.com/8KVRC/LemonTeaVideoTool/blob/v$Version/`$1)")
# 絵 (<img src="...">) も
$changes = [regex]::Replace($changes, '(<img [^>]*src=")(?!https?://)([^"]+)"', "`$1https://raw.githubusercontent.com/8KVRC/LemonTeaVideoTool/v$Version/`$2`"")

$name = "LemonTeaVideoTool-v$Version-win64"
$text = @"
<!--
公開する前に (この欄は表示されません):
- 開発の PC で scripts/package.ps1 -Kind release を実行して作った、CUDA 入りの .7z (.sha256 も) を足す
- scripts/benchmark/package.ps1 で作ったベンチマークの .7z (.sha256 も) を足す。足さないなら、下の表の行を消す
-->
## ダウンロード

| ファイル | 内容 |
|---|---|
| ``$name.7z`` | 普通はこちらを選んでください |
| ``$name-nocuda.7z`` | NVIDIA の CUDA を入れていない小さい版です。自動文字起こしが Vulkan か CPU になるほかは同じです |
| ``LemonTeaVideoTool-Benchmark-v$Version-win64.7z`` | お使いの PC で動画編集がどのくらい快適かを測るベンチマークです (試験用の動画が入っています) |

Windows 11 (64 ビット) 用です。7z は Windows 11 のエクスプローラーで展開できます。展開したフォルダの ``lemonteavideo.exe`` を起動します (インストールは不要)。名前の最後が ``.sha256`` のものは、それぞれのファイルの SHA-256 です。

## この版の内容

$changes
"@
$text = $text.Replace("`r`n", "`n").TrimEnd() + "`n"
$dir = Split-Path -Parent $Out
if ($dir) { New-Item -ItemType Directory -Force $dir | Out-Null }
$full = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Out)
[IO.File]::WriteAllText($full, $text, (New-Object Text.UTF8Encoding($false)))
Write-Host "説明文: $full ($($text.Length) 文字)"
