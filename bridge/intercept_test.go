package main

import (
	"bytes"
	"math"
	"proxy/protocol"
	"testing"

	"github.com/google/uuid"
)

// helper to build raw packet payload bytes
func buildPayload(fn func(w *bytes.Buffer)) []byte {
	var buf bytes.Buffer
	fn(&buf)
	return buf.Bytes()
}

func TestIntercept_SyncPlayerPosition(t *testing.T) {
	state := NewGameState()
	proto := protocol.DefaultVersion

	payload := buildPayload(func(w *bytes.Buffer) {
		protocol.WriteVarInt(w, 1)        // teleportID
		protocol.WriteFloat64(w, 100.5)   // x
		protocol.WriteFloat64(w, 64.0)    // y
		protocol.WriteFloat64(w, -200.3)  // z
		protocol.WriteFloat64(w, 0)       // velX
		protocol.WriteFloat64(w, 0)       // velY
		protocol.WriteFloat64(w, 0)       // velZ
		protocol.WriteFloat32(w, 45.0)    // yaw
		protocol.WriteFloat32(w, -10.0)   // pitch
		protocol.WriteInt32(w, 0)         // flags (all absolute)
	})

	interceptClientbound(proto.SynchronizePlayerPosition, payload, state)

	x, y, z, pitch, yaw, _ := state.Position()
	if math.Abs(x-100.5) > 0.01 || math.Abs(y-64.0) > 0.01 || math.Abs(z-(-200.3)) > 0.01 {
		t.Fatalf("position: got (%.2f, %.2f, %.2f), want (100.50, 64.00, -200.30)", x, y, z)
	}
	if yaw != 45.0 || pitch != -10.0 {
		t.Fatalf("rotation: got (%.1f, %.1f), want (45.0, -10.0)", yaw, pitch)
	}
}

func TestIntercept_SetHealth(t *testing.T) {
	state := NewGameState()
	proto := protocol.DefaultVersion

	payload := buildPayload(func(w *bytes.Buffer) {
		protocol.WriteFloat32(w, 15.0) // health
		protocol.WriteVarInt(w, 18)    // food
		protocol.WriteFloat32(w, 5.0)  // saturation
	})

	interceptClientbound(proto.SetHealth, payload, state)

	_, _, _, health, _ := state.WorldInfo()
	if health != 15.0 {
		t.Fatalf("health: got %.1f, want 15.0", health)
	}
}

func TestIntercept_SystemChatMessage(t *testing.T) {
	state := NewGameState()
	proto := protocol.DefaultVersion

	payload := buildPayload(func(w *bytes.Buffer) {
		protocol.WriteString(w, `{"text":"Hello world"}`)
		protocol.WriteBool(w, false) // overlay
	})

	interceptClientbound(proto.SystemChatMessage, payload, state)

	msgs := state.ChatHistory(1)
	if len(msgs) != 1 {
		t.Fatalf("expected 1 message, got %d", len(msgs))
	}
	if msgs[0].Message != "Hello world" {
		t.Fatalf("message: got %q, want %q", msgs[0].Message, "Hello world")
	}
	if msgs[0].Source != "system" {
		t.Fatalf("source: got %q, want %q", msgs[0].Source, "system")
	}
	if msgs[0].Type != "incoming" {
		t.Fatalf("type: got %q, want %q", msgs[0].Type, "incoming")
	}
}

func TestIntercept_PlayerChatMessage(t *testing.T) {
	state := NewGameState()
	proto := protocol.DefaultVersion

	steveUUID := uuid.MustParse("12345678-1234-1234-1234-123456789abc")
	state.AddPlayer(steveUUID, "Steve")

	payload := buildPayload(func(w *bytes.Buffer) {
		protocol.WriteUUID(w, steveUUID)
		protocol.WriteVarInt(w, 0)    // index
		protocol.WriteBool(w, false)  // no signature
		protocol.WriteString(w, "hi") // message
	})

	interceptClientbound(proto.PlayerChatMessage, payload, state)

	msgs := state.ChatHistory(1)
	if len(msgs) != 1 {
		t.Fatalf("expected 1 message, got %d", len(msgs))
	}
	if msgs[0].Source != "Steve" {
		t.Fatalf("source: got %q, want %q", msgs[0].Source, "Steve")
	}
	if msgs[0].Message != "hi" {
		t.Fatalf("message: got %q, want %q", msgs[0].Message, "hi")
	}
}

