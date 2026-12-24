# Packages hideCore for Windows in dist\: the installer, and the sources that go with it
# (ADR 0025, ADR 0033). It is not signed: SmartScreen warns of it.
#
# Needs Rust with Microsoft's build tools, and Inno Setup 7 (ISCC names its compiler, if it is
# in no usual place). Nothing is installed, and nothing outside target\ and dist\ is written.
# Usage: scripts\package-windows.ps1 VERSION GUEST_DIR
#   GUEST_DIR  what the Guest workflow made for x86_64, taken as it is: distribution.tar.gz,
#              base.tar.gz, pasta and licenses.json, and a release's sources in sources\
param(
    [Parameter(Mandatory)][ValidatePattern('^\d+\.\d+\.\d+$')][string]$Version,
    [Parameter(Mandatory)][string]$GuestDir
)
$ErrorActionPreference = 'Stop'
# Its progress bar makes a download many times slower.
$ProgressPreference = 'SilentlyContinue'

$Root = Split-Path $PSScriptRoot
$Triple = 'x86_64-pc-windows-msvc'
$Dist = Join-Path $Root 'dist'
$Guest = (Resolve-Path $GuestDir).ProviderPath

function Assert-Success([string]$What) {
    if ($LASTEXITCODE -ne 0) { throw "$What ended with $LASTEXITCODE" }
}

# The NAME=value lines of a file that the shell scripts source.
function Read-Versions([string]$File) {
    $found = @{}
    foreach ($line in Get-Content (Join-Path $Root $File)) {
        if ($line -match '^(\w+)=(\S+)$') { $found[$Matches[1]] = $Matches[2] }
    }
    $found
}

# Kept between runs, and looked at each time.
function Get-Checked([string]$Url, [string]$Name, [string]$Sha256) {
    if (-not $Sha256) { throw "no checksum for $Name in scripts\docker-cli.versions" }
    $file = Join-Path $Cache $Name
    if (-not (Test-Path $file)) { Invoke-WebRequest $Url -OutFile $file -UseBasicParsing }
    $is = (Get-FileHash $file -Algorithm SHA256).Hash
    if ($is -ne $Sha256) {
        Remove-Item $file
        throw "$Url has the checksum $is, not $Sha256"
    }
    $file
}

$guestParts = 'distribution.tar.gz', 'base.tar.gz', 'pasta'
$missing = $guestParts + 'licenses.json' | Where-Object { -not (Test-Path (Join-Path $Guest $_)) }
if ($missing) { throw "not in ${Guest}: $($missing -join ', ')" }

$Iscc = @(
    $env:ISCC
    (Get-Command ISCC.exe -ErrorAction SilentlyContinue).Source
    "$env:LOCALAPPDATA\Programs\Inno Setup 7\ISCC.exe"
    "$env:ProgramFiles\Inno Setup 7\ISCC.exe"
    "${env:ProgramFiles(x86)}\Inno Setup 7\ISCC.exe"
) | Where-Object { $_ -and (Test-Path $_) } | Select-Object -First 1
if (-not $Iscc) { throw 'no Inno Setup 7 here: https://jrsoftware.org/isdl.php' }

$versions = Read-Versions 'guest\versions'
$tools = Read-Versions 'scripts\docker-cli.versions'

# As a release has them: with no path of this computer inside, and without Microsoft's
# runtime library, which not every Windows has. Of two that match, the compiler takes the last.
$rustup = if ($env:RUSTUP_HOME) { $env:RUSTUP_HOME } else { "$env:USERPROFILE\.rustup" }
$cargo = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { "$env:USERPROFILE\.cargo" }
$flags = @(
    '-C', 'target-feature=+crt-static'
    '--remap-path-prefix', "$env:USERPROFILE=/home"
    '--remap-path-prefix', "$Root=/hidecore"
    '--remap-path-prefix', "$rustup=/rustup"
    '--remap-path-prefix', "$cargo=/cargo"
)
$before = $env:CARGO_ENCODED_RUSTFLAGS
Push-Location $Root
try {
    # Cargo's settings may have it elsewhere.
    $metadata = cargo metadata --locked --no-deps --format-version 1
    Assert-Success 'cargo metadata'
    $metadata = $metadata | ConvertFrom-Json
    # The programs say this one, and the updater goes by what they say.
    $is = ($metadata.packages | Where-Object name -eq 'hidecore-ui').version
    if ($is -ne $Version) { throw "Cargo.toml is at $is, not at $Version" }
    $Programs = Join-Path $metadata.target_directory "$Triple\release"
    $env:CARGO_ENCODED_RUSTFLAGS = $flags -join [char]0x1f
    cargo build --release --locked --target $Triple -p hidecore-cli -p hidecore-daemon -p hidecore-ui
    Assert-Success 'cargo build'
} finally {
    $env:CARGO_ENCODED_RUSTFLAGS = $before
    Pop-Location
}

