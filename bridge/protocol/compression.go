package protocol

import (
	"bytes"
	"compress/zlib"
	"fmt"
	"io"
)

// CompressPacket compresses packet data according to the Minecraft protocol.
// If the uncompressed size is below the threshold, returns the data prefixed with
// a VarInt(0) to indicate no compression.
// If above threshold, returns VarInt(uncompressed_size) + zlib_compressed_data.
func CompressPacket(data []byte, threshold int32) ([]byte, error) {
	if int32(len(data)) < threshold {
		// Below threshold: Data Length = 0, then raw data
		var buf bytes.Buffer
		if err := WriteVarInt(&buf, 0); err != nil {
			return nil, err
		}
		buf.Write(data)
		return buf.Bytes(), nil
	}

	// Above threshold: Data Length = uncompressed size, then zlib data
	var buf bytes.Buffer
	if err := WriteVarInt(&buf, int32(len(data))); err != nil {
		return nil, err
	}

	w := zlib.NewWriter(&buf)
	if _, err := w.Write(data); err != nil {
		w.Close()
		return nil, err
	}
	if err := w.Close(); err != nil {
		return nil, err
	}

	return buf.Bytes(), nil
}

// DecompressPacket decompresses packet data according to the Minecraft protocol.
// Reads VarInt(data_length) from the beginning:
//   - If data_length == 0: remaining bytes are uncompressed
//   - If data_length > 0: remaining bytes are zlib compressed, data_length is uncompressed size
func DecompressPacket(data []byte) ([]byte, error) {
	r := bytes.NewReader(data)
	dataLength, err := ReadVarInt(r)
	if err != nil {
		return nil, fmt.Errorf("read data length: %w", err)
	}

	remaining, err := io.ReadAll(r)
	if err != nil {
		return nil, err
	}

	if dataLength == 0 {
		// Not compressed
		return remaining, nil
	}

	// Decompress
	zr, err := zlib.NewReader(bytes.NewReader(remaining))
	if err != nil {
		return nil, fmt.Errorf("zlib init: %w", err)
	}
	defer zr.Close()

	decompressed := make([]byte, dataLength)
	if _, err := io.ReadFull(zr, decompressed); err != nil {
		return nil, fmt.Errorf("zlib read: %w", err)
	}

	return decompressed, nil
}