func TestIntercept_PlayerInfoUpdate_AddPlayer(t *testing.T) {
	state := NewGameState()
	proto := protocol.DefaultVersion

	alexUUID := uuid.MustParse("abcdef01-2345-6789-abcd-ef0123456789")

	payload := buildPayload(func(w *bytes.Buffer) {
		w.WriteByte(0x01)             // actions: Add Player
		protocol.WriteVarInt(w, 1)    // count
		protocol.WriteUUID(w, alexUUID)
		protocol.WriteString(w, "Alex")
		protocol.WriteVarInt(w, 0)    // 0 properties
	})

	interceptClientbound(proto.PlayerInfoUpdate, payload, state)

	players := state.Players()
	if len(players) != 1 {
		t.Fatalf("expected 1 player, got %d", len(players))
	}
	if players[0].Username != "Alex" {
		t.Fatalf("username: got %q, want %q", players[0].Username, "Alex")
	}
	if players[0].UUID != alexUUID {
		t.Fatalf("uuid: got %s, want %s", players[0].UUID, alexUUID)
	}
}

func TestIntercept_PlayerInfoRemove(t *testing.T) {
	state := NewGameState()
	proto := protocol.DefaultVersion

	id := uuid.MustParse("11111111-1111-1111-1111-111111111111")
	state.AddPlayer(id, "TestPlayer")

	payload := buildPayload(func(w *bytes.Buffer) {
		protocol.WriteVarInt(w, 1) // count
		protocol.WriteUUID(w, id)
	})

	interceptClientbound(proto.PlayerInfoRemove, payload, state)

	if len(state.Players()) != 0 {
		t.Fatalf("expected 0 players, got %d", len(state.Players()))
	}
}

func TestIntercept_UpdateTime(t *testing.T) {
	state := NewGameState()
	proto := protocol.DefaultVersion

	payload := buildPayload(func(w *bytes.Buffer) {
		protocol.WriteInt64(w, 12345) // worldAge
		protocol.WriteInt64(w, 6000)  // timeOfDay
	})

	interceptClientbound(proto.UpdateTime, payload, state)

	_, worldTime, _, _, _ := state.WorldInfo()
	if worldTime != 6000 {
		t.Fatalf("world time: got %d, want 6000", worldTime)
	}
}

func TestIntercept_SpawnEntity(t *testing.T) {
	state := NewGameState()
	state.SetEntityTypeRegistry(map[int32]string{
		52: "minecraft:zombie",
	})
	proto := protocol.DefaultVersion

	payload := buildPayload(func(w *bytes.Buffer) {
		protocol.WriteVarInt(w, 42)                                 // entityID
		protocol.WriteUUID(w, uuid.MustParse("00000000-0000-0000-0000-000000000001")) // entity UUID
		protocol.WriteVarInt(w, 52)                                 // entity type (zombie)
		protocol.WriteFloat64(w, 10.0)                              // x
		protocol.WriteFloat64(w, 65.0)                              // y
		protocol.WriteFloat64(w, 20.0)                              // z
	})

	interceptClientbound(proto.SpawnEntity, payload, state)

	// Check entity was added
	state.mu.RLock()
	e, ok := state.entities[42]
	state.mu.RUnlock()
	if !ok {
		t.Fatal("entity 42 not found")
	}
	if e.Type != "minecraft:zombie" {
		t.Fatalf("type: got %q, want %q", e.Type, "minecraft:zombie")
	}
	if e.Position != [3]float64{10, 65, 20} {
		t.Fatalf("position: got %v, want [10 65 20]", e.Position)
	}
}

func TestIntercept_RemoveEntities(t *testing.T) {
	state := NewGameState()
	proto := protocol.DefaultVersion

	state.AddEntity(1, "zombie", [3]float64{0, 0, 0})
	state.AddEntity(2, "skeleton", [3]float64{0, 0, 0})

	payload := buildPayload(func(w *bytes.Buffer) {
		protocol.WriteVarInt(w, 2) // count
		protocol.WriteVarInt(w, 1) // entityID 1
		protocol.WriteVarInt(w, 2) // entityID 2
	})

	interceptClientbound(proto.RemoveEntities, payload, state)

	state.mu.RLock()
	count := len(state.entities)
	state.mu.RUnlock()
	if count != 0 {
		t.Fatalf("expected 0 entities, got %d", count)
	}
}

