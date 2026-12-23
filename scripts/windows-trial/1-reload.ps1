# ADR 0033, point 3: does a program in a container hear of a file that was changed on
# Windows, once hideCore's agent has set the file's mode to the one it has?
#
#   powershell -ExecutionPolicy Bypass -File 1-reload.ps1
#
# It changes files only in a folder of its own, %LOCALAPPDATA%\hidecore-trial\folder.

. (Join-Path (Split-Path -Parent $MyInvocation.MyCommand.Path) 'common.ps1')
Assert-OrdinaryUser
Start-Notes 'reload'

$Folder = Join-Path $Room 'folder'
$Plain = New-Object System.Text.UTF8Encoding $false
$Watcher = $null
$Kinds = 'Changed', 'Created', 'Deleted', 'Renamed'
$Talk = $null

function Put([string]$Path, [string]$Text) { [IO.File]::WriteAllText((Join-Path $Folder $Path), $Text, $Plain) }

function Show-Seen($Seen) {
    foreach ($who in 'here', 'container', 'node') {
        $lines = @($Seen.$who)
        $short = @($lines | Select-Object -First 6) -join ', '
        if ($lines.Count -gt 6) { $short += ", and $($lines.Count - 6) more" }
        Say ("    {0,-10} {1}" -f $who, $(if ($lines.Count) { $short } else { '-' }))
    }
}

# Listens on Windows to all that hideCore's daemon would, in the folder alone.
function Watch-Windows {
    $script:Watcher = New-Object IO.FileSystemWatcher
    $script:Watcher.Path = $Folder
    $script:Watcher.Filter = '*'
    $script:Watcher.IncludeSubdirectories = $true
    $script:Watcher.InternalBufferSize = 65536
    $script:Watcher.NotifyFilter = [IO.NotifyFilters]'FileName, DirectoryName, Attributes, Size, LastWrite, CreationTime, Security'
    foreach ($kind in $Kinds) {
        Register-ObjectEvent -InputObject $script:Watcher -EventName $kind -SourceIdentifier "trial-$kind" | Out-Null
    }
    $script:Watcher.EnableRaisingEvents = $true
}

function Stop-Watching {
    foreach ($kind in $Kinds) { Unregister-Event -SourceIdentifier "trial-$kind" -ErrorAction SilentlyContinue }
    if ($script:Watcher) { $script:Watcher.Dispose(); $script:Watcher = $null }
    [void](Get-Echo)
}

# What Windows says of the folder since the last time.
function Get-Echo {
    $events = @(Get-Event | Where-Object { $_.SourceIdentifier -like 'trial-*' })
    $events | Remove-Event
    @($events | ForEach-Object { "$($_.SourceEventArgs.ChangeType) $($_.SourceEventArgs.Name)" })
}

