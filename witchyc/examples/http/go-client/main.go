// Load client for examples/http/users.wy: C keep-alive connections, each doing R requests
// of `GET PATH`, every reply checked for status 200 and the expected body.
// Prints: total seconds, requests per second, p50 and p99 in us.
// With a fifth argument N, the first N connections are opened and left silent (they send
// nothing), and the rest do the work: the fairness case.
package main

import (
	"bufio"
	"fmt"
	"io"
	"net"
	"os"
	"sort"
	"strconv"
	"strings"
	"sync"
	"time"
)

func main() {
	address, path, want := os.Args[1], os.Args[4], os.Args[5]
	connections, _ := strconv.Atoi(os.Args[2])
	rounds, _ := strconv.Atoi(os.Args[3])
	silent := 0
	if len(os.Args) > 6 { silent, _ = strconv.Atoi(os.Args[6]) }
	request := []byte("GET " + path + " HTTP/1.1\r\nHost: " + address + "\r\n\r\n")
	conns := make([]net.Conn, connections)
	for c := range conns {
		var err error
		for attempt := 0; ; attempt++ {
			conns[c], err = net.Dial("tcp", address)
			if err == nil { break }
			if attempt > 200 { fmt.Fprintln(os.Stderr, err); os.Exit(1) }
			time.Sleep(10 * time.Millisecond)
		}
	}
	latencies := make([][]time.Duration, connections)
	var wait sync.WaitGroup
	var mu sync.Mutex
	failure := ""
	fail := func(why string) { mu.Lock(); failure = why; mu.Unlock() }
	start := time.Now()
	for c := silent; c < connections; c++ {
		wait.Add(1)
		go func(c int) {
			defer wait.Done()
			reader := bufio.NewReader(conns[c])
			for r := 0; r < rounds; r++ {
				t := time.Now()
				if _, err := conns[c].Write(request); err != nil { fail(err.Error()); return }
				status, err := reader.ReadString('\n')
				if err != nil || !strings.HasPrefix(status, "HTTP/1.1 200 ") { fail("status " + status); return }
				length := -1
				for {
					line, err := reader.ReadString('\n')
					if err != nil { fail(err.Error()); return }
					if line == "\r\n" { break }
					name, value, _ := strings.Cut(line, ":")
					if strings.EqualFold(name, "Content-Length") { length, _ = strconv.Atoi(strings.TrimSpace(value)) }
				}
				body := make([]byte, max(length, 0))
				if _, err := io.ReadFull(reader, body); err != nil || string(body) != want { fail("body " + string(body)); return }
				latencies[c] = append(latencies[c], time.Since(t))
			}
		}(c)
	}
	wait.Wait()
	elapsed := time.Since(start)
	for _, conn := range conns { conn.Close() }
	if failure != "" { fmt.Fprintln(os.Stderr, "a request failed: "+failure); os.Exit(1) }
	var all []time.Duration
	for _, l := range latencies { all = append(all, l...) }
	sort.Slice(all, func(i, j int) bool { return all[i] < all[j] })
	fmt.Printf("%.3f %.0f %.1f %.1f\n", elapsed.Seconds(), float64(len(all))/elapsed.Seconds(),
		float64(all[len(all)/2].Microseconds()), float64(all[len(all)*99/100].Microseconds()))
}
