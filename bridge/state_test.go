package main

import (
	"sync"
	"testing"

	"github.com/google/uuid"
)

func TestGameState_ConcurrentAccess(t *testing.T) {
	state := NewGameState()

	var wg sync.WaitGroup
	for i := 0; i < 10; i++ {
		wg.Add(1)
		go func(n int) {
			defer wg.Done()
			for j := 0; j < 100; j++ {
				state.UpdatePosition(float64(n), float64(j), 0, 0, 0)
				state.Position()
				state.AppendChat(ChatMessage{Message: "test"})
				state.ChatHistory(5)
				state.AddPlayer(uuid.New(), "player")
				state.Players()
				state.SetWorldTime(int64(j))
				state.WorldInfo()
				state.AddEntity(int32(n*100+j), "test", [3]float64{0, 0, 0})
				state.UpdateEntityPosition(int32(n*100+j), 100, 200, 300)
				state.Status()
				state.SetStatus(StatusConnected)
			}
		}(i)
	}
	wg.Wait()
}

func TestChatHistory_RingBuffer(t *testing.T) {
	state := NewGameState()

	// Add 150 messages
	for i := 0; i < 150; i++ {
		state.AppendChat(ChatMessage{Message: "msg"})
	}

	// Should only retain last 100
	msgs := state.ChatHistory(0)
	if len(msgs) != 100 {
		t.Fatalf("expected 100 messages, got %d", len(msgs))
	}
}

func TestPlayerList_AddRemove(t *testing.T) {
	state := NewGameState()

	id1 := uuid.MustParse("11111111-1111-1111-1111-111111111111")
	id2 := uuid.MustParse("22222222-2222-2222-2222-222222222222")
	id3 := uuid.MustParse("33333333-3333-3333-3333-333333333333")

	state.AddPlayer(id1, "Alice")
	state.AddPlayer(id2, "Bob")
	state.AddPlayer(id3, "Charlie")

	if len(state.Players()) != 3 {
		t.Fatalf("expected 3 players, got %d", len(state.Players()))
	}

	state.RemovePlayer(id2)

	players := state.Players()
	if len(players) != 2 {
		t.Fatalf("expected 2 players, got %d", len(players))
	}

	// Verify Bob is gone
	for _, p := range players {
		if p.Username == "Bob" {
			t.Fatal("Bob should have been removed")
		}
	}
}

func TestInventory_SlotUpdate(t *testing.T) {
	state := NewGameState()

	// Set full inventory
	items := []ItemSlot{
		{Present: true, ItemID: 1, Count: 64, Name: "stone"},
		{Present: true, ItemID: 2, Count: 32, Name: "dirt"},
		{Present: true, ItemID: 3, Count: 16, Name: "cobblestone"},
	}
	state.SetInventory(0, items)

	inv := state.Inventory()
	if len(inv) != 3 {
		t.Fatalf("expected 3 items, got %d", len(inv))
	}

	// Update one slot
	state.UpdateInventorySlot(0, 1, ItemSlot{Present: true, ItemID: 4, Count: 8, Name: "sand"})

	inv = state.Inventory()
	found := false
	for _, item := range inv {
		if item.Slot == 1 && item.Item == "sand" && item.Count == 8 {
			found = true
		}
	}
	if !found {
		t.Fatal("updated slot not found")
	}
}

func TestEntityDeltaPosition(t *testing.T) {
	state := NewGameState()

	// Add entity at known position
	state.AddEntity(1, "pig", [3]float64{100, 64, 200})

	// Apply 5 deltas
	deltas := [][3]int16{
		{4096, 0, 0},     // +1.0, 0, 0
		{0, 2048, 0},     // 0, +0.5, 0
		{-2048, 0, 4096}, // -0.5, 0, +1.0
		{0, 0, -8192},    // 0, 0, -2.0
		{1024, -1024, 0}, // +0.25, -0.25, 0
	}

	for _, d := range deltas {
		state.UpdateEntityPosition(1, d[0], d[1], d[2])
	}

	state.mu.RLock()
	e := state.entities[1]
	state.mu.RUnlock()

	// Expected: (100 + 1.0 - 0.5 + 0.25, 64 + 0.5 - 0.25, 200 + 1.0 - 2.0)
	// = (100.75, 64.25, 199.0)
	expected := [3]float64{100.75, 64.25, 199.0}

	for i := 0; i < 3; i++ {
		diff := e.Position[i] - expected[i]
		if diff < -0.001 || diff > 0.001 {
			t.Fatalf("position[%d]: got %.4f, want %.4f", i, e.Position[i], expected[i])
		}
	}
}

func TestGameState_Identity(t *testing.T) {
	state := NewGameState()
	testUUID := uuid.MustParse("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee")

	state.SetIdentity("Steve", testUUID, 42)

	name, id := state.Identity()
	if name != "Steve" {
		t.Fatalf("name: got %q, want %q", name, "Steve")
	}
	if id != testUUID {
		t.Fatalf("uuid: got %s, want %s", id, testUUID)
	}
	if state.EntityID() != 42 {
		t.Fatalf("entityID: got %d, want 42", state.EntityID())
	}
}

func TestGameState_ClearSession(t *testing.T) {
	state := NewGameState()
	state.AddEntity(1, "zombie", [3]float64{0, 0, 0})
	state.SetStatus(StatusConnected)

	state.ClearSession()

	state.mu.RLock()
	entityCount := len(state.entities)
	sender := state.sender
	state.mu.RUnlock()

	if entityCount != 0 {
		t.Fatalf("expected 0 entities after clear, got %d", entityCount)
	}
	if sender != nil {
		t.Fatal("sender should be nil after clear")
	}
}
