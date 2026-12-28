# Windows PowerShell 5.1 against `httpkit serve`: HttpWebRequest (.NET Framework) and
# Invoke-WebRequest. Usage: client.ps1 BASE FIXTURE_DIR
param([string]$Base, [string]$Fixture)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[System.Net.WebRequest]::DefaultWebProxy = $null

$Inside = 'inside-content-0123456789'
$Modified = [DateTime]::new(2020, 1, 2, 3, 4, 5, [DateTimeKind]::Utc)
$Earlier = [DateTime]::new(2020, 1, 1, 0, 0, 0, [DateTimeKind]::Utc)
$Allow = 'GET, HEAD, OPTIONS'
$Latin1 = [System.Text.Encoding]::GetEncoding(28591)

function Assert-True($Condition, $What) { if (-not $Condition) { throw "check failed: $What" } }
function Write-Ok($Name) { [Console]::Out.WriteLine("ok $Name") }

function Invoke-Case([string]$Path, [string]$Method = 'GET', [scriptblock]$Set, [string]$Content) {
    $request = [System.Net.HttpWebRequest]::Create($Base + $Path)
    $request.Method = $Method
    $request.Proxy = $null
    $request.Timeout = 60000
    $request.AllowAutoRedirect = $false
    if ($Set) { & $Set $request }
    try {
        if ($Content) {
            $request.ContentLength = $Content.Length
            $stream = $request.GetRequestStream()
            $bytes = $Latin1.GetBytes($Content)
            $stream.Write($bytes, 0, $bytes.Length)
            $stream.Close()
        }
        $response = $request.GetResponse()
    } catch [System.Net.WebException] {
        $response = $_.Exception.Response
        if (-not $response) { throw }
    }
    $buffer = New-Object System.IO.MemoryStream
    $response.GetResponseStream().CopyTo($buffer)
    $result = @{
        Status = [int]$response.StatusCode
        Fields = $response.Headers
        Bytes = $buffer.ToArray()
        Text = $Latin1.GetString($buffer.ToArray())
    }
    $response.Close()
    Assert-True (-not $result.Text.Contains('OUTSIDE-THE-ROOT')) "the marker came back for $Path"
    $result
}

$r = Invoke-Case '/inside.txt'
Assert-True ($r.Status -eq 200 -and $r.Text -ceq $Inside) 'get'
Assert-True ($r.Fields['Content-Length'] -eq '25' -and $r.Fields['Accept-Ranges'] -eq 'bytes') 'fields'
Assert-True ($r.Fields['Last-Modified'] -eq 'Thu, 02 Jan 2020 03:04:05 GMT') 'last-modified'
$etag = $r.Fields['ETag']
Assert-True $etag.StartsWith('W/"') $etag
Write-Ok 'get'
$r = Invoke-Case '/inside.txt' 'HEAD'
Assert-True ($r.Status -eq 200 -and $r.Text -eq '' -and $r.Fields['Content-Length'] -eq '25') 'HEAD'
Write-Ok 'head'
$r = Invoke-Case '/sub/nested.txt'
Assert-True ($r.Text -ceq 'nested') 'nested'
Write-Ok 'nested'
foreach ($path in '/nosuch', '/', '/sub', '/sub/') {
    Assert-True ((Invoke-Case $path).Status -eq 404) $path
}
Write-Ok 'not-found'
foreach ($row in @(('/a b.txt', 'spaced'), ('/empty', ''), ('/inside.txt?q=../..', $Inside))) {
    $r = Invoke-Case $row[0]
    Assert-True ($r.Status -eq 200 -and $r.Text -ceq $row[1]) $row[0]
}
Write-Ok 'names'