function Test-Mount([string]$Options) {
    $label = $(if ($Options) { "drvfs with $Options" } else { 'drvfs as it comes' })
    Head "A Windows folder, $label"
    if (Test-Path $Folder) { Remove-Item -Recurse -Force $Folder }
    New-Item -ItemType Directory -Force (Join-Path $Folder 'sub') | Out-Null
    Put 'watched.txt' "one`n"
    Put 'replaced.txt' "one`n"
    Put 'gone.txt' "one`n"
    Put 'old-name.txt' "one`n"
    Put 'still.txt' "one`n"
    Put 'sub/inner.txt' "one`n"

    Watch-Windows
    $mounted = Invoke-Trial @('sh', '/trial/drive.sh', $Folder, '/trial/folder', $Options)
    Say $mounted.Out
    if ($mounted.Code -ne 0) { Answer "$label`: the folder can be mounted" $false $mounted.Err; return }

    $script:Talk = Start-Talk @('python3', '/trial/watch.py', '/trial/folder')
    $ready = Read-Talk $script:Talk 90
    foreach ($who in 'here', 'container', 'node') {
        if ($ready.ready.$who -isnot [bool]) { Say "  the watcher '$who' did not start: $($ready.ready.$who)" }
    }
    [void](Ask-Talk $script:Talk 'seen 1')
    [void](Get-Echo)

    $cases = @(
        @{ What = 'edited in place'; Touch = 'watched.txt'; Read = 'watched.txt'; Text = "two`n"
            Do = { Put 'watched.txt' "two`n" } },
        @{ What = 'saved as a new file that takes its place'; Touch = 'replaced.txt'; Read = 'replaced.txt'; Text = "two`n"
            Do = { Put 'replaced.tmp' "two`n"; [IO.File]::Replace((Join-Path $Folder 'replaced.tmp'), (Join-Path $Folder 'replaced.txt'), [NullString]::Value) } },
        @{ What = 'edited again at once, with another size'; Touch = 'watched.txt'; Read = 'watched.txt'; Text = "three, longer`n"
            Do = { Put 'watched.txt' "x`n"; Put 'watched.txt' "three, longer`n" } },
        @{ What = 'new'; Touch = 'new.txt'; Read = 'new.txt'; Text = "new`n"
            Do = { Put 'new.txt' "new`n" } },
        @{ What = 'edited in a folder below'; Touch = 'sub/inner.txt'; Read = 'sub/inner.txt'; Text = "two`n"
            Do = { Put 'sub/inner.txt' "two`n" } },
        @{ What = 'deleted'; Touch = 'gone.txt'; Read = ''; Text = ''
            Do = { [IO.File]::Delete((Join-Path $Folder 'gone.txt')) } },
        @{ What = 'renamed'; Touch = 'old-name.txt|new-name.txt'; Read = 'new-name.txt'; Text = "one`n"
            Do = { [IO.File]::Move((Join-Path $Folder 'old-name.txt'), (Join-Path $Folder 'new-name.txt')) } }
    )
    $alone = 0; $reached = 0; $fresh = 0; $texts = 0; $missed = @()
    foreach ($case in $cases) {
        Say "  $($case.What):"
        & $case.Do
        $before = Ask-Talk $script:Talk 'seen 1.5'
        if (@($before.container).Count) { $alone++; Say '   heard of by itself:'; Show-Seen $before }
        $touched = Ask-Talk $script:Talk "touch $($case.Touch)"
        if ($touched.error) { Say "    the agent's touch failed: $($touched.error)" }
        $after = Ask-Talk $script:Talk 'seen 1'
        Say "   after the agent's touch, $($touched.ms) ms:"
        Show-Seen $after
        if (@($after.container).Count -and @($after.node).Count) { $reached++ } else { $missed += $case.What }
        if ($case.Read) {
            $texts++
            $read = Ask-Talk $script:Talk "read $($case.Read)"
            if ($read.text -eq $case.Text) { $fresh++ } else { Say "    READ SOMETHING ELSE: '$($read.text)' $($read.error)" }
        }
    }
    $names = (Ask-Talk $script:Talk 'list').names
    Say "  names seen from Linux: $($names -join ' ')"
    $right = ($names -contains 'new.txt') -and ($names -contains 'new-name.txt') -and ($names -notcontains 'gone.txt') -and ($names -notcontains 'old-name.txt')

    Say '  200 new files at once:'
    $many = 1..200 | ForEach-Object { "many-$_.txt" }
    foreach ($one in $many) { Put $one "one`n" }
    $touched = Ask-Talk $script:Talk "touch $($many -join '|')" 120
    $after = Ask-Talk $script:Talk 'seen 2'
    $heard = @($many | Where-Object { $name = $_; @($after.container | Where-Object { $_ -like "*/$name" }).Count }).Count
    Say "    touched in $($touched.ms) ms, $heard of 200 heard of in the container"

    # What the touch looks like from Windows, where hideCore's daemon watches: it must
    # not hear of its own agent, or the two would go on for ever.
    Start-Sleep -Milliseconds 500
    [void](Get-Echo)
    $file = Join-Path $Folder 'still.txt'
    $was = Get-Item $file
    $stamp = "$($was.LastWriteTimeUtc.Ticks) $($was.Attributes) $($was.Length)"
    [void](Ask-Talk $script:Talk 'touch still.txt')
    Start-Sleep -Seconds 2
    $echo = @(Get-Echo)
    $now = Get-Item $file
    $same = "$($now.LastWriteTimeUtc.Ticks) $($now.Attributes) $($now.Length)" -eq $stamp
    Say "  what Windows heard of a touch alone: $(if ($echo.Count) { $echo -join ', ' } else { 'nothing' })"

    [void](Ask-Talk $script:Talk 'write from-linux.txt')
    Start-Sleep -Seconds 1
    $echoes = @(Get-Echo)
    Say "  what Windows heard of a file written in Linux: $(if ($echoes.Count) { $echoes -join ', ' } else { 'nothing' })"
    $stat = Ask-Talk $script:Talk 'stat watched.txt'
    Say "  a file as Linux sees it: mode $($stat.mode), user $($stat.uid)"

    Answer "$label`: changes on Windows are heard of by themselves" ($alone -gt 0) "$alone of $($cases.Count) kinds"
    Answer "$label`: HOT RELOAD, a watcher in a container hears of each change after the agent's touch" ($reached -eq $cases.Count) "$reached of $($cases.Count) kinds$(if ($missed) { ', not: ' + ($missed -join ', ') })"
    Answer "$label`: it then reads what Windows wrote" ($fresh -eq $texts) "$fresh of $texts"
    Answer "$label`: new, renamed and deleted names are right" $right
    Answer "$label`: 200 files at once are all heard of" ($heard -eq 200) "$heard"
    Answer "$label`: the touch leaves the file as it was on Windows" $same
    Answer "$label`: Windows does not hear of the touch" ($echo.Count -eq 0) "$($echo.Count) events"

    Stop-Talk $script:Talk
    $script:Talk = $null
    [void](Invoke-Trial @('umount', '/trial/folder'))
    Stop-Watching
}

try {
    Show-Wsl
    Use-Trial
    Head 'What the trial needs in its distribution'
    [void](Assert-Trial @('sh', '/trial/tools.sh', 'reload', 'python3', 'nodejs', 'util-linux', 'mount') 600)
    Say (Assert-Trial @('sh', '-c', 'python3 --version; node --version'))

    Test-Mount ''
    Test-Mount 'metadata'
    Answer 'over virtio-fs' $null 'WSL turns it on in .wslconfig, for every distribution: not touched'
    Show-Answers
}
finally {
    Stop-Talk $Talk
    Stop-Watching
    if (Test-Path $Mark) { [void](Invoke-Wsl @('--terminate', $Name)) }
    Say ''
    Say "The distribution $Name is stopped and stays for the next trial. remove.ps1 takes it away."
    Stop-Transcript | Out-Null
}
