$ErrorActionPreference = "Stop"

$runtimeDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$downloadsDir = Join-Path $runtimeDir "downloads"
$sourcesDir = Join-Path $runtimeDir "sources"

New-Item -ItemType Directory -Force -Path $downloadsDir | Out-Null
New-Item -ItemType Directory -Force -Path $sourcesDir | Out-Null

$items = @(
    @{
        Name = "busybox-1.38.0"
        Url = "https://busybox.net/downloads/busybox-1.38.0.tar.bz2"
        MirrorUrl = "https://sources.buildroot.net/busybox/busybox-1.38.0.tar.bz2"
        Archive = "busybox-1.38.0.tar.bz2"
        Sha256 = "34F9EA6FF8636F2C9241153B9114EEFA9E65674A45318AE1EF95BB5F31C53BB2"
        Extracted = "busybox-1.38.0"
    },
    @{
        Name = "termux-proot-v5.1.107.78"
        Url = "https://github.com/termux/proot/archive/refs/tags/v5.1.107.78.tar.gz"
        Archive = "termux-proot-v5.1.107.78.tar.gz"
        Sha256 = "F3377BA49DCD833370420C34C5081B4C243ECBB85B2A9881A4F4586012599AFA"
        Extracted = "proot-5.1.107.78"
    },
    @{
        Name = "talloc-2.4.3"
        Url = "https://www.samba.org/ftp/talloc/talloc-2.4.3.tar.gz"
        MirrorUrl = "https://download.samba.org/pub/talloc/talloc-2.4.3.tar.gz"
        Archive = "talloc-2.4.3.tar.gz"
        Sha256 = "DC46C40B9F46BB34DD97FE41F548B0E8B247B77A918576733C528E83ABD854DD"
        Extracted = "talloc-2.4.3"
    },
    @{
        Name = "bash-5.2.37"
        Url = "https://ftp.gnu.org/gnu/bash/bash-5.2.37.tar.gz"
        MirrorUrl = "https://sources.buildroot.net/bash/bash-5.2.37.tar.gz"
        Archive = "bash-5.2.37.tar.gz"
        Sha256 = "9599B22ECD1D5787AD7D3B7BF0C59F312B3396D1E281175DD1F8A4014DA621FF"
        Extracted = "bash-5.2.37"
    }
)

# Retries each candidate URL twice and falls back to the buildroot mirror before failing.
# Upstream hosts (busybox.net / samba.org) intermittently time out from CI runners; a single
# Invoke-WebRequest without retry turned those transients into whole-job failures.
function Get-SourceArchive {
    param($Item, [string]$Destination)
    $candidates = @($Item.Url)
    if ($Item.MirrorUrl) { $candidates += $Item.MirrorUrl }
    $lastError = $null
    foreach ($url in $candidates) {
        for ($attempt = 1; $attempt -le 2; $attempt++) {
            try {
                Write-Host "Downloading $($Item.Name) from $url (attempt $attempt)"
                Invoke-WebRequest -Uri $url -OutFile $Destination -TimeoutSec 120
                return
            } catch {
                $lastError = $_
                Write-Warning "Download failed from ${url}: $($_.Exception.Message)"
                if (Test-Path $Destination) { Remove-Item -LiteralPath $Destination -Force }
                Start-Sleep -Seconds 3
            }
        }
    }
    throw "All download sources failed for $($Item.Archive): $($lastError.Exception.Message)"
}

foreach ($item in $items) {
    $archivePath = Join-Path $downloadsDir $item.Archive

    # Reuse an already-verified archive so reruns skip flaky downloads entirely.
    $reuse = $false
    if (Test-Path $archivePath) {
        $existingSha256 = (Get-FileHash -Algorithm SHA256 -Path $archivePath).Hash.ToUpperInvariant()
        $reuse = ($existingSha256 -eq $item.Sha256)
    }
    if (-not $reuse) {
        Get-SourceArchive -Item $item -Destination $archivePath
    } else {
        Write-Host "Reusing verified $($item.Name)"
    }

    $actualSha256 = (Get-FileHash -Algorithm SHA256 -Path $archivePath).Hash.ToUpperInvariant()
    if ($actualSha256 -ne $item.Sha256) {
        throw "$($item.Archive) SHA256 mismatch: $actualSha256"
    }

    $extractPath = Join-Path $sourcesDir $item.Extracted
    if (Test-Path $extractPath) {
        Remove-Item -LiteralPath $extractPath -Recurse -Force
    }

    tar -xf $archivePath -C $sourcesDir
}
