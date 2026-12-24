# FFmpeg の LGPL 共有ビルドを取ってきて deps/ffmpeg に展開する (ビルドと配布に使う。.cargo/config.toml の FFMPEG_DIR)。
#
# 使い方:
#   pwsh scripts/fetch_ffmpeg.ps1                      # 下の固定の URL から取って SHA-256 を確かめて展開
#   pwsh scripts/fetch_ffmpeg.ps1 -Zip <手元の ZIP>     # ダウンロードせずに手元の ZIP を確かめて展開
#   pwsh scripts/fetch_ffmpeg.ps1 -Force               # deps/ffmpeg があっても入れ直す
#   pwsh scripts/fetch_ffmpeg.ps1 -HashOnly -Zip <ZIP> # ZIP の SHA-256 を出すだけ (固定値を決めるとき)
#
# 版は固定する。BtbN/FFmpeg-Builds の古いビルドは消えていくので、配ったものと同じ ZIP を
# このプロジェクトの GitHub のリリースに添付して、そこから取る (LGPL の「ソースを入手できるようにする」義務の控えにもなる。
# docs/DEVELOPMENT.md の「配布物を作る」)。添付したら $PinnedUrl と $PinnedSha256 を埋める。
#
# 今の版は ffmpeg version n9.1-34-g0cad0744d7-20261210 (BtbN の autobuild-2026-12-10-15-30 の
# ffmpeg-n9.1-34-g0cad0744d7-win64-lgpl-shared-9.1.zip。中身は開発の PC の deps/ffmpeg と 225 ファイルすべて同じ)。
# 2026-12-22 に、この ZIP と同じ版の FFmpeg のソース (ffmpeg-n9.1-34-g0cad0744d7-source.tar.gz) を、リリース
# deps-ffmpeg-n9.1-20261210 に添付した。リポジトリが Private のあいだは、認証がないと取れない。
# 環境変数 GITHUB_TOKEN か GH_TOKEN があれば、それを使って GitHub の API から取る (CI は自動で渡す。手元では先に
# $env:GH_TOKEN = gh auth token)。トークンを送る先は api.github.com の、このリポジトリのリリースだけ。
param(
    [string]$Zip = "",
    [string]$Url = "",
    [string]$Sha256 = "",
    [string]$Dest = "$PSScriptRoot\..\deps\ffmpeg",
    [switch]$Force,
    [switch]$HashOnly
)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue' # 進み具合の表示があると、ダウンロードが遅くなる

# ---- 固定の版 (GitHub のリリース deps-ffmpeg-n9.1-20261210 に添付したもの) ----
$PinnedVersion = 'n9.1-34-g0cad0744d7-20261210'
$PinnedUrl = 'https://github.com/8KVRC/LemonTeaVideoTool/releases/download/deps-ffmpeg-n9.1-20261210/ffmpeg-n9.1-34-g0cad0744d7-win64-lgpl-shared-9.1.zip'
$PinnedSha256 = '508e7eeb8d723aab0d25f4a21d5c3a72f003acdd14540dcef8a90b4b7b9fa3de'
# -----------------------------------------------------------------------

# このリポジトリのリリースの添付を、トークンで GitHub の API から取る (Private でも取れる)。取れたら $true。
# 添付の中身は署名付きの別の URL に転送される。PowerShell は転送先に Authorization を送らない
function Save-ReleaseAsset([string]$AssetUrl, [string]$Token, [string]$OutFile) {
    $re = '^https://github\.com/(8KVRC/LemonTeaVideoTool)/releases/download/([^/?#]+)/([^/?#]+)$'
    if (-not $Token -or $AssetUrl -notmatch $re) { return $false }
    $repo = $Matches[1]; $tag = $Matches[2]; $name = [uri]::UnescapeDataString($Matches[3])
    $h = @{ Authorization = "Bearer $Token"; 'X-GitHub-Api-Version' = '2022-11-28'; 'User-Agent' = 'fetch_ffmpeg' }
    try {
        $rel = Invoke-RestMethod -Uri "https://api.github.com/repos/$repo/releases/tags/$tag" -Headers ($h + @{ Accept = 'application/vnd.github+json' })
        $asset = $rel.assets | Where-Object { $_.name -eq $name } | Select-Object -First 1
        if (-not $asset) { throw "リリース $tag に $name がありません" }
        Invoke-WebRequest -Uri "https://api.github.com/repos/$repo/releases/assets/$($asset.id)" -Headers ($h + @{ Accept = 'application/octet-stream' }) -OutFile $OutFile -UseBasicParsing
        return $true
    } catch {
        Write-Warning "認証を使って取れませんでした。認証なしで取ります: $($_.Exception.Message)"
        return $false
    }
}

