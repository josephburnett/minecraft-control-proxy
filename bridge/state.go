package main

import (
	"fmt"
	"sync"
	"time"

	"github.com/google/uuid"
)

const (
	StatusStarting         = "starting"
	StatusWaitingForClient = "waiting_for_client"
	StatusConnectingToServer = "connecting_to_server"
	StatusConnected        = "connected"
	StatusDisconnected     = "disconnected"
)

const maxChatHistory = 100

// PacketSender abstracts sending packets to the backend server.
type PacketSender interface {
	SendChat(message string) error
	SendCommand(command string) error
	Close() error
}

// ChatMessage represents a single chat message with metadata.
type ChatMessage struct {
	Time    time.Time `json:"time"`
	Source  string    `json:"source"`
	Message string    `json:"message"`
	Type    string    `json:"type"` // "incoming" or "outgoing"
}

// PlayerInfo represents an online player.
type PlayerInfo struct {
	Username string    `json:"username"`
	UUID     uuid.UUID `json:"uuid"`
}

// EntityInfo represents a tracked nearby entity.
type EntityInfo struct {
	EntityID int32      `json:"entity_id"`
	Type     string     `json:"type"`
	Position [3]float64 `json:"position"`
}

// InventorySlot represents a single inventory slot.
type InventorySlot struct {
	Slot  int    `json:"slot"`
	Item  string `json:"item"`
	Count int    `json:"count"`
}

// ItemSlot represents a Java Edition item in a container slot.
type ItemSlot struct {
	Present bool
	ItemID  int32
	Count   int32
	Name    string
}

// GameState holds the thread-safe cached game state updated from intercepted packets.
type GameState struct {
	mu sync.RWMutex

	status string

	// Packet sender (set during proxy connect, cleared on disconnect)
	sender PacketSender

	// Player identity (set on connect)
	displayName string
	playerUUID  uuid.UUID
	entityID    int32

	// Position and rotation (Java uses float64 for position, float32 for rotation)
	posX, posY, posZ float64
	pitch, yaw       float32
	dimension        string

	// Inventory: map of window ID -> slots
	inventory map[byte][]ItemSlot

	// Chat history (ring buffer)
	chatHistory []ChatMessage

	// Online players
	players map[uuid.UUID]PlayerInfo

	// World info
	worldName string
	worldTime int64
	gameMode  int32
	spawnPos  [3]int32

	// Player attributes
	health     float32
	food       int32
	saturation float32
	attributes map[string]float32

	// Nearby entities (keyed by entity ID)
	entities map[int32]EntityInfo

	// Item registry from Configuration state (registry ID -> item name)
	itemRegistry map[int32]string

	// Entity type registry from Configuration state (registry ID -> entity type name)
	entityTypeRegistry map[int32]string
}

// NewGameState creates a new GameState with initial status.
func NewGameState() *GameState {
	return &GameState{
		status:             StatusStarting,
		inventory:          make(map[byte][]ItemSlot),
		players:            make(map[uuid.UUID]PlayerInfo),
		attributes:         make(map[string]float32),
		entities:           make(map[int32]EntityInfo),
		itemRegistry:       make(map[int32]string),
		entityTypeRegistry: make(map[int32]string),
	}
}

// SetStatus updates the connection status.
func (gs *GameState) SetStatus(status string) {
	gs.mu.Lock()
	defer gs.mu.Unlock()
	gs.status = status
}

// Status returns the current connection status.
func (gs *GameState) Status() string {
	gs.mu.RLock()
	defer gs.mu.RUnlock()
	return gs.status
}

// SetSender stores the packet sender.
func (gs *GameState) SetSender(sender PacketSender) {
	gs.mu.Lock()
	defer gs.mu.Unlock()
	gs.sender = sender
}

// Sender returns the packet sender (nil if not connected).
func (gs *GameState) Sender() PacketSender {
	gs.mu.RLock()
	defer gs.mu.RUnlock()
	return gs.sender
}

// ClearSession removes stored sender and resets session state.
func (gs *GameState) ClearSession() {
	gs.mu.Lock()
	defer gs.mu.Unlock()
	gs.sender = nil
	gs.entities = make(map[int32]EntityInfo)
}

// SetIdentity stores the player's identity info.
func (gs *GameState) SetIdentity(displayName string, playerUUID uuid.UUID, entityID int32) {
	gs.mu.Lock()
	defer gs.mu.Unlock()
	gs.displayName = displayName
	gs.playerUUID = playerUUID
	gs.entityID = entityID
}

