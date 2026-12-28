// .NET's HttpClient against `httpkit serve`. A file-based app with no packages:
//
//   dotnet run peer.cs -- BASE FIXTURE_DIR
#:property PublishAot=false
#:property NuGetAudit=false

using System.Net;
using System.Net.Http.Headers;
using System.Text;

const string Inside = "inside-content-0123456789";
const string Allow = "GET, HEAD, OPTIONS";
var root = args[0];
var fixture = args[1];
var modified = new DateTimeOffset(2020, 1, 2, 3, 4, 5, TimeSpan.Zero);
var earlier = new DateTimeOffset(2020, 1, 1, 0, 0, 0, TimeSpan.Zero);

using var handler = new SocketsHttpHandler { UseProxy = false, MaxConnectionsPerServer = 1 };
using var client = new HttpClient(handler) { Timeout = TimeSpan.FromSeconds(60) };

static void Check(bool condition, string what)
{
    if (!condition) throw new Exception("check failed: " + what);
}

static void Ok(string name) => Console.WriteLine("ok " + name);

async Task<(HttpResponseMessage Response, string Text)> Send(HttpRequestMessage request)
{
    var response = await client.SendAsync(request);
    var text = Encoding.Latin1.GetString(await response.Content.ReadAsByteArrayAsync());
    Check(!text.Contains("OUTSIDE-THE-ROOT"), "the marker came back for " + request.RequestUri);
    return (response, text);
}

HttpRequestMessage Request(string path, HttpMethod? method = null) => new(method ?? HttpMethod.Get, root + path);

async Task<(HttpResponseMessage Response, string Text)> Get(string path, Action<HttpRequestHeaders>? set = null)
{
    var request = Request(path);
    set?.Invoke(request.Headers);
    return await Send(request);
}

var (response, text) = await Get("/inside.txt");
Check((int)response.StatusCode == 200 && text == Inside, "get");
Check(response.Content.Headers.ContentLength == 25, "length");
Check(response.Content.Headers.LastModified == modified, "last-modified");
Check(response.Headers.AcceptRanges.Contains("bytes"), "accept-ranges");
var etag = response.Headers.ETag!;
Check(etag.IsWeak, "a weak tag");
Ok("get");
(response, text) = await Send(Request("/inside.txt", HttpMethod.Head));
Check((int)response.StatusCode == 200 && text == "" && response.Content.Headers.ContentLength == 25, "HEAD");
Ok("head");
(response, text) = await Get("/sub/nested.txt");
Check(text == "nested", "nested");
Ok("nested");
foreach (var path in new[] { "/nosuch", "/", "/sub", "/sub/" })
{
    (response, _) = await Get(path);
    Check((int)response.StatusCode == 404, path);
}
Ok("not-found");
foreach (var (path, expected) in new[] { ("/a b.txt", "spaced"), ("/empty", ""), ("/inside.txt?q=../..", Inside) })
{
    (response, text) = await Get(path);
    Check((int)response.StatusCode == 200 && text == expected, path);
}
Ok("names");

foreach (var (name, range, expected, contentRange) in new[] {
    ("range", new RangeHeaderValue(7, 13), "content", "bytes 7-13/25"),
    ("suffix", new RangeHeaderValue(null, 5), "56789", "bytes 20-24/25"),
    ("open-range", new RangeHeaderValue(20, null), "56789", "bytes 20-24/25") })
{
    (response, text) = await Get("/inside.txt", h => h.Range = range);
    Check((int)response.StatusCode == 206 && text == expected, name);
    Check(response.Content.Headers.ContentRange!.ToString() == contentRange, name);
    Ok(name);
}
var two = new RangeHeaderValue();
two.Ranges.Add(new RangeItemHeaderValue(0, 1));
two.Ranges.Add(new RangeItemHeaderValue(3, 4));
(response, text) = await Get("/inside.txt", h => h.Range = two);
Check((int)response.StatusCode == 200 && text == Inside, "multi-range");
Ok("multi-range");
var big = Enumerable.Range(0, 1024 * 1024).Select(i => (byte)(i % 251)).ToArray();
var (_, first) = await Get("/big.bin", h => h.Range = new RangeHeaderValue(0, 99999));
var (rest, more) = await Get("/big.bin", h => h.Range = new RangeHeaderValue(first.Length, null));
Check((int)rest.StatusCode == 206 && Encoding.Latin1.GetBytes(first + more).SequenceEqual(big), "resume");
Ok("resume");
foreach (var range in new[] { new RangeHeaderValue(25, null), new RangeHeaderValue(1000, 2000) })
{
    (response, _) = await Get("/inside.txt", h => h.Range = range);
    Check((int)response.StatusCode == 416 && response.Content.Headers.ContentRange!.ToString() == "bytes */25", "416");
}
Ok("unsatisfiable");

