# 音声編集の GM の音色 (MuseScore_General.sf3) を取ってきて deps/gm に置く (配布物の soundfonts に入れる)。
#
# 使い方:
#   pwsh scripts/fetch_gm.ps1                     # 下の固定の URL から取って SHA-256 を確かめて置く
#   pwsh scripts/fetch_gm.ps1 -File <手元のファイル> # ダウンロードせずに手元のものを確かめて置く
#   pwsh scripts/fetch_gm.ps1 -Force              # あっても入れ直す
#
# なくてもビルドと試験はできる (アプリは OS に入っている音色で鳴らす)。配布物を作るとき (scripts/package.ps1) には要る。
# ライセンスは MIT (assets/licenses/MuseScore_General/LICENSE.md)。版 0.2 (2020-05-13)。
# 元の場所のファイルが新しい版に替わると SHA-256 が合わなくなるので、このプロジェクトの GitHub のリリース (deps-gm-…) にも添付して、そちらを先に試す。
param(
    [string]$File = "",
    [string]$Dest = "$PSScriptRoot\..\deps\gm",
    [switch]$Force
)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue' # 進み具合の表示があると、ダウンロードが遅くなる

# ---- 固定の版 ----
$Name = 'MuseScore_General.sf3'
$Urls = @(
    'https://github.com/8KVRC/LemonTeaVideoTool/releases/download/deps-gm-musescore-general-0.2/MuseScore_General.sf3',
    'https://ftp.osuosl.org/pub/musescore/soundfont/MuseScore_General/MuseScore_General.sf3'
)
$Sha256 = '5b85b6c2c61d10b2b91cddd41efcce7b25cd31c8271d511c73afafbef20b6fa3'
# -----------------

$Dest = [System.IO.Path]::GetFullPath($Dest)
$to = Join-Path $Dest $Name
if ((Test-Path $to) -and -not $Force) {
    if ((Get-FileHash -Algorithm SHA256 $to).Hash.ToLowerInvariant() -eq $Sha256) {
        Write-Host "もうあります: $to (入れ直すなら -Force)"
        return
    }
    Write-Warning "中身が違うので、入れ直します: $to"
}
$work = Join-Path ([System.IO.Path]::GetTempPath()) ("ltv-gm-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force $work | Out-Null
try {
    if (-not $File) {
        $File = Join-Path $work $Name
        $ok = $false
        foreach ($u in $Urls) {
            Write-Host "ダウンロード: $u"
            try {
                Invoke-WebRequest -Uri $u -OutFile $File -UseBasicParsing
                $ok = $true
                break
            } catch {
                Write-Warning "取れませんでした: $($_.Exception.Message)"
            }
        }
        if (-not $ok) { throw 'ダウンロードできません (-File で手元のファイルを指定できます)' }
    }
    $actual = (Get-FileHash -Algorithm SHA256 $File).Hash.ToLowerInvariant()
    if ($actual -ne $Sha256) { throw "SHA-256 が違います: $actual (期待: $Sha256)" }
    New-Item -ItemType Directory -Force $Dest | Out-Null
    Copy-Item $File $to -Force
    Write-Host "置きました: $to"
} finally {
    Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
}
