<#
.SYNOPSIS
  Authenticode-signs Windows release artifacts (EXE/DLL/MSI) with RFC-3161
  timestamping, validates signatures, and verifies MSI contents via msiexec /a.
.DESCRIPTION
  Supports P0-07 (MSI database safety check) and P0-08 (Authenticode validation).
  Reads signing credentials from parameters or environment variables:
    - WINDOWS_SIGN_PFX_PATH + WINDOWS_SIGN_PFX_PASSWORD (file cert)
    - WINDOWS_SIGN_CERT_THUMBPRINT (cert store / HSM)
    - WINDOWS_SIGN_TIMESTAMP_URL (default: https://timestamp.digicert.com)
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string[]]$Artifacts,

    [string]$CertPath = $env:WINDOWS_SIGN_PFX_PATH,
    [string]$CertPassword = $env:WINDOWS_SIGN_PFX_PASSWORD,
    [string]$CertThumbprint = $env:WINDOWS_SIGN_CERT_THUMBPRINT,
    [string]$TimestampUrl = $(if ($env:WINDOWS_SIGN_TIMESTAMP_URL) { $env:WINDOWS_SIGN_TIMESTAMP_URL } else { "https://timestamp.digicert.com" }),
    [string]$ManifestOutDir = "",
    [switch]$VerifyOnly
)

$ErrorActionPreference = "Stop"

function Resolve-SignTool {
    $cmd = Get-Command "signtool.exe" -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }

    $kitsRoot = Join-Path ${env:ProgramFiles(x86)} "Windows Kits\10\bin"
    if (Test-Path $kitsRoot) {
        $found = Get-ChildItem -Path $kitsRoot -Recurse -Filter "signtool.exe" -ErrorAction SilentlyContinue |
            Where-Object { $_.FullName -match '\\x64\\signtool\.exe$' } |
            Sort-Object FullName -Descending |
            Select-Object -First 1
        if ($found) { return $found.FullName }
    }
    throw "signtool.exe not found on PATH or under Windows Kits\10\bin."
}

function Invoke-AuthenticodeSign {
    param([string]$SignTool, [string]$Path)

    if (-not $TimestampUrl.StartsWith("https://", [StringComparison]::OrdinalIgnoreCase)) {
        throw "TimestampUrl must use https:// (got '$TimestampUrl')"
    }

    $signArgs = @(
        "sign",
        "/fd", "SHA256",
        "/tr", $TimestampUrl,
        "/td", "SHA256",
        "/d", "NuvioAir"
    )

    $importedThumbprint = $null
    try {
        if (-not [string]::IsNullOrWhiteSpace($CertPath)) {
            if (-not (Test-Path -LiteralPath $CertPath)) {
                throw "Signing certificate PFX not found: $CertPath"
            }
            # Import PFX into CurrentUser\My so the password is never exposed on signtool argv (/p).
            $importParams = @{
                FilePath = $CertPath
                CertStoreLocation = "Cert:\CurrentUser\My"
                Exportable = $false
            }
            if (-not [string]::IsNullOrWhiteSpace($CertPassword)) {
                $importParams["Password"] = ConvertTo-SecureString -String $CertPassword -AsPlainText -Force
            }
            $imported = Import-PfxCertificate @importParams
            $importedThumbprint = $imported.Thumbprint
            $signArgs += @("/sha1", $importedThumbprint)
        } elseif (-not [string]::IsNullOrWhiteSpace($CertThumbprint)) {
            $signArgs += @("/sha1", $CertThumbprint, "/sm")
        } else {
            throw "Provide -CertPath (WINDOWS_SIGN_PFX_PATH) or -CertThumbprint (WINDOWS_SIGN_CERT_THUMBPRINT)."
        }

        $signArgs += $Path
        Write-Host "==> Signing $Path"
        & $SignTool @signArgs
        if ($LASTEXITCODE -ne 0) {
            throw "signtool.exe failed with exit code $LASTEXITCODE for $Path"
        }
    } finally {
        if ($importedThumbprint) {
            Remove-Item -LiteralPath "Cert:\CurrentUser\My\$importedThumbprint" -DeleteKey -ErrorAction SilentlyContinue
        }
    }
}

function Assert-ValidSignature {
    param([string]$Path)

    $sig = Get-AuthenticodeSignature -LiteralPath $Path
    if ($sig.Status -ne "Valid") {
        throw "Authenticode validation FAILED for ${Path}: Status=$($sig.Status) Message=$($sig.StatusMessage)"
    }
    if (-not $sig.TimeStamperCertificate) {
        throw "Authenticode validation FAILED for ${Path}: missing RFC-3161 timestamp certificate."
    }
    Write-Host "OK: Valid Authenticode signature + timestamp on $Path (Signer: $($sig.SignerCertificate.Subject))"
}

