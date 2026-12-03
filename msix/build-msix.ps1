<#
.SYNOPSIS
  Bouwt een Microsoft Store-klare Windows x64 MSIX (GuideSlide-<version>-x64.msix)
  inclusief resources.pri (MakePri.exe) voor alle schaal- & taskbar-iconen.

.EXAMPLE
  # Voor Microsoft Partner Center upload (vul de 3 waarden uit Partner Center -> Product identity in):
  .\msix\build-msix.ps1 `
    -ExePath ".\target\release\guideslide.exe" `
    -IdentityName "12345YourName.GuideSlide" `
    -Publisher "CN=XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX" `
    -PublisherDisplayName "Jouw Naam"

.EXAMPLE
  # Lokaal testen op Windows 11 (maakt test-MSIX geschikt voor Add-AppxPackage -AllowUnsigned):
  .\msix\build-msix.ps1 -ExePath ".\target\release\guideslide.exe" -LocalUnsignedTest
#>
[CmdletBinding()]
param(
  [string]$ExePath = "",
  [string]$Version = "",
  [string]$IdentityName = "",
  [string]$Publisher = "",
  [string]$PublisherDisplayName = "",
  [string]$OutDir = "",
  [switch]$LocalUnsignedTest
)

$ErrorActionPreference = "Stop"

$scriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$rootDir = Split-Path -Parent $scriptDir

if ([string]::IsNullOrWhiteSpace($Version)) {
  $cargoToml = Get-Content (Join-Path $rootDir "Cargo.toml") -Raw
  if ($cargoToml -match '(?m)^version\s*=\s*"([^"]+)"') {
    $Version = $Matches[1].Trim()
  } else {
    throw "Kon version niet lezen uit Cargo.toml"
  }
}

# Normalize to 3-part SemVer (AppxManifest adds .0 for 4-part Windows version!)
$verClean = ($Version -replace '^v', '' -split '[-+]')[0]
if ($verClean -notmatch '^\d+\.\d+\.\d+$') {
  throw "Ongeldige versie voor MSIX: '$Version' (verwacht X.Y.Z)"
}

if ([string]::IsNullOrWhiteSpace($ExePath)) {
  $candidates = @(
    (Join-Path $rootDir "target\x86_64-pc-windows-msvc\release\guideslide.exe"),
    (Join-Path $rootDir "target\release\guideslide.exe"),
    (Join-Path $rootDir "Guideslide.exe")
  )
  $ExePath = $candidates | Where-Object { Test-Path $_ } | Select-Object -First 1
}
if ([string]::IsNullOrWhiteSpace($ExePath) -or -not (Test-Path $ExePath)) {
  throw "Guideslide.exe niet gevonden! Bouw eerst met 'cargo build --release' of geef -ExePath op."
}
$ExePath = (Resolve-Path $ExePath).Path

# Partner Center Identity defaults (override via parameters or GitHub Actions variables)
if ([string]::IsNullOrWhiteSpace($IdentityName)) {
  $IdentityName = if ($env:MSIX_IDENTITY_NAME) { $env:MSIX_IDENTITY_NAME.Trim() } else { "Chendo.GuideSlide" }
}
if ([string]::IsNullOrWhiteSpace($PublisherDisplayName)) {
  $PublisherDisplayName = if ($env:MSIX_PUBLISHER_DISPLAY_NAME) { $env:MSIX_PUBLISHER_DISPLAY_NAME.Trim() } else { "Chendo" }
}
if ([string]::IsNullOrWhiteSpace($Publisher)) {
  if ($LocalUnsignedTest) {
    $Publisher = "CN=GuideSlideDev, OID.2.25.311729368913984317654407730594956997722=1"
  } elseif ($env:MSIX_PUBLISHER) {
    $Publisher = $env:MSIX_PUBLISHER.Trim()
  } else {
    $Publisher = "CN=A187F105-EF38-4E05-9814-D727FA260142"
  }
}

if ([string]::IsNullOrWhiteSpace($OutDir)) {
  $OutDir = Join-Path $rootDir "target\msix"
}
New-Item -ItemType Directory -Path $OutDir -Force | Out-Null

# Locate Windows 10/11 SDK MakeAppx.exe and MakePri.exe
$sdkBins = @(
  "${env:ProgramFiles(x86)}\Windows Kits\10\bin",
  "${env:ProgramFiles}\Windows Kits\10\bin"
) | Where-Object { Test-Path $_ }

function Find-SdkTool([string]$toolName) {
  foreach ($base in $sdkBins) {
    $found = Get-ChildItem $base -Recurse -Filter $toolName -ErrorAction SilentlyContinue |
      Where-Object { $_.FullName -match "\\x64\\" } |
      Sort-Object FullName -Descending |
      Select-Object -First 1
    if ($found) { return $found.FullName }
  }
  $cmd = Get-Command $toolName -ErrorAction SilentlyContinue
  if ($cmd) { return $cmd.Source }
  return $null
}

$makeAppx = Find-SdkTool "makeappx.exe"
$makePri = Find-SdkTool "makepri.exe"
if (-not $makeAppx) {
  throw "Windows SDK 'makeappx.exe' niet gevonden! Installeer Windows 10/11 SDK."
}

Write-Host "==> Building GuideSlide v$verClean MSIX package..."
Write-Host "    Identity:  $IdentityName"
Write-Host "    Publisher: $Publisher"
Write-Host "    Display:   $PublisherDisplayName"
Write-Host "    MakeAppx:  $makeAppx"

