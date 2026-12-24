# Puts the files of one Nexa place into Roblox Studio's content folder and opens the place.
# It adds files to <Studio>\content\nexa only, and changes nothing that belongs to Roblox.
#   studio.ps1            copy the files and open the place
#   studio.ps1 -NoOpen    copy the files only
#   studio.ps1 -Remove    delete what it added, for every place
# Exit codes: 0 done, 2 not unpacked, 3 no Studio found, 4 a file is damaged, 5 could not write.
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

# The Studio that opens .rbxl files comes first, then every other installed version.
function Find-Studios {
    $found = New-Object Collections.Generic.List[string]
    foreach ($key in 'HKCU:\Software\Classes\Roblox.Place\shell\open\command', 'HKLM:\Software\Classes\Roblox.Place\shell\open\command') {
        $command = (Get-ItemProperty -LiteralPath $key -ErrorAction SilentlyContinue).'(default)'
        if ($command -match '^"([^"]+\\RobloxStudioBeta\.exe)"' -and (Test-Path -LiteralPath $Matches[1])) { $found.Add($Matches[1]); $script:registered = $true }
    }
    foreach ($root in $env:LOCALAPPDATA, ${env:ProgramFiles(x86)}) {
        if (-not $root) { continue }
        $versions = Join-Path $root 'Roblox\Versions'
        if (-not (Test-Path -LiteralPath $versions)) { continue }
        foreach ($version in Get-ChildItem -LiteralPath $versions -Directory) {
            $exe = Join-Path $version.FullName 'RobloxStudioBeta.exe'
            if (Test-Path -LiteralPath $exe) { $found.Add($exe) }
        }
    }
    return @($found | Select-Object -Unique)
}

$studios = @(Find-Studios)
$registered = [bool]$script:registered
if ($studios.Count -eq 0) {
    Stop-With 3 'Roblox Studio was not found. Install it from https://create.roblox.com and start it once. Then open this again.'
}

if ($Remove) {
    # A copy that was ended leaves <name>.<process>.tmp.
    $added = $pattern -replace '\$$', '(\.[0-9]+\.tmp)?$'
    $kept = 0
    foreach ($exe in $studios) {
        $target = Join-Path (Split-Path $exe) 'content\nexa'
        if (-not (Test-Path -LiteralPath $target) -or (Test-Linked $target)) { continue }
        foreach ($file in @(Get-ChildItem -LiteralPath $target -File -Force | Where-Object { $_.Name -cmatch $added })) {
            try { Remove-Item -LiteralPath $file.FullName -Force } catch { $kept++ }
        }
        if (@(Get-ChildItem -LiteralPath $target -Force).Count -eq 0) { Remove-Item -LiteralPath $target -Force -ErrorAction SilentlyContinue }
    }
    if ($kept -gt 0) { Stop-With 5 "$kept files are in use. Close Studio and try again." }
    Stop-With 0 'The Nexa files are removed from Roblox Studio.'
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

$ready = $null
foreach ($exe in $studios) {
    $target = Join-Path (Split-Path $exe) 'content\nexa'
    try {
        if (-not (Test-Path -LiteralPath (Split-Path $target))) { continue }
        if (Test-Linked $target) { throw 'the folder is a link' }
        [void][IO.Directory]::CreateDirectory($target)
        $copied = 0
        foreach ($file in $wanted) {
            $path = Join-Path $target $file.Name
            if (Test-Link $path) { throw "$($file.Name) is a link" }
            if ((Test-Path -LiteralPath $path) -and (Get-Hash $path) -eq $file.Hash) { continue }
            if (-not (Test-Path -LiteralPath $file.Source) -or (Test-Link $file.Source)) { Stop-With 2 "$($file.Name) is missing. Unpack the whole ZIP and try again." }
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
        if (-not $ready) { $ready = $exe }
    }
    catch {
        Write-Host "Could not write to ${target}: $($_.Exception.Message)"
        # The next one is an older Studio. The place would open there without a word.
        if ($registered -and $exe -eq $studios[0]) { Stop-With 5 'The Roblox Studio that opens places on this PC did not take the files. Nothing was opened. Close Studio and try again.' }
    }
}
if (-not $ready) { Stop-With 5 'Roblox Studio does not let this account add files. Nothing was opened.' }
if (-not $NoOpen) {
    Write-Host "Opening $placeName"
    Start-Process -FilePath $ready -ArgumentList ('"' + $place + '"')
}
exit 0
