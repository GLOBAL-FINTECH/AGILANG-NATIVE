// Load tester for the HTTP benchmarks: raw HTTP/1.1 GETs over TCP, the same
// for every server. Reconnects when the server closes the connection.
//
//	go run load.go -port 8080 -conns 8 -n 20000 [-close]
package main

import (
	"bufio"
	"flag"
	"fmt"
	"net"
	"os"
	"sort"
	"strconv"
	"strings"
	"sync"
	"time"
)

func main() {
	port := flag.Int("port", 8080, "server port")
	conns := flag.Int("conns", 8, "parallel connections")
	n := flag.Int("n", 20000, "total requests")
	closeEach := flag.Bool("close", false, "ask for a new connection per request")
	path := flag.String("path", "/hello", "path")
	flag.Parse()
	addr := fmt.Sprintf("127.0.0.1:%d", *port)
	header := "Connection: keep-alive\r\n"
	if *closeEach {
		header = "Connection: close\r\n"
	}
	request := []byte("GET " + *path + " HTTP/1.1\r\nHost: localhost\r\n" + header + "\r\n")
	var mu sync.Mutex
	var latencies []time.Duration
	var failures, reconnects int
	var wg sync.WaitGroup
	per := *n / *conns
	start := time.Now()
	for c := 0; c < *conns; c++ {
		wg.Add(1)
		go func() {
			defer wg.Done()
			var conn net.Conn
			var r *bufio.Reader
			local := make([]time.Duration, 0, per)
			bad, again := 0, 0
			for i := 0; i < per; i++ {
				t := time.Now()
				if conn == nil {
					var err error
					conn, err = net.Dial("tcp", addr)
					if err != nil {
						bad++
						time.Sleep(time.Millisecond)
						continue
					}
					r = bufio.NewReader(conn)
					again++
				}
				conn.SetDeadline(time.Now().Add(10 * time.Second))
				if _, err := conn.Write(request); err != nil {
					conn.Close()
					conn = nil
					bad++
					continue
				}
				keep, err := readResponse(r)
				if err != nil {
					conn.Close()
					conn = nil
					bad++
					continue
				}
				local = append(local, time.Since(t))
				if !keep || *closeEach {
					conn.Close()
					conn = nil
				}
			}
			if conn != nil {
				conn.Close()
			}
			mu.Lock()
			latencies = append(latencies, local...)
			failures += bad
			reconnects += again
			mu.Unlock()
		}()
	}
	wg.Wait()
	spent := time.Since(start)
	sort.Slice(latencies, func(a, b int) bool { return latencies[a] < latencies[b] })
	pick := func(q float64) float64 {
		if len(latencies) == 0 {
			return 0
		}
		return float64(latencies[int(q*float64(len(latencies)-1))].Microseconds()) / 1000
	}
	fmt.Printf("requests %d failures %d connections %d seconds %.2f per_second %.0f p50_ms %.3f p99_ms %.3f\n",
		len(latencies), failures, reconnects, spent.Seconds(), float64(len(latencies))/spent.Seconds(), pick(0.5), pick(0.99))
	if failures > 0 {
		os.Exit(1)
	}
}

// Reads one response; reports whether the connection stays open.
func readResponse(r *bufio.Reader) (bool, error) {
	status, err := r.ReadString('\n')
	if err != nil {
		return false, err
	}
	if !strings.HasPrefix(status, "HTTP/1.") {
		return false, fmt.Errorf("bad status %q", status)
	}
	length, keep := -1, strings.HasPrefix(status, "HTTP/1.1")
	for {
		line, err := r.ReadString('\n')
		if err != nil {
			return false, err
		}
		line = strings.TrimRight(line, "\r\n")
		if line == "" {
			break
		}
		name, value, _ := strings.Cut(line, ":")
		value = strings.TrimSpace(value)
		switch strings.ToLower(name) {
		case "content-length":
			length, _ = strconv.Atoi(value)
		case "connection":
			keep = !strings.EqualFold(value, "close")
		}
	}
	if length < 0 {
		return false, fmt.Errorf("no content-length")
	}
	if _, err := r.Discard(length); err != nil {
		return false, err
	}
	return keep, nil
}
