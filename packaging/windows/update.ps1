[CmdletBinding()]
param(
    [string]$InstallerPath
)

$ErrorActionPreference = "Stop"

$ReleaseInstallerUrl = "https://github.com/SPringochyo/Iris/releases/latest/download/iris-windows-x86_64-setup.exe"
$tempDir = Join-Path $env:TEMP ("iris-update-" + [Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $tempDir | Out-Null

$dataBackups = @()

function Restore-IrisData {
    foreach ($entry in $dataBackups) {
        if (-not (Test-Path -LiteralPath $entry.Backup)) {
            continue
        }
        if (-not (Test-Path -LiteralPath $entry.Original)) {
            Move-Item -LiteralPath $entry.Backup -Destination $entry.Original -Force
        } else {
            Get-ChildItem -LiteralPath $entry.Backup -Force | ForEach-Object {
                Copy-Item -LiteralPath $_.FullName -Destination (Join-Path $entry.Original $_.Name) -Recurse -Force
            }
            Remove-Item -LiteralPath $entry.Backup -Recurse -Force
        }
    }
    $dataBackups = @()
}

try {
    $installer = $InstallerPath
    if (-not $installer) {
        $installer = Join-Path $tempDir "iris-windows-x86_64-setup.exe"
        Write-Host "Downloading latest Iris installer..."
        Invoke-WebRequest -Uri $ReleaseInstallerUrl -OutFile $installer -UseBasicParsing
    } elseif (-not (Test-Path -LiteralPath $installer)) {
        throw "Installer not found: $installer"
    }

    # Stop running Iris instances so files can be replaced safely.
    Get-Process -Name "iris" -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue

    # Older installers could remove data during a silent uninstall performed by
    # an in-place upgrade; move the data aside and restore it afterwards.
    $dataDirs = @(
        (Join-Path $env:LOCALAPPDATA "Iris"),
        (Join-Path $env:APPDATA "Iris")
    ) | Where-Object { $_ -and (Test-Path -LiteralPath $_) } | Select-Object -Unique

    $index = 0
    foreach ($dataDir in $dataDirs) {
        $backup = Join-Path $tempDir ("data-" + $index)
        $index++
        Move-Item -LiteralPath $dataDir -Destination $backup -Force
        $dataBackups += [PSCustomObject]@{
            Original = $dataDir
            Backup = $backup
        }
    }

    Write-Host "Installing latest Iris..."
    $installerArgs = @("/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART")
    $installerProcess = Start-Process -FilePath $installer -ArgumentList $installerArgs -Wait -PassThru
    if ($installerProcess.ExitCode -ne 0) {
        throw "Iris installer exited with code $($installerProcess.ExitCode)"
    }

    Write-Host "Iris updated. Library data, settings and caches were not modified."
} finally {
    Restore-IrisData
    if (Test-Path -LiteralPath $tempDir) {
        Remove-Item -LiteralPath $tempDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
