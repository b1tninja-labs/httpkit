// Go's net/http, both ways. Standard library only.
//
//	go run peer.go client http://127.0.0.1:PORT
//	go run peer.go server            (prints the port; ends when stdin does)
package main

import (
	"bytes"
	"fmt"
	"io"
	"net"
	"net/http"
	"os"
	"strconv"
	"strings"
	"time"
)

const big = 8 * 1024 * 1024

func pattern(length int) []byte {
	out := make([]byte, length)
	for i := range out {
		out[i] = byte(i % 251)
	}
	return out
}

func check(condition bool, what ...any) {
	if !condition {
		fmt.Fprintln(os.Stderr, what...)
		os.Exit(1)
	}
}

func must[T any](value T, err error) T {
	check(err == nil, err)
	return value
}

var (
	base  string
	first string
	http1 = &http.Client{
		Timeout:   30 * time.Second,
		Transport: &http.Transport{Proxy: nil, ExpectContinueTimeout: 30 * time.Second, MaxConnsPerHost: 1},
	}
)

// send returns the response with its content read.
func send(method, path string, body io.Reader, header ...string) (*http.Response, []byte) {
	request := must(http.NewRequest(method, base+path, body))
	for i := 0; i < len(header); i += 2 {
		request.Header.Set(header[i], header[i+1])
	}
	response := must(http1.Do(request))
	defer response.Body.Close()
	return response, must(io.ReadAll(response.Body))
}

func again(method, path string, body io.Reader, header ...string) (*http.Response, []byte) {
	response, content := send(method, path, body, header...)
	check(response.Header.Get("X-Conn") == first, "a new connection for", path)
	return response, content
}

func client() {
	response, content := send("GET", "/hello", nil)
	check(response.StatusCode == 200 && string(content) == "hello", "hello")
	first = response.Header.Get("X-Conn")
	fmt.Println("ok hello")
	response, content = again("HEAD", "/hello", nil)
	check(response.ContentLength == 5 && len(content) == 0, "HEAD")
	fmt.Println("ok head")
	_, content = again("GET", "/hello", nil)
	check(string(content) == "hello", "reuse")
	fmt.Println("ok reuse")
	response, content = again("GET", "/chunked", nil)
	parts := ""
	for n := range 10 {
		parts += fmt.Sprintf("part%d;", n)
	}
	check(len(response.TransferEncoding) == 1 && string(content) == parts, "chunked")
	fmt.Println("ok chunked")
	for _, path := range []string{"/big", "/bigchunked"} {
		_, content = again("GET", path, nil)
		check(bytes.Equal(content, pattern(big)), path, len(content))
		fmt.Println("ok", path[1:])
	}
	upload := pattern(4 * 1024 * 1024)
	_, content = again("POST", "/echo", bytes.NewReader(upload))
	check(bytes.Equal(content, upload), "upload")
	fmt.Println("ok upload")
	// A reader of unknown length is sent chunked.
	response, content = again("POST", "/echo", io.MultiReader(bytes.NewReader(upload)))
	check(response.Header.Get("X-Chunked") == "1" && bytes.Equal(content, upload), "chunked upload")
	fmt.Println("ok chunked-upload")
	response, content = again("POST", "/echo", bytes.NewReader(upload), "Expect", "100-continue")
	check(response.Header.Get("X-Expect") == "1" && bytes.Equal(content, upload), "expect")
	fmt.Println("ok expect")
	for _, move := range [][3]string{
		{"GET", "/r302", "hello"}, {"POST", "/r302", "hello"}, {"POST", "/r303", "hello"},
		{"POST", "/r307", "kept"}, {"POST", "/r308", "kept"},
	} {
		var body io.Reader
		if move[0] == "POST" {
			body = strings.NewReader("kept")
		}
		response, content = send(move[0], move[1], body)
		check(response.StatusCode == 200 && string(content) == move[2], move[1], response.Status)
	}
	fmt.Println("ok redirects")
	for path, status := range map[string]int{"/status204": 204, "/status304": 304, "/nosuch": 404} {
		response, _ = again("GET", path, nil)
		check(response.StatusCode == status, path, response.Status)
	}
	fmt.Println("ok status")
	response, _ = send("POST", "/deny", bytes.NewReader(make([]byte, 1000)), "Expect", "100-continue")
	check(response.StatusCode == 403, "deny", response.Status)
	fmt.Println("ok refuse-deny")
	response, _ = send("POST", "/echo", bytes.NewReader(pattern(big+1)), "Expect", "100-continue")
	check(response.StatusCode == 413, "too large", response.Status)
	fmt.Println("ok refuse-413")
	response, _ = send("GET", "/hello", nil, "Expect", "200-ok")
	check(response.StatusCode == 417, "expectation", response.Status)
	fmt.Println("ok refuse-417")
}

