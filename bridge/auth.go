package main

import (
	"crypto/rand"
	"crypto/rsa"
	"crypto/sha1"
	"crypto/x509"
	"encoding/json"
	"fmt"
	"io"
	"math/big"
	"net/http"
	"strings"
)

// MojangProfile represents the response from Mojang's session server.
type MojangProfile struct {
	ID         string            `json:"id"` // UUID without dashes
	Name       string            `json:"name"`
	Properties []MojangProperty  `json:"properties"`
}

// MojangProperty represents a player property (e.g., skin data).
type MojangProperty struct {
	Name      string `json:"name"`
	Value     string `json:"value"`
	Signature string `json:"signature"`
}

// GenerateRSAKeyPair generates a 1024-bit RSA keypair for the proxy's encryption handshake.
func GenerateRSAKeyPair() (*rsa.PrivateKey, error) {
	return rsa.GenerateKey(rand.Reader, 1024)
}

// GenerateVerifyToken generates a random 4-byte verify token.
func GenerateVerifyToken() ([]byte, error) {
	token := make([]byte, 4)
	_, err := rand.Read(token)
	return token, err
}

// ServerHash computes the Minecraft-style server hash for session verification.
// This is SHA1(serverID + sharedSecret + publicKey) with Minecraft's non-standard
// signed-hex encoding (Java BigInteger style).
func ServerHash(serverID string, sharedSecret, publicKey []byte) string {
	h := sha1.New()
	h.Write([]byte(serverID))
	h.Write(sharedSecret)
	h.Write(publicKey)
	digest := h.Sum(nil)
	return minecraftHexDigest(digest)
}

// minecraftHexDigest converts a SHA1 hash to Minecraft's signed hex format.
// If the hash is negative (MSB set), it outputs '-' + hex(abs(twos_complement)).
func minecraftHexDigest(hash []byte) string {
	// Interpret as a signed big-endian integer
	n := new(big.Int).SetBytes(hash)

	// Check if negative (MSB of first byte is set)
	if hash[0]&0x80 != 0 {
		// Two's complement: subtract 2^160
		n.Sub(n, new(big.Int).Lsh(big.NewInt(1), 160))
	}

	return n.Text(16)
}

// VerifyWithMojang calls the Mojang session server to verify a player's session.
// Returns the player's profile on success.
func VerifyWithMojang(username, serverHash string) (*MojangProfile, error) {
	url := fmt.Sprintf("https://sessionserver.mojang.com/session/minecraft/hasJoined?username=%s&serverId=%s",
		username, serverHash)

	resp, err := http.Get(url)
	if err != nil {
		return nil, fmt.Errorf("mojang request failed: %w", err)
	}
	defer resp.Body.Close()

	if resp.StatusCode == 204 || resp.StatusCode == 404 {
		return nil, fmt.Errorf("mojang: session not found for %s (player may not have joined)", username)
	}
	if resp.StatusCode != 200 {
		body, _ := io.ReadAll(resp.Body)
		return nil, fmt.Errorf("mojang: unexpected status %d: %s", resp.StatusCode, body)
	}

	var profile MojangProfile
	if err := json.NewDecoder(resp.Body).Decode(&profile); err != nil {
		return nil, fmt.Errorf("mojang: decode response: %w", err)
	}

	return &profile, nil
}

// EncodePublicKey encodes an RSA public key in DER format (X.509 SubjectPublicKeyInfo).
func EncodePublicKey(key *rsa.PublicKey) ([]byte, error) {
	return x509.MarshalPKIXPublicKey(key)
}

// UUIDFromMojangID converts a Mojang UUID string (no dashes) to a standard UUID string.
func UUIDFromMojangID(id string) string {
	if len(id) != 32 {
		return id
	}
	return strings.ToLower(fmt.Sprintf("%s-%s-%s-%s-%s",
		id[0:8], id[8:12], id[12:16], id[16:20], id[20:32]))
}
