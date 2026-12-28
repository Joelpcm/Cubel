package webhook

import (
	"context"
	"net/http"
	"net/http/httptest"
	"net/netip"
	"strings"
	"testing"
)

func TestBlocked(t *testing.T) {
	for address, want := range map[string]bool{
		"127.0.0.1": true, "127.8.8.8": true, "::1": true, "::ffff:127.0.0.1": true, "0.0.0.0": true, "::": true,
		"169.254.169.254": true, "fe80::1": true, "fd00:ec2::254": true, "100.100.100.200": true, "224.0.0.1": true,
		"192.168.1.10": false, "10.0.0.5": false, "fd12::1": false, "162.159.128.233": false,
	} {
		if got := blocked(netip.MustParseAddr(address)); got != want {
			t.Errorf("blocked(%s) = %v", address, got)
		}
	}
}

func TestDeliverRefusesThisMachine(t *testing.T) {
	called := false
	server := httptest.NewServer(http.HandlerFunc(func(http.ResponseWriter, *http.Request) { called = true }))
	defer server.Close()
	for _, url := range []string{server.URL, strings.Replace(server.URL, "127.0.0.1", "localhost", 1)} {
		result := Deliver(context.Background(), Config{URL: url}, &Payload{Event: "test"})
		if result.Success || called || !strings.Contains(result.ErrorMessage, errBlockedAddress.Error()) {
			t.Errorf("%s: %+v", url, result)
		}
	}
}