$Cache = Join-Path $Root 'target\docker-cli'
$Work = Join-Path $Dist ".work.$PID"
$stage = Join-Path $Work 'hideCore'
$sources = Join-Path $Work "hideCore-$Version-sources"
foreach ($folder in $Cache, $sources, "$stage\bin", "$stage\guest", "$stage\docker\bin",
    "$stage\docker\compose", "$stage\docker\buildx") {
    New-Item -ItemType Directory -Force $folder | Out-Null
}
try {
    foreach ($name in 'hidecore', 'hidecored', 'hidecore-ui') {
        Copy-Item "$Programs\$name.exe" "$stage\bin"
    }
    foreach ($name in $guestParts) { Copy-Item (Join-Path $Guest $name) "$stage\guest" }

    # Compose and buildx have a folder each: Docker is told of the ones it does not have.
    $github = 'https://github.com/docker'
    $zip = Get-Checked "https://download.docker.com/win/static/stable/x86_64/docker-$($versions.DOCKER).zip" `
        "docker-$($versions.DOCKER)-windows-x86_64.zip" $tools.DOCKER_CLI_WINDOWS_SHA256_x86_64
    Expand-Archive $zip "$Work\docker"
    Copy-Item "$Work\docker\docker\docker.exe" "$stage\docker\bin"
    $file = Get-Checked "$github/compose/releases/download/v$($tools.COMPOSE)/docker-compose-windows-x86_64.exe" `
        "compose-$($tools.COMPOSE)-windows-x86_64.exe" $tools.COMPOSE_WINDOWS_SHA256_x86_64
    Copy-Item $file "$stage\docker\compose\docker-compose.exe"
    $file = Get-Checked "$github/buildx/releases/download/v$($tools.BUILDX)/buildx-v$($tools.BUILDX).windows-amd64.exe" `
        "buildx-$($tools.BUILDX)-windows-x86_64.exe" $tools.BUILDX_WINDOWS_SHA256_x86_64
    Copy-Item $file "$stage\docker\buildx\docker-buildx.exe"
    $name = 'docker-credential-wincred'
    $file = Get-Checked "$github/docker-credential-helpers/releases/download/v$($tools.CREDENTIALS)/$name-v$($tools.CREDENTIALS).windows-amd64.exe" `
        "$name-$($tools.CREDENTIALS)-x86_64.exe" $tools.CREDENTIALS_WINDOWS_SHA256_x86_64
    Copy-Item $file "$stage\docker\bin\$name.exe"

    # The licenses of everything in it, for the app to show, and the sources they ask for.
    # It fails if any of it is unaccounted for (ADR 0025).
    if (Test-Path "$Guest\sources") {
        Copy-Item "$Guest\sources\*" $sources -Recurse
    } else {
        Write-Warning "no sources in ${Guest}: the archive has not all that a release must have (ADR 0025)"
    }
    Push-Location $Root
    try {
        cargo run --quiet --locked --release -p hidecore-licenses -- --cache "$Root\target\licenses" `
            --sources $sources windows $stage --guest $Guest --target $Triple `
            --alpine $versions.ALPINE --passt $versions.PASST
        Assert-Success 'hidecore-licenses'
    } finally { Pop-Location }

    # Nothing that is handed on names a folder of the computer it was made on.
    $latin = [Text.Encoding]::GetEncoding(28591)
    $own = $env:USERPROFILE, $Root | ForEach-Object { $_, $_.Replace('\', '/'), $_.Replace('\', '\\') }
    $named = Get-ChildItem "$stage\bin" -File | Where-Object {
        $text = $latin.GetString([IO.File]::ReadAllBytes($_.FullName))
        $own | Where-Object { $text.IndexOf($_, [StringComparison]::OrdinalIgnoreCase) -ge 0 }
    }
    if ($named) { throw "a path of this computer is in: $($named.Name -join ', ')" }

    # Windows' own tar, whatever else is in the PATH.
    & "$env:SystemRoot\System32\tar.exe" --uid 0 --gid 0 --uname '' --gname '' `
        -cf "$Dist\hideCore-$Version-windows-sources.tar" -C $Work "hideCore-$Version-sources"
    Assert-Success 'tar'
    & $Iscc /Q "/DVersion=$Version" "/DSource=$stage" "/O$Dist" "$Root\assets\windows\hidecore.iss"
    Assert-Success 'ISCC'
} finally {
    Remove-Item -Recurse -Force $Work
}
Get-ChildItem $Dist -Filter "hideCore-$Version-windows-*" | Select-Object Name, Length
