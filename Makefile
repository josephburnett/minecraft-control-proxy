.PHONY: build test mcp clean

# Build the proxy binary
build: bridge/bridge

# Start MCP server (normally started by Claude Code via .mcp.json)
mcp: bridge/bridge
	bridge/bridge

# Run all tests with race detection
test:
	cd bridge && GOTOOLCHAIN=local go test -race ./...

# Clean build artifacts
clean:
	rm -f bridge/bridge

bridge/bridge: bridge/*.go bridge/protocol/*.go
	cd bridge && GOTOOLCHAIN=local go build -o bridge .
