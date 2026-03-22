package main

import (
	"bytes"
	"context"
	"crypto/rsa"
	"fmt"
	"log/slog"
	"net"
	"proxy/protocol"

	"github.com/google/uuid"
)

// startProxy creates a TCP listener and accepts client connections.
func startProxy(ctx context.Context, listenAddr, backendAddr string, onlineMode bool, state *GameState) {
	listener, err := net.Listen("tcp", listenAddr)
	if err != nil {
		slog.Error("failed to start listener", "error", err)
		return
	}
	defer listener.Close()

	slog.Info("proxy listening", "address", listenAddr, "backend", backendAddr, "online_mode", onlineMode)

	go func() {
		<-ctx.Done()
		listener.Close()
	}()

	// Generate RSA keypair once for online-mode
	var privateKey *rsa.PrivateKey
	if onlineMode {
		privateKey, err = GenerateRSAKeyPair()
		if err != nil {
			slog.Error("failed to generate RSA keypair", "error", err)
			return
		}
	}

	for {
		if ctx.Err() != nil {
			return
		}

		state.SetStatus(StatusWaitingForClient)

		conn, err := listener.Accept()
		if err != nil {
			if ctx.Err() != nil {
				return
			}
			slog.Error("accept error", "error", err)
			continue
		}

		slog.Info("client connected", "remote", conn.RemoteAddr())

		if err := handleSession(ctx, conn, backendAddr, onlineMode, privateKey, state); err != nil {
			slog.Error("session error", "error", err)
		}

		state.ClearSession()
		state.SetStatus(StatusDisconnected)
		slog.Info("session ended, waiting for new client")
	}
}

