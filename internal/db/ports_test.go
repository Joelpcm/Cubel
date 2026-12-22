package db

import "testing"

func TestProtocolsOverlap(t *testing.T) {
	for _, tt := range []struct {
		a, b string
		want bool
	}{
		{"tcp", "udp", false}, {"tcp", "tcp", true}, {"udp", "udp", true}, {"http", "tcp", true},
		{"tcp+udp", "udp", true}, {"tcp", "tcp+udp", true}, {"tcp+udp", "tcp+udp", true},
	} {
		if got := protocolsOverlap(tt.a, tt.b); got != tt.want {
			t.Errorf("%s and %s = %v", tt.a, tt.b, got)
		}
	}
}
