# What the trials share. For Windows PowerShell 5.1 and newer; ASCII only.
# They make one distribution, hidecore-trial, in one folder, and touch nothing else of WSL.

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$env:WSL_UTF8 = '1'

$Name = 'hidecore-trial'
$Room = Join-Path $env:LOCALAPPDATA 'hidecore-trial'
$Mark = Join-Path $Room 'made-by-hidecore-trial'
$Here = Split-Path -Parent $MyInvocation.MyCommand.Path

# Alpine's smallest system, 3.25.1.
$Alpine = 'https://dl-cdn.alpinelinux.org/alpine/v3.25/releases'
$Sums = @{
    'x86_64'  = 'b1382140c8e6c1b83d2aa7a1e2f1ea96d049110e9e75f79ea64af63ec0fa5a53'
    'aarch64' = 'ec3045bc27d4fdb0a6f4405f7f8a71058477832225c03f853f062e949d442964'
}

$script:Answers = @()

function Say([string]$Text) { Write-Host $Text }
function Head([string]$Text) { Write-Host ''; Write-Host "== $Text" }

# One question of the trial and its answer: yes, no or not seen.
function Answer([string]$Question, $Yes, [string]$Why = '') {
    $word = 'NOT SEEN'
    if ($Yes -is [bool]) { if ($Yes) { $word = 'YES' } else { $word = 'NO' } }
    $script:Answers += [pscustomobject]@{ Answer = $word; Question = $Question; Why = $Why }
    Write-Host ("[{0}] {1}{2}" -f $word, $Question, $(if ($Why) { " ($Why)" } else { '' }))
}

function Show-Answers {
    Head 'Answers'
    foreach ($one in $script:Answers) {
        Write-Host ("{0,-9} {1}{2}" -f $one.Answer, $one.Question, $(if ($one.Why) { " ($($one.Why))" } else { '' }))
    }
}

function Start-Notes([string]$Trial) {
    $folder = Join-Path $Room 'results'
    New-Item -ItemType Directory -Force $folder | Out-Null
    $file = Join-Path $folder ("{0}-{1}.txt" -f $Trial, (Get-Date -Format 'yyyyMMdd-HHmmss'))
    Start-Transcript -Path $file | Out-Null
    Say "What follows is also in $file"
}

# A command line as Windows takes it apart again. No argument here has a quote in it.
function Join-Arguments([string[]]$Arguments) {
    $parts = foreach ($one in $Arguments) {
        if ($one -match '"') { throw "a quote in an argument: $one" }
        if ($one -eq '' -or $one -match '\s') { '"' + ($one -replace '(\\+)$', '$1$1') + '"' } else { $one }
    }
    $parts -join ' '
}

function Start-Program([string]$Program, [string[]]$Arguments) {
    $start = New-Object System.Diagnostics.ProcessStartInfo
    $start.FileName = $Program
    $start.Arguments = Join-Arguments $Arguments
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $start.RedirectStandardInput = $true
    $start.RedirectStandardOutput = $true
    $start.RedirectStandardError = $true
    $start.StandardOutputEncoding = New-Object System.Text.UTF8Encoding $false
    $start.StandardErrorEncoding = New-Object System.Text.UTF8Encoding $false
    $process = New-Object System.Diagnostics.Process
    $process.StartInfo = $start
    [void]$process.Start()
    $process
}

# Runs a program to its end: what it said, what it complained of and how it ended.
function Invoke-Program([string]$Program, [string[]]$Arguments, [byte[]]$Feed = $null, [int]$Seconds = 120) {
    $process = Start-Program $Program $Arguments
    $out = $process.StandardOutput.ReadToEndAsync()
    $err = $process.StandardError.ReadToEndAsync()
    if ($null -ne $Feed) { $process.StandardInput.BaseStream.Write($Feed, 0, $Feed.Length) }
    $process.StandardInput.Close()
    $late = -not $process.WaitForExit($Seconds * 1000)
    if ($late) { $process.Kill(); $process.WaitForExit() }
    [pscustomobject]@{
        Code = $(if ($late) { -1 } else { $process.ExitCode })
        Out  = $out.Result.Trim()
        Err  = $(if ($late) { "no end after $Seconds s. " } else { '' }) + $err.Result.Trim()
    }
}

function Invoke-Wsl([string[]]$Arguments, [int]$Seconds = 120) {
    Invoke-Program 'wsl.exe' $Arguments $null $Seconds
}

function Get-InTrial([string[]]$Command) {
    @('--distribution', $Name, '--user', 'root', '--cd', '/', '--exec') + $Command
}

# A command in the trial's distribution, as root there.
function Invoke-Trial([string[]]$Command, [int]$Seconds = 120, [byte[]]$Feed = $null) {
    Invoke-Program 'wsl.exe' (Get-InTrial $Command) $Feed $Seconds
}

function Assert-Trial([string[]]$Command, [int]$Seconds = 120, [byte[]]$Feed = $null) {
    $done = Invoke-Trial $Command $Seconds $Feed
    if ($done.Code -ne 0) { throw "$($Command -join ' ') ended with $($done.Code): $($done.Out) $($done.Err)" }
    $done.Out
}

