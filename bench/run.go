// Runs a program and reports its time and peak memory, or the median of
// many runs: go run run.go [-runs 300] PROGRAM ARGS...
package main

import (
	"flag"
	"fmt"
	"os"
	"os/exec"
	"sort"
	"syscall"
	"time"
)

func main() {
	runs := flag.Int("runs", 1, "how many runs; the median is reported")
	quiet := flag.Bool("quiet", false, "do not show the program's output")
	flag.Parse()
	args := flag.Args()
	if len(args) == 0 {
		fmt.Fprintln(os.Stderr, "usage: run [-runs N] [-quiet] PROGRAM ARGS...")
		os.Exit(2)
	}
	var times []time.Duration
	var peak int64
	for i := 0; i < *runs; i++ {
		cmd := exec.Command(args[0], args[1:]...)
		if !*quiet {
			cmd.Stdout, cmd.Stderr = os.Stdout, os.Stderr
		}
		start := time.Now()
		if err := cmd.Run(); err != nil {
			fmt.Fprintln(os.Stderr, err)
			os.Exit(1)
		}
		times = append(times, time.Since(start))
		if u, ok := cmd.ProcessState.SysUsage().(*syscall.Rusage); ok && u.Maxrss > peak {
			peak = u.Maxrss
		}
	}
	sort.Slice(times, func(a, b int) bool { return times[a] < times[b] })
	fmt.Printf("median %.2f ms  p90 %.2f ms  peak_rss %d MiB\n",
		float64(times[len(times)/2].Microseconds())/1000, float64(times[len(times)*9/10].Microseconds())/1000, peak/1024)
}
