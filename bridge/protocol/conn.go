package protocol

import (
	"bufio"
	"bytes"
	"crypto/cipher"
	"fmt"
	"io"
	"net"
	"sync"
	"time"
)

// Conn wraps a net.Conn with Minecraft protocol framing, encryption, and compression.
type Conn struct {
	raw    net.Conn
	reader *bufio.Reader

	mu sync.Mutex // protects writes

	// Encryption streams (nil until enabled)
	encrypt cipher.Stream
	decrypt cipher.Stream

	// Compression threshold (-1 = disabled)
	compressionThreshold int32
}

// NewConn wraps a net.Conn for Minecraft protocol communication.
func NewConn(conn net.Conn) *Conn {
	return &Conn{
		raw:                  conn,
		reader:               bufio.NewReaderSize(conn, 1024*1024), // 1MB buffer for large packets
		compressionThreshold: -1,
	}
}

// EnableEncryption enables AES/CFB8 encryption on the connection.
// Both reading and writing will be encrypted after this call.
func (c *Conn) EnableEncryption(sharedSecret []byte) error {
	encrypt, decrypt, err := NewAESCFB8(sharedSecret)
	if err != nil {
		return err
	}

	// Wrap the reader with a decrypting stream reader
	c.decrypt = decrypt
	c.reader = bufio.NewReaderSize(&cipher.StreamReader{S: c.decrypt, R: c.reader}, 1024*1024)

	c.encrypt = encrypt
	return nil
}

// EnableCompression enables zlib compression with the given threshold.
func (c *Conn) EnableCompression(threshold int32) {
	c.compressionThreshold = threshold
}

// ReadPacket reads a single packet from the connection, handling decompression.
// Returns the packet ID and the payload bytes (after the packet ID).
func (c *Conn) ReadPacket() (int32, []byte, error) {
	// Read packet length (VarInt)
	packetLen, err := ReadVarInt(c.reader)
	if err != nil {
		return 0, nil, fmt.Errorf("read packet length: %w", err)
	}
	if packetLen < 0 || packetLen > 2*1024*1024 { // 2MB max
		return 0, nil, fmt.Errorf("packet too large: %d bytes", packetLen)
	}

	// Read the full packet data
	data := make([]byte, packetLen)
	if _, err := io.ReadFull(c.reader, data); err != nil {
		return 0, nil, fmt.Errorf("read packet data: %w", err)
	}

	// If compression is enabled, decompress
	if c.compressionThreshold >= 0 {
		data, err = DecompressPacket(data)
		if err != nil {
			return 0, nil, fmt.Errorf("decompress: %w", err)
		}
	}

	// Read packet ID from the data
	r := bytes.NewReader(data)
	packetID, err := ReadVarInt(r)
	if err != nil {
		return 0, nil, fmt.Errorf("read packet id: %w", err)
	}

	payload := data[len(data)-r.Len():]
	return packetID, payload, nil
}

// WritePacket writes a single packet to the connection, handling compression.
func (c *Conn) WritePacket(packetID int32, payload []byte) error {
	c.mu.Lock()
	defer c.mu.Unlock()

	// Build uncompressed packet data: packetID + payload
	var packetData bytes.Buffer
	if err := WriteVarInt(&packetData, packetID); err != nil {
		return err
	}
	packetData.Write(payload)

	var frameData []byte

	if c.compressionThreshold >= 0 {
		// Compression enabled
		compressed, err := CompressPacket(packetData.Bytes(), c.compressionThreshold)
		if err != nil {
			return fmt.Errorf("compress: %w", err)
		}
		frameData = compressed
	} else {
		frameData = packetData.Bytes()
	}

	// Write frame: length prefix + data
	var frame bytes.Buffer
	if err := WriteVarInt(&frame, int32(len(frameData))); err != nil {
		return err
	}
	frame.Write(frameData)

	return c.writeRaw(frame.Bytes())
}

// WriteRawPacket writes a pre-serialized packet (packetID already included in data)
// to the connection, handling compression and framing.
func (c *Conn) WriteRawPacket(data []byte) error {
	c.mu.Lock()
	defer c.mu.Unlock()

	var frameData []byte
	if c.compressionThreshold >= 0 {
		compressed, err := CompressPacket(data, c.compressionThreshold)
		if err != nil {
			return fmt.Errorf("compress: %w", err)
		}
		frameData = compressed
	} else {
		frameData = data
	}

	var frame bytes.Buffer
	if err := WriteVarInt(&frame, int32(len(frameData))); err != nil {
		return err
	}
	frame.Write(frameData)

	return c.writeRaw(frame.Bytes())
}

// writeRaw writes bytes to the underlying connection, encrypting if needed.
func (c *Conn) writeRaw(data []byte) error {
	if c.encrypt != nil {
		c.encrypt.XORKeyStream(data, data)
	}
	_, err := c.raw.Write(data)
	return err
}

// Close closes the underlying connection.
func (c *Conn) Close() error {
	return c.raw.Close()
}

// SetDeadline sets the deadline on the underlying connection.
func (c *Conn) SetDeadline(t time.Time) error {
	return c.raw.SetDeadline(t)
}

// RemoteAddr returns the remote address of the underlying connection.
func (c *Conn) RemoteAddr() net.Addr {
	return c.raw.RemoteAddr()
}

// Raw returns the underlying net.Conn.
func (c *Conn) Raw() net.Conn {
	return c.raw
}
