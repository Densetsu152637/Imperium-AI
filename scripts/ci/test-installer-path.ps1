# Tests that the Windows installer puts `imperium` on the user's PATH once and that uninstall takes
# off only that entry: test-installer-path.ps1 -Installer <path to -setup.exe>
# It installs and uninstalls Imperium and rewrites the user PATH (restored at the end): run it on a
# throwaway CI runner only.
param([Parameter(Mandatory = $true)][string]$Installer)

$ErrorActionPreference = 'Stop'
$Installer = (Resolve-Path -LiteralPath $Installer).Path
$environment = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment')

function Read-UserPath {
    if ($environment.GetValueNames() -notcontains 'Path') { return @{ Kind = 'none'; Value = '' } }
    @{
        Kind  = "$($environment.GetValueKind('Path'))"
        Value = $environment.GetValue('Path', '', 'DoNotExpandEnvironmentNames')
    }
}

function Write-UserPath($state) {
    if ($state.Kind -eq 'none') { $environment.DeleteValue('Path', $false) }
    else { $environment.SetValue('Path', $state.Value, [Microsoft.Win32.RegistryValueKind]$state.Kind) }
}

function Assert-UserPath($kind, $value, $what) {
    $now = Read-UserPath
    if ($now.Kind -ne $kind -or $now.Value -cne $value) {
        throw "$what`: expected $kind '$value', found $($now.Kind) '$($now.Value)'"
    }
}

# Waits for the process itself, not for anything it may leave running.
function Invoke-Setup($file, $arguments) {
    $process = Start-Process -FilePath $file -ArgumentList $arguments -PassThru
    $null = $process.Handle
    if (-not $process.WaitForExit(600000)) { throw "$file did not finish" }
    if ($process.ExitCode -ne 0) { throw "$file exited with $($process.ExitCode)" }
}

# /D= and _?= must come last and unquoted.
function Install-Imperium($dir) { Invoke-Setup $Installer @('/S', "/D=$dir") }
function Uninstall-Imperium($dir) { Invoke-Setup (Join-Path $dir 'uninstall.exe') @('/S', "_?=$dir") }

# What a shell started now would get: the machine PATH then the user PATH, from the registry.
function Test-NewShell($dir) {
    $saved = $env:Path
    $savedHome = $env:IMPERIUM_HOME
    try {
        $env:Path = [Environment]::GetEnvironmentVariable('Path', 'Machine') + ';' +
            [Environment]::GetEnvironmentVariable('Path', 'User')
        $env:IMPERIUM_HOME = Join-Path $env:TEMP "imperium-path-home-$PID"
        $found = @(cmd /d /c 'where imperium')
        if ($found[0] -ne (Join-Path $dir 'imperium.exe')) { throw "a new shell resolves '$($found[0])'" }
        cmd /d /c 'imperium --version'
        if ($LASTEXITCODE -ne 0) { throw 'imperium --version failed' }

        cmd /d /c 'imperium config set daemon.port 4567'
        if ($LASTEXITCODE -ne 0) { throw 'config set failed' }
        # Set, unset and unknown.
        foreach ($key in 'daemon.port', 'policy.personality', 'no.such.key') {
            $get = @(cmd /d /c "imperium config get $key 2>&1") -join "`n"
            $getStatus = $LASTEXITCODE
            $explain = @(cmd /d /c "imperium config explain $key 2>&1") -join "`n"
            if ($get -cne $explain -or $getStatus -ne $LASTEXITCODE) {
                throw "config get $key ($getStatus) '$get' differs from explain ($LASTEXITCODE) '$explain'"
            }
        }
    }
    finally {
        $env:Path = $saved
        $env:IMPERIUM_HOME = $savedHome
    }
}

$original = Read-UserPath
try {
    $base = 'C:\imperium-path-seed;%USERPROFILE%\imperium-path-seed'
    if ($original.Value) { $base = $original.Value.TrimEnd(';') + ';' + $base }
    # Long enough that an NSIS string could not hold it.
    $base += ';C:\imperium-path-long\' + ('x' * 1500)

    $cases = @(
        @{ Kind = 'ExpandString'; Tail = '' },
        @{ Kind = 'String'; Tail = ';' }
    )
    foreach ($case in $cases) {
        $kind = $case.Kind
        $before = $base + $case.Tail
        $dir = Join-Path $env:TEMP "imperium-path-test-$PID-$kind"
        Write-UserPath @{ Kind = $kind; Value = $before }

        foreach ($round in 1..3) { Install-Imperium $dir }
        $added = if ($case.Tail) { "$before$dir;" } else { "$before;$dir" }
        Assert-UserPath $kind $added 'after three installs'
        Test-NewShell $dir

        Uninstall-Imperium $dir
        Assert-UserPath $kind $before 'after uninstall'
    }

    # An entry the user added for the same folder is neither doubled nor removed.
    $dir = Join-Path $env:TEMP "imperium-path-test-$PID-own"
    $own = "$base;$dir"
    Write-UserPath @{ Kind = 'ExpandString'; Value = $own }
    Install-Imperium $dir
    Assert-UserPath 'ExpandString' $own 'installing over the user''s own entry'
    Uninstall-Imperium $dir
    Assert-UserPath 'ExpandString' $own 'uninstalling with the user''s own entry'
}
finally {
    Write-UserPath $original
}
Write-Output 'installer PATH test passed'

# The last native command (an unknown key) exits 1, and a CI pwsh step ends with that status.
exit 0
