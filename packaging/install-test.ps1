# Install the MSI built in dist\, check the installed copy, and uninstall
# it again, even when a check fails. Leaves install.log and uninstall.log
# in dist\. Run from the repository root: pwsh packaging\install-test.ps1
# -Same names a folder with the same version built again (a new product
# code), installed over the first; -Next a folder with a newer MSI,
# installed over that while diving-app runs. The last one is uninstalled.
param([string]$Dist = "dist", [string]$Same = "", [string]$Next = "")

$ErrorActionPreference = "Stop"
$msi = (Get-ChildItem (Join-Path $Dist "*.msi") | Select-Object -First 1).FullName
if (-not $msi) { throw "no MSI in $Dist" }
$dir = Join-Path $env:LOCALAPPDATA "Programs\Diving"
$exe = Join-Path $dir "diving.exe"
$shortcut = Join-Path $env:APPDATA "Microsoft\Windows\Start Menu\Programs\Diving.lnk"
$run = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run"

function Msiexec([string[]]$arguments) {
    $p = Start-Process msiexec.exe -ArgumentList $arguments -Wait -PassThru
    return $p.ExitCode
}
function UserPath { [Environment]::GetEnvironmentVariable("Path", "User") }
function Check([bool]$ok, [string]$what) {
    if (-not $ok) { throw "check failed: $what" }
    "ok: $what"
}

if (Test-Path $dir) { throw "$dir exists before the install: the runner is not clean" }
$failure = $null
try {
    $code = Msiexec @("/i", "`"$msi`"", "/qn", "/l*v", "`"$Dist\install.log`"")
    Check ($code -eq 0) "msiexec /i exits 0 (got $code)"
    foreach ($f in "diving.exe", "diving-app.exe", "README.md", "LICENSE", "THIRD_PARTY_NOTICES.md") {
        Check (Test-Path (Join-Path $dir $f)) "$f is installed"
    }
    Check ((UserPath) -split ";" -contains $dir.TrimEnd("\") -or (UserPath) -split ";" -contains "$dir\") "the install folder is on the user's PATH"
    $entry = (Get-ItemProperty $run -Name Diving -ErrorAction SilentlyContinue).Diving
    Check ($entry -like "*diving-app.exe*--at-login") "diving-app starts at sign-in ($entry)"
    Check (Test-Path $shortcut) "the Start menu shortcut exists"

    $version = & $exe --version
    Check ($LASTEXITCODE -eq 0 -and $version -like "diving *") "diving --version ($version)"
    # Version information and the manifest are one resource (build.rs).
    $cargoVersion = ($version -split " ")[1]
    foreach ($f in "diving.exe", "diving-app.exe") {
        $path = Join-Path $dir $f
        $info = (Get-Item $path).VersionInfo
        Check ($info.ProductVersion -eq $cargoVersion -and $info.FileVersion -eq $cargoVersion) "$f has version $cargoVersion (file $($info.FileVersion), product $($info.ProductVersion))"
        Check ($info.ProductName -eq "Diving") "$f names the product Diving (got $($info.ProductName))"
        $text = [Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes($path))
        Check ($text.Contains("Microsoft.Windows.Common-Controls") -and $text.Contains("permonitorv2") -and $text.Contains("asInvoker")) "$f carries its manifest"
    }
    & $exe doctor
    Check ($LASTEXITCODE -eq 0) "diving doctor passes from the installed copy"
    python packaging\mcp_smoke.py $exe
    Check ($LASTEXITCODE -eq 0) "an MCP session with the installed copy works"

    function Installed {
        $installer = New-Object -ComObject WindowsInstaller.Installer
        @($installer.RelatedProducts("{FC7DF11F-8469-4137-9366-B44EA61EE3DA}")) | ForEach-Object {
            $installer.ProductInfo($_, "VersionString")
        }
    }
    if ($Same) {
        $again = (Get-ChildItem (Join-Path $Same "*.msi") | Select-Object -First 1).FullName
        $code = Msiexec @("/i", "`"$again`"", "/qn", "/l*v", "`"$Dist\same.log`"")
        Check ($code -eq 0) "the same version built again installs over the first (got $code)"
        $v = @(Installed)
        Check ($v.Count -eq 1) "it replaced the first: one Diving is installed (found $($v -join ', '))"
        $msi = $again
    }
    if ($Next) {
        $newer = (Get-ChildItem (Join-Path $Next "*.msi") | Select-Object -First 1).FullName
        $nextVersion = [regex]::Match($newer, "diving-(.+)-x64\.msi$").Groups[1].Value
        $app = Start-Process (Join-Path $dir "diving-app.exe") -PassThru
        Start-Sleep -Seconds 3
        Check (-not $app.HasExited) "diving-app runs from the install folder"
        $code = Msiexec @("/i", "`"$newer`"", "/qn", "/l*v", "`"$Dist\upgrade.log`"")
        $app.Refresh()
        $state = if ($app.HasExited) { "exited (code $($app.ExitCode))" } else { "still running" }
        "::notice title=upgrade::msiexec exit code $code; diving-app $state"
        Check ($code -eq 0) "the upgrade over a running diving-app exits 0 (got $code)"
        $installer = New-Object -ComObject WindowsInstaller.Installer
        $products = @($installer.RelatedProducts("{FC7DF11F-8469-4137-9366-B44EA61EE3DA}"))
        foreach ($p in $products) {
            "installed: $p version $($installer.ProductInfo($p, 'VersionString'))"
        }
        if ($products.Count -ne 1) {
            # Why the earlier version stayed: what the upgrade found and did.
            Select-String -Path "$Dist\upgrade.log" -Pattern "FindRelatedProducts|RemoveExistingProducts|WIX_UPGRADE_DETECTED|Related product|ProductCode|MigrateFeatureStates|Doing action: Install|Note: 1: 2|Return value" |
                Select-Object -First 60 | ForEach-Object { $_.Line }
        }
        Check ($products.Count -eq 1) "one Diving is installed after the upgrade (found $($products.Count))"
        $v = $installer.ProductInfo($products[0], "VersionString")
        Check ($v -eq $nextVersion) "the installed version is $nextVersion (got $v)"
        $version = & $exe --version
        Check ($LASTEXITCODE -eq 0) "diving runs after the upgrade ($version)"
        $tail = [IO.File]::ReadAllBytes((Join-Path $dir "diving-app.exe")) | Select-Object -Last 40
        Check ([Text.Encoding]::ASCII.GetString($tail) -like "*diving-upgrade-test $nextVersion") "the running diving-app.exe was replaced by the new one"
        if (-not $app.HasExited) { Stop-Process -Id $app.Id -Force }
        $msi = $newer
    }
}
catch {
    $failure = $_
}
finally {
    $code = Msiexec @("/x", "`"$msi`"", "/qn", "/l*v", "`"$Dist\uninstall.log`"")
    "msiexec /x exit code: $code"
}
if ($failure) { throw $failure }

Check ($code -eq 0) "msiexec /x exits 0 (got $code)"
Check (-not (Test-Path $exe)) "the programs are gone"
Check (-not (Test-Path $dir)) "the install folder is gone"
Check (-not ((UserPath) -split ";" | Where-Object { $_ -like "*\Programs\Diving*" })) "the PATH entry is gone"
Check ($null -eq (Get-ItemProperty $run -Name Diving -ErrorAction SilentlyContinue)) "the sign-in entry is gone"
Check (-not (Test-Path $shortcut)) "the Start menu shortcut is gone"
