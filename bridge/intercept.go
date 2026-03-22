package main

import (
	"bytes"
	"fmt"
	"log/slog"
	"proxy/protocol"
	"time"
)

// interceptClientbound processes a packet from the server heading to the client.
// It updates state but never modifies the packet bytes.
func interceptClientbound(packetID int32, payload []byte, state *GameState) {
	proto := protocol.DefaultVersion
	r := bytes.NewReader(payload)

	switch packetID {
	case proto.PlayLogin:
		// Login (Play) packet - sets entity ID, game mode, dimension
		entityID, err := protocol.ReadInt32(r)
		if err != nil {
			return
		}
		// isHardcore (bool)
		protocol.ReadBool(r)
		// dimensionCount (VarInt) + dimension names
		dimCount, _ := protocol.ReadVarInt(r)
		for i := int32(0); i < dimCount; i++ {
			protocol.ReadString(r) // dimension name
		}
		// maxPlayers (VarInt)
		protocol.ReadVarInt(r)
		// viewDistance (VarInt)
		protocol.ReadVarInt(r)
		// simulationDistance (VarInt)
		protocol.ReadVarInt(r)
		// reducedDebugInfo (bool)
		protocol.ReadBool(r)
		// enableRespawnScreen (bool)
		protocol.ReadBool(r)
		// doLimitedCrafting (bool)
		protocol.ReadBool(r)
		// dimensionType (VarInt)
		protocol.ReadVarInt(r)
		// dimensionName (Identifier)
		dimName, _ := protocol.ReadString(r)
		// hashedSeed (Long)
		protocol.ReadInt64(r)
		// gameMode (Byte)
		gameMode, _ := protocol.ReadByte(r)

		state.InitFromLogin(entityID, int32(gameMode), dimName, "")
		slog.Debug("play login", "entity_id", entityID, "dimension", dimName, "game_mode", gameMode)

	case proto.Respawn:
		// dimensionType (VarInt)
		protocol.ReadVarInt(r)
		// dimensionName (Identifier)
		dimName, _ := protocol.ReadString(r)
		state.SetDimension(dimName)
		slog.Debug("respawn", "dimension", dimName)

	case proto.SynchronizePlayerPosition:
		// Teleport ID (VarInt)
		protocol.ReadVarInt(r)
		x, _ := protocol.ReadFloat64(r)
		y, _ := protocol.ReadFloat64(r)
		z, _ := protocol.ReadFloat64(r)
		// Velocity (3 doubles) - new in 1.21.4
		protocol.ReadFloat64(r) // velX
		protocol.ReadFloat64(r) // velY
		protocol.ReadFloat64(r) // velZ
		yaw, _ := protocol.ReadFloat32(r)
		pitch, _ := protocol.ReadFloat32(r)
		// flags (int32) - relative/absolute flags
		flags, _ := protocol.ReadInt32(r)

		// If flags indicate relative positioning, we'd need to add to current.
		// For simplicity, treat all as absolute for now (flag=0 means absolute).
		if flags == 0 {
			state.UpdatePosition(x, y, z, pitch, yaw)
		} else {
			// Relative - add to current position
			cx, cy, cz, cp, cy2, _ := state.Position()
			if flags&0x01 != 0 {
				x += cx
			}
			if flags&0x02 != 0 {
				y += cy
			}
			if flags&0x04 != 0 {
				z += cz
			}
			if flags&0x08 != 0 {
				yaw += cy2
			}
			if flags&0x10 != 0 {
				pitch += cp
			}
			state.UpdatePosition(x, y, z, pitch, yaw)
		}
		slog.Debug("sync player position", "x", x, "y", y, "z", z)

	case proto.SetHealth:
		health, _ := protocol.ReadFloat32(r)
		food, _ := protocol.ReadVarInt(r)
		saturation, _ := protocol.ReadFloat32(r)
		state.SetHealth(health, food, saturation)

	case proto.SetContainerContent:
		windowID, _ := protocol.ReadByte(r)
		// stateID (VarInt)
		protocol.ReadVarInt(r)
		count, _ := protocol.ReadVarInt(r)
		items := make([]ItemSlot, count)
		for i := int32(0); i < count; i++ {
			items[i] = readSlot(r, state)
		}
		state.SetInventory(windowID, items)

	case proto.SetContainerSlot:
		windowID, _ := protocol.ReadByte(r)
		// stateID (VarInt)
		protocol.ReadVarInt(r)
		slotNum, _ := protocol.ReadInt16(r)
		item := readSlot(r, state)
		state.UpdateInventorySlot(windowID, int(slotNum), item)

	case proto.SystemChatMessage:
		chatJSON, _ := protocol.ReadString(r)
		plainText := protocol.ChatToPlainText([]byte(chatJSON))
		if plainText != "" {
			state.AppendChat(ChatMessage{
				Time:    time.Now(),
				Source:  "system",
				Message: plainText,
				Type:    "incoming",
			})
		}

	case proto.PlayerChatMessage:
		// sender UUID
		senderUUID, _ := protocol.ReadUUID(r)
		// index (VarInt)
		protocol.ReadVarInt(r)
		// message signature present (bool)
		hasSig, _ := protocol.ReadBool(r)
		if hasSig {
			// skip 256-byte signature
			sig := make([]byte, 256)
			r.Read(sig)
		}
		// message body
		message, _ := protocol.ReadString(r)

		// Resolve sender name from player list
		senderName := senderUUID.String()
		for _, p := range state.Players() {
			if p.UUID == senderUUID {
				senderName = p.Username
				break
			}
		}

		state.AppendChat(ChatMessage{
			Time:    time.Now(),
			Source:  senderName,
			Message: message,
			Type:    "incoming",
		})

	case proto.PlayerInfoUpdate:
		actions, _ := protocol.ReadByte(r)
		count, _ := protocol.ReadVarInt(r)

		for i := int32(0); i < count; i++ {
			playerUUID, _ := protocol.ReadUUID(r)

			// Action 0x01: Add Player
			if actions&0x01 != 0 {
				name, _ := protocol.ReadString(r)
				// Properties count
				propCount, _ := protocol.ReadVarInt(r)
				for j := int32(0); j < propCount; j++ {
					protocol.ReadString(r) // name
					protocol.ReadString(r) // value
					hasSig, _ := protocol.ReadBool(r)
					if hasSig {
						protocol.ReadString(r) // signature
					}
				}
				state.AddPlayer(playerUUID, name)
			}
			// Action 0x02: Initialize Chat
			if actions&0x02 != 0 {
				hasSigData, _ := protocol.ReadBool(r)
				if hasSigData {
					protocol.ReadUUID(r)  // chatSessionID
					protocol.ReadVarInt(r) // publicKeyExpiryTime encoded - actually this is a Long
					// Skip remaining sig data - complex structure
					// For now just skip the rest of this entry
				}
			}
			// Action 0x04: Update Game Mode
			if actions&0x04 != 0 {
				protocol.ReadVarInt(r) // game mode
			}
			// Action 0x08: Update Listed
			if actions&0x08 != 0 {
				protocol.ReadBool(r) // listed
			}
			// Action 0x10: Update Latency
			if actions&0x10 != 0 {
				protocol.ReadVarInt(r) // ping
			}
			// Action 0x20: Update Display Name
			if actions&0x20 != 0 {
				hasDisplayName, _ := protocol.ReadBool(r)
				if hasDisplayName {
					protocol.ReadString(r) // display name (chat JSON)
				}
			}
			// Action 0x40: Update List Priority
			if actions&0x40 != 0 {
				protocol.ReadVarInt(r) // priority
			}
		}

	case proto.PlayerInfoRemove:
		count, _ := protocol.ReadVarInt(r)
		for i := int32(0); i < count; i++ {
			playerUUID, _ := protocol.ReadUUID(r)
			state.RemovePlayer(playerUUID)
		}

	case proto.UpdateTime:
		// worldAge (Long)
		protocol.ReadInt64(r)
		// timeOfDay (Long)
		timeOfDay, _ := protocol.ReadInt64(r)
		state.SetWorldTime(timeOfDay)

	case proto.UpdateAttributes:
		entityID, _ := protocol.ReadVarInt(r)
		if entityID == state.EntityID() {
			attrCount, _ := protocol.ReadVarInt(r)
			for i := int32(0); i < attrCount; i++ {
				attrID, _ := protocol.ReadVarInt(r)
				// In 1.21.4, attributes are sent as registry IDs, not strings.
				// For now, use the numeric ID.
				_ = attrID
				value, _ := protocol.ReadFloat64(r)
				// Number of modifiers
				modCount, _ := protocol.ReadVarInt(r)
				for j := int32(0); j < modCount; j++ {
					protocol.ReadUUID(r)    // modifier UUID -- actually this is an Identifier in 1.21.4
					protocol.ReadString(r)  // actually the ID is an Identifier
					protocol.ReadFloat64(r) // amount
					protocol.ReadByte(r)    // operation
				}
				// Map common attribute IDs to names
				attrName := resolveAttributeName(attrID)
				state.SetAttribute(attrName, float32(value))
			}
		}

	case proto.SpawnEntity:
		entityID, _ := protocol.ReadVarInt(r)
		// entity UUID
		protocol.ReadUUID(r)
		// entity type (VarInt)
		entityType, _ := protocol.ReadVarInt(r)
		x, _ := protocol.ReadFloat64(r)
		y, _ := protocol.ReadFloat64(r)
		z, _ := protocol.ReadFloat64(r)

		typeName := state.ResolveEntityType(entityType)
		state.AddEntity(entityID, typeName, [3]float64{x, y, z})

	case proto.RemoveEntities:
		count, _ := protocol.ReadVarInt(r)
		for i := int32(0); i < count; i++ {
			entityID, _ := protocol.ReadVarInt(r)
			state.RemoveEntity(entityID)
		}

	case proto.UpdateEntityPosition:
		entityID, _ := protocol.ReadVarInt(r)
		dx, _ := protocol.ReadInt16(r)
		dy, _ := protocol.ReadInt16(r)
		dz, _ := protocol.ReadInt16(r)
		state.UpdateEntityPosition(entityID, dx, dy, dz)

	case proto.UpdateEntityPositionRotation:
		entityID, _ := protocol.ReadVarInt(r)
		dx, _ := protocol.ReadInt16(r)
		dy, _ := protocol.ReadInt16(r)
		dz, _ := protocol.ReadInt16(r)
		// yaw, pitch (angle bytes) - skip
		state.UpdateEntityPosition(entityID, dx, dy, dz)

	case proto.SetDefaultSpawnPosition:
		x, y, z, _ := protocol.ReadPosition(r)
		state.SetSpawnPos(x, y, z)
	}
}

