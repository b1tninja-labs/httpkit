// .NET: HttpClient against httpkit's server, and Kestrel and HttpListener for httpkit's client.
// A file-based app with no packages:
//
//   dotnet run peer.cs -- client http://127.0.0.1:PORT
//   dotnet run peer.cs -- kestrel|listener      (prints the port; ends when stdin does)
#:sdk Microsoft.NET.Sdk.Web
#:property PublishAot=false

using System.Net;
using System.Net.Sockets;
using System.Text;
using Microsoft.AspNetCore.Hosting.Server;
using Microsoft.AspNetCore.Hosting.Server.Features;

const int Big = 8 * 1024 * 1024;

static byte[] Pattern(int length)
{
    var output = new byte[length];
    for (var i = 0; i < length; i++) output[i] = (byte)(i % 251);
    return output;
}

static void Check(bool condition, string what)
{
    if (!condition) throw new Exception("check failed: " + what);
}

static (int Status, string To)? Redirection(string path) => path switch
{
    "/loop" => (302, "/loop"),
    "/r302" => (302, "/hello"),
    "/r303" => (303, "/hello"),
    "/r307" => (307, "/echo"),
    "/r308" => (308, "/echo"),
    _ => null,
};

if (args[0] == "client")
{
    await Client(args[1]);
    return 0;
}

_ = Task.Run(() =>
{
    while (Console.In.Read() >= 0) { }
    Environment.Exit(0);
});
if (args[0] == "kestrel") await Kestrel();
else await Listener();
return 0;

async Task Client(string root)
{
    using var handler = new SocketsHttpHandler
    {
        UseProxy = false,
        MaxConnectionsPerServer = 1,
        Expect100ContinueTimeout = TimeSpan.FromSeconds(30),
    };
    using var http = new HttpClient(handler) { Timeout = TimeSpan.FromSeconds(30) };
    var first = "";

    async Task<(HttpResponseMessage, byte[])> Send(
        string method, string path, HttpContent? content = null, Action<HttpRequestMessage>? set = null)
    {
        var request = new HttpRequestMessage(new HttpMethod(method), root + path) { Content = content };
        set?.Invoke(request);
        var response = await http.SendAsync(request);
        return (response, await response.Content.ReadAsByteArrayAsync());
    }
    static string Field(HttpResponseMessage response, string name) =>
        response.Headers.TryGetValues(name, out var values) ? string.Join(",", values) : "";
    async Task<(HttpResponseMessage, byte[])> Again(
        string method, string path, HttpContent? content = null, Action<HttpRequestMessage>? set = null)
    {
        var (response, body) = await Send(method, path, content, set);
        Check(Field(response, "X-Conn") == first, "a new connection for " + path);
        return (response, body);
    }
    static void Expect(HttpRequestMessage request) => request.Headers.ExpectContinue = true;

    var (response, body) = await Send("GET", "/hello");
    Check(Encoding.ASCII.GetString(body) == "hello", "hello");
    first = Field(response, "X-Conn");
    Console.WriteLine("ok hello");
    (response, body) = await Again("HEAD", "/hello");
    Check(response.Content.Headers.ContentLength == 5 && body.Length == 0, "HEAD");
    Console.WriteLine("ok head");
    (_, body) = await Again("GET", "/hello");
    Check(Encoding.ASCII.GetString(body) == "hello", "reuse");
    Console.WriteLine("ok reuse");
    (response, body) = await Again("GET", "/chunked");
    var parts = string.Concat(Enumerable.Range(0, 10).Select(n => $"part{n};"));
    Check(response.Headers.TransferEncodingChunked == true, "framing");
    Check(Encoding.ASCII.GetString(body) == parts, "chunked");
    Console.WriteLine("ok chunked");
    foreach (var path in new[] { "/big", "/bigchunked" })
    {
        (_, body) = await Again("GET", path);
        Check(body.SequenceEqual(Pattern(Big)), path);
        Console.WriteLine("ok " + path[1..]);
    }
    var upload = Pattern(4 * 1024 * 1024);
    (_, body) = await Again("POST", "/echo", new ByteArrayContent(upload));
    Check(body.SequenceEqual(upload), "upload");
    Console.WriteLine("ok upload");
    (response, body) = await Again(
        "POST", "/echo", new ByteArrayContent(upload), r => r.Headers.TransferEncodingChunked = true);
    Check(Field(response, "X-Chunked") == "1" && body.SequenceEqual(upload), "chunked upload");
    Console.WriteLine("ok chunked-upload");
    (response, body) = await Again("POST", "/echo", new ByteArrayContent(upload), Expect);
    Check(Field(response, "X-Expect") == "1" && body.SequenceEqual(upload), "expect");
    Console.WriteLine("ok expect");
    foreach (var (method, path, expected) in new[]
    {
        ("GET", "/r302", "hello"), ("POST", "/r302", "hello"), ("POST", "/r303", "hello"),
        ("POST", "/r307", "kept"), ("POST", "/r308", "kept"),
    })
    {
        var content = method == "POST" ? new StringContent("kept") : null;
        (response, body) = await Send(method, path, content);
        Check(response.IsSuccessStatusCode && Encoding.ASCII.GetString(body) == expected, path);
    }
    Console.WriteLine("ok redirects");
    foreach (var (path, status) in new[] { ("/status204", 204), ("/status304", 304), ("/nosuch", 404) })
    {
        (response, _) = await Again("GET", path);
        Check((int)response.StatusCode == status, path);
    }
    Console.WriteLine("ok status");
    (response, _) = await Send("POST", "/deny", new ByteArrayContent(new byte[1000]), Expect);
    Check((int)response.StatusCode == 403, "deny");
    Console.WriteLine("ok refuse-deny");
    (response, _) = await Send("POST", "/echo", new ByteArrayContent(Pattern(Big + 1)), Expect);
    Check((int)response.StatusCode == 413, "too large");
    Console.WriteLine("ok refuse-413");
    (response, _) = await Send("GET", "/hello", null, r => r.Headers.TryAddWithoutValidation("Expect", "200-ok"));
    Check((int)response.StatusCode == 417, "expectation");
    Console.WriteLine("ok refuse-417");
}

