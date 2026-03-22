package main

import (
	"crypto/rand"
	"crypto/rsa"
	"crypto/x509"
	"testing"
)

func TestServerHash_KnownVectors(t *testing.T) {
	// Known test vectors from wiki.vg / Minecraft protocol documentation.
	// These are the classic examples used to verify the signed-hex encoding.
	tests := []struct {
		name     string
		input    string
		expected string
	}{
		// "Notch" hashed produces a positive number
		{"Notch", "Notch", "4ed1f46bbe04bc756bcb17c0c7ce3e4632f06a48"},
		// "jeb_" hashed produces a negative number (starts with -)
		{"jeb_", "jeb_", "-7c9d5b0044c130109a5d7b5fb5c317c02b4e28c1"},
		// "simon" produces a positive hash
		{"simon", "simon", "88e16a1019277b15d58faf0541e11910eb756f6"},
	}

	for _, tc := range tests {
		t.Run(tc.name, func(t *testing.T) {
			// ServerHash with only serverID (empty shared secret and public key)
			got := ServerHash(tc.input, nil, nil)
			if got != tc.expected {
				t.Errorf("ServerHash(%q) = %q, want %q", tc.input, got, tc.expected)
			}
		})
	}
}

func TestRSAKeyGeneration(t *testing.T) {
	key, err := GenerateRSAKeyPair()
	if err != nil {
		t.Fatal(err)
	}

	if key.N.BitLen() != 1024 {
		t.Fatalf("expected 1024-bit key, got %d", key.N.BitLen())
	}

	// Verify we can encode the public key
	pubDER, err := EncodePublicKey(&key.PublicKey)
	if err != nil {
		t.Fatal(err)
	}
	if len(pubDER) == 0 {
		t.Fatal("empty public key DER encoding")
	}

	// Verify we can parse it back
	parsedKey, err := x509.ParsePKIXPublicKey(pubDER)
	if err != nil {
		t.Fatal(err)
	}
	if _, ok := parsedKey.(*rsa.PublicKey); !ok {
		t.Fatal("parsed key is not RSA")
	}
}

func TestVerifyToken(t *testing.T) {
	key, _ := GenerateRSAKeyPair()
	token, err := GenerateVerifyToken()
	if err != nil {
		t.Fatal(err)
	}

	if len(token) != 4 {
		t.Fatalf("verify token length: got %d, want 4", len(token))
	}

	// Encrypt with public key
	encrypted, err := rsa.EncryptPKCS1v15(rand.Reader, &key.PublicKey, token)
	if err != nil {
		t.Fatal(err)
	}

	// Decrypt with private key
	decrypted, err := rsa.DecryptPKCS1v15(nil, key, encrypted)
	if err != nil {
		t.Fatal(err)
	}

	if string(decrypted) != string(token) {
		t.Fatalf("token mismatch: got %x, want %x", decrypted, token)
	}
}

func TestUUIDFromMojangID(t *testing.T) {
	tests := []struct {
		input    string
		expected string
	}{
		{"069a79f444e94726a5befca90e38aaf5", "069a79f4-44e9-4726-a5be-fca90e38aaf5"},
		{"short", "short"}, // returns as-is if not 32 chars
	}

	for _, tc := range tests {
		got := UUIDFromMojangID(tc.input)
		if got != tc.expected {
			t.Errorf("UUIDFromMojangID(%q) = %q, want %q", tc.input, got, tc.expected)
		}
	}
}
