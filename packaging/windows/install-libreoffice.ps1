[CmdletBinding()]
param()

$ErrorActionPreference = "Stop"

function Test-LibreOfficeInstalled {
    $candidates = @(
        (Join-Path $env:ProgramFiles "LibreOffice\program\soffice.exe"),
        (Join-Path ${env:ProgramFiles(x86)} "LibreOffice\program\soffice.exe"),
        (Join-Path $env:LOCALAPPDATA "Programs\LibreOffice\program\soffice.exe")
    ) | Where-Object { $_ }
    foreach ($path in $candidates) {
        if (Test-Path $path) {
            return $true
        }
    }
    return $false
}

function Find-Winget {
    $cmd = Get-Command winget.exe -ErrorAction SilentlyContinue
    if ($cmd -and $cmd.Source) {
        return $cmd.Source
    }
    $alias = Join-Path $env:LOCALAPPDATA "Microsoft\WindowsApps\winget.exe"
    if (Test-Path $alias) {
        return $alias
    }
    return $null
}

if (Test-LibreOfficeInstalled) {
    Write-Host "LibreOffice is already installed."
    exit 0
}

$winget = Find-Winget
if ($winget) {
    Write-Host "Installing LibreOffice via winget..."
    try {
        & $winget install --id TheDocumentFoundation.LibreOffice --exact --source winget --accept-package-agreements --accept-source-agreements
        if ($LASTEXITCODE -eq 0 -and (Test-LibreOfficeInstalled)) {
            Write-Host "LibreOffice installed successfully."
            exit 0
        }
        Write-Warning "winget exited with code $LASTEXITCODE; trying direct download from libreoffice.org..."
    } catch {
        Write-Warning "winget failed: $_. Trying direct download from libreoffice.org..."
    }
} else {
    Write-Host "winget not found. Downloading LibreOffice directly from libreoffice.org..."
}

try {
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
    $stableIndex = Invoke-WebRequest -Uri "https://download.documentfoundation.org/libreoffice/stable/" -UseBasicParsing -TimeoutSec 30
    $versions = [regex]::Matches($stableIndex.Content, 'href="(\d+\.\d+\.\d+)/"') |
        ForEach-Object { [version]$_.Groups[1].Value } |
        Sort-Object -Descending
    if (-not $versions -or $versions.Count -eq 0) {
        throw "Could not determine latest stable LibreOffice version."
    }
    $latest = $versions[0].ToString()
    $msiName = "LibreOffice_${latest}_Win_x86-64.msi"
    $msiUrl = "https://download.documentfoundation.org/libreoffice/stable/$latest/win/x86_64/$msiName"
    $msiPath = Join-Path $env:TEMP $msiName

    Write-Host "Downloading $msiUrl ..."
    Invoke-WebRequest -Uri $msiUrl -OutFile $msiPath -UseBasicParsing -TimeoutSec 600

    Write-Host "Running LibreOffice installer..."
    $proc = Start-Process -FilePath "msiexec.exe" -ArgumentList "/i", "`"$msiPath`"", "/passive", "/norestart" -Wait -PassThru
    Remove-Item -Path $msiPath -Force -ErrorAction SilentlyContinue

    if ($proc.ExitCode -ne 0 -and $proc.ExitCode -ne 3010) {
        throw "LibreOffice installer exited with code $($proc.ExitCode)."
    }

    Write-Host "LibreOffice installed successfully."
} catch {
    Write-Host ""
    Write-Host "Failed to install LibreOffice automatically: $_" -ForegroundColor Red
    Write-Host "You can install LibreOffice manually later from https://www.libreoffice.org/download/" -ForegroundColor Yellow
    Read-Host "Press Enter to continue setup"
}
