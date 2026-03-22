package main

import (
	"testing"

	"github.com/google/uuid"
)

// mockSender records calls to SendChat and SendCommand.
type mockSender struct {
	chatMessages []string
	commands     []string
	closed       bool
}

func (m *mockSender) SendChat(message string) error {
	m.chatMessages = append(m.chatMessages, message)
	return nil
}

func (m *mockSender) SendCommand(command string) error {
	m.commands = append(m.commands, command)
	return nil
}

func (m *mockSender) Close() error {
	m.closed = true
	return nil
}

func TestGetStatus_NotConnected(t *testing.T) {
	state := NewGameState()
	state.SetStatus(StatusDisconnected)

	// Verify status reflects disconnected
	if state.Status() != StatusDisconnected {
		t.Fatalf("expected disconnected, got %s", state.Status())
	}
}

func TestGetStatus_Connected(t *testing.T) {
	state := NewGameState()
	state.SetStatus(StatusConnected)
	state.SetIdentity("Steve", uuid.UUID{}, 1)

	if state.Status() != StatusConnected {
		t.Fatalf("expected connected, got %s", state.Status())
	}
	name, _ := state.Identity()
	if name != "Steve" {
		t.Fatalf("expected Steve, got %s", name)
	}
}

func TestGetPosition_Connected(t *testing.T) {
	state := NewGameState()
	state.UpdatePosition(100.5, 64.0, -200.3, -10.0, 45.0)
	state.SetDimension("minecraft:overworld")

	x, y, z, pitch, yaw, dim := state.Position()
	if x != 100.5 || y != 64.0 || z != -200.3 {
		t.Fatalf("position: got (%.1f, %.1f, %.1f)", x, y, z)
	}
	if pitch != -10.0 || yaw != 45.0 {
		t.Fatalf("rotation: got (%.1f, %.1f)", pitch, yaw)
	}
	if dim != "minecraft:overworld" {
		t.Fatalf("dimension: got %s", dim)
	}
}

func TestGetPlayers_Connected(t *testing.T) {
	state := NewGameState()
	id1 := uuid.MustParse("11111111-1111-1111-1111-111111111111")
	id2 := uuid.MustParse("22222222-2222-2222-2222-222222222222")

	state.AddPlayer(id1, "Alice")
	state.AddPlayer(id2, "Bob")

	players := state.Players()
	if len(players) != 2 {
		t.Fatalf("expected 2 players, got %d", len(players))
	}
}

func TestChat_SendsPacket(t *testing.T) {
	state := NewGameState()
	state.SetStatus(StatusConnected)

	mock := &mockSender{}
	state.SetSender(mock)

	sender := state.Sender()
	sender.SendChat("hello world")

	if len(mock.chatMessages) != 1 || mock.chatMessages[0] != "hello world" {
		t.Fatalf("expected chat 'hello world', got %v", mock.chatMessages)
	}
}

func TestCommand_SendsPacket(t *testing.T) {
	state := NewGameState()
	state.SetStatus(StatusConnected)

	mock := &mockSender{}
	state.SetSender(mock)

	sender := state.Sender()
	sender.SendCommand("time set day")

	if len(mock.commands) != 1 || mock.commands[0] != "time set day" {
		t.Fatalf("expected command 'time set day', got %v", mock.commands)
	}
}

func TestChat_NotConnected(t *testing.T) {
	state := NewGameState()
	state.SetStatus(StatusDisconnected)

	err := requireConnected(state)
	if err == nil {
		t.Fatal("expected error when not connected")
	}
}
