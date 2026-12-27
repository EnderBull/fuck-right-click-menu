<#
.SYNOPSIS
    Builds and packages the portable Windows x64 release of Fuck Right-Click Menu.
.DESCRIPTION
    Compiles the single-file release GUI (`FuckRightClickMenu.exe`) and optionally the
    companion CLI (`frcm.exe` when `-IncludeCli` is specified), assembles a clean
    self-contained portable directory under `dist/`, generates a `.zip` archive, and
    writes `SHA256SUMS.txt`. Zero hardcoded machine paths.
.EXAMPLE
    .\scripts\package-portable.ps1
    .\scripts\package-portable.ps1 -Version "0.4.0-dev" -Offline
    .\scripts\package-portable.ps1 -IncludeCli
#>
param(
    [string]$Version = "",
    [switch]$Offline,
    [switch]$SkipBuild,
    [switch]$IncludeCli
)

$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"

$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$oldRustFlags = $env:CARGO_ENCODED_RUSTFLAGS
$oldPath = $env:PATH
$oldLib = $env:LIB
Push-Location $RepoRoot

try {
    # 1. Resolve version from workspace Cargo.toml when not explicitly supplied
    if ([string]::IsNullOrWhiteSpace($Version)) {
        $cargoToml = Get-Content (Join-Path $RepoRoot "Cargo.toml") -Raw
        if ($cargoToml -match '(?m)^version\s*=\s*"([^"]+)"') {
            $Version = $Matches[1]
        } else {
            $Version = "0.4.0"
        }
    }

    if ($Version -cnotmatch '^\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$') { throw "Invalid version" }
    $oldRustFlags = $env:CARGO_ENCODED_RUSTFLAGS
    $env:CARGO_ENCODED_RUSTFLAGS = @('-C','target-feature=+crt-static',"--remap-path-prefix=$env:USERPROFILE=/profile","--remap-path-prefix=$RepoRoot=/src") -join [char]31
    # 2. Ensure cargo and MSVC/Windows SDK tools are discoverable on PATH if not already present
    $cargoBin = Join-Path $env:USERPROFILE ".cargo\bin"
    if (Test-Path $cargoBin) {
        $env:PATH = "$cargoBin;$env:PATH"
    }
    if (-not (Get-Command link.exe -ErrorAction SilentlyContinue)) {
        $vsBase = "C:\Program Files (x86)\Microsoft Visual Studio\2022"
        $msvcRoot = Get-ChildItem $vsBase -Recurse -Directory -Filter "MSVC" -ErrorAction SilentlyContinue |
            ForEach-Object { Get-ChildItem $_.FullName -Directory | Sort-Object Name -Descending | Select-Object -First 1 } |
            Select-Object -First 1
        $sdkLib = Get-ChildItem "C:\Program Files (x86)\Windows Kits\10\Lib" -Directory -ErrorAction SilentlyContinue |
            Sort-Object Name -Descending | Select-Object -First 1
        if ($msvcRoot -and $sdkLib) {
            $sdkBin = "C:\Program Files (x86)\Windows Kits\10\bin\$($sdkLib.Name)\x64"
            $env:PATH = "$($msvcRoot.FullName)\bin\Hostx64\x64;$sdkBin;$env:PATH"
            $env:LIB = "$($msvcRoot.FullName)\lib\x64;$($sdkLib.FullName)\um\x64;$($sdkLib.FullName)\ucrt\x64;$env:LIB"
        }
    }

    # 3. Build Release binaries
    if (-not $SkipBuild) {
        $buildArgs = @("build", "--locked", "--release", "--bin", "fuck-right-click-menu")
        if ($IncludeCli) { $buildArgs += @("--bin", "frcm") }
        if ($Offline) { $buildArgs += "--offline" }
        Write-Host "[1/4] Building release binaries (v$Version)..." -ForegroundColor Cyan
        & cargo @buildArgs
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build --release failed with exit code $LASTEXITCODE"
        }
    }

    $guiSrc = Join-Path $RepoRoot "target\release\fuck-right-click-menu.exe"
    $cliSrc = Join-Path $RepoRoot "target\release\frcm.exe"
    if (-not (Test-Path $guiSrc)) { throw "Missing built GUI binary: $guiSrc" }
    if ($IncludeCli -and -not (Test-Path $cliSrc)) { throw "Missing built CLI binary: $cliSrc" }

    $thirdPartyPath = Join-Path $RepoRoot "THIRD_PARTY_LICENSES.md"
    if (!(Test-Path -LiteralPath $thirdPartyPath -PathType Leaf)) { throw "Missing notices" }
    $dump = (Get-Command dumpbin.exe -ErrorAction Stop).Source
    $bins = @($guiSrc)
    if ($IncludeCli) { $bins += $cliSrc }
    foreach ($bin in $bins) {
        $deps = & $dump /nologo /dependents $bin
        if ($LASTEXITCODE -ne 0 -or ($deps -match 'VCRUNTIME|MSVCP\d+')) { throw "CRT check failed" }
        $bytes = [IO.File]::ReadAllBytes($bin)
        foreach ($text in @([Text.Encoding]::ASCII.GetString($bytes),[Text.Encoding]::Unicode.GetString($bytes),[Text.Encoding]::Unicode.GetString($bytes,1,$bytes.Length-1))) {
            if ($text -match '[A-Za-z]:[\\/]Users[\\/]' -or $text -match [regex]::Escape($RepoRoot) -or $text -match [regex]::Escape($env:USERPROFILE)) { throw "Local path in binary" }
        }
    }
    # 4. Assemble clean portable folder inside dist/
    $distDir = Join-Path $RepoRoot "dist"
    New-Item -ItemType Directory -Path $distDir -Force | Out-Null

    $bundleName = "FuckRightClickMenu-v$Version-win64-portable"
    $stageDir = Join-Path $distDir $bundleName
    if ((Get-Item -LiteralPath $distDir).Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "Unsafe dist" }
    if ((Test-Path -LiteralPath $stageDir) -or (Test-Path -LiteralPath "$stageDir.zip")) { throw "Choose a new version, existing bundle retained" }
    foreach ($file in @("FuckRightClickMenu.exe","SHA256SUMS.txt")) {
        $output = Join-Path $distDir $file
        if ((Test-Path -LiteralPath $output) -and ((Get-Item -LiteralPath $output -Force).Attributes -band [IO.FileAttributes]::ReparsePoint)) { throw "Unsafe package output" }
    }
    New-Item -ItemType Directory -Path $stageDir | Out-Null
    Write-Host "[2/4] Staging portable package in dist\$bundleName..." -ForegroundColor Cyan
    Copy-Item $guiSrc (Join-Path $stageDir "FuckRightClickMenu.exe") -Force
    if ($IncludeCli) {
        Copy-Item $cliSrc (Join-Path $stageDir "frcm.exe") -Force
    }
    Copy-Item (Join-Path $RepoRoot "LICENSE") (Join-Path $stageDir "LICENSE") -Force
    Copy-Item (Join-Path $RepoRoot "README.md") (Join-Path $stageDir "README.md") -Force
    Copy-Item -LiteralPath $thirdPartyPath -Destination (Join-Path $stageDir "THIRD_PARTY_LICENSES.md")

    # Also refresh top-level single-file convenient executable dist/FuckRightClickMenu.exe
    Copy-Item $guiSrc (Join-Path $distDir "FuckRightClickMenu.exe") -Force

    # 5. Create portable .zip archive (using .NET ZipFile for fast, headless-safe compression)
    $zipPath = Join-Path $distDir "$bundleName.zip"
    Write-Host "[3/4] Compressing $bundleName.zip..." -ForegroundColor Cyan
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    [System.IO.Compression.ZipFile]::CreateFromDirectory(
        $stageDir,
        $zipPath,
        [System.IO.Compression.CompressionLevel]::Optimal,
        $false
    )

    # 6. Write SHA256SUMS.txt
    Write-Host "[4/4] Writing SHA256SUMS.txt..." -ForegroundColor Cyan
    $guiHash = (Get-FileHash (Join-Path $distDir "FuckRightClickMenu.exe") -Algorithm SHA256).Hash.ToLowerInvariant()
    $zipHash = (Get-FileHash $zipPath -Algorithm SHA256).Hash.ToLowerInvariant()
    $sums = @(
        "$guiHash  FuckRightClickMenu.exe"
        "$zipHash  $bundleName.zip"
    )
    [System.IO.File]::WriteAllLines(
        (Join-Path $distDir "SHA256SUMS.txt"),
        $sums,
        (New-Object System.Text.UTF8Encoding $false)
    )

    $guiMb = [Math]::Round((Get-Item (Join-Path $distDir "FuckRightClickMenu.exe")).Length / 1MB, 2)
    $zipMb = [Math]::Round((Get-Item $zipPath).Length / 1MB, 2)
    Write-Host ""
    Write-Host "Portable package ready:" -ForegroundColor Green
    Write-Host "  GUI single-file : dist\FuckRightClickMenu.exe ($guiMb MB)"
    if ($IncludeCli) {
        $cliMb = [Math]::Round((Get-Item (Join-Path $stageDir "frcm.exe")).Length / 1MB, 2)
        Write-Host "  CLI companion   : dist\$bundleName\frcm.exe ($cliMb MB)"
    }
    Write-Host "  Portable zip    : dist\$bundleName.zip ($zipMb MB)"
    Write-Host "  Checksums       : dist\SHA256SUMS.txt"
} finally {
    $env:CARGO_ENCODED_RUSTFLAGS = $oldRustFlags
    $env:PATH = $oldPath
    $env:LIB = $oldLib
    Pop-Location
}
