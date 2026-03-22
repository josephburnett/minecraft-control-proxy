package protocol

import (
	"bytes"
	"crypto/rand"
	"net"
	"testing"
)

func TestConn_ReadWritePacket_NoEncryption(t *testing.T) {
	client, server := net.Pipe()
	defer client.Close()
	defer server.Close()

	cConn := NewConn(client)
	sConn := NewConn(server)

	payload := []byte("hello world")
	packetID := int32(0x42)

	// Write in a goroutine to avoid deadlock
	go func() {
		if err := cConn.WritePacket(packetID, payload); err != nil {
			t.Errorf("write: %v", err)
		}
	}()

	gotID, gotPayload, err := sConn.ReadPacket()
	if err != nil {
		t.Fatal(err)
	}
	if gotID != packetID {
		t.Fatalf("packet ID: got 0x%02x, want 0x%02x", gotID, packetID)
	}
	if !bytes.Equal(gotPayload, payload) {
		t.Fatalf("payload: got %x, want %x", gotPayload, payload)
	}
}

func TestConn_ReadWritePacket_WithEncryption(t *testing.T) {
	client, server := net.Pipe()
	defer client.Close()
	defer server.Close()

	cConn := NewConn(client)
	sConn := NewConn(server)

	secret := make([]byte, 16)
	rand.Read(secret)

	if err := cConn.EnableEncryption(secret); err != nil {
		t.Fatal(err)
	}
	if err := sConn.EnableEncryption(secret); err != nil {
		t.Fatal(err)
	}

	payload := []byte("encrypted payload test")
	packetID := int32(0x0A)

	go func() {
		if err := cConn.WritePacket(packetID, payload); err != nil {
			t.Errorf("write: %v", err)
		}
	}()

	gotID, gotPayload, err := sConn.ReadPacket()
	if err != nil {
		t.Fatal(err)
	}
	if gotID != packetID {
		t.Fatalf("packet ID: got 0x%02x, want 0x%02x", gotID, packetID)
	}
	if !bytes.Equal(gotPayload, payload) {
		t.Fatalf("payload mismatch")
	}
}

func TestConn_ReadWritePacket_WithCompression(t *testing.T) {
	client, server := net.Pipe()
	defer client.Close()
	defer server.Close()

	cConn := NewConn(client)
	sConn := NewConn(server)

	cConn.EnableCompression(256)
	sConn.EnableCompression(256)

	// Test packet below threshold
	smallPayload := []byte("small")
	go func() {
		cConn.WritePacket(0x01, smallPayload)
	}()

	gotID, gotPayload, err := sConn.ReadPacket()
	if err != nil {
		t.Fatal(err)
	}
	if gotID != 0x01 || !bytes.Equal(gotPayload, smallPayload) {
		t.Fatalf("small packet: id=0x%02x payload=%x", gotID, gotPayload)
	}

	// Test packet above threshold
	largePayload := bytes.Repeat([]byte("A"), 500)
	go func() {
		cConn.WritePacket(0x02, largePayload)
	}()

	gotID, gotPayload, err = sConn.ReadPacket()
	if err != nil {
		t.Fatal(err)
	}
	if gotID != 0x02 || !bytes.Equal(gotPayload, largePayload) {
		t.Fatalf("large packet: id=0x%02x payload length=%d (want %d)", gotID, len(gotPayload), len(largePayload))
	}
}

func TestConn_ReadWritePacket_EncryptionAndCompression(t *testing.T) {
	client, server := net.Pipe()
	defer client.Close()
	defer server.Close()

	cConn := NewConn(client)
	sConn := NewConn(server)

	secret := make([]byte, 16)
	rand.Read(secret)

	cConn.EnableEncryption(secret)
	sConn.EnableEncryption(secret)
	cConn.EnableCompression(256)
	sConn.EnableCompression(256)

	payload := bytes.Repeat([]byte("encrypted+compressed "), 50)
	packetID := int32(0x13)

	go func() {
		cConn.WritePacket(packetID, payload)
	}()

	gotID, gotPayload, err := sConn.ReadPacket()
	if err != nil {
		t.Fatal(err)
	}
	if gotID != packetID {
		t.Fatalf("packet ID: got 0x%02x, want 0x%02x", gotID, packetID)
	}
	if !bytes.Equal(gotPayload, payload) {
		t.Fatalf("payload mismatch: got %d bytes, want %d", len(gotPayload), len(payload))
	}
}

func TestConn_LargePacket(t *testing.T) {
	client, server := net.Pipe()
	defer client.Close()
	defer server.Close()

	cConn := NewConn(client)
	sConn := NewConn(server)

	// 1MB payload
	payload := make([]byte, 1024*1024)
	rand.Read(payload)

	go func() {
		cConn.WritePacket(0x20, payload)
	}()

	gotID, gotPayload, err := sConn.ReadPacket()
	if err != nil {
		t.Fatal(err)
	}
	if gotID != 0x20 {
		t.Fatalf("packet ID: got 0x%02x, want 0x20", gotID)
	}
	if !bytes.Equal(gotPayload, payload) {
		t.Fatal("large packet payload mismatch")
	}
}

func TestConn_MultiplePackets(t *testing.T) {
	client, server := net.Pipe()
	defer client.Close()
	defer server.Close()

	cConn := NewConn(client)
	sConn := NewConn(server)

	packets := []struct {
		id      int32
		payload []byte
	}{
		{0x01, []byte("first")},
		{0x02, []byte("second")},
		{0x03, []byte("third")},
	}

	go func() {
		for _, p := range packets {
			cConn.WritePacket(p.id, p.payload)
		}
	}()

	for _, expected := range packets {
		gotID, gotPayload, err := sConn.ReadPacket()
		if err != nil {
			t.Fatal(err)
		}
		if gotID != expected.id || !bytes.Equal(gotPayload, expected.payload) {
			t.Fatalf("packet: got id=0x%02x, want 0x%02x", gotID, expected.id)
		}
	}
}
