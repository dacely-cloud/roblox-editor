# Exercise the kit script on real files. Only the registry and process/window
# interface is simulated. No Roblox installation or administrator access needed.
$ErrorActionPreference = 'Stop'
$root = Join-Path ([IO.Path]::GetTempPath()) ('studio-kit-' + [guid]::NewGuid().ToString('N'))
$local = $env:LOCALAPPDATA
$program = $env:ProgramFiles
$program86 = [Environment]::GetEnvironmentVariable('ProgramFiles(x86)')
$kit = Join-Path $root 'Tokyo [test]'
$dir = Join-Path $kit 'nexa'
$installer = Join-Path $dir 'studio.ps1'
$list = Join-Path $dir 'files.txt'
$source = Join-Path $dir 'files'
$testPlace = Join-Path $kit 'Street View.rbxl'
$studio = 'RobloxStudioBeta.exe'
$old = Join-Path $root "Roblox/Versions/old/$studio"
$current = Join-Path $root "Roblox/Versions/live/$studio"
$dest = Join-Path (Split-Path $current) 'content/nexa'
# A converted asset keeps its source digest in the name. The manifest checks
# the delivered bytes, which need not match the source digest.
$name = '8626061681316382-43c56a212d66521e.mesh'
$mesh = Join-Path $source $name
$target = Join-Path $dest $name
$state = @{ Running = $current; Open = 0; Boot = 0; Switch = $false; Reuse = $false }
$sessionId = [Diagnostics.Process]::GetCurrentProcess().SessionId

# Some Windows PowerShell hosts lack Get-FileHash. Compute the two small
# fixture digests independently of the installer's streaming reader.
function Get-FixtureDigest([string]$path) {
    $sha = [Security.Cryptography.SHA256]::Create()
    try {
        $bytes = $sha.ComputeHash([IO.File]::ReadAllBytes($path))
        return [BitConverter]::ToString($bytes).Replace('-', '').ToLowerInvariant()
    } finally {
        $sha.Dispose()
    }
}

function Get-ItemProperty([string]$LiteralPath, [string]$ErrorAction) {
    return [pscustomobject]@{ '(default)' = '"' + $old + '" "%1"' }
}

function Get-Process([string[]]$Name, [string]$ErrorAction) {
    if ($Name -notcontains 'RobloxStudioBeta' -or -not $state.Running) { return }
    [pscustomobject]@{ Id = 11; SessionId = $sessionId; Path = $state.Running; MainWindowHandle = 1 }
    if ($state.Open -gt 0 -and -not $state.Reuse) {
        [pscustomobject]@{ Id = 12; SessionId = $sessionId; Path = $state.Running; MainWindowHandle = 2 }
    }
}

function Start-Sleep([int]$Milliseconds) {}

function Start-Process([string]$FilePath, [string]$WorkingDirectory, [string]$ArgumentList) {
    if ($WorkingDirectory -ne (Split-Path $FilePath)) { throw 'Wrong Studio working directory' }
    $copied = Join-Path $WorkingDirectory "content/nexa/$name"
    if ([IO.File]::ReadAllText($copied) -cne 'expected') { throw 'Studio started before the copy finished' }
    if (-not $ArgumentList) {
        if ($FilePath -ne $old) { throw 'Wrong cold start' }
        $state.Boot++
        $state.Running = $current
    } else {
        if ($FilePath -ne $current -or $ArgumentList -ne ('"' + $testPlace + '"')) { throw 'Unverified launch' }
        $state.Open++
        if ($state.Switch) { $state.Running = $old }
    }
}

function Check-Open([int]$code, [int]$opens, [int]$boots = 0, [string[]]$flags = @()) {
    $state.Boot = $state.Open = 0
    if ($flags -contains 'Remove') { & $installer -Remove }
    elseif ($flags -contains 'NoOpen') { & $installer -NoOpen }
    else { & $installer }
    if ($LASTEXITCODE -ne $code -or $state.Open -ne $opens -or $state.Boot -ne $boots) {
        throw "Expected exit $code, $opens opens, $boots boots. Got $LASTEXITCODE, $($state.Open), $($state.Boot)"
    }
}

try {
    $env:LOCALAPPDATA = $root
    $env:ProgramFiles = $null
    [Environment]::SetEnvironmentVariable('ProgramFiles(x86)', $null)
    [void][IO.Directory]::CreateDirectory($source)
    foreach ($exe in $old, $current) {
        [void][IO.Directory]::CreateDirectory((Join-Path (Split-Path $exe) 'content'))
        [IO.File]::WriteAllText($exe, '')
    }
    [IO.File]::WriteAllText($testPlace, 'place')
    [IO.File]::WriteAllText($mesh, 'expected')
    $digest = Get-FixtureDigest $mesh
    $manifest = "Street View.rbxl" + [Environment]::NewLine + "$digest  $name" + [Environment]::NewLine
    [IO.File]::WriteAllText($list, $manifest)
    $scriptPath = Join-Path $PSScriptRoot '../../assets/studio-open/studio.ps1'
    $body = [IO.File]::ReadAllText($scriptPath).Replace('{manifest}', (Get-FixtureDigest $list))
    [IO.File]::WriteAllText($installer, $body)

    # A stale registry must not override the running version.
    Check-Open 0 1
    if ([IO.Directory]::Exists((Join-Path (Split-Path $old) 'content/nexa'))) { throw 'Wrote to stale install' }
    $state.Running = $null
    [IO.File]::WriteAllText($target, 'damaged')
    Check-Open 0 1 1
    $state.Reuse = $true
    Check-Open 0 1
    $state.Reuse = $false
    $state.Switch = $true
    Check-Open 6 1
    $state.Switch = $false
    $state.Running = $current

    [IO.File]::Delete($target)
    Check-Open 0 0 0 NoOpen
    if ([IO.File]::ReadAllText($target) -cne 'expected') { throw 'Install-only did not copy' }
    [IO.File]::Delete($target)
    [void][IO.Directory]::CreateDirectory($target)
    Check-Open 5 0
    [IO.Directory]::Delete($target)
    if (@(Get-ChildItem -LiteralPath $dest -Filter '*.tmp').Count) { throw 'Leaked a temporary file' }
    [IO.File]::WriteAllText($mesh, 'damaged')
    Check-Open 4 0
    [IO.File]::Delete($mesh)
    Check-Open 2 0
    [IO.File]::WriteAllText($list, 'Street View.rbxl')
    Check-Open 4 0
    [IO.File]::WriteAllText($target, 'owned')
    $userFile = Join-Path $dest 'keep.txt'
    [IO.File]::WriteAllText($userFile, 'keep')
    Check-Open 0 0 0 Remove
    if ([IO.File]::Exists($target) -or -not [IO.File]::Exists($userFile)) { throw 'Remove scope changed' }
    Write-Host 'Studio kit checks passed'
} finally {
    $env:LOCALAPPDATA = $local
    $env:ProgramFiles = $program
    [Environment]::SetEnvironmentVariable('ProgramFiles(x86)', $program86)
    if ([IO.Directory]::Exists($root)) { [IO.Directory]::Delete($root, $true) }
}
