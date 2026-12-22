# Build Diving's release programs, the MSI and the portable ZIP into dist\.
# Needs the WiX Toolset 5 command-line tool:
#   dotnet tool install --global wix --version 5.0.2
# Run from the repository root: pwsh packaging\build.ps1
# -SetVersion builds the MSI with another version, or with "next" the next
# patch version (to test upgrades); -MsiOnly skips the ZIP. (PowerShell
# names ignore case: the parameter must not be called $Version.) -Changed
# packs programs that differ from the build by a few bytes appended
# after the program image (they run the same), so an upgrade test must
# replace them.
param([string]$Out = "dist", [string]$SetVersion = "", [switch]$MsiOnly, [switch]$Changed)

$ErrorActionPreference = "Stop"
function Invoke-Checked([string]$what, [scriptblock]$command) {
    & $command
    if ($LASTEXITCODE -ne 0) { throw "$what failed (exit code $LASTEXITCODE)" }
}

$meta = cargo metadata --format-version 1 --no-deps --locked | ConvertFrom-Json
$version = ($meta.packages | Where-Object name -eq "diving").version
if (-not $version) { throw "cannot read Diving's version from cargo metadata" }
if ($SetVersion -eq "next") {
    $parts = $version.Split("-")[0].Split(".")
    $version = "{0}.{1}.{2}" -f $parts[0], $parts[1], ([int]$parts[2] + 1)
} elseif ($SetVersion) {
    $version = $SetVersion
}

Invoke-Checked "cargo build" { cargo build --release --locked -p diving -p diving-app }
$bin = "target\release"
foreach ($f in "diving.exe", "diving-app.exe", "README.md", "LICENSE", "THIRD_PARTY_NOTICES.md") {
    $p = if ($f -like "*.exe") { Join-Path $bin $f } else { $f }
    if (-not (Test-Path $p)) { throw "missing $p" }
}

New-Item -ItemType Directory -Force $Out | Out-Null
if ($Changed) {
    $changedBin = Join-Path $Out "bin"
    New-Item -ItemType Directory -Force $changedBin | Out-Null
    foreach ($f in "diving.exe", "diving-app.exe") {
        $copy = Join-Path $changedBin $f
        Copy-Item (Join-Path $bin $f) $copy
        $stamp = [Text.Encoding]::ASCII.GetBytes("diving-upgrade-test $version")
        $s = [IO.File]::Open($copy, "Append")
        $s.Write($stamp, 0, $stamp.Length)
        $s.Close()
    }
    $bin = $changedBin
}
$name = "diving-$version-x64"
$msi = Join-Path $Out "$name.msi"
Invoke-Checked "wix build" {
    wix build packaging\diving.wxs -arch x64 -d "Version=$version" -d "BinDir=$bin" -o $msi
}

if ($MsiOnly) {
    Get-ChildItem $Out | ForEach-Object { "{0}  {1:N0} bytes" -f $_.Name, $_.Length }
    return
}

# The portable ZIP: the same files, run from anywhere.
$stage = Join-Path $Out $name
Remove-Item -Recurse -Force $stage -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force $stage | Out-Null
Copy-Item (Join-Path $bin "diving.exe"), (Join-Path $bin "diving-app.exe") $stage
Copy-Item README.md, LICENSE, THIRD_PARTY_NOTICES.md $stage
$zip = Join-Path $Out "$name.zip"
Remove-Item -Force $zip -ErrorAction SilentlyContinue
Compress-Archive -Path (Join-Path $stage "*") -DestinationPath $zip
Remove-Item -Recurse -Force $stage

Get-ChildItem $Out | ForEach-Object { "{0}  {1:N0} bytes" -f $_.Name, $_.Length }
"version=$version" | Out-File -Append -Encoding utf8 $env:GITHUB_OUTPUT -ErrorAction SilentlyContinue
