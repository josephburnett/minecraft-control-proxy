package protocol

import (
	"bytes"
	"crypto/aes"
	"crypto/rand"
	"testing"
)

func TestCFB8_RoundTrip(t *testing.T) {
	key := make([]byte, 16)
	if _, err := rand.Read(key); err != nil {
		t.Fatal(err)
	}

	plaintext := make([]byte, 1000)
	if _, err := rand.Read(plaintext); err != nil {
		t.Fatal(err)
	}

	block, err := aes.NewCipher(key)
	if err != nil {
		t.Fatal(err)
	}

	// Encrypt
	enc := NewCFB8Encrypter(block, key)
	ciphertext := make([]byte, len(plaintext))
	enc.XORKeyStream(ciphertext, plaintext)

	// Decrypt
	block2, _ := aes.NewCipher(key)
	dec := NewCFB8Decrypter(block2, key)
	decrypted := make([]byte, len(ciphertext))
	dec.XORKeyStream(decrypted, ciphertext)

	if !bytes.Equal(decrypted, plaintext) {
		t.Fatal("round-trip failed: decrypted does not match plaintext")
	}
}

func TestCFB8_StreamContinuity(t *testing.T) {
	key := make([]byte, 16)
	rand.Read(key)

	plaintext := make([]byte, 256)
	rand.Read(plaintext)

	block, _ := aes.NewCipher(key)
	enc := NewCFB8Encrypter(block, key)

	// Encrypt in multiple chunks
	ciphertext := make([]byte, len(plaintext))
	enc.XORKeyStream(ciphertext[:50], plaintext[:50])
	enc.XORKeyStream(ciphertext[50:150], plaintext[50:150])
	enc.XORKeyStream(ciphertext[150:], plaintext[150:])

	// Decrypt all at once
	block2, _ := aes.NewCipher(key)
	dec := NewCFB8Decrypter(block2, key)
	decrypted := make([]byte, len(ciphertext))
	dec.XORKeyStream(decrypted, ciphertext)

	if !bytes.Equal(decrypted, plaintext) {
		t.Fatal("stream continuity broken: multi-chunk encrypt then single decrypt failed")
	}
}

func TestCFB8_SingleByte(t *testing.T) {
	key := make([]byte, 16)
	rand.Read(key)

	plaintext := make([]byte, 100)
	rand.Read(plaintext)

	// Encrypt one byte at a time
	block, _ := aes.NewCipher(key)
	enc := NewCFB8Encrypter(block, key)
	ciphertext := make([]byte, len(plaintext))
	for i := range plaintext {
		enc.XORKeyStream(ciphertext[i:i+1], plaintext[i:i+1])
	}

	// Decrypt one byte at a time
	block2, _ := aes.NewCipher(key)
	dec := NewCFB8Decrypter(block2, key)
	decrypted := make([]byte, len(ciphertext))
	for i := range ciphertext {
		dec.XORKeyStream(decrypted[i:i+1], ciphertext[i:i+1])
	}

	if !bytes.Equal(decrypted, plaintext) {
		t.Fatal("single-byte encrypt/decrypt failed")
	}
}

func TestNewAESCFB8(t *testing.T) {
	secret := make([]byte, 16)
	rand.Read(secret)

	enc, dec, err := NewAESCFB8(secret)
	if err != nil {
		t.Fatal(err)
	}

	plaintext := []byte("Hello, Minecraft!")
	ciphertext := make([]byte, len(plaintext))
	enc.XORKeyStream(ciphertext, plaintext)

	decrypted := make([]byte, len(ciphertext))
	dec.XORKeyStream(decrypted, ciphertext)

	if !bytes.Equal(decrypted, plaintext) {
		t.Fatalf("NewAESCFB8 round-trip failed: got %q, want %q", decrypted, plaintext)
	}
}

func TestCFB8_CiphertextDiffers(t *testing.T) {
	key := make([]byte, 16)
	rand.Read(key)

	plaintext := make([]byte, 50)
	rand.Read(plaintext)

	block, _ := aes.NewCipher(key)
	enc := NewCFB8Encrypter(block, key)
	ciphertext := make([]byte, len(plaintext))
	enc.XORKeyStream(ciphertext, plaintext)

	// Ciphertext should not equal plaintext (extremely unlikely for random data)
	if bytes.Equal(ciphertext, plaintext) {
		t.Fatal("ciphertext equals plaintext")
	}
}