$stageDir = Join-Path $OutDir "staging-$verClean"
if (Test-Path $stageDir) { Remove-Item $stageDir -Recurse -Force }
New-Item -ItemType Directory -Path $stageDir -Force | Out-Null
New-Item -ItemType Directory -Path (Join-Path $stageDir "Assets") -Force | Out-Null

# 1. Copy standalone Guideslide.exe
Copy-Item $ExePath -Destination (Join-Path $stageDir "Guideslide.exe")

# 2. Copy all Microsoft Store visual assets
$assetsSrc = Join-Path $scriptDir "Assets"
Get-ChildItem $assetsSrc -Filter "*.png" | Where-Object { $_.Name -ne "StoreListingIcon-300x300.png" } | ForEach-Object {
  Copy-Item $_.FullName -Destination (Join-Path $stageDir "Assets\$($_.Name)")
}

# 3. Render AppxManifest.xml with XML-safe escaping
function Escape-Xml([string]$s) {
  return [System.Security.SecurityElement]::Escape($s)
}

$manifestTemplate = Get-Content (Join-Path $scriptDir "AppxManifest.xml") -Raw -Encoding UTF8
$manifestRendered = $manifestTemplate.
  Replace('__IDENTITY_NAME__', (Escape-Xml $IdentityName)).
  Replace('__PUBLISHER__', (Escape-Xml $Publisher)).
  Replace('__PUBLISHER_DISPLAY_NAME__', (Escape-Xml $PublisherDisplayName)).
  Replace('__VERSION__', $verClean)

$manifestDest = Join-Path $stageDir "AppxManifest.xml"
[System.IO.File]::WriteAllText($manifestDest, $manifestRendered, [System.Text.UTF8Encoding]::new($false))

if (-not $makePri) {
  throw "Windows SDK 'makepri.exe' niet gevonden! Installeer Windows 10/11 SDK."
}
if ($makePri) {
  Write-Host "==> Generating unified resources.pri via MakePri.exe..."
  $priCfg = Join-Path $OutDir "priconfig.xml"
  $priOut = Join-Path $OutDir "resources.pri"
  if (Test-Path $priCfg) { Remove-Item $priCfg -Force }
  if (Test-Path $priOut) { Remove-Item $priOut -Force }
  & $makePri createconfig /cf $priCfg /dq lang-nl-NL_scale-100 /o /pv 10.0.0 | Out-Host
  if ($LASTEXITCODE -ne 0) { throw "MakePri createconfig failed with exit code $LASTEXITCODE" }

  # Strip <packaging> autoResourcePackage entries so ALL scale-200/400 & targetsize variants
  # stay inside ONE single resources.pri (required for single-file .msix Store uploads).
  [xml]$priXml = Get-Content $priCfg -Raw -Encoding UTF8
  $pkgNodes = $priXml.SelectNodes("//packaging")
  foreach ($n in $pkgNodes) {
    $null = $n.ParentNode.RemoveChild($n)
  }
  $priXml.Save($priCfg)

  & $makePri new /pr $stageDir /cf $priCfg /mn $manifestDest /of $priOut /o | Out-Host
  if ($LASTEXITCODE -ne 0) { throw "MakePri new failed with exit code $LASTEXITCODE" }
  Move-Item $priOut (Join-Path $stageDir "resources.pri") -Force
  Remove-Item $priCfg -Force -ErrorAction SilentlyContinue
} else {
  Write-Warning "MakePri.exe niet gevonden — resources.pri overgeslagen."
}

# 5. Pack MSIX with MakeAppx.exe
$msixName = if ($LocalUnsignedTest) { "GuideSlide-$verClean-x64-LocalTest.msix" } else { "GuideSlide-$verClean-x64.msix" }
$msixOut = Join-Path $OutDir $msixName
if (Test-Path $msixOut) { Remove-Item $msixOut -Force }

& $makeAppx pack /d $stageDir /p $msixOut /o /v
if ($LASTEXITCODE -ne 0) {
  throw "MakeAppx pack mislukt met exit code $LASTEXITCODE"
}

if (-not (Test-Path $msixOut)) {
  throw "MSIX bestand niet aangemaakt: $msixOut"
}

# 6. Verify MSIX archive contains required Store entries
Add-Type -AssemblyName System.IO.Compression.FileSystem
$zip = [System.IO.Compression.ZipFile]::OpenRead($msixOut)
try {
  $entries = $zip.Entries | ForEach-Object { $_.FullName }
  foreach ($req in @("AppxManifest.xml", "Guideslide.exe", "resources.pri", "Assets/StoreLogo.png", "Assets/SmallTile.png", "Assets/Square44x44Logo.png", "Assets/Square44x44Logo.altform-lightunplated_targetsize-48.png", "Assets/Square150x150Logo.png", "Assets/Wide310x150Logo.png")) {
    if ($entries -notcontains $req) {
      throw "MSIX verificatie mislukt — vereist bestand ontbreekt: $req"
    }
  }
  $splitPri = $entries | Where-Object { $_ -match '^resources\..+\.pri$' }
  if ($splitPri) {
    throw "MSIX verificatie mislukt — onverwachte split PRI-bestanden gevonden: $($splitPri -join ', ')"
  }
  Write-Host "==> MSIX verified ($($entries.Count) entries, $((Get-Item $msixOut).Length) bytes): $msixOut"
} finally {
  $zip.Dispose()
}

Remove-Item $stageDir -Recurse -Force -ErrorAction SilentlyContinue
