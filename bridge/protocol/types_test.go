package protocol

import (
	"bytes"
	"testing"

	"github.com/google/uuid"
)

func TestReadWriteString(t *testing.T) {
	tests := []string{
		"",
		"Hello",
		"Minecraft Server",
		"unicode: こんにちは 🌍",
		string(bytes.Repeat([]byte("A"), 1000)),
	}

	for _, s := range tests {
		var buf bytes.Buffer
		if err := WriteString(&buf, s); err != nil {
			t.Fatalf("write %q: %v", s, err)
		}
		got, err := ReadString(&buf)
		if err != nil {
			t.Fatalf("read %q: %v", s, err)
		}
		if got != s {
			t.Fatalf("round-trip: got %q, want %q", got, s)
		}
	}
}

func TestReadWriteUUID(t *testing.T) {
	ids := []uuid.UUID{
		uuid.MustParse("00000000-0000-0000-0000-000000000000"),
		uuid.MustParse("12345678-1234-1234-1234-123456789abc"),
		uuid.MustParse("ffffffff-ffff-ffff-ffff-ffffffffffff"),
	}

	for _, id := range ids {
		var buf bytes.Buffer
		if err := WriteUUID(&buf, id); err != nil {
			t.Fatalf("write %s: %v", id, err)
		}
		if buf.Len() != 16 {
			t.Fatalf("UUID should be 16 bytes, got %d", buf.Len())
		}
		got, err := ReadUUID(&buf)
		if err != nil {
			t.Fatalf("read %s: %v", id, err)
		}
		if got != id {
			t.Fatalf("round-trip: got %s, want %s", got, id)
		}
	}
}

func TestReadWritePosition(t *testing.T) {
	tests := []struct {
		x, y, z int32
	}{
		{0, 0, 0},
		{1, 64, 1},
		{-1, -1, -1},
		{100, 200, -300},
		{33554431, 2047, 33554431},     // max positive (26/12/26 bits)
		{-33554432, -2048, -33554432},   // max negative
	}

	for _, tc := range tests {
		var buf bytes.Buffer
		if err := WritePosition(&buf, tc.x, tc.y, tc.z); err != nil {
			t.Fatalf("write (%d,%d,%d): %v", tc.x, tc.y, tc.z, err)
		}
		if buf.Len() != 8 {
			t.Fatalf("position should be 8 bytes, got %d", buf.Len())
		}
		gotX, gotY, gotZ, err := ReadPosition(&buf)
		if err != nil {
			t.Fatalf("read (%d,%d,%d): %v", tc.x, tc.y, tc.z, err)
		}
		if gotX != tc.x || gotY != tc.y || gotZ != tc.z {
			t.Fatalf("round-trip: got (%d,%d,%d), want (%d,%d,%d)", gotX, gotY, gotZ, tc.x, tc.y, tc.z)
		}
	}
}

func TestReadWriteBool(t *testing.T) {
	for _, v := range []bool{true, false} {
		var buf bytes.Buffer
		WriteBool(&buf, v)
		got, err := ReadBool(&buf)
		if err != nil {
			t.Fatal(err)
		}
		if got != v {
			t.Fatalf("bool round-trip: got %v, want %v", got, v)
		}
	}
}

func TestReadWriteInt16(t *testing.T) {
	values := []int16{0, 1, -1, 32767, -32768}
	for _, v := range values {
		var buf bytes.Buffer
		WriteInt16(&buf, v)
		got, err := ReadInt16(&buf)
		if err != nil {
			t.Fatal(err)
		}
		if got != v {
			t.Fatalf("int16 round-trip: got %d, want %d", got, v)
		}
	}
}

func TestReadWriteFloat64(t *testing.T) {
	values := []float64{0, 1.5, -100.25, 3.14159265358979}
	for _, v := range values {
		var buf bytes.Buffer
		WriteFloat64(&buf, v)
		got, err := ReadFloat64(&buf)
		if err != nil {
			t.Fatal(err)
		}
		if got != v {
			t.Fatalf("float64 round-trip: got %f, want %f", got, v)
		}
	}
}

func TestChatToPlainText_SimpleString(t *testing.T) {
	got := ChatToPlainText([]byte(`"Hello world"`))
	if got != "Hello world" {
		t.Fatalf("got %q, want %q", got, "Hello world")
	}
}

func TestChatToPlainText_Component(t *testing.T) {
	got := ChatToPlainText([]byte(`{"text":"Hello ","extra":[{"text":"world"}]}`))
	if got != "Hello world" {
		t.Fatalf("got %q, want %q", got, "Hello world")
	}
}

func TestChatToPlainText_Translate(t *testing.T) {
	got := ChatToPlainText([]byte(`{"translate":"chat.type.text"}`))
	if got != "chat.type.text" {
		t.Fatalf("got %q, want %q", got, "chat.type.text")
	}
}

func TestChatToPlainText_RawFallback(t *testing.T) {
	got := ChatToPlainText([]byte(`not json at all`))
	if got != "not json at all" {
		t.Fatalf("got %q, want %q", got, "not json at all")
	}
}
