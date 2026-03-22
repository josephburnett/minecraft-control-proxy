package main

import (
	"bytes"
	"context"
	"net"
	"proxy/protocol"
	"testing"

	"github.com/google/uuid"
)

func TestHandshake_ReadWrite(t *testing.T) {
	client, server := net.Pipe()
	defer client.Close()
	defer server.Close()

	cConn := protocol.NewConn(client)
	sConn := protocol.NewConn(server)

	proto := protocol.DefaultVersion

	// Write handshake from client
	go func() {
		writeHandshake(cConn, 769, "localhost:25566", proto)
	}()

	// Read handshake on server side
	protoVer, addr, port, nextState, err := readHandshake(sConn)
	if err != nil {
		t.Fatal(err)
	}
	if protoVer != 769 {
		t.Fatalf("protocol version: got %d, want 769", protoVer)
	}
	if addr != "localhost" {
		t.Fatalf("address: got %q, want %q", addr, "localhost")
	}
	_ = port
	if nextState != protocol.StateLogin {
		t.Fatalf("next state: got %d, want %d", nextState, protocol.StateLogin)
	}
}

func TestLoginStart_ReadWrite(t *testing.T) {
	client, server := net.Pipe()
	defer client.Close()
	defer server.Close()

	cConn := protocol.NewConn(client)
	sConn := protocol.NewConn(server)

	proto := protocol.DefaultVersion
	testUUID := uuid.MustParse("12345678-1234-1234-1234-123456789abc")

	go func() {
		writeLoginStart(cConn, "TestPlayer", testUUID, proto)
	}()

	username, playerUUID, err := readLoginStart(sConn)
	if err != nil {
		t.Fatal(err)
	}
	if username != "TestPlayer" {
		t.Fatalf("username: got %q, want %q", username, "TestPlayer")
	}
	if playerUUID != testUUID {
		t.Fatalf("uuid: got %s, want %s", playerUUID, testUUID)
	}
}

func TestPacketRelay(t *testing.T) {
	// Create two pipe pairs simulating client↔proxy and proxy↔backend
	clientSide, proxyClient := net.Pipe()
	proxyServer, backendSide := net.Pipe()
	defer clientSide.Close()
	defer proxyClient.Close()
	defer proxyServer.Close()
	defer backendSide.Close()

	src := protocol.NewConn(proxyClient)
	dst := protocol.NewConn(proxyServer)

	// Client sends a packet through relay
	clientConn := protocol.NewConn(clientSide)
	backendConn := protocol.NewConn(backendSide)

	testPayload := []byte("hello from client")
	testID := int32(0x42)

	// Start relay in background
	intercepted := make(chan int32, 1)
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	go relayPackets(ctx, src, dst, func(id int32, payload []byte) {
		select {
		case intercepted <- id:
		default:
		}
	})

	// Send from client
	go func() {
		clientConn.WritePacket(testID, testPayload)
	}()

	// Read on backend
	gotID, gotPayload, err := backendConn.ReadPacket()
	if err != nil {
		t.Fatal(err)
	}
	if gotID != testID {
		t.Fatalf("packet ID: got 0x%02x, want 0x%02x", gotID, testID)
	}
	if !bytes.Equal(gotPayload, testPayload) {
		t.Fatalf("payload: got %q, want %q", gotPayload, testPayload)
	}

	// Verify intercept was called
	select {
	case id := <-intercepted:
		if id != testID {
			t.Fatalf("intercepted ID: got 0x%02x, want 0x%02x", id, testID)
		}
	default:
		t.Fatal("intercept function was not called")
	}
}

func TestStatusPing(t *testing.T) {
	client, server := net.Pipe()
	defer client.Close()
	defer server.Close()

	clientConn := protocol.NewConn(client)
	serverConn := protocol.NewConn(server)

	// Handle status ping in background
	errCh := make(chan error, 1)
	go func() {
		errCh <- handleStatusPing(serverConn)
	}()

	// Send Status Request
	clientConn.WritePacket(0x00, nil)

	// Read Status Response
	respID, respPayload, err := clientConn.ReadPacket()
	if err != nil {
		t.Fatal(err)
	}
	if respID != 0x00 {
		t.Fatalf("status response ID: got 0x%02x, want 0x00", respID)
	}
	r := bytes.NewReader(respPayload)
	jsonStr, _ := protocol.ReadString(r)
	if !bytes.Contains([]byte(jsonStr), []byte("MCProxy")) {
		t.Fatalf("status response missing MCProxy: %s", jsonStr)
	}

	// Send Ping
	pingPayload := []byte{0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08}
	clientConn.WritePacket(0x01, pingPayload)

	// Read Pong
	pongID, pongPayload, err := clientConn.ReadPacket()
	if err != nil {
		t.Fatal(err)
	}
	if pongID != 0x01 {
		t.Fatalf("pong ID: got 0x%02x, want 0x01", pongID)
	}
	if !bytes.Equal(pongPayload, pingPayload) {
		t.Fatalf("pong payload mismatch")
	}

	if err := <-errCh; err != nil {
		t.Fatal(err)
	}
}

func TestSendDisconnect(t *testing.T) {
	client, server := net.Pipe()
	defer client.Close()
	defer server.Close()

	sConn := protocol.NewConn(server)
	cConn := protocol.NewConn(client)

	go func() {
		sendDisconnect(sConn, 0x00, "Test disconnect")
	}()

	packetID, payload, err := cConn.ReadPacket()
	if err != nil {
		t.Fatal(err)
	}
	if packetID != 0x00 {
		t.Fatalf("disconnect packet ID: got 0x%02x, want 0x00", packetID)
	}
	r := bytes.NewReader(payload)
	reason, _ := protocol.ReadString(r)
	if !bytes.Contains([]byte(reason), []byte("Test disconnect")) {
		t.Fatalf("disconnect reason: %s", reason)
	}
}