async Task Kestrel()
{
    var builder = WebApplication.CreateBuilder();
    builder.Logging.ClearProviders();
    builder.WebHost.ConfigureKestrel(o => o.Listen(IPAddress.Loopback, 0));
    var app = builder.Build();
    app.Run(async context =>
    {
        var request = context.Request;
        var response = context.Response;
        var path = request.Path.Value!;
        var output = response.Body;
        response.Headers["X-Peer-Port"] = context.Connection.RemotePort.ToString();

        async Task Reply(int status, byte[] body)
        {
            response.StatusCode = status;
            response.ContentLength = body.Length;
            if (request.Method != "HEAD") await output.WriteAsync(body);
        }

        // Kestrel sends `100 Continue` when the content is first read.
        if (path == "/deny")
        {
            response.Headers.Connection = "close";
            await Reply(403, "denied\n"u8.ToArray());
            return;
        }
        var content = new MemoryStream();
        await request.Body.CopyToAsync(content);
        if (Redirection(path) is var (status, to))
        {
            response.Headers.Location = to;
            await Reply(status, []);
            return;
        }
        switch (path)
        {
            case "/hello": await Reply(200, "hello"u8.ToArray()); break;
            case "/echo": await Reply(200, content.ToArray()); break;
            case "/chunked":
                for (var n = 0; n < 10; n++)
                {
                    await output.WriteAsync(Encoding.ASCII.GetBytes($"part{n};"));
                    await output.FlushAsync();
                }
                break;
            case "/trailers":
                response.DeclareTrailer("X-Checksum");
                await output.WriteAsync("trailed"u8.ToArray());
                // Kestrel writes trailers on HTTP/2 only, so this may be a plain chunked response.
                if (response.SupportsTrailers()) response.AppendTrailer("X-Checksum", "1");
                break;
            case "/big": await Reply(200, Pattern(Big)); break;
            case "/bigchunked": await output.WriteAsync(Pattern(Big)); break;
            case "/drip":
                for (var n = 0; n < 100 && !context.RequestAborted.IsCancellationRequested; n++)
                {
                    await output.WriteAsync("."u8.ToArray());
                    await output.FlushAsync();
                    await Task.Delay(50);
                }
                break;
            case "/coded":
                // Kestrel frames what names `chunked` itself; the other coding is only a name.
                response.Headers.TransferEncoding = "gzip, chunked";
                await output.WriteAsync("0\r\n\r\n"u8.ToArray());
                break;
            case "/many":
                for (var n = 0; n < 100; n++) response.Headers[$"X-Many-{n}"] = "x";
                await Reply(200, []);
                break;
            case "/status204": response.StatusCode = 204; break;
            case "/status304": response.StatusCode = 304; break;
            case "/close":
                response.Headers.Connection = "close";
                await Reply(200, "bye"u8.ToArray());
                break;
            default: await Reply(404, "no\n"u8.ToArray()); break;
        }
    });
    await app.StartAsync();
    var address = app.Services.GetRequiredService<IServer>()
        .Features.Get<IServerAddressesFeature>()!.Addresses.First();
    Console.WriteLine(new Uri(address).Port);
    await app.WaitForShutdownAsync();
}

