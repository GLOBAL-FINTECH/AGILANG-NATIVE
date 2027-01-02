// The kernels of bench/loops/loops.agi in Go. KERNEL=name runs one.
package main

import (
	"fmt"
	"os"
	"time"
)

func sumLoop(n int64) int64 {
	var s int64
	for i := int64(0); i < n; i++ {
		s += (i * 3) ^ (i >> 2)
	}
	return s
}

func sieve(n int) int64 {
	flags := make([]bool, n)
	for i := range flags {
		flags[i] = true
	}
	var count int64
	for i := 2; i < n; i++ {
		if flags[i] {
			count++
			for j := i * i; j < n; j += i {
				flags[j] = false
			}
		}
	}
	return count
}

func matmul(n int) float64 {
	a := make([]float64, n*n)
	b := make([]float64, n*n)
	c := make([]float64, n*n)
	for i := 0; i < n*n; i++ {
		a[i] = float64(i%7) * 0.5
		b[i] = float64(i%5) * 0.25
	}
	for i := 0; i < n; i++ {
		for k := 0; k < n; k++ {
			x := a[i*n+k]
			for j := 0; j < n; j++ {
				c[i*n+j] = c[i*n+j] + x*b[k*n+j]
			}
		}
	}
	s := 0.0
	for _, v := range c {
		s += v
	}
	return s
}

func fib(n int64) int64 {
	if n < 2 {
		return n
	}
	return fib(n-1) + fib(n-2)
}

func bytesLoop(n int) int64 {
	buf := make([]byte, n)
	for i := range buf {
		buf[i] = byte((i*31 + 7) & 255)
	}
	var h int64 = 5381
	for _, b := range buf {
		h = (h*33 + int64(b)) & 0xffffffff
	}
	return h
}

func main() {
	pick := os.Getenv("KERNEL")
	if pick == "" {
		pick = "all"
	}
	run := func(name string, f func() int64) {
		if pick == "all" || pick == name {
			t := time.Now()
			r := f()
			fmt.Println(name, r, time.Since(t).Milliseconds(), "ms")
		}
	}
	run("sum", func() int64 { return sumLoop(200000000) })
	run("sieve", func() int64 { return sieve(20000000) })
	run("matmul", func() int64 { return int64(matmul(300)) })
	run("fib", func() int64 { return fib(32) })
	run("bytes", func() int64 { return bytesLoop(100000000) })
}