// handleSession manages one client→server relay session.
func handleSession(ctx context.Context, rawClient net.Conn, backendAddr string, onlineMode bool, privateKey *rsa.PrivateKey, state *GameState) error {
	defer rawClient.Close()
	state.SetStatus(StatusConnectingToServer)

	clientConn := protocol.NewConn(rawClient)

	// Step 1: Read client Handshake
	protocolVersion, serverAddr, serverPort, nextState, err := readHandshake(clientConn)
	if err != nil {
		return fmt.Errorf("read handshake: %w", err)
	}

	slog.Info("handshake received",
		"protocol_version", protocolVersion,
		"server_address", serverAddr,
		"server_port", serverPort,
		"next_state", nextState,
	)

	// Look up protocol version
	protoVer, ok := protocol.SupportedVersions[protocolVersion]
	if !ok {
		protoVer = protocol.DefaultVersion
		slog.Warn("unsupported protocol version, using default",
			"client_version", protocolVersion,
			"default_version", protoVer.Version,
		)
	}

	// Handle status ping (next_state=1)
	if nextState == protocol.StateStatus {
		return handleStatusPing(clientConn)
	}

	// Must be login (next_state=2)
	if nextState != protocol.StateLogin {
		return fmt.Errorf("unexpected next state: %d", nextState)
	}

	// Step 2: Read Login Start
	username, playerUUID, err := readLoginStart(clientConn)
	if err != nil {
		return fmt.Errorf("read login start: %w", err)
	}

	slog.Info("login start", "username", username, "uuid", playerUUID)

	// Step 3: Online-mode encryption
	if onlineMode && privateKey != nil {
		_, playerUUID, err = performEncryption(clientConn, privateKey, username, protoVer)
		if err != nil {
			return fmt.Errorf("encryption: %w", err)
		}
		slog.Info("encryption enabled", "username", username, "uuid", playerUUID)
	}

	// Step 4: Connect to backend
	backendRaw, err := net.Dial("tcp", backendAddr)
	if err != nil {
		sendDisconnect(clientConn, protoVer.DisconnectLogin, fmt.Sprintf("Backend server unavailable: %v", err))
		return fmt.Errorf("dial backend: %w", err)
	}
	defer backendRaw.Close()

	serverConn := protocol.NewConn(backendRaw)

	// Send Handshake to backend
	if err := writeHandshake(serverConn, protocolVersion, backendAddr, protoVer); err != nil {
		return fmt.Errorf("write backend handshake: %w", err)
	}

	// Send Login Start to backend
	if err := writeLoginStart(serverConn, username, playerUUID, protoVer); err != nil {
		return fmt.Errorf("write backend login start: %w", err)
	}

	// Step 5: Handle backend login response
	if err := handleBackendLogin(serverConn, protoVer); err != nil {
		sendDisconnect(clientConn, protoVer.DisconnectLogin, fmt.Sprintf("Backend login failed: %v", err))
		return fmt.Errorf("backend login: %w", err)
	}

	// Step 6: Send compression + login success to client
	compressionThreshold := int32(256)
	if err := sendSetCompression(clientConn, compressionThreshold, protoVer); err != nil {
		return fmt.Errorf("send set compression: %w", err)
	}
	clientConn.EnableCompression(compressionThreshold)

	if err := sendLoginSuccess(clientConn, playerUUID, username, protoVer); err != nil {
		return fmt.Errorf("send login success: %w", err)
	}

	// Wait for Login Acknowledged from client
	ackID, _, err := clientConn.ReadPacket()
	if err != nil {
		return fmt.Errorf("read login acknowledged: %w", err)
	}
	if ackID != protoVer.LoginAcknowledged {
		return fmt.Errorf("expected Login Acknowledged (0x%02x), got 0x%02x", protoVer.LoginAcknowledged, ackID)
	}

	slog.Info("login complete, entering configuration state")

	// Step 7: Forward Configuration packets bidirectionally
	if err := forwardConfiguration(clientConn, serverConn, protoVer); err != nil {
		return fmt.Errorf("configuration: %w", err)
	}

	slog.Info("configuration complete, entering play state")

	// Step 8: Set up state and relay
	sender := &proxySender{conn: serverConn, proto: protoVer}
	state.SetSender(sender)
	state.SetIdentity(username, playerUUID, 0) // entityID set from Login Play packet
	state.SetStatus(StatusConnected)

	// Bidirectional packet relay with interception
	sessionCtx, sessionCancel := context.WithCancel(ctx)
	defer sessionCancel()

	done := make(chan struct{}, 2)

	// client → server
	go func() {
		defer func() { done <- struct{}{} }()
		relayPackets(sessionCtx, clientConn, serverConn, func(id int32, payload []byte) {
			interceptServerbound(id, payload, state)
		})
	}()

	// server → client
	go func() {
		defer func() { done <- struct{}{} }()
		relayPackets(sessionCtx, serverConn, clientConn, func(id int32, payload []byte) {
			interceptClientbound(id, payload, state)
		})
	}()

	select {
	case <-done:
	case <-ctx.Done():
	}

	sessionCancel()
	serverConn.Close()
	clientConn.Close()

	return nil
}

// relayPackets reads packets from src and writes them to dst, calling intercept for each.
func relayPackets(ctx context.Context, src, dst *protocol.Conn, intercept func(int32, []byte)) {
	for {
		if ctx.Err() != nil {
			return
		}
		packetID, payload, err := src.ReadPacket()
		if err != nil {
			return
		}
		intercept(packetID, payload)

		// Reconstruct the raw packet data (packetID + payload) for forwarding
		var raw bytes.Buffer
		protocol.WriteVarInt(&raw, packetID)
		raw.Write(payload)

		if err := dst.WriteRawPacket(raw.Bytes()); err != nil {
			return
		}
	}
}

// handleStatusPing handles status/ping requests (server list).
func handleStatusPing(conn *protocol.Conn) error {
	// Read Status Request
	_, _, err := conn.ReadPacket()
	if err != nil {
		return err
	}

	// Send Status Response
	response := `{"version":{"name":"MCProxy","protocol":769},"players":{"max":1,"online":0},"description":{"text":"Minecraft Java Proxy"}}`
	var payload bytes.Buffer
	protocol.WriteString(&payload, response)
	if err := conn.WritePacket(0x00, payload.Bytes()); err != nil {
		return err
	}

	// Read Ping Request
	pingID, pingPayload, err := conn.ReadPacket()
	if err != nil {
		return err
	}
	_ = pingID

	// Send Pong Response
	return conn.WritePacket(0x01, pingPayload)
}

