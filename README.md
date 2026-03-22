# Minecraft Java Edition Proxy

A Go-based TCP proxy that sits between a Minecraft Java Edition client and a Paper server, intercepting packets to build game state for MCP (Model Context Protocol) tools. This enables AI assistants like Claude to observe and interact with a Minecraft server.

## Architecture

```
Java Client ←TCP→ [Proxy: decrypt/decompress ↔ intercept ↔ compress] ←TCP→ Paper Server
                         ↕
                    MCP Server (stdio)
                         ↕
                    Claude Code
```

## Setup

### Prerequisites
- Go 1.24+
- A Paper server running on your network

### Build
```bash
make build
```

### Run
```bash
# Start the proxy (backend Paper server on localhost:25566)
bridge/bridge --listen :25565 --backend localhost:25566

# Offline mode (no Mojang authentication)
bridge/bridge --online-mode=false --backend localhost:25566
```

### Configure Paper Server
For the proxy to work, configure your Paper server:
- Set `server-port=25566` (or wherever the proxy will connect)
- Set `online-mode=false` (the proxy handles authentication)
- Set `enforce-secure-profile=false` (allows unsigned chat from proxy)

### MCP Integration
The proxy is configured as an MCP server in `.mcp.json`. Claude Code will start it automatically.

## MCP Tools

### Query Tools
- `get_status` — Connection status and player name
- `get_position` — Player position, rotation, and dimension
- `get_inventory` — Current inventory contents
- `get_players` — Online player list
- `get_chat_history` — Recent chat messages
- `get_world_info` — World name, time, game mode, health, spawn position

### Action Tools
- `chat` — Send a chat message
- `command` — Execute a server command (without leading /)

## Testing
```bash
make test
```

## Project Structure
```
bridge/
  main.go              # Entry point, flags, MCP server, signal handling
  proxy.go             # TCP listener, Java login state machine, packet relay
  auth.go              # Mojang session server + RSA keypair
  state.go             # Thread-safe GameState
  intercept.go         # Java packet interception → GameState updates
  tools_query.go       # MCP query tools
  tools_action.go      # MCP action tools (chat, command)
  protocol/
    varint.go          # VarInt/VarLong encoding
    packet.go          # Packet ID constants + version registry
    conn.go            # Connection wrapper (encrypt/compress/frame)
    encryption.go      # AES/CFB8 implementation
    compression.go     # Zlib compress/decompress
    types.go           # String, UUID, Position, Slot, Chat types
```