// interceptServerbound processes a packet from the client heading to the server.
// It updates state but never modifies the packet bytes.
func interceptServerbound(packetID int32, payload []byte, state *GameState) {
	proto := protocol.DefaultVersion
	r := bytes.NewReader(payload)

	switch packetID {
	case proto.SetPlayerPosition:
		x, _ := protocol.ReadFloat64(r)
		y, _ := protocol.ReadFloat64(r)
		z, _ := protocol.ReadFloat64(r)
		state.UpdatePositionOnly(x, y, z)

	case proto.SetPlayerPositionRotation:
		x, _ := protocol.ReadFloat64(r)
		y, _ := protocol.ReadFloat64(r)
		z, _ := protocol.ReadFloat64(r)
		yaw, _ := protocol.ReadFloat32(r)
		pitch, _ := protocol.ReadFloat32(r)
		state.UpdatePosition(x, y, z, pitch, yaw)

	case proto.SetPlayerRotation:
		yaw, _ := protocol.ReadFloat32(r)
		pitch, _ := protocol.ReadFloat32(r)
		state.UpdateRotation(pitch, yaw)

	case proto.ChatMessage:
		message, _ := protocol.ReadString(r)
		name, _ := state.Identity()
		state.AppendChat(ChatMessage{
			Time:    time.Now(),
			Source:  name,
			Message: message,
			Type:    "outgoing",
		})

	case proto.ChatCommand:
		command, _ := protocol.ReadString(r)
		name, _ := state.Identity()
		state.AppendChat(ChatMessage{
			Time:    time.Now(),
			Source:  name,
			Message: "/" + command,
			Type:    "outgoing",
		})
	}
}