foreach (var method in new[] { HttpMethod.Get, HttpMethod.Head })
{
    var request = Request("/inside.txt", method);
    request.Headers.IfNoneMatch.Add(etag);
    (response, text) = await Send(request);
    Check(response.StatusCode == HttpStatusCode.NotModified && text == "", "304");
}
(response, _) = await Get("/inside.txt", h => h.IfNoneMatch.Add(new EntityTagHeaderValue("\"other\"")));
Check((int)response.StatusCode == 200, "other tag");
Ok("if-none-match");
(response, _) = await Get("/inside.txt", h => h.IfModifiedSince = modified);
Check((int)response.StatusCode == 304, "not modified");
(response, _) = await Get("/inside.txt", h => h.IfModifiedSince = earlier);
Check((int)response.StatusCode == 200, "modified");
Ok("if-modified-since");
// The validators are weak, so `If-Range` never holds (RFC 9110 section 13.1.5). The typed header
// takes a date; the weak tag is added as text.
foreach (var set in new Action<HttpRequestHeaders>[] {
    h => h.IfRange = new RangeConditionHeaderValue(modified),
    h => h.TryAddWithoutValidation("If-Range", etag.ToString()) })
{
    (response, text) = await Get("/inside.txt", h => { h.Range = new RangeHeaderValue(7, null); set(h); });
    Check((int)response.StatusCode == 200 && text == Inside, "If-Range");
}
Ok("if-range");
(response, _) = await Get("/inside.txt", h => h.IfMatch.Add(etag));
Check((int)response.StatusCode == 412, "If-Match");
(response, _) = await Get("/inside.txt", h => h.IfUnmodifiedSince = earlier);
Check((int)response.StatusCode == 412, "If-Unmodified-Since");
Ok("preconditions");

foreach (var path in new[] { "/inside.txt", "/nosuch" })
{
    (response, text) = await Send(Request(path, HttpMethod.Options));
    Check((int)response.StatusCode == 200 && string.Join(", ", response.Content.Headers.Allow) == Allow, "OPTIONS");
}
Ok("options");
foreach (var method in new[] { "POST", "PUT", "DELETE", "PATCH", "PROPFIND" })
{
    (response, _) = await Send(Request("/inside.txt", new HttpMethod(method)));
    Check((int)response.StatusCode == (method == "PROPFIND" ? 501 : 405), method);
}
var post = Request("/inside.txt", HttpMethod.Post);
post.Content = new StringContent(new string('x', 100));
(response, _) = await Send(post);
Check((int)response.StatusCode == 405, "POST with content");
Ok("methods");

// As written, and as `Uri` rewrites them.
var raw = new UriCreationOptions { DangerousDisablePathAndQueryCanonicalization = true };
foreach (var line in File.ReadAllLines(Path.Combine(fixture, "hostile.txt")))
{
    var parts = line.Split(' ', 2);
    (response, _) = await Send(new HttpRequestMessage(HttpMethod.Get, new Uri(root + parts[1], in raw)));
    Check((int)response.StatusCode == int.Parse(parts[0]), parts[1] + " " + (int)response.StatusCode);
    (response, text) = await Get(parts[1]);
    Check((int)response.StatusCode is 400 or 404 || text == Inside, "normalised " + parts[1]);
}
Ok("hostile");
(_, text) = await Get("/inside.txt");
Check(text == Inside, "still serving");
Ok("still-serving");