// Identity returns the player's display name and UUID.
func (gs *GameState) Identity() (string, uuid.UUID) {
	gs.mu.RLock()
	defer gs.mu.RUnlock()
	return gs.displayName, gs.playerUUID
}

// EntityID returns our entity ID.
func (gs *GameState) EntityID() int32 {
	gs.mu.RLock()
	defer gs.mu.RUnlock()
	return gs.entityID
}

// UpdatePosition sets the current player position.
func (gs *GameState) UpdatePosition(x, y, z float64, pitch, yaw float32) {
	gs.mu.Lock()
	defer gs.mu.Unlock()
	gs.posX = x
	gs.posY = y
	gs.posZ = z
	gs.pitch = pitch
	gs.yaw = yaw
}

// UpdatePositionOnly sets position without changing rotation.
func (gs *GameState) UpdatePositionOnly(x, y, z float64) {
	gs.mu.Lock()
	defer gs.mu.Unlock()
	gs.posX = x
	gs.posY = y
	gs.posZ = z
}

// UpdateRotation sets rotation without changing position.
func (gs *GameState) UpdateRotation(pitch, yaw float32) {
	gs.mu.Lock()
	defer gs.mu.Unlock()
	gs.pitch = pitch
	gs.yaw = yaw
}

// Position returns the current player position and rotation.
func (gs *GameState) Position() (x, y, z float64, pitch, yaw float32, dimension string) {
	gs.mu.RLock()
	defer gs.mu.RUnlock()
	return gs.posX, gs.posY, gs.posZ, gs.pitch, gs.yaw, gs.dimension
}

// SetDimension updates the current dimension.
func (gs *GameState) SetDimension(dim string) {
	gs.mu.Lock()
	defer gs.mu.Unlock()
	gs.dimension = dim
}

// SetInventory replaces the full inventory for a window.
func (gs *GameState) SetInventory(windowID byte, items []ItemSlot) {
	gs.mu.Lock()
	defer gs.mu.Unlock()
	gs.inventory[windowID] = items
}

// UpdateInventorySlot updates a single inventory slot.
func (gs *GameState) UpdateInventorySlot(windowID byte, slot int, item ItemSlot) {
	gs.mu.Lock()
	defer gs.mu.Unlock()
	if _, ok := gs.inventory[windowID]; !ok {
		gs.inventory[windowID] = make([]ItemSlot, slot+1)
	}
	for len(gs.inventory[windowID]) <= slot {
		gs.inventory[windowID] = append(gs.inventory[windowID], ItemSlot{})
	}
	gs.inventory[windowID][slot] = item
}

// Inventory returns the current inventory slots as a simplified list.
func (gs *GameState) Inventory() []InventorySlot {
	gs.mu.RLock()
	defer gs.mu.RUnlock()

	var result []InventorySlot
	for _, items := range gs.inventory {
		for i, item := range items {
			if !item.Present || item.Count == 0 {
				continue
			}
			result = append(result, InventorySlot{
				Slot:  i,
				Item:  item.Name,
				Count: int(item.Count),
			})
		}
	}
	return result
}

// AppendChat adds a message to the chat history ring buffer.
func (gs *GameState) AppendChat(msg ChatMessage) {
	gs.mu.Lock()
	defer gs.mu.Unlock()
	gs.chatHistory = append(gs.chatHistory, msg)
	if len(gs.chatHistory) > maxChatHistory {
		gs.chatHistory = gs.chatHistory[len(gs.chatHistory)-maxChatHistory:]
	}
}

// ChatHistory returns the last n chat messages (up to maxChatHistory).
func (gs *GameState) ChatHistory(n int) []ChatMessage {
	gs.mu.RLock()
	defer gs.mu.RUnlock()
	if n <= 0 || n > len(gs.chatHistory) {
		n = len(gs.chatHistory)
	}
	start := len(gs.chatHistory) - n
	result := make([]ChatMessage, n)
	copy(result, gs.chatHistory[start:])
	return result
}

// AddPlayer adds a player to the online player list.
func (gs *GameState) AddPlayer(playerUUID uuid.UUID, username string) {
	gs.mu.Lock()
	defer gs.mu.Unlock()
	gs.players[playerUUID] = PlayerInfo{Username: username, UUID: playerUUID}
}

// RemovePlayer removes a player from the online player list.
func (gs *GameState) RemovePlayer(playerUUID uuid.UUID) {
	gs.mu.Lock()
	defer gs.mu.Unlock()
	delete(gs.players, playerUUID)
}

// Players returns the list of online players.
func (gs *GameState) Players() []PlayerInfo {
	gs.mu.RLock()
	defer gs.mu.RUnlock()
	result := make([]PlayerInfo, 0, len(gs.players))
	for _, p := range gs.players {
		result = append(result, p)
	}
	return result
}

