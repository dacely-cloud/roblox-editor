# Install this kit in the Studio that will read it. Never submit a place to an
# unknown file association, even while an updater is switching versions.
#   -NoOpen   install only, without prompting for the optional preview plugin
#   -Remove   remove Nexa files from all discovered installs
# Exit codes: 0 success, 2 incomplete extraction, 3 Studio unavailable,
# 4 bad kit, 5 installation failed, 6 Studio changed or did not start.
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

# Whether a path leads somewhere else. Files in a synced folder such as OneDrive
# also carry the ReparsePoint attribute, so only the kind of link decides.
function Test-Link([string]$path) {
    $item = Get-Item -LiteralPath $path -Force -ErrorAction SilentlyContinue
    return ($null -ne $item) -and ('SymbolicLink', 'Junction' -contains $item.LinkType)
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

$session = [Diagnostics.Process]::GetCurrentProcess().SessionId
function Get-Running {
    Get-Process -Name RobloxStudioBeta -ErrorAction SilentlyContinue |
        Where-Object { $_.SessionId -eq $session }
}

function Test-Updating {
    $updaters = @(Get-Process -Name 'RobloxStudioInstaller*', 'RobloxStudioLauncher*' -ErrorAction SilentlyContinue |
        Where-Object { $_.SessionId -eq $session })
    return $updaters.Count -gt 0
}

# A live version takes precedence over registry entries and old Versions folders.
# During an update, wait for a single version with a visible window.
function Get-ActiveStudio {
    $paths = @(Get-Running | Where-Object { $_.Path -and $_.MainWindowHandle -ne 0 } |
        ForEach-Object { $_.Path } | Sort-Object -Unique)
    if ($paths.Count -gt 1) {
        Stop-With 3 'Two Studio versions are open. Save your work, close the older version and try again.'
    }
    if ($paths.Count) { return $paths[0] }
}

function Wait-ForStudio {
    $last = ''
    for ($i = 0; $i -lt 240; $i++) {
        Start-Sleep -Milliseconds 500
        if (Test-Updating) { $last = ''; continue }
        $live = Get-ActiveStudio
        if ($live -and $last -eq $live) { return $live }
        $last = $live
    }
    Stop-With 6 'Studio is not ready. Leave Studio open on Home and run this again.'
}

# Discover older versions too for Remove. Launch only a registered Studio
# executable or one we can see running, never a guessed or arbitrary launcher.
$registered = ''
function Find-Studios {
    $found = New-Object Collections.Generic.List[string]
    $roots = New-Object Collections.Generic.List[string]
    $script:roots = $roots
    foreach ($key in 'HKCU:\Software\Classes\Roblox.Place\shell\open\command', 'HKLM:\Software\Classes\Roblox.Place\shell\open\command') {
        $command = (Get-ItemProperty -LiteralPath $key -ErrorAction SilentlyContinue).'(default)'
        if ($command -notmatch '^\s*(?:"([^"]+\.exe)"|(\S+\.exe))') { continue }
        $exe = "$($Matches[1])$($Matches[2])"
        if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) { continue }
        if ((Split-Path $exe -Leaf) -eq 'RobloxStudioBeta.exe') {
            $found.Add($exe)
            if ($found.Count -eq 1 -and $roots.Count -eq 0) { $script:registered = $exe }
        } else {
            $roots.Add((Join-Path (Split-Path $exe) 'Versions'))
        }
    }
    foreach ($process in Get-Running) { if ($process.Path) { $found.Add($process.Path) } }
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

if (-not (Test-Path -LiteralPath $list -PathType Leaf) -or (Test-Link $list) -or (Test-Link $files)) {
    Stop-With 2 'Unpack the whole ZIP first: right-click it, choose "Extract All", then open this from the new folder.'
}

if ((Get-Hash $list) -cne '{manifest}') { Stop-With 4 'files.txt does not match this kit. Extract the correct ZIP in a fresh folder.' }
Write-Host 'Checking the extracted kit before starting Studio.'
# First line is the place. Every remaining line is a digest and a file name.
$lines = [IO.File]::ReadAllLines($list, [Text.Encoding]::UTF8)
$placeName = $lines[0]
if (-not $placeName -or $placeName -match '[\\/:*?"<>|\x00-\x1f]' -or $placeName -notmatch '\.rbxl$') {
    Stop-With 4 'The list of files is damaged. Download the ZIP again.'
}
$place = Join-Path (Split-Path $PSScriptRoot) $placeName
if (-not (Test-Path -LiteralPath $place -PathType Leaf) -or (Test-Link $place)) {
    Stop-With 2 "$placeName must be beside the nexa folder. Unpack the whole ZIP and try again."
}

$seen = @{}
$wanted = @(foreach ($line in $lines | Select-Object -Skip 1) {
    if ($line -cnotmatch '^([0-9a-f]{64})  (\S+)$') { Stop-With 4 'The list of files is damaged. Download the ZIP again.' }
    $hash = $Matches[1]
    $name = $Matches[2]
    if ($name -cnotmatch $pattern -or $seen.ContainsKey($name)) {
        Stop-With 4 "Invalid or repeated file name in files.txt. Extract the whole ZIP into a new folder."
    }
    $seen[$name] = $true
    $source = Join-Path $files $name
    if (-not [IO.File]::Exists($source) -or (Test-Link $source)) { Stop-With 2 "$name is missing. Extract the whole ZIP and try again." }
    if ((Get-Hash $source) -ne $hash) { Stop-With 4 "$name is damaged. Download the ZIP again." }
    [pscustomobject]@{ Hash = $hash; Name = $name; Source = $source }
})

function Add-Files([string]$exe) {
    if ((Split-Path $exe -Leaf) -ne 'RobloxStudioBeta.exe' -or -not [IO.File]::Exists($exe) -or (Test-Link $exe)) {
        throw 'Studio executable unavailable'
    }
    $target = Join-Path (Split-Path $exe) 'content\nexa'
    if (-not [IO.Directory]::Exists((Split-Path $target))) { throw 'Studio has no content folder' }
    if (Test-Linked $target) { throw 'the Studio folder is a link' }
    [void][IO.Directory]::CreateDirectory($target)
    Write-Host "Checking $($wanted.Count) assets in $target"
    $copied = 0
    foreach ($file in $wanted) {
        $path = Join-Path $target $file.Name
        if (Test-Link $path) { throw "$($file.Name) is a link" }
        if ([IO.File]::Exists($path) -and (Get-Hash $path) -eq $file.Hash) { continue }
        $temporary = "$path.$PID.tmp"
        $out = [IO.File]::Open($temporary, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write)
        try {
            try {
                $inputFile = [IO.File]::OpenRead($file.Source)
                try { $inputFile.CopyTo($out) } finally { $inputFile.Dispose() }
            } finally { $out.Dispose() }
            if ((Get-Hash $temporary) -ne $file.Hash) { throw "copy failed for $($file.Name)" }
            if ([IO.File]::Exists($path)) { [IO.File]::Replace($temporary, $path, [Management.Automation.Language.NullString]::Value) }
            else { [IO.File]::Move($temporary, $path) }
        }
        finally { if ([IO.File]::Exists($temporary)) { [IO.File]::Delete($temporary) } }
        $copied++
    }
    # Reopen by the exact final names Studio resolves. A successful copy to a
    # temporary file does not establish that those bytes still exist here.
    if (Test-Linked $target) { throw 'the Studio folder changed' }
    foreach ($file in $wanted) {
        $path = Join-Path $target $file.Name
        if ((Test-Link $path) -or (Get-Hash $path) -ne $file.Hash) { throw "verification failed for $path" }
    }
    Write-Host "VERIFIED $($wanted.Count) of $($wanted.Count) files, $copied copied. Studio is $exe"
}

# The plugin is a choice of its own: without it the place opens all the same.
if (-not $NoOpen -and (Test-Path -LiteralPath $plugin) -and -not (Test-Link $plugin) -and -not (Test-Link $plugins) -and -not (Test-Link $installed)) {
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

function Install-ForStudio([string]$exe) {
    try { Add-Files $exe }
    catch { Stop-With 5 "Could not install beside $exe. $($_.Exception.Message). No place was opened." }
}

if (Test-Updating) {
    if ($NoOpen) { Stop-With 6 'Studio is updating. Try again after the update.' }
    Write-Host 'Waiting for the Roblox Studio update to finish.'
    $active = Wait-ForStudio
} else {
    $active = Get-ActiveStudio
}

if ($NoOpen) {
    if ($active) { Install-ForStudio $active }
    elseif ($registered) { Install-ForStudio $registered }
    elseif ($studios.Count -eq 1) { Install-ForStudio $studios[0] }
    else { Stop-With 3 'Open the Studio you use to Home and try again.' }
    exit 0
}

if (-not $active) {
    if ($registered -and @(Get-Running).Count -eq 0) {
        # Boot with no project. The registered version may replace itself.
        Install-ForStudio $registered
        Write-Host 'Starting Studio on Home to check for version changes. Leave this window open.'
        Start-Process -FilePath $registered -WorkingDirectory (Split-Path $registered)
    } else {
        Write-Host 'Open Roblox Studio to Home now. Leave the place closed. Waiting for Studio...'
    }
    $active = Wait-ForStudio
}

# Pin the project to the verified live installation. An update can also
# complete during the copy, so repeat verification against its successor.
for ($attempt = 0; $attempt -lt 4; $attempt++) {
    Install-ForStudio $active
    if (-not (Test-Updating) -and (Get-ActiveStudio) -eq $active) { break }
    Write-Host 'Studio changed version. Checking the new installation before opening the place.'
    $active = Wait-ForStudio
}
if ($attempt -eq 4) { Stop-With 6 'Studio is still changing. Leave it open on Home and run this again.' }

$before = @(Get-Running | ForEach-Object { $_.Id })
Write-Host "Opening $placeName once with the verified Studio."
Start-Process -FilePath $active -WorkingDirectory (Split-Path $active) -ArgumentList ('"' + $place + '"')
for ($i = 0; $i -lt 60; $i++) {
    Start-Sleep -Milliseconds 500
    $fresh = @(Get-Running | Where-Object { $before -notcontains $_.Id })
    if ((Test-Updating) -or @($fresh | Where-Object { $_.Path -and $_.Path -ne $active }).Count) {
        Stop-With 6 'Studio switched versions after opening. Close the new place without saving. Leave Studio on Home and run this again.'
    }
    if (@($fresh | Where-Object { $_.Path -eq $active -and $_.MainWindowHandle -ne 0 }).Count) {
        Stop-With 0 "READY. Check the [NexaAssets] line in Studio Output. The verified folder belongs to $active"
    }
}
# Studio may reuse the existing window. Never open the same place twice.
Write-Host "If the place did not open, use File > Open from the verified Studio and select $place"
exit 0