func TestIntercept_UpdateEntityPosition_Delta(t *testing.T) {
	state := NewGameState()
	proto := protocol.DefaultVersion

	// Spawn entity at known position
	state.AddEntity(10, "pig", [3]float64{100, 64, 200})

	// Delta: +1024 (0.25 blocks), 0, -512 (-0.125 blocks)
	payload := buildPayload(func(w *bytes.Buffer) {
		protocol.WriteVarInt(w, 10)   // entityID
		protocol.WriteInt16(w, 1024)  // dx
		protocol.WriteInt16(w, 0)     // dy
		protocol.WriteInt16(w, -512)  // dz
		w.WriteByte(0)                // onGround
	})

	interceptClientbound(proto.UpdateEntityPosition, payload, state)

	state.mu.RLock()
	e := state.entities[10]
	state.mu.RUnlock()

	expectedX := 100.25
	expectedY := 64.0
	expectedZ := 199.875

	if math.Abs(e.Position[0]-expectedX) > 0.001 ||
		math.Abs(e.Position[1]-expectedY) > 0.001 ||
		math.Abs(e.Position[2]-expectedZ) > 0.001 {
		t.Fatalf("position: got (%.4f, %.4f, %.4f), want (%.4f, %.4f, %.4f)",
			e.Position[0], e.Position[1], e.Position[2],
			expectedX, expectedY, expectedZ)
	}
}

func TestIntercept_ClientPosition(t *testing.T) {
	state := NewGameState()
	proto := protocol.DefaultVersion

	payload := buildPayload(func(w *bytes.Buffer) {
		protocol.WriteFloat64(w, 50.5)  // x
		protocol.WriteFloat64(w, 70.0)  // y
		protocol.WriteFloat64(w, -30.2) // z
	})

	interceptServerbound(proto.SetPlayerPosition, payload, state)

	x, y, z, _, _, _ := state.Position()
	if math.Abs(x-50.5) > 0.01 || math.Abs(y-70.0) > 0.01 || math.Abs(z-(-30.2)) > 0.01 {
		t.Fatalf("position: got (%.2f, %.2f, %.2f)", x, y, z)
	}
}

func TestIntercept_ClientChat(t *testing.T) {
	state := NewGameState()
	state.SetIdentity("TestPlayer", uuid.UUID{}, 0)
	proto := protocol.DefaultVersion

	payload := buildPayload(func(w *bytes.Buffer) {
		protocol.WriteString(w, "hello") // message
	})

	interceptServerbound(proto.ChatMessage, payload, state)

	msgs := state.ChatHistory(1)
	if len(msgs) != 1 {
		t.Fatalf("expected 1 message, got %d", len(msgs))
	}
	if msgs[0].Message != "hello" {
		t.Fatalf("message: got %q, want %q", msgs[0].Message, "hello")
	}
	if msgs[0].Type != "outgoing" {
		t.Fatalf("type: got %q, want %q", msgs[0].Type, "outgoing")
	}
}

func TestIntercept_ClientCommand(t *testing.T) {
	state := NewGameState()
	state.SetIdentity("TestPlayer", uuid.UUID{}, 0)
	proto := protocol.DefaultVersion

	payload := buildPayload(func(w *bytes.Buffer) {
		protocol.WriteString(w, "time set day") // command (without /)
	})

	interceptServerbound(proto.ChatCommand, payload, state)

	msgs := state.ChatHistory(1)
	if len(msgs) != 1 {
		t.Fatalf("expected 1 message, got %d", len(msgs))
	}
	if msgs[0].Message != "/time set day" {
		t.Fatalf("message: got %q, want %q", msgs[0].Message, "/time set day")
	}
}

func TestIntercept_SetDefaultSpawnPosition(t *testing.T) {
	state := NewGameState()
	proto := protocol.DefaultVersion

	payload := buildPayload(func(w *bytes.Buffer) {
		protocol.WritePosition(w, 100, 64, -200)
		protocol.WriteFloat32(w, 0) // angle
	})

	interceptClientbound(proto.SetDefaultSpawnPosition, payload, state)

	_, _, _, _, spawnPos := state.WorldInfo()
	if spawnPos != [3]int32{100, 64, -200} {
		t.Fatalf("spawn pos: got %v, want [100 64 -200]", spawnPos)
	}
}
