// java.net.http.HttpClient against httpkit's server. Usage: java Client.java http://127.0.0.1:PORT

import java.io.ByteArrayInputStream;
import java.io.IOException;
import java.net.URI;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpRequest.BodyPublisher;
import java.net.http.HttpRequest.BodyPublishers;
import java.net.http.HttpResponse;
import java.net.http.HttpResponse.BodyHandlers;
import java.time.Duration;
import java.util.Arrays;

public class Client {
    static final int BIG = 8 * 1024 * 1024;
    static final HttpClient HTTP = HttpClient.newBuilder()
            .version(HttpClient.Version.HTTP_1_1)
            .followRedirects(HttpClient.Redirect.NORMAL)
            .proxy(HttpClient.Builder.NO_PROXY)
            .connectTimeout(Duration.ofSeconds(10))
            .build();
    static String base;
    static String first;

    static byte[] pattern(int length) {
        var out = new byte[length];
        for (int i = 0; i < length; i++) {
            out[i] = (byte) (i % 251);
        }
        return out;
    }

    static void check(boolean condition, String what) {
        if (!condition) {
            throw new AssertionError(what);
        }
    }

    static void ok(String name) {
        System.out.println("ok " + name);
        System.out.flush();
    }

    static HttpResponse<byte[]> send(String method, String path, BodyPublisher body, boolean expect)
            throws IOException, InterruptedException {
        var request = HttpRequest.newBuilder(URI.create(base + path))
                .method(method, body)
                .expectContinue(expect)
                .timeout(Duration.ofSeconds(30))
                .build();
        return HTTP.send(request, BodyHandlers.ofByteArray());
    }

    static HttpResponse<byte[]> send(String method, String path, BodyPublisher body) throws Exception {
        return send(method, path, body, false);
    }

    static String field(HttpResponse<?> response, String name) {
        return response.headers().firstValue(name).orElse("");
    }

    static HttpResponse<byte[]> again(String method, String path, BodyPublisher body) throws Exception {
        var response = send(method, path, body);
        check(field(response, "x-conn").equals(first), "a new connection for " + path);
        return response;
    }

    public static void main(String[] args) throws Exception {
        base = args[0];
        var none = BodyPublishers.noBody();
        var response = send("GET", "/hello", none);
        check(response.statusCode() == 200 && new String(response.body()).equals("hello"), "hello");
        first = field(response, "x-conn");
        ok("hello");
        response = again("HEAD", "/hello", none);
        check(field(response, "content-length").equals("5") && response.body().length == 0, "HEAD");
        ok("head");
        check(new String(again("GET", "/hello", none).body()).equals("hello"), "reuse");
        ok("reuse");
        response = again("GET", "/chunked", none);
        var parts = new StringBuilder();
        for (int n = 0; n < 10; n++) {
            parts.append("part").append(n).append(';');
        }
        check(field(response, "transfer-encoding").equals("chunked"), "framing");
        check(new String(response.body()).contentEquals(parts), "chunked");
        ok("chunked");
        for (var path : new String[] {"/big", "/bigchunked"}) {
            check(Arrays.equals(again("GET", path, none).body(), pattern(BIG)), path);
            ok(path.substring(1));
        }
        var upload = pattern(4 * 1024 * 1024);
        check(Arrays.equals(again("POST", "/echo", BodyPublishers.ofByteArray(upload)).body(), upload), "upload");
        ok("upload");
        // A publisher of unknown length is sent chunked.
        var stream = BodyPublishers.ofInputStream(() -> new ByteArrayInputStream(upload));
        response = again("POST", "/echo", stream);
        check(field(response, "x-chunked").equals("1") && Arrays.equals(response.body(), upload), "chunked upload");
        ok("chunked-upload");
        response = send("POST", "/echo", BodyPublishers.ofByteArray(upload), true);
        check(field(response, "x-expect").equals("1") && Arrays.equals(response.body(), upload), "expect");
        ok("expect");
        String[][] moves = {
            {"GET", "/r302", "hello"}, {"POST", "/r302", "hello"}, {"POST", "/r303", "hello"},
            {"POST", "/r307", "kept"}, {"POST", "/r308", "kept"},
        };
        for (var move : moves) {
            var body = move[0].equals("POST") ? BodyPublishers.ofString("kept") : none;
            response = send(move[0], move[1], body);
            check(response.statusCode() == 200 && new String(response.body()).equals(move[2]), move[1]);
        }
        ok("redirects");
        check(again("GET", "/status204", none).statusCode() == 204, "204");
        check(again("GET", "/status304", none).statusCode() == 304, "304");
        check(again("GET", "/nosuch", none).statusCode() == 404, "404");
        ok("status");
        response = send("POST", "/deny", BodyPublishers.ofByteArray(new byte[1000]), true);
        check(response.statusCode() == 403, "deny " + response.statusCode());
        ok("refuse-deny");
        response = send("POST", "/echo", BodyPublishers.ofByteArray(pattern(BIG + 1)), true);
        check(response.statusCode() == 413, "too large " + response.statusCode());
        ok("refuse-413");
        System.exit(0);
    }
}
