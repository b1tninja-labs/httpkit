// java.net.http.HttpClient against `httpkit serve`. Usage: java Client.java BASE FIXTURE_DIR

import java.net.URI;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpRequest.BodyPublisher;
import java.net.http.HttpRequest.BodyPublishers;
import java.net.http.HttpResponse;
import java.net.http.HttpResponse.BodyHandlers;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.time.Duration;
import java.util.Arrays;

public class Client {
    static final HttpClient HTTP = HttpClient.newBuilder()
            .version(HttpClient.Version.HTTP_1_1)
            .proxy(HttpClient.Builder.NO_PROXY)
            .connectTimeout(Duration.ofSeconds(10))
            .build();
    static final String INSIDE = "inside-content-0123456789";
    static final String MODIFIED = "Thu, 02 Jan 2020 03:04:05 GMT";
    static final String EARLIER = "Wed, 01 Jan 2020 00:00:00 GMT";
    static final String ALLOW = "GET, HEAD, OPTIONS";
    static String base;

    static void check(boolean condition, String what) {
        if (!condition) {
            throw new AssertionError(what);
        }
    }

    static void ok(String name) {
        System.out.println("ok " + name);
        System.out.flush();
    }

    static HttpResponse<byte[]> send(String method, String path, BodyPublisher body, String... fields)
            throws Exception {
        var request = HttpRequest.newBuilder(URI.create(base + path))
                .method(method, body)
                .timeout(Duration.ofSeconds(60));
        if (fields.length > 0) {
            request.headers(fields);
        }
        var response = HTTP.send(request.build(), BodyHandlers.ofByteArray());
        check(!text(response).contains("OUTSIDE-THE-ROOT"), "the marker came back for " + path);
        return response;
    }

    static HttpResponse<byte[]> get(String path, String... fields) throws Exception {
        return send("GET", path, BodyPublishers.noBody(), fields);
    }

    static String text(HttpResponse<byte[]> response) {
        return new String(response.body(), StandardCharsets.ISO_8859_1);
    }

    static String field(HttpResponse<?> response, String name) {
        return response.headers().firstValue(name).orElse("");
    }

    public static void main(String[] args) throws Exception {
        base = args[0];
        var none = BodyPublishers.noBody();
        var response = get("/inside.txt");
        check(response.statusCode() == 200 && text(response).equals(INSIDE), "get");
        check(field(response, "content-length").equals("25"), "length");
        check(field(response, "accept-ranges").equals("bytes"), "accept-ranges");
        check(field(response, "last-modified").equals(MODIFIED), "last-modified");
        var etag = field(response, "etag");
        check(etag.startsWith("W/\""), etag);
        ok("get");
        response = send("HEAD", "/inside.txt", none);
        check(response.statusCode() == 200 && response.body().length == 0, "HEAD");
        check(field(response, "content-length").equals("25") && field(response, "etag").equals(etag), "HEAD");
        ok("head");
        response = get("/sub/nested.txt");
        check(response.statusCode() == 200 && text(response).equals("nested"), "nested");
        ok("nested");
        for (var path : new String[] {"/nosuch", "/", "/sub", "/sub/"}) {
            check(get(path).statusCode() == 404, path);
        }
        ok("not-found");
        for (var row : new String[][] {{"/a%20b.txt", "spaced"}, {"/empty", ""}, {"/inside.txt?q=../..", INSIDE}}) {
            response = get(row[0]);
            check(response.statusCode() == 200 && text(response).equals(row[1]), row[0]);
        }
        ok("names");

        for (var row : new String[][] {
                {"range", "bytes=7-13", "content", "bytes 7-13/25"},
                {"suffix", "bytes=-5", "56789", "bytes 20-24/25"},
                {"open-range", "bytes=20-", "56789", "bytes 20-24/25"}}) {
            response = get("/inside.txt", "Range", row[1]);
            check(response.statusCode() == 206 && text(response).equals(row[2]), row[0]);
            check(field(response, "content-range").equals(row[3]), row[0]);
            ok(row[0]);
        }
        response = get("/inside.txt", "Range", "bytes=0-1,3-4");
        check(response.statusCode() == 200 && text(response).equals(INSIDE), "multi-range");
        ok("multi-range");
        var big = new byte[1024 * 1024];
        for (int i = 0; i < big.length; i++) {
            big[i] = (byte) (i % 251);
        }
        var first = get("/big.bin", "Range", "bytes=0-99999").body();
        response = get("/big.bin", "Range", "bytes=" + first.length + "-");
        var whole = Arrays.copyOf(first, first.length + response.body().length);
        System.arraycopy(response.body(), 0, whole, first.length, response.body().length);
        check(response.statusCode() == 206 && Arrays.equals(whole, big), "resume");
        ok("resume");
        for (var value : new String[] {"bytes=25-", "bytes=1000-2000", "bytes=-0"}) {
            response = get("/inside.txt", "Range", value);
            check(response.statusCode() == 416 && field(response, "content-range").equals("bytes */25"), value);
        }
        ok("unsatisfiable");

        for (var method : new String[] {"GET", "HEAD"}) {
            response = send(method, "/inside.txt", none, "If-None-Match", etag);
            check(response.statusCode() == 304 && response.body().length == 0, "304 " + method);
        }
        check(get("/inside.txt", "If-None-Match", "\"other\"").statusCode() == 200, "other tag");
        ok("if-none-match");
        check(get("/inside.txt", "If-Modified-Since", MODIFIED).statusCode() == 304, "not modified");
        check(get("/inside.txt", "If-Modified-Since", EARLIER).statusCode() == 200, "modified");
        ok("if-modified-since");
        // The validators are weak, so `If-Range` never holds (RFC 9110 section 13.1.5).
        for (var validator : new String[] {etag, MODIFIED}) {
            response = get("/inside.txt", "Range", "bytes=7-", "If-Range", validator);
            check(response.statusCode() == 200 && text(response).equals(INSIDE), "If-Range " + validator);
        }
        ok("if-range");
        check(get("/inside.txt", "If-Match", etag).statusCode() == 412, "If-Match");
        check(get("/inside.txt", "If-Unmodified-Since", EARLIER).statusCode() == 412, "If-Unmodified-Since");
        ok("preconditions");

        // A `URI` cannot name `*`.
        for (var path : new String[] {"/inside.txt", "/nosuch"}) {
            response = send("OPTIONS", path, none);
            check(response.statusCode() == 200 && field(response, "allow").equals(ALLOW), "OPTIONS " + path);
        }
        ok("options");
        for (var method : new String[] {"POST", "PUT", "DELETE", "PATCH", "PROPFIND"}) {
            response = send(method, "/inside.txt", none);
            var status = method.equals("PROPFIND") ? 501 : 405;
            check(response.statusCode() == status, method + " " + response.statusCode());
        }
        check(send("POST", "/inside.txt", BodyPublishers.ofString("x".repeat(100))).statusCode() == 405, "POST");
        ok("methods");

        int sent = 0;
        for (var line : Files.readAllLines(Path.of(args[1], "hostile.txt"))) {
            var parts = line.split(" ", 2);
            try {
                URI.create(base + parts[1]);
            } catch (IllegalArgumentException refusedByJava) {
                continue;
            }
            response = get(parts[1]);
            check(response.statusCode() == Integer.parseInt(parts[0]), parts[1] + " " + response.statusCode());
            sent++;
        }
        System.out.println("hostile paths a URI could carry: " + sent);
        check(sent >= 30, "too few hostile paths sent");
        ok("hostile");
        check(text(get("/inside.txt")).equals(INSIDE), "still serving");
        ok("still-serving");
    }
}
