package main

import (
	"encoding/hex"
	"testing"
)

func TestParseSTUN(t *testing.T) {
	// The IPv4 example of RFC 5769, section 2.2: 192.0.2.1:32853
	msg, _ := hex.DecodeString("0101003c2112a442b7e7a701bc34d686fa87dfae" +
		"8022000b7465737420766563746f7220" + "002000080001a147e112a643" +
		"000800142b91f599fd9e90c38c7489f92af9ba53f06be7d7" + "80280004c07d4c96")
	if ip, err := parseSTUN(msg, msg[8:20]); err != nil || ip != "192.0.2.1" {
		t.Errorf("got %q, %v", ip, err)
	}
	if _, err := parseSTUN(msg, make([]byte, 12)); err == nil {
		t.Error("an answer to another request must fail")
	}
	for i := range msg { // cut short answers must not panic
		parseSTUN(msg[:i], msg[8:20])
	}
}

func TestAdvertisedAddresses(t *testing.T) {
	t.Setenv("BEDROCK_ADVERTISE_ADDRESSES", "play.example.com, 192.0.2.1:19133")
	if got := advertisedAddresses(); got != "play.example.com,192.0.2.1:19133" {
		t.Errorf("got %q", got)
	}
}
