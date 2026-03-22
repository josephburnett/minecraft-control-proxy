package protocol

import (
	"bytes"
	"math"
	"testing"
)

func TestVarInt_Zero(t *testing.T) {
	var buf bytes.Buffer
	if err := WriteVarInt(&buf, 0); err != nil {
		t.Fatal(err)
	}
	if got := buf.Bytes(); len(got) != 1 || got[0] != 0x00 {
		t.Fatalf("expected [0x00], got %x", got)
	}
	val, err := ReadVarInt(&buf)
	if err != nil {
		t.Fatal(err)
	}
	if val != 0 {
		t.Fatalf("expected 0, got %d", val)
	}
}

func TestVarInt_One(t *testing.T) {
	var buf bytes.Buffer
	WriteVarInt(&buf, 1)
	if got := buf.Bytes(); len(got) != 1 || got[0] != 0x01 {
		t.Fatalf("expected [0x01], got %x", got)
	}
}

func TestVarInt_127(t *testing.T) {
	var buf bytes.Buffer
	WriteVarInt(&buf, 127)
	if got := buf.Bytes(); len(got) != 1 || got[0] != 0x7f {
		t.Fatalf("expected [0x7f], got %x", got)
	}
}

func TestVarInt_128(t *testing.T) {
	var buf bytes.Buffer
	WriteVarInt(&buf, 128)
	got := buf.Bytes()
	if len(got) != 2 || got[0] != 0x80 || got[1] != 0x01 {
		t.Fatalf("expected [0x80 0x01], got %x", got)
	}
}

func TestVarInt_MaxInt32(t *testing.T) {
	var buf bytes.Buffer
	WriteVarInt(&buf, math.MaxInt32)
	if buf.Len() != 5 {
		t.Fatalf("expected 5 bytes, got %d", buf.Len())
	}
	val, err := ReadVarInt(&buf)
	if err != nil {
		t.Fatal(err)
	}
	if val != math.MaxInt32 {
		t.Fatalf("expected %d, got %d", math.MaxInt32, val)
	}
}

func TestVarInt_Negative(t *testing.T) {
	var buf bytes.Buffer
	WriteVarInt(&buf, -1)
	expected := []byte{0xff, 0xff, 0xff, 0xff, 0x0f}
	got := buf.Bytes()
	if !bytes.Equal(got, expected) {
		t.Fatalf("expected %x, got %x", expected, got)
	}
	val, err := ReadVarInt(bytes.NewReader(got))
	if err != nil {
		t.Fatal(err)
	}
	if val != -1 {
		t.Fatalf("expected -1, got %d", val)
	}
}

func TestVarInt_RoundTrip(t *testing.T) {
	values := []int32{
		0, 1, 2, 127, 128, 255, 256, 25565, 2097151,
		math.MaxInt32, -1, -2, -128, -2147483648,
		300, 32767, 65535, 1000000,
	}
	for _, v := range values {
		var buf bytes.Buffer
		if err := WriteVarInt(&buf, v); err != nil {
			t.Fatalf("write %d: %v", v, err)
		}
		got, err := ReadVarInt(&buf)
		if err != nil {
			t.Fatalf("read %d: %v", v, err)
		}
		if got != v {
			t.Fatalf("round-trip failed: wrote %d, got %d", v, got)
		}
	}
}

func TestVarIntSize(t *testing.T) {
	tests := []struct {
		value    int32
		expected int
	}{
		{0, 1}, {1, 1}, {127, 1},
		{128, 2}, {255, 2}, {16383, 2},
		{16384, 3}, {2097151, 3},
		{2097152, 4}, {268435455, 4},
		{268435456, 5}, {math.MaxInt32, 5},
		{-1, 5},
	}
	for _, tc := range tests {
		got := VarIntSize(tc.value)
		if got != tc.expected {
			t.Errorf("VarIntSize(%d) = %d, want %d", tc.value, got, tc.expected)
		}
	}
}

func TestAppendVarInt(t *testing.T) {
	values := []int32{0, 1, 128, 25565, -1, math.MaxInt32}
	for _, v := range values {
		var buf bytes.Buffer
		WriteVarInt(&buf, v)
		expected := buf.Bytes()

		got := AppendVarInt(nil, v)
		if !bytes.Equal(got, expected) {
			t.Errorf("AppendVarInt(%d) = %x, want %x", v, got, expected)
		}
	}
}

func TestVarLong_RoundTrip(t *testing.T) {
	values := []int64{
		0, 1, -1, 127, 128, 2147483647, -2147483648,
		math.MaxInt64, math.MinInt64,
	}
	for _, v := range values {
		var buf bytes.Buffer
		if err := WriteVarLong(&buf, v); err != nil {
			t.Fatalf("write %d: %v", v, err)
		}
		got, err := ReadVarLong(&buf)
		if err != nil {
			t.Fatalf("read %d: %v", v, err)
		}
		if got != v {
			t.Fatalf("round-trip failed: wrote %d, got %d", v, got)
		}
	}
}