// readHandshake reads the Handshake packet from a client.
func readHandshake(conn *protocol.Conn) (protocolVersion int32, serverAddr string, serverPort uint16, nextState int32, err error) {
	packetID, payload, err := conn.ReadPacket()
	if err != nil {
		return 0, "", 0, 0, err
	}
	if packetID != 0x00 {
		return 0, "", 0, 0, fmt.Errorf("expected handshake (0x00), got 0x%02x", packetID)
	}

	r := bytes.NewReader(payload)
	protocolVersion, err = protocol.ReadVarInt(r)
	if err != nil {
		return
	}
	serverAddr, err = protocol.ReadString(r)
	if err != nil {
		return
	}
	port, err := protocol.ReadInt16(r)
	if err != nil {
		return 0, "", 0, 0, err
	}
	serverPort = uint16(port)
	nextState, err = protocol.ReadVarInt(r)
	return
}

// readLoginStart reads the Login Start packet from a client.
func readLoginStart(conn *protocol.Conn) (username string, playerUUID uuid.UUID, err error) {
	packetID, payload, err := conn.ReadPacket()
	if err != nil {
		return "", uuid.UUID{}, err
	}
	if packetID != 0x00 {
		return "", uuid.UUID{}, fmt.Errorf("expected login start (0x00), got 0x%02x", packetID)
	}

	r := bytes.NewReader(payload)
	username, err = protocol.ReadString(r)
	if err != nil {
		return
	}
	playerUUID, err = protocol.ReadUUID(r)
	return
}

// performEncryption handles the encryption handshake with the client.
func performEncryption(conn *protocol.Conn, privateKey *rsa.PrivateKey, username string, proto *protocol.ProtocolVersion) ([]byte, uuid.UUID, error) {
	pubKeyDER, err := EncodePublicKey(&privateKey.PublicKey)
	if err != nil {
		return nil, uuid.UUID{}, fmt.Errorf("encode public key: %w", err)
	}

	verifyToken, err := GenerateVerifyToken()
	if err != nil {
		return nil, uuid.UUID{}, fmt.Errorf("generate verify token: %w", err)
	}

	// Send Encryption Request
	var payload bytes.Buffer
	protocol.WriteString(&payload, "")          // Server ID (empty)
	protocol.WriteVarInt(&payload, int32(len(pubKeyDER)))
	payload.Write(pubKeyDER)
	protocol.WriteVarInt(&payload, int32(len(verifyToken)))
	payload.Write(verifyToken)
	protocol.WriteBool(&payload, true) // Should authenticate

	if err := conn.WritePacket(proto.EncryptionRequest, payload.Bytes()); err != nil {
		return nil, uuid.UUID{}, fmt.Errorf("send encryption request: %w", err)
	}

	// Read Encryption Response
	respID, respPayload, err := conn.ReadPacket()
	if err != nil {
		return nil, uuid.UUID{}, fmt.Errorf("read encryption response: %w", err)
	}
	if respID != proto.EncryptionResponse {
		return nil, uuid.UUID{}, fmt.Errorf("expected encryption response (0x%02x), got 0x%02x", proto.EncryptionResponse, respID)
	}

	r := bytes.NewReader(respPayload)

	// Read encrypted shared secret
	secretLen, err := protocol.ReadVarInt(r)
	if err != nil {
		return nil, uuid.UUID{}, err
	}
	encryptedSecret := make([]byte, secretLen)
	r.Read(encryptedSecret)

	// Read encrypted verify token
	tokenLen, err := protocol.ReadVarInt(r)
	if err != nil {
		return nil, uuid.UUID{}, err
	}
	encryptedToken := make([]byte, tokenLen)
	r.Read(encryptedToken)

	// Decrypt shared secret
	sharedSecret, err := rsa.DecryptPKCS1v15(nil, privateKey, encryptedSecret)
	if err != nil {
		return nil, uuid.UUID{}, fmt.Errorf("decrypt shared secret: %w", err)
	}

	// Decrypt and verify token
	decryptedToken, err := rsa.DecryptPKCS1v15(nil, privateKey, encryptedToken)
	if err != nil {
		return nil, uuid.UUID{}, fmt.Errorf("decrypt verify token: %w", err)
	}
	if !bytes.Equal(decryptedToken, verifyToken) {
		return nil, uuid.UUID{}, fmt.Errorf("verify token mismatch")
	}

	// Verify with Mojang
	serverHash := ServerHash("", sharedSecret, pubKeyDER)
	profile, err := VerifyWithMojang(username, serverHash)
	if err != nil {
		return nil, uuid.UUID{}, fmt.Errorf("mojang verification: %w", err)
	}

	playerUUID, err := uuid.Parse(UUIDFromMojangID(profile.ID))
	if err != nil {
		return nil, uuid.UUID{}, fmt.Errorf("parse uuid: %w", err)
	}

	// Enable encryption
	if err := conn.EnableEncryption(sharedSecret); err != nil {
		return nil, uuid.UUID{}, fmt.Errorf("enable encryption: %w", err)
	}

	return sharedSecret, playerUUID, nil
}

