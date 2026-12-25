// com.sun.net.httpserver for httpkit's client. Prints the port; ends when stdin does.

import com.sun.net.httpserver.HttpExchange;
import com.sun.net.httpserver.HttpServer;
import java.io.IOException;
import java.net.InetSocketAddress;
import java.util.concurrent.Executors;

public class Server {
    static final int BIG = 8 * 1024 * 1024;

    static byte[] pattern(int length) {
        var out = new byte[length];
        for (int i = 0; i < length; i++) {
            out[i] = (byte) (i % 251);
        }
        return out;
    }

    /** Length 0 to the JDK means chunked, and -1 means no content. */
    static void reply(HttpExchange x, int status, byte[] body) throws IOException {
        if (x.getRequestMethod().equals("HEAD")) {
            x.getResponseHeaders().set("Content-Length", String.valueOf(body.length));
            x.sendResponseHeaders(status, -1);
            return;
        }
        x.sendResponseHeaders(status, body.length == 0 ? -1 : body.length);
        if (body.length > 0) {
            x.getResponseBody().write(body);
        }
    }

    static void redirect(HttpExchange x, int status, String to) throws IOException {
        x.getResponseHeaders().set("Location", to);
        reply(x, status, new byte[0]);
    }

    static void route(HttpExchange x) throws IOException, InterruptedException {
        var path = x.getRequestURI().getPath();
        x.getResponseHeaders().set("X-Peer-Port", String.valueOf(x.getRemoteAddress().getPort()));
        if (path.equals("/deny")) {
            x.getResponseHeaders().set("Connection", "close");
            reply(x, 403, "denied\n".getBytes());
            return;
        }
        var request = x.getRequestBody().readAllBytes();
        var out = x.getResponseBody();
        switch (path) {
            case "/hello" -> reply(x, 200, "hello".getBytes());
            case "/echo" -> reply(x, 200, request);
            case "/chunked" -> {
                x.sendResponseHeaders(200, 0);
                for (int n = 0; n < 10; n++) {
                    out.write(("part" + n + ";").getBytes());
                    out.flush();
                }
            }
            case "/trailers" -> {
                // The JDK server has no trailers: a plain chunked response stands in.
                x.sendResponseHeaders(200, 0);
                out.write("trailed".getBytes());
            }
            case "/big" -> reply(x, 200, pattern(BIG));
            case "/bigchunked" -> {
                x.sendResponseHeaders(200, 0);
                out.write(pattern(BIG));
            }
            case "/drip" -> {
                x.sendResponseHeaders(200, 0);
                for (int n = 0; n < 100; n++) {
                    out.write('.');
                    out.flush();
                    Thread.sleep(50);
                }
            }
            case "/many" -> {
                for (int n = 0; n < 100; n++) {
                    x.getResponseHeaders().set("X-Many-" + n, "x");
                }
                reply(x, 200, new byte[0]);
            }
            case "/loop" -> redirect(x, 302, "/loop");
            case "/r302" -> redirect(x, 302, "/hello");
            case "/r303" -> redirect(x, 303, "/hello");
            case "/r307" -> redirect(x, 307, "/echo");
            case "/r308" -> redirect(x, 308, "/echo");
            case "/status204" -> x.sendResponseHeaders(204, -1);
            case "/status304" -> x.sendResponseHeaders(304, -1);
            case "/close" -> {
                x.getResponseHeaders().set("Connection", "close");
                reply(x, 200, "bye".getBytes());
            }
            default -> reply(x, 404, "no\n".getBytes());
        }
    }

    public static void main(String[] args) throws Exception {
        var server = HttpServer.create(new InetSocketAddress("127.0.0.1", 0), 0);
        server.setExecutor(Executors.newCachedThreadPool());
        server.createContext("/", x -> {
            try (x) {
                route(x);
            } catch (IOException e) {
                // The client refuses some answers and leaves.
            } catch (InterruptedException e) {
                Thread.currentThread().interrupt();
            }
        });
        server.start();
        System.out.println(server.getAddress().getPort());
        System.out.flush();
        while (System.in.read() >= 0) {
            // Until the test closes it.
        }
        System.exit(0);
    }
}
