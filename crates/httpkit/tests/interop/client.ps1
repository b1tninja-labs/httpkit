# .NET Framework's HttpWebRequest under Windows PowerShell 5.1 against httpkit's server. It is the
# one peer here that pipelines. Usage: powershell -File client.ps1 http://127.0.0.1:PORT
param([string]$Base)
$ErrorActionPreference = 'Stop'

[System.Net.ServicePointManager]::DefaultConnectionLimit = 1
[System.Net.ServicePointManager]::Expect100Continue = $false

function Check($condition, $what) {
    if (-not $condition) { throw "check failed: $what" }
}

function New-Call($method, $path) {
    $request = [System.Net.HttpWebRequest]::Create("$Base$path")
    $request.Method = $method
    $request.Proxy = $null
    $request.Timeout = 30000
    $request.ReadWriteTimeout = 30000
    $request
}

function Read-Answer($response) {
    $content = New-Object System.IO.MemoryStream
    $response.GetResponseStream().CopyTo($content)
    $response.Close()
    @{ Status = [int]$response.StatusCode; Fields = $response.Headers; Body = $content.ToArray() }
}

function Send-Call($request, [byte[]]$content) {
    if ($null -ne $content) {
        if (-not $request.SendChunked) { $request.ContentLength = $content.Length }
        $stream = $request.GetRequestStream()
        $stream.Write($content, 0, $content.Length)
        $stream.Close()
    }
    try { $response = $request.GetResponse() }
    catch [System.Net.WebException] {
        $response = $_.Exception.Response
        if ($null -eq $response) { throw }
    }
    Read-Answer $response
}

function Get-Text($answer) { [System.Text.Encoding]::ASCII.GetString($answer.Body) }

function New-Pattern($length) {
    $out = New-Object byte[] $length
    for ($i = 0; $i -lt 251; $i++) { $out[$i] = $i }
    for ($at = 251; $at -lt $length; $at *= 2) {
        [System.Array]::Copy($out, 0, $out, $at, [Math]::Min($at, $length - $at))
    }
    , $out
}

function Test-Same([byte[]]$a, [byte[]]$b) {
    [System.Linq.Enumerable]::SequenceEqual($a, $b)
}
Add-Type -AssemblyName System.Core

$answer = Send-Call (New-Call GET /hello)
Check ((Get-Text $answer) -eq 'hello') 'hello'
$first = $answer.Fields['X-Conn']
'ok hello'
$answer = Send-Call (New-Call HEAD /hello)
Check ($answer.Fields['Content-Length'] -eq '5' -and $answer.Body.Length -eq 0) 'HEAD'
'ok head'
$answer = Send-Call (New-Call GET /hello)
Check ($answer.Fields['X-Conn'] -eq $first) 'reuse'
'ok reuse'
$answer = Send-Call (New-Call GET /chunked)
$parts = -join (0..9 | ForEach-Object { "part$_;" })
Check ((Get-Text $answer) -eq $parts) 'chunked'
'ok chunked'
$answer = Send-Call (New-Call GET /big)
Check (Test-Same $answer.Body (New-Pattern (8MB))) 'big'
'ok big'
$upload = New-Pattern (4MB)
$answer = Send-Call (New-Call POST /echo) $upload
Check (Test-Same $answer.Body $upload) 'upload'
'ok upload'
$request = New-Call POST /echo
$request.SendChunked = $true
$answer = Send-Call $request $upload
Check ($answer.Fields['X-Chunked'] -eq '1' -and (Test-Same $answer.Body $upload)) 'chunked upload'
'ok chunked-upload'
$request = New-Call POST /echo
$request.ServicePoint.Expect100Continue = $true
$answer = Send-Call $request $upload
Check ($answer.Fields['X-Expect'] -eq '1' -and (Test-Same $answer.Body $upload)) 'expect'
$request.ServicePoint.Expect100Continue = $false
'ok expect'

# Six requests outstanding on the one connection at once. The server's X-Read says which read of
# the socket brought each head, so fewer values than requests means they did not wait in turn.
$calls = 1..6 | ForEach-Object {
    $request = New-Call GET /pause
    $request.Pipelined = $true
    , @($request, $request.BeginGetResponse($null, $null))
}
$reads = @{}
foreach ($call in $calls) {
    Check ($call[1].AsyncWaitHandle.WaitOne(30000)) 'pipelined answer'
    $answer = Read-Answer $call[0].EndGetResponse($call[1])
    Check ((Get-Text $answer) -eq 'hello' -and $answer.Fields['X-Conn'] -eq $first) 'pipelined'
    $reads[$answer.Fields['X-Read']] = $true
}
Check ($reads.Count -lt 6) "nothing was pipelined: $($reads.Count) reads"
'ok pipeline'

foreach ($move in @(@('GET', '/r302', 'hello'), @('POST', '/r302', 'hello'),
        @('POST', '/r303', 'hello'), @('GET', '/r307', ''))) {
    $content = $null
    if ($move[0] -eq 'POST') { $content = [System.Text.Encoding]::ASCII.GetBytes('gone') }
    $answer = Send-Call (New-Call $move[0] $move[1]) $content
    Check ($answer.Status -eq 200 -and (Get-Text $answer) -eq $move[2]) $move[1]
}
'ok redirects'
$request = New-Call POST /deny
$request.ServicePoint.Expect100Continue = $true
$request.ContentLength = 1000
try {
    $stream = $request.GetRequestStream()
    $stream.Write((New-Object byte[] 1000), 0, 1000)
    $stream.Close()
    $null = $request.GetResponse()
    $status = 200
}
catch {
    $status = [int]$_.Exception.InnerException.Response.StatusCode
}
Check ($status -eq 403) "deny $status"
'ok refuse-deny'
