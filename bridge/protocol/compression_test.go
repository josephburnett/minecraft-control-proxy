package protocol

import (
	"bytes"
	"crypto/rand"
	"testing"
)

func TestCompress_RoundTrip(t *testing.T) {
	// Use compressible data (repeated pattern)
	data := bytes.Repeat([]byte("Hello Minecraft Protocol! "), 100)

	compressed, err := CompressPacket(data, 256)
	if err != nil {
		t.Fatal(err)
	}

	decompressed, err := DecompressPacket(compressed)
	if err != nil {
		t.Fatal(err)
	}

	if !bytes.Equal(decompressed, data) {
		t.Fatalf("round-trip failed: got %d bytes, want %d bytes", len(decompressed), len(data))
	}
}

func TestCompress_BelowThreshold(t *testing.T) {
	data := []byte("short")
	threshold := int32(256)

	compressed, err := CompressPacket(data, threshold)
	if err != nil {
		t.Fatal(err)
	}

	// Should start with VarInt(0) followed by the raw data
	decompressed, err := DecompressPacket(compressed)
	if err != nil {
		t.Fatal(err)
	}

	if !bytes.Equal(decompressed, data) {
		t.Fatalf("below threshold: got %x, want %x", decompressed, data)
	}

	// Verify the first byte is 0 (VarInt encoding of 0 = no compression)
	if compressed[0] != 0x00 {
		t.Fatalf("expected first byte 0x00 (data length = 0), got 0x%02x", compressed[0])
	}
}

func TestCompress_AboveThreshold(t *testing.T) {
	data := bytes.Repeat([]byte("ABCDEFGHIJ"), 50) // 500 bytes
	threshold := int32(256)

	compressed, err := CompressPacket(data, threshold)
	if err != nil {
		t.Fatal(err)
	}

	// First VarInt should be the uncompressed data length (500), not 0
	r := bytes.NewReader(compressed)
	dataLen, err := ReadVarInt(r)
	if err != nil {
		t.Fatal(err)
	}
	if dataLen != int32(len(data)) {
		t.Fatalf("data length field: got %d, want %d", dataLen, len(data))
	}

	// Compressed data should be smaller than original
	if len(compressed) >= len(data) {
		t.Logf("warning: compressed size (%d) >= original (%d), but this can happen for random data", len(compressed), len(data))
	}

	// Round-trip should work
	decompressed, err := DecompressPacket(compressed)
	if err != nil {
		t.Fatal(err)
	}
	if !bytes.Equal(decompressed, data) {
		t.Fatal("above threshold round-trip failed")
	}
}

func TestCompress_EmptyPayload(t *testing.T) {
	data := []byte{}

	compressed, err := CompressPacket(data, 256)
	if err != nil {
		t.Fatal(err)
	}

	decompressed, err := DecompressPacket(compressed)
	if err != nil {
		t.Fatal(err)
	}

	if len(decompressed) != 0 {
		t.Fatalf("expected empty, got %d bytes", len(decompressed))
	}
}

func TestCompress_RandomData(t *testing.T) {
	data := make([]byte, 1000)
	rand.Read(data)

	compressed, err := CompressPacket(data, 256)
	if err != nil {
		t.Fatal(err)
	}

	decompressed, err := DecompressPacket(compressed)
	if err != nil {
		t.Fatal(err)
	}

	if !bytes.Equal(decompressed, data) {
		t.Fatal("random data round-trip failed")
	}
}
