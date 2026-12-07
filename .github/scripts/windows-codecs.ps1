# SPDX-License-Identifier: MPL-2.0

param([Parameter(Mandatory)][ValidateSet('x64','arm64')] $Arch)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$downloads = Join-Path $env:RUNNER_TEMP 'zeuxis-downloads'
New-Item -ItemType Directory -Force -Path $downloads | Out-Null

function Get-PinnedArchive($Url, $Hash) {
    $archive = Join-Path $downloads ($Url.Split('/')[-1])
    if (!(Test-Path -LiteralPath $archive) -or (Get-FileHash $archive).Hash -ne $Hash) {
        Invoke-WebRequest $Url -OutFile $archive
    }
    if ((Get-FileHash $archive).Hash -ne $Hash) { throw "Unexpected SHA-256 for $Url" }
    return $archive
}

$jxlHash = @{
    x64   = 'e394519c05ea9e5b83947f89b40afbf1ea7c631a608406c5de945a4c5bdcdcb7'
    arm64 = '5bbf75c1ef76894a17fbfaf46e8853824d742fd28b34b4c49037b96f60023468'
}
$jxl = Get-PinnedArchive "https://github.com/libjxl/libjxl/releases/download/v0.13.0/jxl-$Arch-windows-static.zip" $jxlHash[$Arch]
Expand-Archive -LiteralPath $jxl -DestinationPath $env:RUNNER_TEMP
$jxlDir = Join-Path $env:RUNNER_TEMP "$Arch-windows-static"
$webpBase = 'https://storage.googleapis.com/downloads.webmproject.org/releases/webp'
if ($Arch -eq 'x64') {
    $webp = Get-PinnedArchive "$webpBase/libwebp-1.6.0-windows-x64.zip" '48886f506b21f62e4661f0f4cbfca19800897c385128e8902542d29a950c93f1'
    Expand-Archive -LiteralPath $webp -DestinationPath $env:RUNNER_TEMP
    $webpDir = Join-Path $env:RUNNER_TEMP 'libwebp-1.6.0-windows-x64'
} else {
    $webp = Get-PinnedArchive "$webpBase/libwebp-1.6.0.tar.gz" 'e4ab7009bf0629fd11982d4c2aa83964cf244cffba7347ecd39019a9e38c4564'
    tar -xf $webp -C $env:RUNNER_TEMP
    Push-Location (Join-Path $env:RUNNER_TEMP 'libwebp-1.6.0')
    try {
        nmake /nologo /f Makefile.vc CFG=release-static ARCH=ARM64 RTLIBCFG=static OBJDIR=out all
        $webpDir = (Resolve-Path 'out/release-static/ARM64').Path
        $headers = New-Item -ItemType Directory -Force -Path "$webpDir/include/webp"
        Get-ChildItem -Path 'src/webp/*.h' -File | Copy-Item -Destination $headers.FullName
    } finally { Pop-Location }
}
foreach ($path in "$jxlDir/include/jxl/encode.h","$webpDir/include/webp/encode.h","$webpDir/lib/libwebpmux.lib") {
    if (!(Test-Path -LiteralPath $path)) { throw "Missing codec SDK file $path" }
}
"ZEUXIS_JXL_DIR=$jxlDir" >> $env:GITHUB_ENV
"ZEUXIS_WEBP_DIR=$webpDir" >> $env:GITHUB_ENV
