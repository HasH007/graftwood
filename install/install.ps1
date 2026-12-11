# Installs graftwood-diff from GitHub Releases on Windows.
#
#   irm https://raw.githubusercontent.com/HasH007/graftwood/main/install/install.ps1 | iex
#
# Environment variables:
#   GRAFTWOOD_VERSION      release tag to install, such as v0.1.0 (default: newest,
#                          pre-releases included)
#   GRAFTWOOD_INSTALL_DIR  where to put the binary
#                          (default: %LOCALAPPDATA%\Programs\graftwood\bin)
#   GRAFTWOOD_REPO         GitHub repository (default: HasH007/graftwood)
#
# Works in Windows PowerShell 5.1 and PowerShell 7.

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

$repo = $env:GRAFTWOOD_REPO
if (-not $repo) { $repo = 'HasH007/graftwood' }
$installDir = $env:GRAFTWOOD_INSTALL_DIR
if (-not $installDir) { $installDir = Join-Path $env:LOCALAPPDATA 'Programs\graftwood\bin' }

# The OS architecture, not the process's: an x64 PowerShell on an ARM64
# machine should still install the native ARM64 build.
$osArch = [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString()
switch ($osArch) {
    'X64' { $arch = 'x86_64' }
    'Arm64' { $arch = 'aarch64' }
    default { throw "install.ps1: unsupported CPU architecture $osArch" }
}
$target = "$arch-pc-windows-msvc"

$version = $env:GRAFTWOOD_VERSION
if (-not $version) {
    # /releases/latest skips pre-releases, so read the newest release.
    $releases = Invoke-RestMethod "https://api.github.com/repos/$repo/releases?per_page=1"
    if (-not $releases) { throw "install.ps1: could not find a release of $repo" }
    $version = @($releases)[0].tag_name
}

$name = "graftwood-diff-$version-$target"
$url = "https://github.com/$repo/releases/download/$version/$name.zip"
$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ([System.Guid]::NewGuid().ToString())
New-Item -ItemType Directory -Path $tmp | Out-Null

try {
    Write-Host "Downloading graftwood-diff $version for $target"
    $zip = Join-Path $tmp "$name.zip"
    Invoke-WebRequest $url -OutFile $zip -UseBasicParsing
    Invoke-WebRequest "$url.sha256" -OutFile "$zip.sha256" -UseBasicParsing

    $expected = ((Get-Content "$zip.sha256" -Raw).Trim() -split '\s+')[0]
    $actual = (Get-FileHash $zip -Algorithm SHA256).Hash
    if ($expected -ne $actual) { throw "install.ps1: checksum mismatch for $name.zip" }

    Expand-Archive $zip -DestinationPath $tmp -Force
    New-Item -ItemType Directory -Force -Path $installDir | Out-Null
    Copy-Item (Join-Path $tmp "$name\graftwood-diff.exe") (Join-Path $installDir 'graftwood-diff.exe') -Force
}
finally {
    Remove-Item $tmp -Recurse -Force -ErrorAction SilentlyContinue
}

Write-Host "Installed $installDir\graftwood-diff.exe"

$userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
if (-not $userPath) { $userPath = '' }
if (($userPath -split ';') -notcontains $installDir) {
    $newPath = if ($userPath) { "$userPath;$installDir" } else { $installDir }
    [Environment]::SetEnvironmentVariable('Path', $newPath, 'User')
    Write-Host "Added $installDir to your user PATH. Open a new terminal to use graftwood-diff."
}
