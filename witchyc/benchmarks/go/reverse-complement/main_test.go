package main

import (
	"bytes"
	"testing"
)

func TestReverseKeepsLineBreaksAndComplementsTheMiddle(t *testing.T) {
	build_comptbl()
	for length := 0; length <= 241; length++ {
		// Vary which side encounters a line break first.
		var record, want []byte
		for i := 0; i < length; i++ {
			record = append(record, "acgt"[i%4])
			want = append(want, "TGCA"[(length-1-i)%4])
			if (i+1)%60 == 0 || i+1 == length {
				record = append(record, '\n')
				want = append(want, '\n')
			}
		}
		reverse(record)
		if !bytes.Equal(record, want) {
			t.Fatalf("length %d produced %q, want %q", length, record, want)
		}
	}
}
