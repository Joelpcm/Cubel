package webhook

import (
	"context"
	"errors"
	"fmt"
	"net"
	"net/http"
	"net/netip"
	"syscall"
	"time"
)

var errBlockedAddress = errors.New("webhooks cannot reach this machine itself, link-local or cloud metadata addresses")

// Metadata services of clouds outside the link-local ranges
var metadataAddrs = []netip.Addr{
	netip.MustParseAddr("fd00:ec2::254"),
	netip.MustParseAddr("100.100.100.200"),
}

// blocked reports whether an address must not receive webhooks. The local
// network is allowed: many people run their automations there.
func blocked(addr netip.Addr) bool {
	addr = addr.Unmap().WithZone("")
	if !addr.IsValid() || addr.IsUnspecified() || addr.IsLoopback() || addr.IsMulticast() || addr.IsLinkLocalUnicast() {
		return true
	}
	for _, metadata := range metadataAddrs {
		if addr == metadata {
			return true
		}
	}
	return false
}

// newClient returns a client that checks every address it connects to, after
// resolving its name, so neither DNS nor redirects can get around it.
func newClient(timeout time.Duration) *http.Client {
	dialer := &net.Dialer{
		Timeout: 10 * time.Second,
		ControlContext: func(_ context.Context, _, address string, _ syscall.RawConn) error {
			target, err := netip.ParseAddrPort(address)
			if err != nil {
				return fmt.Errorf("unexpected address %q: %w", address, err)
			}
			if blocked(target.Addr()) {
				return errBlockedAddress
			}
			return nil
		},
	}
	return &http.Client{
		Timeout: timeout,
		// One delivery per client: idle connections would never be used again
		Transport: &http.Transport{DialContext: dialer.DialContext, DisableKeepAlives: true, TLSHandshakeTimeout: 10 * time.Second},
	}
}
