# The Background Intelligent Transfer Service, which asks with HEAD and Range requests of its own,
# against `httpkit serve`. Usage: bits.ps1 BASE FIXTURE_DIR
param([string]$Base, [string]$Fixture)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
Import-Module BitsTransfer
$into = Join-Path $Fixture 'bits'
New-Item -ItemType Directory -Path $into | Out-Null

function Assert-True($Condition, $What) { if (-not $Condition) { throw "check failed: $What" } }
function Write-Ok($Name) { [Console]::Out.WriteLine("ok $Name") }
function Save-Url($Path, $Name) {
    $file = Join-Path $into $Name
    Start-BitsTransfer -Source ($Base + $Path) -Destination $file -DisplayName 'httpkit-interop'
    $file
}
function Test-SameFile($File, $Name) {
    $served = Join-Path (Join-Path $Fixture 'root') $Name
    (Get-FileHash -LiteralPath $File).Hash -eq (Get-FileHash -LiteralPath $served).Hash
}

Assert-True (Test-SameFile (Save-Url '/big.bin' 'big') 'big.bin') 'download'
Write-Ok 'download'
Assert-True ((Get-Item -LiteralPath (Save-Url '/empty' 'empty')).Length -eq 0) 'empty'
Write-Ok 'empty'
Assert-True (Test-SameFile (Save-Url '/a%20b.txt' 'spaced') 'a b.txt') 'spaced'
Write-Ok 'spaced'
foreach ($path in '/nosuch', '/out/marker.txt') {
    $refused = $false
    try { Save-Url $path 'refused' | Out-Null } catch { $refused = $true }
    Assert-True ($refused -and -not (Test-Path -LiteralPath (Join-Path $into 'refused'))) $path
}
Write-Ok 'refused'
