# Install a published (or dry-release) archive the way a user does: the archive
# carries its own install.ps1, so this test runs that installer rather than the
# checkout's. That is what makes it stable across releases: a later checkout may
# rename the binary or change the prefix layout, and the published release still
# has to install with the installer it shipped.
#
# This is the Install matrix's Windows test. The current installer's own
# behaviour stays with scripts/test-install.ps1, which ci.yml and the release
# dry run drive.
#
# Usage:
#   pwsh scripts/test-release-install.ps1 -Archive <zip> [-Checksums <file>]

param(
    [Parameter(Mandatory = $true)]
    [string]$Archive,
    [string]$Checksums = ''
)

$ErrorActionPreference = 'Stop'

function Fail([string]$Message) {
    throw "FAIL: $Message"
}

function Assert-True([bool]$Condition, [string]$Message) {
    if (-not $Condition) {
        Fail $Message
    }
}

function New-TestDirectory {
    $dir = Join-Path $env:TEMP ("yashy-release-install-" + [guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    return $dir
}

function Invoke-Installer {
    param(
        [string]$Installer,
        [string[]]$Arguments
    )
    # A native command's stderr is an error record in Windows PowerShell, so
    # redirect both streams to files; an expected failure can then be read as
    # text instead of terminating the test.
    $id = [guid]::NewGuid().ToString('N')
    $stdout = Join-Path $env:TEMP "yashy-release-installer-$id.out"
    $stderr = Join-Path $env:TEMP "yashy-release-installer-$id.err"
    $all = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $Installer) + $Arguments
    try {
        $process = Start-Process -FilePath 'powershell.exe' -ArgumentList $all -Wait -PassThru -NoNewWindow `
            -RedirectStandardOutput $stdout -RedirectStandardError $stderr
        $outText = if (Test-Path -LiteralPath $stdout) { Get-Content -LiteralPath $stdout -Raw } else { '' }
        $errText = if (Test-Path -LiteralPath $stderr) { Get-Content -LiteralPath $stderr -Raw } else { '' }
        return @{ Output = (([string]$outText) + ([string]$errText)); Code = $process.ExitCode }
    }
    finally {
        Remove-Item -LiteralPath $stdout -Force -ErrorAction SilentlyContinue
        Remove-Item -LiteralPath $stderr -Force -ErrorAction SilentlyContinue
    }
}

Assert-True (Test-Path -LiteralPath $Archive) "no archive at $Archive"

$tmp = New-TestDirectory
$originalUserPath = [Environment]::GetEnvironmentVariable('Path', 'User')

try {
    # The archive is a published artifact, so its checksum is worth checking
    # first: a corrupted download must not be diagnosed as a broken installer.
    if ($Checksums) {
        Assert-True (Test-Path -LiteralPath $Checksums) "no checksum file at $Checksums"
        $archiveName = Split-Path -Leaf $Archive
        $line = Get-Content -LiteralPath $Checksums |
            Where-Object { ($_ -split '\s+')[1] -eq $archiveName } |
            Select-Object -First 1
        Assert-True ($null -ne $line) "no checksum for $archiveName in $Checksums"
        $expected = (($line -split '\s+')[0]).ToLowerInvariant()
        $actual = (Get-FileHash -Algorithm SHA256 -LiteralPath $Archive).Hash.ToLowerInvariant()
        Assert-True ($expected -eq $actual) "checksum mismatch for ${archiveName}: expected $expected, got $actual"
        Write-Output 'ok - the archive matches its published checksum'
    }

    $extract = Join-Path $tmp 'extract'
    Expand-Archive -LiteralPath $Archive -DestinationPath $extract -Force
    $stage = Get-ChildItem -LiteralPath $extract -Directory |
        Where-Object { Test-Path -LiteralPath (Join-Path $_.FullName 'install.ps1') } |
        Select-Object -First 1
    Assert-True ($null -ne $stage) 'the archive has no package directory with an install.ps1'
    $installer = Join-Path $stage.FullName 'install.ps1'

    $prefix = Join-Path $tmp 'prefix'
    $install = Invoke-Installer -Installer $installer -Arguments @(
        '-Prefix', $prefix,
        '-NoPath',
        '-NoDoctor'
    )
    Assert-True ($install.Code -eq 0) "the release's installer failed:`n$($install.Output)"
    Assert-True ($install.Output -match 'Installed Yashy') "the release's installer did not report success:`n$($install.Output)"
    Write-Output 'ok - the release''s installer reports success'

    # Releases before the compiler was renamed ship yashy.exe; current ones
    # ship yashyc.exe (under bin/ or at the prefix root). Ask the prefix, not a
    # constant.
    $compiler = @(
        (Join-Path $prefix 'bin\yashyc.exe'),
        (Join-Path $prefix 'bin\yashy.exe'),
        (Join-Path $prefix 'yashyc.exe'),
        (Join-Path $prefix 'yashy.exe')
    ) | Where-Object { Test-Path -LiteralPath $_ } | Select-Object -First 1
    Assert-True ($null -ne $compiler) "the installer created no compiler under $prefix"
    Write-Output "ok - the release's installer wrote $compiler"

    & $compiler doctor
    Assert-True ($LASTEXITCODE -eq 0) 'doctor failed after a release install'
    Write-Output 'ok - doctor passes after a release install'

    $demo = Join-Path $tmp 'demo'
    & $compiler init $demo
    Assert-True ($LASTEXITCODE -eq 0) 'init failed'
    Push-Location $demo
    try {
        & $compiler run main.ya
        Assert-True ($LASTEXITCODE -eq 0) 'run failed'
        & $compiler test
        Assert-True ($LASTEXITCODE -eq 0) 'test failed'
    }
    finally {
        Pop-Location
    }
    Write-Output 'ok - the installed compiler builds and tests the first project'

    $uninstall = Invoke-Installer -Installer $installer -Arguments @(
        '-Uninstall',
        '-Prefix', $prefix,
        '-NoPath'
    )
    Assert-True ($uninstall.Code -eq 0) "the release's installer could not uninstall:`n$($uninstall.Output)"
    Assert-True (-not (Test-Path -LiteralPath $compiler)) 'uninstall left the compiler binary behind'
    Write-Output 'ok - the release''s installer uninstalls'

    Write-Output ''
    Write-Output 'all release installer tests passed'
}
finally {
    [Environment]::SetEnvironmentVariable('Path', $originalUserPath, 'User')
    if (Test-Path -LiteralPath $tmp) {
        Remove-Item -LiteralPath $tmp -Recurse -Force
    }
}