// writeHandshake sends a Handshake packet to the backend server.
func writeHandshake(conn *protocol.Conn, protocolVersion int32, addr string, proto *protocol.ProtocolVersion) error {
	// Parse host and port from address
	host, port, _ := net.SplitHostPort(addr)
	if host == "" {
		host = addr
	}

	var payload bytes.Buffer
	protocol.WriteVarInt(&payload, protocolVersion)
	protocol.WriteString(&payload, host)
	protocol.WriteInt16(&payload, int16(parsePort(port)))
	protocol.WriteVarInt(&payload, int32(protocol.StateLogin))

	return conn.WritePacket(proto.Handshake, payload.Bytes())
}

// writeLoginStart sends a Login Start packet to the backend server.
func writeLoginStart(conn *protocol.Conn, username string, playerUUID uuid.UUID, proto *protocol.ProtocolVersion) error {
	var payload bytes.Buffer
	protocol.WriteString(&payload, username)
	protocol.WriteUUID(&payload, playerUUID)

	return conn.WritePacket(proto.LoginStart, payload.Bytes())
}

// handleBackendLogin processes the backend server's login response.
func handleBackendLogin(conn *protocol.Conn, proto *protocol.ProtocolVersion) error {
	for {
		packetID, payload, err := conn.ReadPacket()
		if err != nil {
			return fmt.Errorf("read backend packet: %w", err)
		}

		switch packetID {
		case proto.SetCompression:
			// Read threshold and enable compression
			r := bytes.NewReader(payload)
			threshold, err := protocol.ReadVarInt(r)
			if err != nil {
				return fmt.Errorf("read compression threshold: %w", err)
			}
			conn.EnableCompression(threshold)
			slog.Info("backend compression enabled", "threshold", threshold)

		case proto.LoginSuccess:
			// Login successful — send Login Acknowledged
			slog.Info("backend login success")
			return conn.WritePacket(proto.LoginAcknowledged, nil)

		case proto.DisconnectLogin:
			r := bytes.NewReader(payload)
			reason, _ := protocol.ReadString(r)
			return fmt.Errorf("backend disconnected: %s", reason)

		case proto.LoginPluginRequest:
			// Respond with "not understood" (empty payload, success=false)
			r := bytes.NewReader(payload)
			messageID, _ := protocol.ReadVarInt(r)
			var resp bytes.Buffer
			protocol.WriteVarInt(&resp, messageID)
			protocol.WriteBool(&resp, false) // Not handled
			conn.WritePacket(proto.LoginPluginResponse, resp.Bytes())

		default:
			slog.Warn("unexpected backend login packet", "id", fmt.Sprintf("0x%02x", packetID))
		}
	}
}

