// Attack tests for AGILANG HTTP servers. Each test must leave the server
// answering ordinary requests quickly. Exit status 1 if any test fails.
//
//	go run attack.go -port 8080 [-capacity 64]
package main

import (
	"bufio"
	"flag"
	"fmt"
	"net"
	"os"
	"strings"
	"sync"
	"time"
)

var addr string

func healthy() (time.Duration, error) {
	start := time.Now()
	c, err := net.DialTimeout("tcp", addr, 2*time.Second)
	if err != nil {
		return 0, err
	}
	defer c.Close()
	c.SetDeadline(time.Now().Add(3 * time.Second))
	fmt.Fprintf(c, "GET /hello HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
	line, err := bufio.NewReader(c).ReadString('\n')
	if err != nil {
		return 0, err
	}
	if !strings.HasPrefix(line, "HTTP/1.1 200") {
		return 0, fmt.Errorf("status %q", line)
	}
	return time.Since(start), nil
}

func status(request string, wait time.Duration) string {
	c, err := net.DialTimeout("tcp", addr, 2*time.Second)
	if err != nil {
		return "connect: " + err.Error()
	}
	defer c.Close()
	c.SetDeadline(time.Now().Add(wait))
	c.Write([]byte(request))
	line, err := bufio.NewReader(c).ReadString('\n')
	if err != nil {
		return "closed"
	}
	return strings.TrimSpace(line)
}

type check struct {
	name string
	run  func() error
}

func main() {
	port := flag.Int("port", 8080, "server port")
	capacity := flag.Int("capacity", 64, "connections the server may hold")
	flag.Parse()
	addr = fmt.Sprintf("127.0.0.1:%d", *port)
	checks := []check{
		{"slow request (one byte every 200 ms) does not hold up others", func() error {
			c, err := net.Dial("tcp", addr)
			if err != nil {
				return err
			}
			defer c.Close()
			done := make(chan struct{})
			go func() {
				for _, b := range []byte("GET /hello HTTP/1.1\r\nHost: x\r\n") {
					select {
					case <-done:
						return
					case <-time.After(200 * time.Millisecond):
					}
					c.Write([]byte{b})
				}
			}()
			defer close(done)
			time.Sleep(300 * time.Millisecond)
			t, err := healthy()
			if err != nil {
				return err
			}
			if t > 500*time.Millisecond {
				return fmt.Errorf("ordinary request took %v", t)
			}
			return nil
		}},
		{"header block over 64 KiB is refused", func() error {
			big := "GET /hello HTTP/1.1\r\nHost: x\r\nX-Big: " + strings.Repeat("a", 70000) + "\r\n\r\n"
			s := status(big, 3*time.Second)
			if strings.HasPrefix(s, "HTTP/1.1 200") {
				return fmt.Errorf("answered %q", s)
			}
			return nil
		}},
		{"body larger than 8 MiB is refused", func() error {
			s := status("POST /hello HTTP/1.1\r\nHost: x\r\nContent-Length: 9000000\r\n\r\nabc", 3*time.Second)
			if strings.HasPrefix(s, "HTTP/1.1 200") {
				return fmt.Errorf("answered %q", s)
			}
			return nil
		}},
		{"duplicate Content-Length is refused (request smuggling)", func() error {
			s := status("POST /hello HTTP/1.1\r\nHost: x\r\nContent-Length: 3\r\nContent-Length: 30\r\n\r\nabc", 3*time.Second)
			if strings.HasPrefix(s, "HTTP/1.1 200") {
				return fmt.Errorf("answered %q", s)
			}
			return nil
		}},
		{"Content-Length with Transfer-Encoding is refused (request smuggling)", func() error {
			s := status("POST /hello HTTP/1.1\r\nHost: x\r\nContent-Length: 3\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n", 3*time.Second)
			if strings.HasPrefix(s, "HTTP/1.1 200") {
				return fmt.Errorf("answered %q", s)
			}
			return nil
		}},
		{"header with a space before the colon is refused", func() error {
			s := status("GET /hello HTTP/1.1\r\nHost : x\r\n\r\n", 3*time.Second)
			if strings.HasPrefix(s, "HTTP/1.1 200") {
				return fmt.Errorf("answered %q", s)
			}
			return nil
		}},
		{"1000 pipelined requests on one connection end after the keep limit", func() error {
			c, err := net.Dial("tcp", addr)
			if err != nil {
				return err
			}
			defer c.Close()
			c.SetDeadline(time.Now().Add(10 * time.Second))
			go c.Write([]byte(strings.Repeat("GET /hello HTTP/1.1\r\nHost: x\r\n\r\n", 1000)))
			r := bufio.NewReader(c)
			answers := 0
			for {
				line, err := r.ReadString('\n')
				if err != nil {
					break
				}
				if strings.HasPrefix(line, "HTTP/1.1 ") {
					answers++
				}
			}
			if answers == 0 || answers > 100 {
				return fmt.Errorf("%d answers on one connection", answers)
			}
			return nil
		}},
		{"more connections than the capacity: the server goes on", func() error {
			var conns []net.Conn
			for i := 0; i < *capacity+50; i++ {
				c, err := net.DialTimeout("tcp", addr, time.Second)
				if err != nil {
					break
				}
				conns = append(conns, c)
			}
			time.Sleep(300 * time.Millisecond)
			for _, c := range conns {
				c.Close()
			}
			time.Sleep(300 * time.Millisecond)
			_, err := healthy()
			return err
		}},
		{"200 clients that leave in the middle of a request", func() error {
			var wg sync.WaitGroup
			for i := 0; i < 200; i++ {
				wg.Add(1)
				go func() {
					defer wg.Done()
					c, err := net.Dial("tcp", addr)
					if err != nil {
						return
					}
					c.Write([]byte("GET /hello HTTP/1.1\r\nHo"))
					c.Close()
				}()
			}
			wg.Wait()
			time.Sleep(200 * time.Millisecond)
			_, err := healthy()
			return err
		}},
		{"binary garbage is answered 400 or closed", func() error {
			junk := make([]byte, 4096)
			for i := range junk {
				junk[i] = byte(i*131 + 7)
			}
			s := status(string(junk), 3*time.Second)
			if strings.HasPrefix(s, "HTTP/1.1 200") {
				return fmt.Errorf("answered %q", s)
			}
			_, err := healthy()
			return err
		}},
		{"header line break injection in a path does not split the answer", func() error {
			s := status("GET /hello%0d%0aSet-Cookie:%20x=1 HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n", 3*time.Second)
			if strings.Contains(strings.ToLower(s), "set-cookie") {
				return fmt.Errorf("answered %q", s)
			}
			return nil
		}},
	}
	failed := 0
	for _, c := range checks {
		err := c.run()
		mark := "PASS"
		if err != nil {
			mark = "FAIL"
			failed++
		}
		fmt.Printf("%s %s", mark, c.name)
		if err != nil {
			fmt.Printf(": %v", err)
		}
		fmt.Println()
	}
	if _, err := healthy(); err != nil {
		fmt.Println("FAIL server unhealthy at the end:", err)
		failed++
	}
	if failed > 0 {
		os.Exit(1)
	}
	fmt.Println("PASS all attack tests")
}
