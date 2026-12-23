# Installs the newest PoolReads on Windows, or updates it. In PowerShell:
#   irm https://raw.githubusercontent.com/ispysoftware/poolreads/main/install-windows.ps1 | iex
# It downloads the installer from the Releases page, runs it for you only (no administrator needed) and opens PoolReads.
# Set POOLREADS_SETUP to use an installer you already have, and POOLREADS_NO_OPEN=1 to leave the app closed.

# In a block, so that nothing runs unless the whole script arrived and none of its settings are left behind.
& {
    $ErrorActionPreference = 'Stop'
    $releases = 'https://github.com/ispysoftware/poolreads/releases'

    if (-not [Environment]::Is64BitOperatingSystem) { throw 'PoolReads needs 64-bit Windows.' }
    if (Get-Process poolreads -ErrorAction SilentlyContinue) { throw 'PoolReads is open. Close it and try again.' }

    $work = Join-Path ([IO.Path]::GetTempPath()) "poolreads-$([guid]::NewGuid())"
    New-Item -ItemType Directory $work | Out-Null
    try {
        $setup = $env:POOLREADS_SETUP
        if (-not $setup) {
            # The address of the latest release ends in its version.
            $latest = curl.exe -fsSL -o NUL -w '%{url_effective}' "$releases/latest"
            if ($LASTEXITCODE) { throw "Couldn't reach GitHub." }
            $tag = "$latest".Split('/')[-1]
            if ($tag -notmatch '^v\d') { throw "There's no release to download yet." }
            $version = $tag.Substring(1)
            $setup = Join-Path $work 'PoolReads-setup.exe'
            Write-Host "Downloading PoolReads $version..."
            curl.exe -fL --progress-bar -o $setup "$releases/download/$tag/PoolReads_${version}_x64-setup.exe"
            if ($LASTEXITCODE) { throw "The download didn't work." }
        }

        $app = Join-Path $env:LOCALAPPDATA 'PoolReads\poolreads.exe'
        $why = 'Windows may have blocked it: Smart App Control does that to apps that are not signed.'
        try { $done = Start-Process $setup '/S' -Wait -PassThru } catch { throw "The installer didn't start. $why" }
        if ($done.ExitCode -or -not (Test-Path $app)) { throw "PoolReads wasn't installed. $why" }

        Write-Host "PoolReads is installed. You'll find it in the Start menu."
        if (-not $env:POOLREADS_NO_OPEN) { Start-Process $app }
    }
    finally {
        Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
    }
}