function Verify-MsiContents {
    param([string]$MsiPath)

    $resolved = (Resolve-Path -LiteralPath $MsiPath).Path
    $tempExtract = Join-Path ([System.IO.Path]::GetTempPath()) ("nuvioair-msi-check-" + [Guid]::NewGuid().ToString("N"))
    New-Item -ItemType Directory -Path $tempExtract -Force | Out-Null

    try {
        Write-Host "==> Administrative extract check: msiexec /a $resolved"
        $proc = Start-Process -FilePath "msiexec.exe" -ArgumentList @("/a", "`"$resolved`"", "/qn", "TARGETDIR=`"$tempExtract`"") -Wait -PassThru
        if ($proc.ExitCode -ne 0) {
            throw "msiexec /a failed with exit code $($proc.ExitCode) for $resolved"
        }

        $entries = Get-ChildItem -Path $tempExtract -Recurse -File |
            ForEach-Object { $_.FullName.Substring($tempExtract.Length).TrimStart('\') } |
            Sort-Object

        if ($entries.Count -eq 0) {
            throw "MSI extract produced zero files: $resolved"
        }

        if (-not [string]::IsNullOrWhiteSpace($ManifestOutDir)) {
            New-Item -ItemType Directory -Path $ManifestOutDir -Force | Out-Null
            $baseName = [System.IO.Path]::GetFileNameWithoutExtension($resolved)
            $manifestPath = Join-Path $ManifestOutDir "$baseName-contents.txt"
            $entries | Set-Content -Path $manifestPath -Encoding UTF8
            Write-Host "OK: Wrote MSI contents manifest ($($entries.Count) files) to $manifestPath"
        } else {
            Write-Host "OK: MSI extract verified ($($entries.Count) files)."
        }

        # Verify MSI database does not contain legacy recursive-removal custom action or RM_RF marker (P0-07).
        $installer = New-Object -ComObject WindowsInstaller.Installer
        $db = $installer.OpenDatabase($resolved, 0)
        try {
            $queries = @(
                @{ Name = "CustomAction"; Sql = "SELECT ``Action`` FROM ``CustomAction`` WHERE ``Action`` LIKE '%RemoveFolder%Ex%'" },
                @{ Name = "Registry"; Sql = "SELECT ``Name`` FROM ``Registry`` WHERE ``Name`` LIKE 'RM_RF%'" }
            )
            foreach ($q in $queries) {
                $tblView = $db.OpenView("SELECT ``Name`` FROM ``_Tables`` WHERE ``Name`` = '$($q.Name)'")
                try {
                    $tblView.Execute()
                    $tblRec = $tblView.Fetch()
                    $tblExists = ($null -ne $tblRec)
                    if ($null -ne $tblRec) {
                        [System.Runtime.InteropServices.Marshal]::FinalReleaseComObject($tblRec) | Out-Null
                    }
                } finally {
                    $tblView.Close()
                    [System.Runtime.InteropServices.Marshal]::FinalReleaseComObject($tblView) | Out-Null
                }
                if (-not $tblExists) {
                    continue
                }
                $view = $db.OpenView($q.Sql)
                try {
                    $view.Execute()
                    $rec = $view.Fetch()
                    if ($null -ne $rec) {
                        $bad = $rec.StringData(1)
                        [System.Runtime.InteropServices.Marshal]::FinalReleaseComObject($rec) | Out-Null
                        throw "P0-07 violation in MSI $($q.Name) table: forbidden entry '$bad'"
                    }
                } finally {
                    $view.Close()
                    [System.Runtime.InteropServices.Marshal]::FinalReleaseComObject($view) | Out-Null
                }
            }
            Write-Host "OK: MSI database passed P0-07 safety check (no RemoveFoldersEx / RM_RF*)."
        } finally {
            [System.Runtime.InteropServices.Marshal]::FinalReleaseComObject($db) | Out-Null
            [System.Runtime.InteropServices.Marshal]::FinalReleaseComObject($installer) | Out-Null
        }
    } finally {
        if (Test-Path -LiteralPath $tempExtract) {
            Remove-Item -LiteralPath $tempExtract -Recurse -Force -ErrorAction SilentlyContinue
        }
    }
}

$signTool = $null
if (-not $VerifyOnly) {
    $signTool = Resolve-SignTool
}

foreach ($rawPath in $Artifacts) {
    if (-not (Test-Path -LiteralPath $rawPath)) {
        throw "Artifact not found: $rawPath"
    }
    $fullPath = (Resolve-Path -LiteralPath $rawPath).Path
    if (-not $VerifyOnly) {
        Invoke-AuthenticodeSign -SignTool $signTool -Path $fullPath
    }
    Assert-ValidSignature -Path $fullPath
    if ([System.IO.Path]::GetExtension($fullPath).ToLowerInvariant() -eq ".msi") {
        Verify-MsiContents -MsiPath $fullPath
    }
}

Write-Host "ALL WINDOWS SIGNING & VERIFICATION CHECKS PASSED."
