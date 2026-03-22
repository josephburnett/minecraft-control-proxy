package protocol

// Protocol states
const (
	StateHandshaking  = 0
	StateStatus       = 1
	StateLogin        = 2
	StateConfiguration = 3
	StatePlay         = 4
)

// ProtocolVersion represents a supported Minecraft protocol version.
type ProtocolVersion struct {
	Version int32
	Name    string

	// Clientbound Play packet IDs
	PlayLogin                    int32
	Respawn                      int32
	SynchronizePlayerPosition    int32
	SetHealth                    int32
	SetContainerContent          int32
	SetContainerSlot             int32
	SystemChatMessage            int32
	PlayerChatMessage            int32
	PlayerInfoUpdate             int32
	PlayerInfoRemove             int32
	UpdateTime                   int32
	UpdateAttributes             int32
	SpawnEntity                  int32
	RemoveEntities               int32
	UpdateEntityPosition         int32
	UpdateEntityPositionRotation int32
	DisconnectPlay               int32
	KeepAliveClientbound         int32
	SetDefaultSpawnPosition      int32

	// Clientbound Login packet IDs
	DisconnectLogin        int32
	EncryptionRequest      int32
	LoginSuccess           int32
	SetCompression         int32
	LoginPluginRequest     int32

	// Clientbound Configuration packet IDs
	FinishConfiguration    int32
	RegistryData           int32
	DisconnectConfig       int32
	KeepAliveConfigClient  int32

	// Serverbound Handshaking
	Handshake int32

	// Serverbound Login
	LoginStart           int32
	EncryptionResponse   int32
	LoginAcknowledged    int32
	LoginPluginResponse  int32

	// Serverbound Configuration
	AckFinishConfig      int32
	KeepAliveConfigServer int32

	// Serverbound Play packet IDs
	SetPlayerPosition         int32
	SetPlayerPositionRotation int32
	SetPlayerRotation         int32
	ChatMessage               int32
	ChatCommand               int32
	KeepAliveServerbound      int32
	ConfirmTeleportation      int32
}

// Protocol769 is Minecraft 1.21.4 (protocol version 769).
var Protocol769 = ProtocolVersion{
	Version: 769,
	Name:    "1.21.4",

	// Clientbound Play
	PlayLogin:                    0x2C,
	Respawn:                      0x49,
	SynchronizePlayerPosition:    0x42,
	SetHealth:                    0x5F,
	SetContainerContent:          0x13,
	SetContainerSlot:             0x15,
	SystemChatMessage:            0x6E,
	PlayerChatMessage:            0x3A,
	PlayerInfoUpdate:             0x40,
	PlayerInfoRemove:             0x3F,
	UpdateTime:                   0x66,
	UpdateAttributes:             0x73,
	SpawnEntity:                  0x01,
	RemoveEntities:               0x44,
	UpdateEntityPosition:         0x30,
	UpdateEntityPositionRotation: 0x31,
	DisconnectPlay:               0x1D,
	KeepAliveClientbound:         0x27,
	SetDefaultSpawnPosition:      0x56,

	// Clientbound Login
	DisconnectLogin:    0x00,
	EncryptionRequest:  0x01,
	LoginSuccess:       0x02,
	SetCompression:     0x03,
	LoginPluginRequest: 0x04,

	// Clientbound Configuration
	FinishConfiguration:   0x03,
	RegistryData:          0x07,
	DisconnectConfig:      0x02,
	KeepAliveConfigClient: 0x04,

	// Serverbound Handshaking
	Handshake: 0x00,

	// Serverbound Login
	LoginStart:          0x00,
	EncryptionResponse:  0x01,
	LoginAcknowledged:   0x03,
	LoginPluginResponse: 0x02,

	// Serverbound Configuration
	AckFinishConfig:       0x03,
	KeepAliveConfigServer: 0x04,

	// Serverbound Play
	SetPlayerPosition:         0x1C,
	SetPlayerPositionRotation: 0x1D,
	SetPlayerRotation:         0x1E,
	ChatMessage:               0x07,
	ChatCommand:               0x05,
	KeepAliveServerbound:      0x19,
	ConfirmTeleportation:      0x00,
}

// SupportedVersions maps protocol version numbers to their definitions.
var SupportedVersions = map[int32]*ProtocolVersion{
	769: &Protocol769,
}

// DefaultVersion is the default protocol version used when none is negotiated.
var DefaultVersion = &Protocol769
