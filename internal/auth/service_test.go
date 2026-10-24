package auth

import "testing"

func TestExtractIP(t *testing.T) {
	tests := []struct {
		name string
		addr string
		want string
	}{
		{name: "ipv4 host port", addr: "127.0.0.1:1080", want: "127.0.0.1"},
		{name: "ipv6 host port", addr: "[::1]:1080", want: "::1"},
		{name: "plain ipv4", addr: "10.0.0.2", want: "10.0.0.2"},
		{name: "bracketed ipv6", addr: "[2001:db8::1]", want: "2001:db8::1"},
	}

	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			if got := extractIP(tt.addr); got != tt.want {
				t.Fatalf("extractIP(%q) = %q, want %q", tt.addr, got, tt.want)
			}
		})
	}
}
