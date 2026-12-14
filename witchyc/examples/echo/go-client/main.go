// Load client: C connections, each doing R round trips of a P-byte payload, every echo
// checked byte for byte. Prints: total seconds, round trips per second, p50 and p99 in us.
package main

import (
	"bytes"
	"encoding/binary"
	"fmt"
	"io"
	"net"
	"os"
	"sort"
	"strconv"
	"sync"
	"time"
)

func main() {
	address := os.Args[1]
	connections, _ := strconv.Atoi(os.Args[2])
	rounds, _ := strconv.Atoi(os.Args[3])
	size, _ := strconv.Atoi(os.Args[4])
	active := connections
	if len(os.Args) >= 6 {
		active, _ = strconv.Atoi(os.Args[5])
		if active < 1 || active > connections {
			panic("bad active count")
		}
	}
	var wait sync.WaitGroup
	latencies := make([][]time.Duration, connections)
	conns := make([]net.Conn, connections)
	for c := 0; c < connections; c++ {
		var err error
		for attempt := 0; ; attempt++ {
			conns[c], err = net.Dial("tcp", address)
			if err == nil {
				break
			}
			if attempt > 200 {
				fmt.Fprintln(os.Stderr, err)
				os.Exit(1)
			}
			time.Sleep(10 * time.Millisecond)
		}
	}
	// For the native harness, wait until even the last connection is
	// accepted before measuring traffic. The extra byte counts at the server.
	if len(os.Args) >= 6 {
		last := conns[connections-1]
		if _, err := last.Write([]byte{42}); err != nil {
			panic(err)
		}
		var reply [1]byte
		if _, err := io.ReadFull(last, reply[:]); err != nil || reply[0] != 42 {
			panic("probe failed")
		}
	}
	start := time.Now()
	failed := false
	var mu sync.Mutex
	for c := 0; c < active; c++ {
		wait.Add(1)
		go func(c int) {
			defer wait.Done()
			payload := make([]byte, size)
			for i := range payload {
				payload[i] = byte((i + c) % 251)
			}
			got := make([]byte, size)
			latencies[c] = make([]time.Duration, 0, rounds)
			for r := 0; r < rounds; r++ {
				if size >= 8 {
					binary.LittleEndian.PutUint32(payload, uint32(c))
					binary.LittleEndian.PutUint32(payload[4:], uint32(r))
				}
				t := time.Now()
				if _, err := conns[c].Write(payload); err != nil {
					mu.Lock()
					failed = true
					mu.Unlock()
					return
				}
				if _, err := io.ReadFull(conns[c], got); err != nil || !bytes.Equal(got, payload) {
					mu.Lock()
					failed = true
					mu.Unlock()
					return
				}
				latencies[c] = append(latencies[c], time.Since(t))
			}
			conns[c].Close()
		}(c)
	}
	wait.Wait()
	elapsed := time.Since(start)
	for _, c := range conns[active:] {
		c.Close()
	}
	if failed {
		fmt.Fprintln(os.Stderr, "an echo failed or differed")
		os.Exit(1)
	}
	var all []time.Duration
	for _, l := range latencies {
		all = append(all, l...)
	}
	sort.Slice(all, func(i, j int) bool { return all[i] < all[j] })
	fmt.Printf("%.3f %.0f %.1f %.1f\n", elapsed.Seconds(), float64(len(all))/elapsed.Seconds(),
		float64(all[len(all)/2].Microseconds()), float64(all[len(all)*99/100].Microseconds()))
}