if ($HashOnly) {
    if (-not $Zip) { throw '-HashOnly には -Zip で ZIP を指定してください' }
    (Get-FileHash -Algorithm SHA256 $Zip).Hash.ToLowerInvariant()
    return
}

if (-not $Url) { $Url = $PinnedUrl }
if (-not $Sha256) { $Sha256 = $PinnedSha256 }
$Sha256 = $Sha256.ToLowerInvariant()

$Dest = [System.IO.Path]::GetFullPath($Dest)
if ((Test-Path (Join-Path $Dest 'bin\avcodec-*.dll')) -and -not $Force) {
    Write-Host "もうあります: $Dest (入れ直すなら -Force)"
    return
}
if ($Sha256 -notmatch '^[0-9a-f]{64}$') {
    throw 'SHA-256 が決まっていません。scripts/fetch_ffmpeg.ps1 の $PinnedSha256 を埋めるか、-Sha256 で指定してください'
}

$work = Join-Path ([System.IO.Path]::GetTempPath()) ("ltv-ffmpeg-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force $work | Out-Null
try {
    if (-not $Zip) {
        if (-not $Url) { throw 'URL が決まっていません。$PinnedUrl を埋めるか、-Url か -Zip を指定してください' }
        $Zip = Join-Path $work 'ffmpeg.zip'
        Write-Host "ダウンロード: $Url"
        $token = if ($env:GITHUB_TOKEN) { $env:GITHUB_TOKEN } else { $env:GH_TOKEN }
        if (Save-ReleaseAsset $Url $token $Zip) {
            Write-Host '取りました (GitHub の認証を使用)'
        } else {
            try {
                Invoke-WebRequest -Uri $Url -OutFile $Zip -UseBasicParsing
            } catch {
                throw "ダウンロードできません: $($_.Exception.Message) (リポジトリが Private のあいだは認証が要ります。`$env:GH_TOKEN = gh auth token のあとにやり直すか、-Zip で手元の ZIP を指定してください)"
            }
        }
    }
    $actual = (Get-FileHash -Algorithm SHA256 $Zip).Hash.ToLowerInvariant()
    if ($actual -ne $Sha256) {
        throw "SHA-256 が違います: $actual (期待: $Sha256)"
    }
    $ex = Join-Path $work 'x'
    Expand-Archive -Path $Zip -DestinationPath $ex
    # ZIP の中は ffmpeg-<版>-win64-lgpl-shared-<枝>/ の 1 段。bin・include・lib のある階層を探す
    $root = Get-ChildItem -Path $ex -Directory -Recurse | Where-Object { Test-Path (Join-Path $_.FullName 'include\libavcodec') } | Select-Object -First 1
    if (-not $root) { throw 'ZIP の中に include\libavcodec が見つかりません (共有ビルドの ZIP ではない?)' }
    if (Test-Path $Dest) {
        # 消すのは deps/ffmpeg の中だけ (入れ直す)
        Remove-Item -Recurse -Force $Dest
    }
    New-Item -ItemType Directory -Force (Split-Path $Dest) | Out-Null
    Move-Item $root.FullName $Dest
    $ver = & (Join-Path $Dest 'bin\ffmpeg.exe') -hide_banner -version | Select-Object -First 1
    Write-Host "展開しました: $Dest"
    Write-Host $ver
    if ($ver -notmatch [regex]::Escape($PinnedVersion)) {
        Write-Warning "固定の版 ($PinnedVersion) と違います。$PinnedVersion を直すか、ZIP を確かめてください"
    }
} finally {
    Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
}