// SetWorldTime updates the world time.
func (gs *GameState) SetWorldTime(t int64) {
	gs.mu.Lock()
	defer gs.mu.Unlock()
	gs.worldTime = t
}

// SetHealth updates the player's health, food, and saturation.
func (gs *GameState) SetHealth(health float32, food int32, saturation float32) {
	gs.mu.Lock()
	defer gs.mu.Unlock()
	gs.health = health
	gs.food = food
	gs.saturation = saturation
	gs.attributes["health"] = health
}

// SetAttribute updates a named attribute.
func (gs *GameState) SetAttribute(name string, value float32) {
	gs.mu.Lock()
	defer gs.mu.Unlock()
	gs.attributes[name] = value
	if name == "minecraft:generic.max_health" {
		// Track max health separately if needed
	}
}

// InitFromLogin populates world info from the Login (Play) packet data.
func (gs *GameState) InitFromLogin(entityID int32, gameMode int32, dimension string, worldName string) {
	gs.mu.Lock()
	defer gs.mu.Unlock()
	gs.entityID = entityID
	gs.gameMode = gameMode
	gs.dimension = dimension
	gs.worldName = worldName
	gs.health = 20 // default
	gs.food = 20
	gs.saturation = 5
}

// SetSpawnPos updates the world spawn position.
func (gs *GameState) SetSpawnPos(x, y, z int32) {
	gs.mu.Lock()
	defer gs.mu.Unlock()
	gs.spawnPos = [3]int32{x, y, z}
}

// WorldInfo returns the cached world information.
func (gs *GameState) WorldInfo() (worldName string, worldTime int64, gameMode int32, health float32, spawnPos [3]int32) {
	gs.mu.RLock()
	defer gs.mu.RUnlock()
	return gs.worldName, gs.worldTime, gs.gameMode, gs.health, gs.spawnPos
}

// AddEntity adds or updates a tracked entity.
func (gs *GameState) AddEntity(entityID int32, entityType string, pos [3]float64) {
	gs.mu.Lock()
	defer gs.mu.Unlock()
	gs.entities[entityID] = EntityInfo{
		EntityID: entityID,
		Type:     entityType,
		Position: pos,
	}
}

// RemoveEntity removes a tracked entity.
func (gs *GameState) RemoveEntity(entityID int32) {
	gs.mu.Lock()
	defer gs.mu.Unlock()
	delete(gs.entities, entityID)
}

// UpdateEntityPosition updates an entity's position by applying a delta.
// Delta values are in 1/4096 of a block (Java Edition encoding).
func (gs *GameState) UpdateEntityPosition(entityID int32, dx, dy, dz int16) {
	gs.mu.Lock()
	defer gs.mu.Unlock()
	if e, ok := gs.entities[entityID]; ok {
		e.Position[0] += float64(dx) / 4096.0
		e.Position[1] += float64(dy) / 4096.0
		e.Position[2] += float64(dz) / 4096.0
		gs.entities[entityID] = e
	}
}

// SetEntityPosition sets an entity's absolute position.
func (gs *GameState) SetEntityPosition(entityID int32, pos [3]float64) {
	gs.mu.Lock()
	defer gs.mu.Unlock()
	if e, ok := gs.entities[entityID]; ok {
		e.Position = pos
		gs.entities[entityID] = e
	}
}

// ResolveEntityType returns the entity type name for a registry ID.
func (gs *GameState) ResolveEntityType(registryID int32) string {
	gs.mu.RLock()
	defer gs.mu.RUnlock()
	if name, ok := gs.entityTypeRegistry[registryID]; ok {
		return name
	}
	return fmt.Sprintf("unknown:%d", registryID)
}

// SetEntityTypeRegistry stores the entity type registry from Configuration.
func (gs *GameState) SetEntityTypeRegistry(registry map[int32]string) {
	gs.mu.Lock()
	defer gs.mu.Unlock()
	gs.entityTypeRegistry = registry
}

// SetItemRegistry stores the item registry from Configuration.
func (gs *GameState) SetItemRegistry(registry map[int32]string) {
	gs.mu.Lock()
	defer gs.mu.Unlock()
	gs.itemRegistry = registry
}

// ResolveItemName returns the item name for a registry ID.
func (gs *GameState) ResolveItemName(registryID int32) string {
	gs.mu.RLock()
	defer gs.mu.RUnlock()
	if name, ok := gs.itemRegistry[registryID]; ok {
		return name
	}
	return fmt.Sprintf("unknown:%d", registryID)
}
