# Puts the files of one Nexa place into Roblox Studio's content folder and opens the place.
# It adds files to <Studio>\content\nexa and, after a yes, one plugin to Roblox\Plugins. It changes nothing
# that belongs to Roblox. After the start it looks which Studio really runs: an update or a launcher can bring
# another folder, which then gets the files too, and the place is opened there once more.
#   studio.ps1            copy the files, ask about the plugin, open the place
#   studio.ps1 -NoOpen    copy the files only
#   studio.ps1 -Remove    delete what it added, for every place
# Exit codes: 0 done, 2 not unpacked, 3 no Studio found, 4 a file is damaged, 5 could not write,
# 6 no new Studio window was seen.
param([switch]$Remove, [switch]$NoOpen)

$ErrorActionPreference = 'Stop'
$pattern = '^[1-9][0-9]{0,19}-[0-9a-f]{16}\.(mesh|png|jpg|wav|ogg|mp3)$'
$files = Join-Path $PSScriptRoot 'files'
$list = Join-Path $PSScriptRoot 'files.txt'

function Stop-With([int]$code, [string]$text) {
    Write-Host ''
    Write-Host $text
    exit $code
}

function Test-Link([string]$path) {
    $item = Get-Item -LiteralPath $path -Force -ErrorAction SilentlyContinue
    return ($null -ne $item) -and (($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0)
}

# Whether the folder nexa, content or the version is a link to another place.
function Test-Linked([string]$target) {
    $content = Split-Path $target
    return (Test-Link $target) -or (Test-Link $content) -or (Test-Link (Split-Path $content))
}

function Get-Hash([string]$path) {
    $sha = [Security.Cryptography.SHA256]::Create()
    $stream = [IO.File]::OpenRead($path)
    try { return ([BitConverter]::ToString($sha.ComputeHash($stream)) -replace '-', '').ToLowerInvariant() }
    finally { $stream.Dispose(); $sha.Dispose() }
}

function Get-Running {
    return @(Get-Process -Name RobloxStudioBeta -ErrorAction SilentlyContinue | Where-Object { $_.Path })
}

# The Studio that opens .rbxl files comes first, then the running ones, then every other installed version. A
# launcher that opens .rbxl files keeps its Studios in its own folder Versions.
function Find-Studios {
    $found = New-Object Collections.Generic.List[string]
    $roots = New-Object Collections.Generic.List[string]
    $script:roots = $roots
    foreach ($key in 'HKCU:\Software\Classes\Roblox.Place\shell\open\command', 'HKLM:\Software\Classes\Roblox.Place\shell\open\command') {
        $command = (Get-ItemProperty -LiteralPath $key -ErrorAction SilentlyContinue).'(default)'
        if ($command -notmatch '^\s*(?:"([^"]+\.exe)"|(\S+\.exe))' ) { continue }
        $exe = "$($Matches[1])$($Matches[2])"
        if (-not (Test-Path -LiteralPath $exe)) { continue }
        if ((Split-Path $exe -Leaf) -eq 'RobloxStudioBeta.exe') {
            $found.Add($exe)
            if (-not $script:launcher) { $script:registered = $true }
        }
        else {
            $roots.Add((Join-Path (Split-Path $exe) 'Versions'))
            if (-not $script:registered) { $script:launcher = $true }
        }
    }
    foreach ($process in Get-Running) { $found.Add($process.Path) }
    foreach ($root in $env:LOCALAPPDATA, $env:ProgramFiles, ${env:ProgramFiles(x86)}) { if ($root) { $roots.Add((Join-Path $root 'Roblox\Versions')) } }
    foreach ($versions in $roots) {
        if (-not (Test-Path -LiteralPath $versions)) { continue }
        foreach ($version in Get-ChildItem -LiteralPath $versions -Directory) {
            $exe = Join-Path $version.FullName 'RobloxStudioBeta.exe'
            if (Test-Path -LiteralPath $exe) { $found.Add($exe) }
        }
    }
    $once = @()
    foreach ($exe in $found) { if ($once -notcontains $exe) { $once += $exe } }
    return $once
}

$plugin = Join-Path $PSScriptRoot 'NexaAssetPreview.rbxmx'
$plugins = Join-Path $env:LOCALAPPDATA 'Roblox\Plugins'
$installed = Join-Path $plugins 'NexaAssetPreview.rbxmx'

$studios = @(Find-Studios)
$registered = [bool]$script:registered
$launcher = [bool]$script:launcher
if ($Remove) {
    # Every version folder counts, also one that an update left without its Studio.
    $targets = @()
    foreach ($exe in $studios) { $targets += Join-Path (Split-Path $exe) 'content\nexa' }
    foreach ($versions in $script:roots) {
        foreach ($version in @(Get-ChildItem -LiteralPath $versions -Directory -Force -ErrorAction SilentlyContinue)) {
            $targets += Join-Path $version.FullName 'content\nexa'
        }
    }
    # A copy that was ended leaves <name>.<process>.tmp.
    $added = $pattern -replace '\$$', '(\.[0-9]+\.tmp)?$'
    $seen = @()
    $kept = 0
    $skipped = 0
    foreach ($target in $targets) {
        if ($seen -contains $target) { continue }
        $seen += $target
        if (-not (Test-Path -LiteralPath $target)) { continue }
        if (Test-Linked $target) { Write-Host "Skipped, because it is a link: $target"; $skipped++; continue }
        $gone = 0
        $stay = 0
        try { $present = @(Get-ChildItem -LiteralPath $target -File -Force | Where-Object { $_.Name -cmatch $added }) }
        catch { Write-Host "Skipped, because it cannot be read: $target"; $skipped++; continue }
        foreach ($file in $present) {
            try { Remove-Item -LiteralPath $file.FullName -Force; $gone++ } catch { $stay++ }
        }
        if (@(Get-ChildItem -LiteralPath $target -Force).Count -eq 0) { Remove-Item -LiteralPath $target -Force -ErrorAction SilentlyContinue }
        Write-Host "$gone files deleted, $stay left in $target"
        $kept += $stay
    }
    if (Test-Path -LiteralPath $installed) {
        if ((Test-Link $plugins) -or (Test-Link $installed)) { Write-Host "Skipped, because it is a link: $installed"; $skipped++ }
        else {
            try { Remove-Item -LiteralPath $installed -Force; Write-Host "Plugin deleted: $installed" }
            catch { Write-Host "Plugin not deleted: $installed"; $kept++ }
        }
    }
    Write-Host ''
    Write-Host 'If you use Studio from another folder, start it, then run this again, or delete content\nexa there.'
    if ($kept -gt 0) { Stop-With 5 "$kept files could not be deleted. Save your work, close Studio and try again." }
    if ($skipped -gt 0) { Stop-With 5 "Not everything was removed: $skipped skipped, see above." }
    Stop-With 0 'Nothing of Nexa is left in the Studio folders that were found.'
}

if ($studios.Count -eq 0 -and -not $launcher) {
    Stop-With 3 'Roblox Studio was not found. Install it from https://create.roblox.com and start it once. Then open this again.'
}

if (-not (Test-Path -LiteralPath $list) -or -not (Test-Path -LiteralPath $files)) {
    Stop-With 2 'Unpack the whole ZIP first: right-click it, choose "Extract All", then open this from the new folder.'
}

# First line: the place. Every other line: sha256, two spaces, file name.
$lines = @([IO.File]::ReadAllLines($list, [Text.Encoding]::UTF8) | Where-Object { $_ })
$placeName = $lines[0]
if ($placeName -ne [IO.Path]::GetFileName($placeName) -or $placeName -notmatch '\.rbxl$') { Stop-With 4 'The list of files is damaged. Download the ZIP again.' }
$place = Join-Path (Split-Path $PSScriptRoot) $placeName
if (-not (Test-Path -LiteralPath $place)) { Stop-With 2 "$placeName is not beside this file. Unpack the whole ZIP and try again." }

$wanted = @(foreach ($line in $lines | Select-Object -Skip 1) {
    if ($line -cnotmatch '^([0-9a-f]{64})  (\S+)$') { Stop-With 4 'The list of files is damaged. Download the ZIP again.' }
    $hash = $Matches[1]; $name = $Matches[2]
    if ($name -cnotmatch $pattern) { Stop-With 4 'The list names a file that does not belong here. Nothing was changed.' }
    [pscustomobject]@{ Hash = $hash; Name = $name; Source = (Join-Path $files $name) }
})

# Puts the files beside one Studio. Throws when that does not work.
function Add-Files([string]$exe) {
    $target = Join-Path (Split-Path $exe) 'content\nexa'
    if (-not (Test-Path -LiteralPath (Split-Path $target))) { throw 'it has no folder content' }
    if (Test-Linked $target) { throw 'the folder is a link' }
    [void][IO.Directory]::CreateDirectory($target)
    $copied = 0
    foreach ($file in $wanted) {
        $path = Join-Path $target $file.Name
        if (Test-Link $path) { throw "$($file.Name) is a link" }
        if ((Test-Path -LiteralPath $path) -and (Get-Hash $path) -eq $file.Hash) { continue }
        if (-not (Test-Path -LiteralPath $file.Source)) { Stop-With 2 "$($file.Name) is missing. Unpack the whole ZIP and try again." }
        $temporary = "$path.$PID.tmp"
        try {
            [IO.File]::Copy($file.Source, $temporary, $true)
            if ((Get-Hash $temporary) -ne $file.Hash) { Stop-With 4 "$($file.Name) is damaged. Download the ZIP again." }
            if (Test-Path -LiteralPath $path) { [IO.File]::Delete($path) }
            [IO.File]::Move($temporary, $path)
        }
        finally { if (Test-Path -LiteralPath $temporary) { [IO.File]::Delete($temporary) } }
        $copied++
    }
    Write-Host "$($wanted.Count) files ready in $target ($copied new)"
}

$filled = New-Object Collections.Generic.List[string]
$failed = New-Object Collections.Generic.List[string]
foreach ($exe in $studios) {
    try { Add-Files $exe; $filled.Add($exe) }
    catch {
        $failed.Add($exe)
        Write-Host "Could not write beside ${exe}: $($_.Exception.Message)"
        # The next one is an older Studio. The place would open there without a word.
        if ($registered -and $exe -eq $studios[0]) { Stop-With 5 'The Roblox Studio that opens places on this PC did not take the files. Nothing was opened. Save your work, close Studio and try again.' }
    }
}
if ($filled.Count -eq 0 -and -not $launcher) { Stop-With 5 'Roblox Studio does not let this account add files. Nothing was opened.' }
if ($NoOpen) { exit 0 }

# The plugin is a choice of its own: without it the place opens all the same.
if ((Test-Path -LiteralPath $plugin) -and -not (Test-Link $plugins) -and -not (Test-Link $installed)) {
    if (-not (Test-Path -LiteralPath $installed) -or (Get-Hash $plugin) -ne (Get-Hash $installed)) {
        Write-Host ''
        Write-Host "This installs a small Nexa plugin for Roblox Studio on this computer, in $plugins. It is meant to show the full materials while you edit."
        if (Test-Path -LiteralPath $installed) { Write-Host 'It replaces the Nexa plugin that is there now. With N that one stays.' }
        else { Write-Host 'Without it models show their plain colours until you press Play.' }
        $answer = ''
        while ($answer -notmatch '^\s*[yn]') {
            try { $answer = Read-Host 'Install the plugin? (Y/N)' } catch { $answer = 'n' }
            if ($null -eq $answer) { $answer = 'n' }
        }
        if ($answer -match '^\s*y') {
            try {
                [void][IO.Directory]::CreateDirectory($plugins)
                [IO.File]::Copy($plugin, $installed, $true)
                Write-Host 'The plugin is installed. "Remove from Roblox Studio" deletes it.'
            }
            catch { Write-Host "The plugin could not be installed: $($_.Exception.Message)" }
        }
    }
}

function Open-Place([string]$exe) {
    if ($exe) { Start-Process -FilePath $exe -ArgumentList ('"' + $place + '"') } else { Start-Process -FilePath $place }
}

Write-Host ''
Write-Host "Opening $placeName. Leave this window open until it says READY."
$before = @(Get-Running | ForEach-Object { $_.Id })
$first = if ($launcher) { '' } else { $filled[0] }
Open-Place $first
$settled = $null
$since = Get-Date
$limit = (Get-Date).AddMinutes(10)
while ((Get-Date) -lt $limit) {
    Start-Sleep -Milliseconds 500
    $fresh = @(Get-Running | Where-Object { $before -notcontains $_.Id })
    $other = @($fresh | Where-Object { $filled -notcontains $_.Path -and $failed -notcontains $_.Path }) | Select-Object -First 1
    if ($other) {
        $path = $other.Path
        Write-Host ''
        Write-Host "Another Roblox Studio started, without the files: $path"
        try { Add-Files $path; $filled.Add($path) }
        catch { $failed.Add($path); Stop-With 5 "It did not take the files: $($_.Exception.Message). Save your work, close Studio and open this again." }
        # It may have read the place already, and it does not look for a file twice.
        Write-Host "It has them now, and $placeName opens there once more."
        Write-Host "If two new windows show $placeName then, close the older of these two without saving. Leave every window alone that was open before."
        $before = @(Get-Running | ForEach-Object { $_.Id })
        Open-Place $path
        $settled = $null
        $since = Get-Date
        continue
    }
    $busy = @(Get-Process -Name 'RobloxStudioInstaller*', 'RobloxStudioLauncher*' -ErrorAction SilentlyContinue).Count -gt 0
    $shown = @($fresh | Where-Object { $_.MainWindowHandle -ne 0 -and $filled -contains $_.Path }) | Select-Object -First 1
    $id = if ($shown) { $shown.Id } else { $null }
    $refused = @($fresh | Where-Object { $failed -contains $_.Path }) | Select-Object -First 1
    if ($refused -and -not $shown) {
        Stop-With 5 "The Roblox Studio that started did not take the files: $($refused.Path). Save your work, close Studio and open this again."
    }
    if ($busy -or $id -ne $settled) { $settled = $id; $since = Get-Date }
    # An update shows itself in the first seconds: the Studio that started ends and another one comes.
    if ($id -and ((Get-Date) - $since).TotalSeconds -ge 30) {
        Write-Host ''
        Write-Host "READY: $($wanted.Count) files beside the Studio that runs, $($shown.Path)"
        Write-Host 'If something is missing, copy the line that starts with [NexaAssets] from Studio (Window or View, Output) and send it to us.'
        exit 0
    }
    if ($fresh.Count -eq 0 -and -not $busy -and ((Get-Date) - $since).TotalSeconds -ge 90) { break }
}
Stop-With 6 'No new Roblox Studio window was seen. If Studio was open already, save your work, close it and open this again.'
