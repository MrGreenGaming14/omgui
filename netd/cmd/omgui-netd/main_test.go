package main

import (
	"bufio"
	"strings"
	"testing"
)

func FuzzReadBootstrap(f *testing.F) {
	line := bootstrapLine(f, bootstrap{Pipe: testPipe, Secret: testSecret})
	f.Add(line + "\r\n")
	f.Add(line + "extra\n")
	f.Add(strings.TrimSuffix(line, "\n"))
	for _, tt := range bootstrapErrors {
		f.Add(tt.in)
	}
	f.Fuzz(func(t *testing.T, input string) {
		first, err := readBootstrap(bufio.NewReader(strings.NewReader(input)))
		if err != nil {
			return
		}
		second, err := readBootstrap(bufio.NewReader(strings.NewReader(bootstrapLine(t, first))))
		if err != nil || second != first {
			t.Fatalf("bootstrap round trip: got %+v, %v; want %+v", second, err, first)
		}
	})
}
