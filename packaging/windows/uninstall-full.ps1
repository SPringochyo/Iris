[CmdletBinding()]
param(
    [string]$DataDir = $env:IRIS_DATA_DIR
)

$ErrorActionPreference = "Stop"

# Stop running Iris instances so files and caches are unlocked
Get-Process -Name "iris" -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue

# Run Inno Setup uninstaller if found in Program Files or LocalAppData
$uninstallerCandidates = @(
    (Join-Path $env:ProgramFiles "Iris\unins000.exe"),
    (Join-Path ${env:ProgramFiles(x86)} "Iris\unins000.exe"),
    (Join-Path $env:LOCALAPPDATA "Programs\Iris\unins000.exe"),
    (Join-Path $PSScriptRoot "unins000.exe")
) | Where-Object { $_ -and (Test-Path $_) } | Select-Object -Unique

foreach ($unins in $uninstallerCandidates) {
    Write-Host "Running uninstaller: $unins"
    Start-Process -FilePath $unins -ArgumentList "/VERYSILENT", "/NORESTART" -Wait
}

# Remove any leftover install directories
$installDirs = @(
    (Join-Path $env:ProgramFiles "Iris"),
    (Join-Path ${env:ProgramFiles(x86)} "Iris"),
    (Join-Path $env:LOCALAPPDATA "Programs\Iris")
)
foreach ($dir in $installDirs) {
    if ($dir -and (Test-Path $dir)) {
        Remove-Item -Path $dir -Recurse -Force -ErrorAction SilentlyContinue
        Write-Host "Removed: $dir"
    }
}

# Clean up any leftover Windows "Open with" / Default Apps registry entries
$docExts = @(
    ".pdf", ".djvu", ".djv", ".md", ".markdown", ".mdown", ".mkd", ".mkdn",
    ".docx", ".pptx", ".xlsx", ".txt", ".text", ".log"
)
foreach ($hive in @("HKCU:", "HKLM:")) {
    foreach ($subkey in @(
        "$hive\Software\Microsoft\Windows\CurrentVersion\App Paths\iris.exe",
        "$hive\Software\Classes\Iris.Document",
        "$hive\Software\Classes\Applications\iris.exe",
        "$hive\Software\Iris"
    )) {
        if (Test-Path $subkey) {
            Remove-Item -Path $subkey -Recurse -Force -ErrorAction SilentlyContinue
        }
    }
    $regApps = "$hive\Software\RegisteredApplications"
    if (Test-Path $regApps) {
        Remove-ItemProperty -Path $regApps -Name "Iris" -ErrorAction SilentlyContinue
    }
    foreach ($ext in $docExts) {
        $openWithKey = "$hive\Software\Classes\$ext\OpenWithProgids"
        if (Test-Path $openWithKey) {
            Remove-ItemProperty -Path $openWithKey -Name "Iris.Document" -ErrorAction SilentlyContinue
        }
    }
}

# Remove runtime data, library index, and caches
$dataDirs = @(
    $DataDir,
    (Join-Path $env:LOCALAPPDATA "Iris"),
    (Join-Path $env:APPDATA "Iris")
) | Where-Object { $_ } | Select-Object -Unique

foreach ($dir in $dataDirs) {
    if (Test-Path $dir) {
        Remove-Item -Path $dir -Recurse -Force
        Write-Host "Removed: $dir"
    }
}

$localDotIris = Join-Path (Get-Location) ".iris"
if ((Test-Path (Join-Path $localDotIris "library.json")) -or (Test-Path (Join-Path $localDotIris "cache"))) {
    Remove-Item -Path $localDotIris -Recurse -Force
    Write-Host "Removed: $localDotIris"
}

Write-Host "Iris and all its data/cache folders have been removed."
