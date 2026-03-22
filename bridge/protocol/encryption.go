package protocol

import (
	"crypto/aes"
	"crypto/cipher"
)

// cfb8Stream implements cipher.Stream for CFB8 mode (8-bit feedback segments).
// Go's standard library only provides full-block CFB (128-bit segments for AES),
// but Minecraft Java Edition uses CFB8.
type cfb8Stream struct {
	block  cipher.Block
	iv     []byte // current feedback register (block size bytes)
	decrypt bool
}

// NewCFB8Encrypter creates a CFB8 encryption stream.
// The key and iv must both be 16 bytes (AES-128).
func NewCFB8Encrypter(block cipher.Block, iv []byte) cipher.Stream {
	ivCopy := make([]byte, len(iv))
	copy(ivCopy, iv)
	return &cfb8Stream{block: block, iv: ivCopy, decrypt: false}
}

// NewCFB8Decrypter creates a CFB8 decryption stream.
// The key and iv must both be 16 bytes (AES-128).
func NewCFB8Decrypter(block cipher.Block, iv []byte) cipher.Stream {
	ivCopy := make([]byte, len(iv))
	copy(ivCopy, iv)
	return &cfb8Stream{block: block, iv: ivCopy, decrypt: true}
}

func (c *cfb8Stream) XORKeyStream(dst, src []byte) {
	blockSize := c.block.BlockSize()
	encrypted := make([]byte, blockSize)

	for i := range src {
		// Encrypt the IV to get the keystream byte
		c.block.Encrypt(encrypted, c.iv)

		if c.decrypt {
			// For decryption: shift in the ciphertext byte, then XOR
			inputByte := src[i]
			dst[i] = inputByte ^ encrypted[0]
			// Shift IV left by 1 byte, append the ciphertext byte
			copy(c.iv, c.iv[1:])
			c.iv[blockSize-1] = inputByte
		} else {
			// For encryption: XOR to get ciphertext, then shift in the ciphertext
			outputByte := src[i] ^ encrypted[0]
			dst[i] = outputByte
			// Shift IV left by 1 byte, append the ciphertext byte
			copy(c.iv, c.iv[1:])
			c.iv[blockSize-1] = outputByte
		}
	}
}

// NewAESCFB8 creates both encrypt and decrypt streams from a shared secret.
// In Minecraft, the shared secret serves as both the AES key and the IV.
func NewAESCFB8(sharedSecret []byte) (encrypt, decrypt cipher.Stream, err error) {
	block, err := aes.NewCipher(sharedSecret)
	if err != nil {
		return nil, nil, err
	}
	encrypt = NewCFB8Encrypter(block, sharedSecret)
	decrypt = NewCFB8Decrypter(block, sharedSecret)
	return encrypt, decrypt, nil
}