// forwardConfiguration forwards Configuration packets between client and server.
func forwardConfiguration(client, server *protocol.Conn, proto *protocol.ProtocolVersion) error {
	clientDone := false
	serverDone := false

	// We need to forward packets in both directions until both sides finish configuration.
	// Use two goroutines.
	errCh := make(chan error, 2)

	// server → client (until server sends Finish Configuration)
	go func() {
		for {
			packetID, payload, err := server.ReadPacket()
			if err != nil {
				errCh <- fmt.Errorf("read server config: %w", err)
				return
			}

			// Forward to client
			var raw bytes.Buffer
			protocol.WriteVarInt(&raw, packetID)
			raw.Write(payload)
			if err := client.WriteRawPacket(raw.Bytes()); err != nil {
				errCh <- fmt.Errorf("write client config: %w", err)
				return
			}

			if packetID == proto.FinishConfiguration {
				serverDone = true
				errCh <- nil
				return
			}
		}
	}()

	// client → server (until client sends Ack Finish Config)
	go func() {
		for {
			packetID, payload, err := client.ReadPacket()
			if err != nil {
				errCh <- fmt.Errorf("read client config: %w", err)
				return
			}

			// Forward to server
			var raw bytes.Buffer
			protocol.WriteVarInt(&raw, packetID)
			raw.Write(payload)
			if err := server.WriteRawPacket(raw.Bytes()); err != nil {
				errCh <- fmt.Errorf("write server config: %w", err)
				return
			}

			if packetID == proto.AckFinishConfig {
				clientDone = true
				errCh <- nil
				return
			}
		}
	}()

	// Wait for both sides
	for i := 0; i < 2; i++ {
		if err := <-errCh; err != nil {
			return err
		}
	}

	if !clientDone || !serverDone {
		return fmt.Errorf("configuration incomplete: clientDone=%v serverDone=%v", clientDone, serverDone)
	}

	return nil
}

// sendSetCompression sends the Set Compression packet to the client.
func sendSetCompression(conn *protocol.Conn, threshold int32, proto *protocol.ProtocolVersion) error {
	var payload bytes.Buffer
	protocol.WriteVarInt(&payload, threshold)
	return conn.WritePacket(proto.SetCompression, payload.Bytes())
}

// sendLoginSuccess sends the Login Success packet to the client.
func sendLoginSuccess(conn *protocol.Conn, playerUUID uuid.UUID, username string, proto *protocol.ProtocolVersion) error {
	var payload bytes.Buffer
	protocol.WriteUUID(&payload, playerUUID)
	protocol.WriteString(&payload, username)
	protocol.WriteVarInt(&payload, 0) // Number of properties

	return conn.WritePacket(proto.LoginSuccess, payload.Bytes())
}

// sendDisconnect sends a disconnect packet with a reason message.
func sendDisconnect(conn *protocol.Conn, packetID int32, reason string) {
	chatJSON := fmt.Sprintf(`{"text":"%s"}`, reason)
	var payload bytes.Buffer
	protocol.WriteString(&payload, chatJSON)
	conn.WritePacket(packetID, payload.Bytes())
}

// proxySender implements PacketSender for forwarding to the backend server.
type proxySender struct {
	conn  *protocol.Conn
	proto *protocol.ProtocolVersion
}

func (s *proxySender) SendChat(message string) error {
	var payload bytes.Buffer
	protocol.WriteString(&payload, message)
	// Timestamp (instant) - 8 bytes
	protocol.WriteInt64(&payload, 0)
	// Salt - 8 bytes
	protocol.WriteInt64(&payload, 0)
	// Has signature - false
	protocol.WriteBool(&payload, false)
	// Message count (seen messages) - VarInt 0
	protocol.WriteVarInt(&payload, 0)
	// Acknowledged bitset - 0 bytes (fixed bitset of 0 length encoded as raw bytes)
	payload.Write(make([]byte, 3)) // 20-bit acknowledged bitset = 3 bytes

	return s.conn.WritePacket(s.proto.ChatMessage, payload.Bytes())
}

func (s *proxySender) SendCommand(command string) error {
	var payload bytes.Buffer
	protocol.WriteString(&payload, command)

	return s.conn.WritePacket(s.proto.ChatCommand, payload.Bytes())
}

func (s *proxySender) Close() error {
	return s.conn.Close()
}

// parsePort parses a port string to int, defaulting to 25565.
func parsePort(s string) int {
	var port int
	fmt.Sscanf(s, "%d", &port)
	if port == 0 {
		return 25565
	}
	return port
}
