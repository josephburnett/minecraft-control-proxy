package protocol

import (
	"encoding/binary"
	"encoding/json"
	"fmt"
	"io"
	"strings"

	"github.com/google/uuid"
)

// ReadString reads a VarInt-prefixed UTF-8 string from the reader.
func ReadString(r io.Reader) (string, error) {
	length, err := ReadVarInt(r)
	if err != nil {
		return "", fmt.Errorf("read string length: %w", err)
	}
	if length < 0 || length > 32767*4 { // max string length in MC protocol
		return "", fmt.Errorf("string length out of range: %d", length)
	}
	if length == 0 {
		return "", nil
	}
	buf := make([]byte, length)
	if _, err := io.ReadFull(r, buf); err != nil {
		return "", fmt.Errorf("read string data: %w", err)
	}
	return string(buf), nil
}

// WriteString writes a VarInt-prefixed UTF-8 string to the writer.
func WriteString(w io.Writer, s string) error {
	if err := WriteVarInt(w, int32(len(s))); err != nil {
		return err
	}
	_, err := w.Write([]byte(s))
	return err
}

// ReadUUID reads a 128-bit UUID in big-endian format.
func ReadUUID(r io.Reader) (uuid.UUID, error) {
	var u uuid.UUID
	if err := binary.Read(r, binary.BigEndian, &u); err != nil {
		return uuid.UUID{}, err
	}
	return u, nil
}

// WriteUUID writes a 128-bit UUID in big-endian format.
func WriteUUID(w io.Writer, u uuid.UUID) error {
	_, err := w.Write(u[:])
	return err
}

// ReadPosition reads a block position encoded as a 64-bit integer.
// Format: x (26 bits) | z (26 bits) | y (12 bits)
func ReadPosition(r io.Reader) (x, y, z int32, err error) {
	var val int64
	if err := binary.Read(r, binary.BigEndian, &val); err != nil {
		return 0, 0, 0, err
	}
	x = int32(val >> 38)
	z = int32(val << 26 >> 38)
	y = int32(val << 52 >> 52)
	return x, y, z, nil
}

// WritePosition writes a block position encoded as a 64-bit integer.
func WritePosition(w io.Writer, x, y, z int32) error {
	val := (int64(x&0x3FFFFFF) << 38) | (int64(z&0x3FFFFFF) << 12) | int64(y&0xFFF)
	return binary.Write(w, binary.BigEndian, val)
}

// ReadBool reads a single boolean byte.
func ReadBool(r io.Reader) (bool, error) {
	buf := make([]byte, 1)
	if _, err := io.ReadFull(r, buf); err != nil {
		return false, err
	}
	return buf[0] != 0, nil
}

// WriteBool writes a single boolean byte.
func WriteBool(w io.Writer, v bool) error {
	b := byte(0)
	if v {
		b = 1
	}
	_, err := w.Write([]byte{b})
	return err
}

// ReadByte reads a single byte.
func ReadByte(r io.Reader) (byte, error) {
	buf := make([]byte, 1)
	if _, err := io.ReadFull(r, buf); err != nil {
		return 0, err
	}
	return buf[0], nil
}

// ReadInt16 reads a signed 16-bit integer in big-endian.
func ReadInt16(r io.Reader) (int16, error) {
	var v int16
	if err := binary.Read(r, binary.BigEndian, &v); err != nil {
		return 0, err
	}
	return v, nil
}

// ReadInt32 reads a signed 32-bit integer in big-endian.
func ReadInt32(r io.Reader) (int32, error) {
	var v int32
	if err := binary.Read(r, binary.BigEndian, &v); err != nil {
		return 0, err
	}
	return v, nil
}

// ReadInt64 reads a signed 64-bit integer in big-endian.
func ReadInt64(r io.Reader) (int64, error) {
	var v int64
	if err := binary.Read(r, binary.BigEndian, &v); err != nil {
		return 0, err
	}
	return v, nil
}

// ReadFloat32 reads a 32-bit float in big-endian.
func ReadFloat32(r io.Reader) (float32, error) {
	var v float32
	if err := binary.Read(r, binary.BigEndian, &v); err != nil {
		return 0, err
	}
	return v, nil
}

// ReadFloat64 reads a 64-bit float in big-endian.
func ReadFloat64(r io.Reader) (float64, error) {
	var v float64
	if err := binary.Read(r, binary.BigEndian, &v); err != nil {
		return 0, err
	}
	return v, nil
}

// WriteInt16 writes a signed 16-bit integer in big-endian.
func WriteInt16(w io.Writer, v int16) error {
	return binary.Write(w, binary.BigEndian, v)
}

// WriteInt32 writes a signed 32-bit integer in big-endian.
func WriteInt32(w io.Writer, v int32) error {
	return binary.Write(w, binary.BigEndian, v)
}

// WriteInt64 writes a signed 64-bit integer in big-endian.
func WriteInt64(w io.Writer, v int64) error {
	return binary.Write(w, binary.BigEndian, v)
}

// WriteFloat32 writes a 32-bit float in big-endian.
func WriteFloat32(w io.Writer, v float32) error {
	return binary.Write(w, binary.BigEndian, v)
}

// WriteFloat64 writes a 64-bit float in big-endian.
func WriteFloat64(w io.Writer, v float64) error {
	return binary.Write(w, binary.BigEndian, v)
}

// ChatToPlainText extracts plain text from a Minecraft JSON chat component.
// Handles both simple strings and the JSON text component format.
func ChatToPlainText(data []byte) string {
	// Try parsing as a JSON string first
	var s string
	if err := json.Unmarshal(data, &s); err == nil {
		return s
	}

	// Try parsing as a chat component object
	var component chatComponent
	if err := json.Unmarshal(data, &component); err == nil {
		return component.toPlainText()
	}

	// Fallback: return as-is
	return string(data)
}

type chatComponent struct {
	Text       string          `json:"text"`
	Translate  string          `json:"translate"`
	With       json.RawMessage `json:"with"`
	Extra      []chatComponent `json:"extra"`
}

func (c *chatComponent) toPlainText() string {
	var sb strings.Builder
	if c.Translate != "" {
		sb.WriteString(c.Translate)
	}
	sb.WriteString(c.Text)
	for _, extra := range c.Extra {
		sb.WriteString(extra.toPlainText())
	}
	return sb.String()
}
