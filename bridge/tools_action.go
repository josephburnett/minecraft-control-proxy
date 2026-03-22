package main

import (
	"context"
	"fmt"
	"strings"

	"github.com/mark3labs/mcp-go/mcp"
	"github.com/mark3labs/mcp-go/server"
)

func registerActionTools(s *server.MCPServer, state *GameState) {
	// chat
	s.AddTool(
		mcp.NewTool("chat",
			mcp.WithDescription("Send a chat message to the server as the connected player"),
			mcp.WithString("message",
				mcp.Required(),
				mcp.Description("The chat message to send"),
			),
		),
		func(ctx context.Context, req mcp.CallToolRequest) (*mcp.CallToolResult, error) {
			if err := requireConnected(state); err != nil {
				return mcp.NewToolResultError(err.Error()), nil
			}
			msg, err := req.RequireString("message")
			if err != nil {
				return mcp.NewToolResultError(err.Error()), nil
			}
			sender := state.Sender()
			if sender == nil {
				return mcp.NewToolResultError("server connection not available"), nil
			}
			if err := sender.SendChat(msg); err != nil {
				return mcp.NewToolResultError(fmt.Sprintf("send error: %v", err)), nil
			}
			return mcp.NewToolResultText(fmt.Sprintf("sent chat: %s", msg)), nil
		},
	)

	// command
	s.AddTool(
		mcp.NewTool("command",
			mcp.WithDescription("Execute a Minecraft command on the server (e.g. 'time set day', 'give @s diamond 64'). Do not include the leading slash."),
			mcp.WithString("command",
				mcp.Required(),
				mcp.Description("The command to execute (without leading /)"),
			),
		),
		func(ctx context.Context, req mcp.CallToolRequest) (*mcp.CallToolResult, error) {
			if err := requireConnected(state); err != nil {
				return mcp.NewToolResultError(err.Error()), nil
			}
			cmd, err := req.RequireString("command")
			if err != nil {
				return mcp.NewToolResultError(err.Error()), nil
			}
			cmd = strings.TrimPrefix(cmd, "/")

			sender := state.Sender()
			if sender == nil {
				return mcp.NewToolResultError("server connection not available"), nil
			}
			if err := sender.SendCommand(cmd); err != nil {
				return mcp.NewToolResultError(fmt.Sprintf("command error: %v", err)), nil
			}
			return mcp.NewToolResultText(fmt.Sprintf("executed: /%s", cmd)), nil
		},
	)
}