async Task Listener()
{
    // HttpListener takes no port 0. `localhost` needs no URL reservation.
    var probe = new TcpListener(IPAddress.Loopback, 0);
    probe.Start();
    var port = ((IPEndPoint)probe.LocalEndpoint).Port;
    probe.Stop();
    var listener = new HttpListener();
    listener.Prefixes.Add($"http://localhost:{port}/");
    listener.Start();
    Console.WriteLine(port);
    while (true)
    {
        var context = await listener.GetContextAsync();
        _ = Task.Run(async () =>
        {
            try { await Serve(context); }
            catch (Exception e) when (e is HttpListenerException or IOException or ObjectDisposedException) { }
        });
    }
}

async Task Serve(HttpListenerContext context)
{
    var request = context.Request;
    var response = context.Response;
    var path = request.Url!.AbsolutePath;
    response.Headers["X-Peer-Port"] = request.RemoteEndPoint.Port.ToString();

    async Task Reply(int status, byte[] body)
    {
        response.StatusCode = status;
        response.ContentLength64 = body.Length;
        if (request.HttpMethod != "HEAD") await response.OutputStream.WriteAsync(body);
        response.Close();
    }

    // http.sys sends `100 Continue` when the content is first read.
    if (path == "/deny")
    {
        response.KeepAlive = false;
        await Reply(403, "denied\n"u8.ToArray());
        return;
    }
    var content = new MemoryStream();
    await request.InputStream.CopyToAsync(content);
    if (Redirection(path) is var (status, to))
    {
        response.Headers["Location"] = to;
        await Reply(status, []);
        return;
    }
    async Task Chunked(IEnumerable<byte[]> pieces, int pause)
    {
        response.SendChunked = true;
        foreach (var piece in pieces)
        {
            await response.OutputStream.WriteAsync(piece);
            await response.OutputStream.FlushAsync();
            if (pause > 0) await Task.Delay(pause);
        }
        response.Close();
    }
    switch (path)
    {
        case "/hello": await Reply(200, "hello"u8.ToArray()); break;
        case "/echo": await Reply(200, content.ToArray()); break;
        case "/chunked":
            await Chunked(Enumerable.Range(0, 10).Select(n => Encoding.ASCII.GetBytes($"part{n};")), 0);
            break;
        case "/big": await Reply(200, Pattern(Big)); break;
        case "/bigchunked": await Chunked(Pattern(Big).Chunk(65536), 0); break;
        case "/drip": await Chunked(Enumerable.Range(0, 100).Select(_ => "."u8.ToArray()), 50); break;
        case "/many":
            for (var n = 0; n < 100; n++) response.Headers[$"X-Many-{n}"] = "x";
            await Reply(200, []);
            break;
        case "/status204": response.StatusCode = 204; response.Close(); break;
        case "/status304": response.StatusCode = 304; response.Close(); break;
        case "/close":
            response.KeepAlive = false;
            await Reply(200, "bye"u8.ToArray());
            break;
        default: await Reply(404, "no\n"u8.ToArray()); break;
    }
}
