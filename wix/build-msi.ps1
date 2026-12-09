[CmdletBinding()]
param(
    [switch]$Build,
    [ValidateSet("x64", "arm64", "x86")]
    [string]$Arch = "x64",
    [string]$TargetBinDir = "target\release",
    [string]$Notes = "",
    [switch]$Publish,
    [string]$Tag = "",
    [string]$ReleaseTitle = "",
    [string]$Repo = "",
    [switch]$Draft,
    [switch]$Prerelease,
    [switch]$Clobber
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

foreach ($toolDir in @(
    (Join-Path $env:USERPROFILE ".cargo\bin"),
    (Join-Path $env:USERPROFILE ".dotnet\tools")
)) {
    if ((Test-Path $toolDir) -and -not ($env:PATH -split ";" | Where-Object { $_ -ieq $toolDir })) {
        $env:PATH = "$toolDir;$env:PATH"
    }
}

$repoRoot = Split-Path -Parent $PSScriptRoot
Push-Location $repoRoot
try {
    if ($Build) {
        cargo build --release
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build --release failed with exit code $LASTEXITCODE"
        }
    }

    $exePath = Join-Path $TargetBinDir "mymd.exe"
    if (-not (Test-Path $exePath)) {
        throw "Release binary not found at '$exePath'. Run 'cargo build --release' first or pass -Build."
    }

    $cargoToml = Get-Content -Path "Cargo.toml" -Raw
    if ($cargoToml -notmatch '(?m)^version\s*=\s*"([^"]+)"') {
        throw "Could not parse package version from Cargo.toml."
    }
    $version = $Matches[1]

    $outDir = "target\wix"
    New-Item -ItemType Directory -Force -Path $outDir | Out-Null

    $archLabel = switch ($Arch) {
        "x64"   { "x86_64" }
        "arm64" { "aarch64" }
        "x86"   { "x86" }
    }
    $msiPath = Join-Path $outDir "mymd-$version-$archLabel.msi"

    $wixArgs = @(
        "build",
        "wix\main.wxs",
        "-arch", $Arch,
        "-ext", "WixToolset.UI.wixext",
        "-d", "Version=$version",
        "-d", "CargoTargetBinDir=$TargetBinDir",
        "-pdbtype", "none",
        "-o", $msiPath
    )

    if ($Arch -eq "x64") {
        # Plain rustc ignores .cargo/config.toml, so this stays baseline x86-64.
        $cpuCheckDll = Join-Path $outDir "cpu_check.dll"
        & rustc "wix\cpu_check.rs" --edition 2024 --crate-type cdylib --target x86_64-pc-windows-msvc `
            -C panic=abort -C opt-level=z -C strip=symbols `
            -C link-arg=/NOENTRY -C link-arg=/NODEFAULTLIB -o $cpuCheckDll
        if ($LASTEXITCODE -ne 0) {
            throw "Building cpu_check.dll failed with exit code $LASTEXITCODE"
        }
        $wixArgs += @("-d", "CpuCheckDll=$cpuCheckDll")
    }

    Write-Host "Building MSI: $msiPath"
    & wix @wixArgs
    if ($LASTEXITCODE -ne 0) {
        throw "wix build failed with exit code $LASTEXITCODE"
    }

    Write-Host "Validating MSI..."
    & wix msi validate $msiPath
    if ($LASTEXITCODE -ne 0) {
        throw "wix msi validate failed with exit code $LASTEXITCODE"
    }

    $msi = Get-Item $msiPath
    $hash = (Get-FileHash -Path $msi.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
    $metaPath = "$msiPath.json"
    $meta = [ordered]@{
        version    = $version
        arch       = $archLabel
        file_name  = $msi.Name
        size_bytes = $msi.Length
        sha256     = $hash
        notes      = $Notes
    }
    $metaJson = ($meta | ConvertTo-Json -Depth 4) + "`n"
    $metaFullPath = Join-Path $repoRoot $metaPath
    [System.IO.File]::WriteAllText($metaFullPath, $metaJson, [System.Text.UTF8Encoding]::new($false))

    Write-Host "Built: $($msi.FullName) ($([math]::Round($msi.Length / 1MB, 2)) MB)"
    Write-Host "Meta:  $((Get-Item $metaPath).FullName)"
    Write-Host "SHA256: $hash"

    if ($Publish) {
        if (-not (Get-Command gh -ErrorAction SilentlyContinue)) {
            throw "GitHub CLI ('gh') not found in PATH. Install it from https://cli.github.com/ and run 'gh auth login'."
        }

        $releaseTag = if ([string]::IsNullOrWhiteSpace($Tag)) { "v$version" } else { $Tag.Trim() }
        $title = if ([string]::IsNullOrWhiteSpace($ReleaseTitle)) { "MyMD v$version" } else { $ReleaseTitle.Trim() }
        $repoArgs = if ([string]::IsNullOrWhiteSpace($Repo)) { @() } else { @("--repo", $Repo.Trim()) }

        $prevEap = $ErrorActionPreference
        $ErrorActionPreference = "Continue"
        & gh release view $releaseTag @repoArgs 2>&1 | Out-Null
        $releaseExists = ($LASTEXITCODE -eq 0)
        $ErrorActionPreference = $prevEap

        if ($releaseExists) {
            if (-not $Clobber) {
                throw "GitHub release '$releaseTag' already exists. Pass -Clobber to upload/replace assets on the existing release."
            }

            Write-Host "Uploading MSI assets to existing GitHub release '$releaseTag'..."
            & gh release upload $releaseTag $msi.FullName $metaFullPath --clobber @repoArgs
            if ($LASTEXITCODE -ne 0) {
                throw "gh release upload failed with exit code $LASTEXITCODE"
            }

            $editArgs = @("release", "edit", $releaseTag)
            $needsEdit = $false
            if (-not [string]::IsNullOrWhiteSpace($ReleaseTitle)) {
                $editArgs += @("--title", $title)
                $needsEdit = $true
            }
            if (-not [string]::IsNullOrWhiteSpace($Notes)) {
                $editArgs += @("--notes", $Notes)
                $needsEdit = $true
            }
            if ($needsEdit) {
                $editArgs += $repoArgs
                & gh @editArgs
                if ($LASTEXITCODE -ne 0) {
                    throw "gh release edit failed with exit code $LASTEXITCODE"
                }
            }
        }
        else {
            Write-Host "Creating GitHub release '$releaseTag' ($title)..."
            $createArgs = @(
                "release", "create", $releaseTag,
                $msi.FullName, $metaFullPath,
                "--title", $title
            )
            if (-not [string]::IsNullOrWhiteSpace($Notes)) {
                $createArgs += @("--notes", $Notes)
            }
            else {
                $createArgs += "--generate-notes"
            }
            if ($Draft) {
                $createArgs += "--draft"
            }
            if ($Prerelease) {
                $createArgs += "--prerelease"
            }
            $createArgs += $repoArgs

            & gh @createArgs
            if ($LASTEXITCODE -ne 0) {
                throw "gh release create failed with exit code $LASTEXITCODE"
            }
        }

        Write-Host "Published to GitHub release '$releaseTag'."
    }
}
finally {
    Pop-Location
}