# The Linux side of a trial, whatever git made of its line ends.
function Send-Scripts {
    foreach ($file in Get-ChildItem (Join-Path $Here 'linux')) {
        $text = [IO.File]::ReadAllText($file.FullName) -replace "`r`n", "`n"
        $bytes = (New-Object System.Text.UTF8Encoding $false).GetBytes($text)
        [void](Assert-Trial @('sh', '-c', "mkdir -p /trial && cat > /trial/$($file.Name)") 60 $bytes)
    }
}

# A Linux program that is asked line by line and answers each with a line of JSON.
function Start-Talk([string[]]$Command) {
    $process = Start-Program 'wsl.exe' (Get-InTrial $Command)
    [pscustomobject]@{ Process = $process; Err = $process.StandardError.ReadToEndAsync() }
}

function Read-Talk($Talk, [int]$Seconds = 60) {
    $line = $Talk.Process.StandardOutput.ReadLineAsync()
    if (-not $line.Wait($Seconds * 1000)) { throw "no answer after $Seconds s" }
    if ($null -eq $line.Result) { throw "it ended: $($Talk.Err.Result)" }
    $line.Result | ConvertFrom-Json
}

function Ask-Talk($Talk, [string]$Line, [int]$Seconds = 60) {
    $bytes = [Text.Encoding]::UTF8.GetBytes("$Line`n")
    $Talk.Process.StandardInput.BaseStream.Write($bytes, 0, $bytes.Length)
    $Talk.Process.StandardInput.BaseStream.Flush()
    Read-Talk $Talk $Seconds
}

function Stop-Talk($Talk) {
    if ($null -eq $Talk) { return }
    try { $Talk.Process.StandardInput.Close() } catch { }
    if (-not $Talk.Process.WaitForExit(15000)) { $Talk.Process.Kill() }
}

function Get-Distributions {
    $said = Invoke-Wsl @('--list', '--quiet')
    if ($said.Code -ne 0) { return @() }
    @($said.Out -split '\r?\n' | ForEach-Object { $_.Trim() } | Where-Object { $_ })
}

function Show-Wsl {
    Head 'This computer'
    $windows = [Environment]::OSVersion.Version
    Say "Windows $windows, PowerShell $($PSVersionTable.PSVersion)"
    $version = Invoke-Wsl @('--version')
    if ($version.Code -ne 0) { throw "WSL is missing or too old for this trial, which changes nothing about it: $($version.Out) $($version.Err)" }
    Say $version.Out
    Say (Invoke-Wsl @('--list', '--verbose')).Out
}

# An administrator's WSL sees drives through another server than the user's, and may do more.
function Assert-OrdinaryUser {
    if ([Environment]::OSVersion.Platform -ne 'Win32NT') { return }
    $me = New-Object Security.Principal.WindowsPrincipal ([Security.Principal.WindowsIdentity]::GetCurrent())
    if ($me.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        throw 'This terminal has the rights of an administrator, and the answers would not be an ordinary user''s. Open an ordinary one.'
    }
}

# Makes the distribution, unless a trial before this one did.
function Use-Trial {
    $there = (Get-Distributions) -contains $Name
    if ($there -and -not (Test-Path $Mark)) {
        throw "A distribution called $Name is there that these scripts did not make. It is left alone."
    }
    if (-not $there) {
        Head "Making the distribution $Name in $Room"
        New-Item -ItemType Directory -Force $Room | Out-Null
        $arch = 'x86_64'
        if ($env:PROCESSOR_ARCHITECTURE -eq 'ARM64' -or $env:PROCESSOR_ARCHITEW6432 -eq 'ARM64') { $arch = 'aarch64' }
        $file = Join-Path $Room "alpine-minirootfs-3.25.1-$arch.tar.gz"
        if (-not (Test-Path $file)) {
            [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
            Invoke-WebRequest -UseBasicParsing "$Alpine/$arch/$(Split-Path -Leaf $file)" -OutFile $file
        }
        $sum = (Get-FileHash -Algorithm SHA256 $file).Hash
        if ($sum -ne $Sums[$arch]) { Remove-Item $file; throw "What was downloaded has another checksum: $sum" }
        Set-Content -Path $Mark -Value 'The scripts in scripts/windows-trial of hideCore made this folder.' -Encoding ASCII
        $watch = [Diagnostics.Stopwatch]::StartNew()
        $made = Invoke-Wsl @('--import', $Name, (Join-Path $Room 'disk'), $file, '--version', '2') 300
        if ($made.Code -ne 0) { throw "The import ended with $($made.Code): $($made.Out) $($made.Err)" }
        Say ("Imported in {0:n1} s." -f $watch.Elapsed.TotalSeconds)
        # As hideCore's own would be: no drives by themselves, no Windows programs, no systemd.
        $conf = "[automount]`nenabled=false`nmountFsTab=false`n[interop]`nenabled=false`nappendWindowsPath=false`n[boot]`nsystemd=false`n"
        [void](Assert-Trial @('sh', '-c', 'cat > /etc/wsl.conf') 60 ([Text.Encoding]::ASCII.GetBytes($conf)))
        [void](Invoke-Wsl @('--terminate', $Name))
    }
    Send-Scripts
    Say (Assert-Trial @('uname', '-a'))
}