func reply(w http.ResponseWriter, status int, body []byte) {
	w.Header().Set("Content-Length", strconv.Itoa(len(body)))
	w.WriteHeader(status)
	w.Write(body)
}

func route(w http.ResponseWriter, r *http.Request) {
	_, port, _ := net.SplitHostPort(r.RemoteAddr)
	w.Header().Set("X-Peer-Port", port)
	path := r.URL.Path
	// Go sends `100 Continue` when the content is first read.
	if path == "/deny" {
		w.Header().Set("Connection", "close")
		reply(w, 403, []byte("denied\n"))
		return
	}
	content, err := io.ReadAll(r.Body)
	if err != nil {
		return
	}
	flush := w.(http.Flusher).Flush
	move := func(status int, to string) {
		w.Header().Set("Location", to)
		reply(w, status, nil)
	}
	switch path {
	case "/hello":
		reply(w, 200, []byte("hello"))
	case "/echo":
		reply(w, 200, content)
	case "/chunked":
		for n := range 10 {
			fmt.Fprintf(w, "part%d;", n)
			flush()
		}
	case "/trailers":
		w.Header().Set("Trailer", "X-Checksum")
		io.WriteString(w, "trailed")
		w.Header().Set("X-Checksum", "1")
	case "/big":
		reply(w, 200, pattern(big))
	case "/bigchunked":
		flush()
		w.Write(pattern(big))
	case "/drip":
		for range 100 {
			if _, err := io.WriteString(w, "."); err != nil {
				return
			}
			flush()
			time.Sleep(50 * time.Millisecond)
		}
	case "/coded":
		// net/http refuses to write another coding, so this one is taken off its hands.
		conn, buffer, err := w.(http.Hijacker).Hijack()
		if err != nil {
			return
		}
		defer conn.Close()
		buffer.WriteString("HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip, chunked\r\n\r\n0\r\n\r\n")
		buffer.Flush()
	case "/many":
		for n := range 100 {
			w.Header().Set("X-Many-"+strconv.Itoa(n), "x")
		}
		reply(w, 200, nil)
	case "/loop":
		move(302, "/loop")
	case "/r302", "/r303":
		status, _ := strconv.Atoi(path[2:])
		move(status, "/hello")
	case "/r307", "/r308":
		status, _ := strconv.Atoi(path[2:])
		move(status, "/echo")
	case "/status204":
		w.WriteHeader(204)
	case "/status304":
		w.Header().Set("Etag", `"x"`)
		w.WriteHeader(304)
	case "/close":
		w.Header().Set("Connection", "close")
		reply(w, 200, []byte("bye"))
	default:
		reply(w, 404, []byte("no\n"))
	}
}

func main() {
	if os.Args[1] == "client" {
		base = os.Args[2]
		client()
		return
	}
	listener := must(net.Listen("tcp", "127.0.0.1:0"))
	go func() {
		io.Copy(io.Discard, os.Stdin)
		os.Exit(0)
	}()
	fmt.Println(listener.Addr().(*net.TCPAddr).Port)
	check(http.Serve(listener, http.HandlerFunc(route)) == nil, "serve")
}