# AddRange is how a .NET Framework program sends Range: the header cannot be set directly.
foreach ($row in @(
        @{ Name = 'range'; Set = { param($q) $q.AddRange(7, 13) }; Text = 'content'; Range = 'bytes 7-13/25' },
        @{ Name = 'suffix'; Set = { param($q) $q.AddRange(-5) }; Text = '56789'; Range = 'bytes 20-24/25' },
        @{ Name = 'open-range'; Set = { param($q) $q.AddRange(20) }; Text = '56789'; Range = 'bytes 20-24/25' })) {
    $r = Invoke-Case '/inside.txt' -Set $row.Set
    Assert-True ($r.Status -eq 206 -and $r.Text -ceq $row.Text) $row.Name
    Assert-True ($r.Fields['Content-Range'] -eq $row.Range) $row.Name
    Write-Ok $row.Name
}
$r = Invoke-Case '/inside.txt' -Set { param($q) $q.AddRange(0, 1); $q.AddRange(3, 4) }
Assert-True ($r.Status -eq 200 -and $r.Text -ceq $Inside) 'multi-range'
Write-Ok 'multi-range'
$first = Invoke-Case '/big.bin' -Set { param($q) $q.AddRange(0, 99999) }
$rest = Invoke-Case '/big.bin' -Set { param($q) $q.AddRange($first.Bytes.Length) }
$whole = $first.Text + $rest.Text
Assert-True ($rest.Status -eq 206 -and $whole.Length -eq 1048576) 'resume'
foreach ($i in 0, 99999, 100000, 524288, 1048575) {
    Assert-True ([int]$whole[$i] -eq $i % 251) "resume at $i"
}
Write-Ok 'resume'
foreach ($set in { param($q) $q.AddRange(25) }, { param($q) $q.AddRange(1000, 2000) }) {
    $r = Invoke-Case '/inside.txt' -Set $set
    Assert-True ($r.Status -eq 416 -and $r.Fields['Content-Range'] -eq 'bytes */25') '416'
}
Write-Ok 'unsatisfiable'

foreach ($method in 'GET', 'HEAD') {
    $r = Invoke-Case '/inside.txt' $method { param($q) $q.Headers['If-None-Match'] = $etag }
    Assert-True ($r.Status -eq 304 -and $r.Text -eq '') "304 $method"
}
$r = Invoke-Case '/inside.txt' -Set { param($q) $q.Headers['If-None-Match'] = '"other"' }
Assert-True ($r.Status -eq 200) 'other tag'
Write-Ok 'if-none-match'
$r = Invoke-Case '/inside.txt' -Set { param($q) $q.IfModifiedSince = $Modified }
Assert-True ($r.Status -eq 304) 'not modified'
$r = Invoke-Case '/inside.txt' -Set { param($q) $q.IfModifiedSince = $Earlier }
Assert-True ($r.Status -eq 200) 'modified'
Write-Ok 'if-modified-since'
# The validators are weak, so `If-Range` never holds (RFC 9110 section 13.1.5).
foreach ($validator in $etag, 'Thu, 02 Jan 2020 03:04:05 GMT') {
    $r = Invoke-Case '/inside.txt' -Set { param($q) $q.AddRange(7); $q.Headers['If-Range'] = $validator }
    Assert-True ($r.Status -eq 200 -and $r.Text -ceq $Inside) "If-Range $validator"
}
Write-Ok 'if-range'
$r = Invoke-Case '/inside.txt' -Set { param($q) $q.Headers['If-Match'] = $etag }
Assert-True ($r.Status -eq 412) 'If-Match'
$r = Invoke-Case '/inside.txt' -Set { param($q) $q.Headers['If-Unmodified-Since'] = 'Wed, 01 Jan 2020 00:00:00 GMT' }
Assert-True ($r.Status -eq 412) 'If-Unmodified-Since'
Write-Ok 'preconditions'

foreach ($path in '/inside.txt', '/nosuch') {
    $r = Invoke-Case $path 'OPTIONS'
    Assert-True ($r.Status -eq 200 -and $r.Fields['Allow'] -eq $Allow) "OPTIONS $path"
}
Write-Ok 'options'
foreach ($method in 'POST', 'PUT', 'DELETE', 'PATCH', 'PROPFIND') {
    $status = if ($method -eq 'PROPFIND') { 501 } else { 405 }
    Assert-True ((Invoke-Case '/inside.txt' $method).Status -eq $status) $method
}
Assert-True ((Invoke-Case '/inside.txt' 'POST' -Content ('x' * 100)).Status -eq 405) 'POST with content'
Write-Ok 'methods'

# .NET Framework rewrites many of these before sending them (dot segments, backslashes, trailing
# dots), so what is checked is that nothing from outside comes back.
foreach ($line in Get-Content -LiteralPath (Join-Path $Fixture 'hostile.txt')) {
    $path = $line.Substring($line.IndexOf(' ') + 1)
    try { $r = Invoke-Case $path } catch [System.UriFormatException] { continue }
    Assert-True ($r.Status -eq 400 -or $r.Status -eq 404 -or $r.Text -ceq $Inside) "$path $($r.Status) $($r.Text)"
}
Write-Ok 'hostile'
$r = Invoke-WebRequest -UseBasicParsing -Uri "$Base/inside.txt"
Assert-True ($r.StatusCode -eq 200 -and $r.RawContentStream.Length -eq 25) 'Invoke-WebRequest'
Write-Ok 'still-serving'