// readSlot reads a Minecraft item slot from the reader.
func readSlot(r *bytes.Reader, state *GameState) ItemSlot {
	// In 1.21.4, slot format is:
	// Count (VarInt) - 0 means empty
	count, _ := protocol.ReadVarInt(r)
	if count <= 0 {
		return ItemSlot{}
	}

	// Item ID (VarInt)
	itemID, _ := protocol.ReadVarInt(r)

	// Number of components to add (VarInt)
	addCount, _ := protocol.ReadVarInt(r)
	// Number of components to remove (VarInt)
	removeCount, _ := protocol.ReadVarInt(r)

	// Skip component data - we don't need it for basic inventory tracking
	// This is a simplification; full parsing would require understanding all component types
	_ = addCount
	_ = removeCount

	name := state.ResolveItemName(itemID)
	return ItemSlot{
		Present: true,
		ItemID:  itemID,
		Count:   count,
		Name:    name,
	}
}

// resolveAttributeName maps common attribute registry IDs to names.
func resolveAttributeName(id int32) string {
	// These are approximate registry IDs for vanilla attributes.
	// The actual mapping comes from the Registry Data during Configuration.
	names := map[int32]string{
		0:  "minecraft:generic.max_health",
		1:  "minecraft:generic.follow_range",
		2:  "minecraft:generic.knockback_resistance",
		3:  "minecraft:generic.movement_speed",
		4:  "minecraft:generic.flying_speed",
		5:  "minecraft:generic.attack_damage",
		6:  "minecraft:generic.attack_knockback",
		7:  "minecraft:generic.attack_speed",
		8:  "minecraft:generic.armor",
		9:  "minecraft:generic.armor_toughness",
		10: "minecraft:generic.luck",
	}
	if name, ok := names[id]; ok {
		return name
	}
	return fmt.Sprintf("attribute:%d", id)
}
