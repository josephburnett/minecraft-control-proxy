package protocol

import (
	"fmt"
	"io"
)

// ReadVarInt reads a variable-length integer (up to 5 bytes) from the reader.
// This follows the Minecraft protocol VarInt encoding.
func ReadVarInt(r io.Reader) (int32, error) {
	var result int32
	var shift uint
	buf := make([]byte, 1)

	for {
		if _, err := io.ReadFull(r, buf); err != nil {
			return 0, err
		}
		b := buf[0]
		result |= int32(b&0x7F) << shift
		if b&0x80 == 0 {
			return result, nil
		}
		shift += 7
		if shift >= 35 {
			return 0, fmt.Errorf("VarInt too long")
		}
	}
}

// WriteVarInt writes a variable-length integer to the writer.
func WriteVarInt(w io.Writer, v int32) error {
	buf := make([]byte, 0, 5)
	uv := uint32(v)
	for {
		b := byte(uv & 0x7F)
		uv >>= 7
		if uv != 0 {
			b |= 0x80
		}
		buf = append(buf, b)
		if uv == 0 {
			break
		}
	}
	_, err := w.Write(buf)
	return err
}

// AppendVarInt appends a VarInt to the given byte slice.
func AppendVarInt(buf []byte, v int32) []byte {
	uv := uint32(v)
	for {
		b := byte(uv & 0x7F)
		uv >>= 7
		if uv != 0 {
			b |= 0x80
		}
		buf = append(buf, b)
		if uv == 0 {
			return buf
		}
	}
}

// VarIntSize returns the number of bytes needed to encode the given VarInt value.
func VarIntSize(v int32) int {
	uv := uint32(v)
	size := 0
	for {
		size++
		uv >>= 7
		if uv == 0 {
			return size
		}
	}
}

// ReadVarLong reads a variable-length long (up to 10 bytes) from the reader.
func ReadVarLong(r io.Reader) (int64, error) {
	var result int64
	var shift uint
	buf := make([]byte, 1)

	for {
		if _, err := io.ReadFull(r, buf); err != nil {
			return 0, err
		}
		b := buf[0]
		result |= int64(b&0x7F) << shift
		if b&0x80 == 0 {
			return result, nil
		}
		shift += 7
		if shift >= 70 {
			return 0, fmt.Errorf("VarLong too long")
		}
	}
}

// WriteVarLong writes a variable-length long to the writer.
func WriteVarLong(w io.Writer, v int64) error {
	buf := make([]byte, 0, 10)
	uv := uint64(v)
	for {
		b := byte(uv & 0x7F)
		uv >>= 7
		if uv != 0 {
			b |= 0x80
		}
		buf = append(buf, b)
		if uv == 0 {
			break
		}
	}
	_, err := w.Write(buf)
	return err
}
