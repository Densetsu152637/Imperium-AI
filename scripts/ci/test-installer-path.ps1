# Tests that a Windows installer puts `imperium` on the PATH once and that uninstall takes off only
# that entry: test-installer-path.ps1 -Installer <path to -setup.exe or .msi>
# The -setup.exe changes the user PATH, the .msi the machine PATH. This installs and uninstalls
# Imperium and rewrites that PATH (restored at the end): run it, elevated for the .msi, on a throwaway
# CI runner only.
param([Parameter(Mandatory = $true)][string]$Installer)

$ErrorActionPreference = 'Stop'
$Installer = (Resolve-Path -LiteralPath $Installer).Path
$isMsi = [IO.Path]::GetExtension($Installer) -eq '.msi'
$environment = if ($isMsi) {
    [Microsoft.Win32.Registry]::LocalMachine.OpenSubKey(
        'SYSTEM\CurrentControlSet\Control\Session Manager\Environment', $true)
}
else { [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment') }

function Read-RawPath {
    if ($environment.GetValueNames() -notcontains 'Path') { return @{ Kind = 'none'; Value = '' } }
    @{
        Kind  = "$($environment.GetValueKind('Path'))"
        Value = $environment.GetValue('Path', '', 'DoNotExpandEnvironmentNames')
    }
}

function Write-RawPath($state) {
    if ($state.Kind -eq 'none') { $environment.DeleteValue('Path', $false) }
    else { $environment.SetValue('Path', $state.Value, [Microsoft.Win32.RegistryValueKind]$state.Kind) }
}

function Assert-RawPath($kind, $value, $what) {
    $now = Read-RawPath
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

# $base: the PATH the runner had, plus entries that must survive.
function Test-SetupExe($base) {
    $cases = @(
        @{ Kind = 'ExpandString'; Tail = '' },
        @{ Kind = 'String'; Tail = ';' }
    )
    foreach ($case in $cases) {
        $kind = $case.Kind
        $before = $base + $case.Tail
        $dir = Join-Path $env:TEMP "imperium-path-test-$PID-$kind"
        Write-RawPath @{ Kind = $kind; Value = $before }

        foreach ($round in 1..3) { Install-Imperium $dir }
        $added = if ($case.Tail) { "$before$dir;" } else { "$before;$dir" }
        Assert-RawPath $kind $added 'after three installs'
        Test-NewShell $dir

        Uninstall-Imperium $dir
        Assert-RawPath $kind $before 'after uninstall'
    }

    # An entry the user added for the same folder is neither doubled nor removed.
    $dir = Join-Path $env:TEMP "imperium-path-test-$PID-own"
    $own = "$base;$dir"
    Write-RawPath @{ Kind = 'ExpandString'; Value = $own }
    Install-Imperium $dir
    Assert-RawPath 'ExpandString' $own 'installing over the user''s own entry'
    Uninstall-Imperium $dir
    Assert-RawPath 'ExpandString' $own 'uninstalling with the user''s own entry'
}

# Runs msiexec quietly; a failure shows the end of its log.
function Invoke-Msi($action, $package, $properties = '') {
    $log = Join-Path $env:TEMP "imperium-msi-$PID.log"
    try {
        Invoke-Setup (Join-Path $env:SystemRoot 'System32\msiexec.exe') `
            "$action `"$package`" /qn /norestart /l*v `"$log`" $properties"
    }
    catch {
        if (Test-Path -LiteralPath $log) { Get-Content -LiteralPath $log -Tail 80 | Out-Host }
        throw
    }
}

# The same package under a new product code, which Windows Installer handles as a major upgrade.
function New-UpgradeMsi($package) {
    # COM refuses the wrapped strings that commands return, hence the casts here and below.
    $copy = [string](Join-Path $env:TEMP "imperium-upgrade-$PID.msi")
    Copy-Item -LiteralPath $package -Destination $copy -Force
    $invoke = {
        param($target, $kind, $name, $arguments)
        $target.GetType().InvokeMember($name, $kind, $null, $target, $arguments)
    }
    $newCode = { [guid]::NewGuid().ToString('B').ToUpperInvariant() }
    $windowsInstaller = New-Object -ComObject WindowsInstaller.Installer
    $transact = 1
    $database = & $invoke $windowsInstaller 'InvokeMethod' 'OpenDatabase' @($copy, $transact)
    $view = & $invoke $database 'InvokeMethod' 'OpenView' `
        @("UPDATE ``Property`` SET ``Value`` = '$(& $newCode)' WHERE ``Property`` = 'ProductCode'")
    $null = & $invoke $view 'InvokeMethod' 'Execute' $null
    $null = & $invoke $view 'InvokeMethod' 'Close' $null
    $summary = & $invoke $database 'GetProperty' 'SummaryInformation' @(1)
    $packageCode = 9
    $null = & $invoke $summary 'SetProperty' 'Property' @($packageCode, [string](& $newCode))
    $null = & $invoke $summary 'InvokeMethod' 'Persist' $null
    $null = & $invoke $database 'InvokeMethod' 'Commit' $null
    # The file stays open until the last reference is gone.
    foreach ($reference in $summary, $view, $database, $windowsInstaller) {
        $null = [Runtime.InteropServices.Marshal]::FinalReleaseComObject($reference)
    }
    $copy
}

function Test-Msi($base) {
    $dir = Join-Path $env:ProgramFiles 'Imperium'
    $installed = "$base;$dir\"
    Write-RawPath @{ Kind = 'ExpandString'; Value = $base }

    Invoke-Msi '/i' $Installer
    Assert-RawPath 'ExpandString' $installed 'after a fresh .msi install'
    Test-NewShell $dir
    Invoke-Msi '/i' $Installer 'REINSTALL=ALL REINSTALLMODE=amus'
    Assert-RawPath 'ExpandString' $installed 'after a reinstall'

    $upgrade = New-UpgradeMsi $Installer
    Invoke-Msi '/i' $upgrade
    Assert-RawPath 'ExpandString' $installed 'after an upgrade'
    Test-NewShell $dir

    # An entry added behind Imperium's keeps its place too.
    $later = 'C:\imperium-path-later'
    Write-RawPath @{ Kind = 'ExpandString'; Value = "$installed;$later" }
    Invoke-Msi '/x' $upgrade
    Assert-RawPath 'ExpandString' "$base;$later" 'after uninstall'

    # A folder that ordinary users may write to never goes on the machine PATH.
    Write-RawPath @{ Kind = 'ExpandString'; Value = $base }
    $open = Join-Path $env:SystemDrive "imperium-path-open-$PID"
    Invoke-Msi '/i' $Installer "INSTALLDIR=`"$open`""
    if (-not (Test-Path -LiteralPath (Join-Path $open 'imperium.exe'))) {
        throw "the .msi did not install into $open"
    }
    Assert-RawPath 'ExpandString' $base 'after installing outside Program Files'
    Invoke-Msi '/x' $Installer
    Assert-RawPath 'ExpandString' $base 'after uninstalling from outside Program Files'
}

$original = Read-RawPath
try {
    $base = 'C:\imperium-path-seed;%USERPROFILE%\imperium-path-seed'
    if ($original.Value) { $base = $original.Value.TrimEnd(';') + ';' + $base }
    # Long enough that an NSIS string could not hold it.
    $base += ';C:\imperium-path-long\' + ('x' * 1500)

    if ($isMsi) { Test-Msi $base } else { Test-SetupExe $base }
}
finally {
    Write-RawPath $original
}
Write-Output 'installer PATH test passed'

# The last native command (an unknown key) exits 1, and a CI pwsh step ends with that status.
exit 0
