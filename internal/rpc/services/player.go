package services

import (
	"context"
	"errors"
	"strings"
	"sync"
	"time"

	"connectrpc.com/connect"
	storage "github.com/Joelpcm/cubel/internal/db"
	"github.com/Joelpcm/cubel/internal/players"
	v1 "github.com/Joelpcm/cubel/pkg/proto/cubel/v1"
	"github.com/Joelpcm/cubel/pkg/proto/cubel/v1/cubelv1connect"
	"google.golang.org/protobuf/types/known/timestamppb"
)

// Compile-time check that PlayerService implements the interface
var _ cubelv1connect.PlayerServiceHandler = (*PlayerService)(nil)

// How long the state of the players online is reused, so that several people
// looking at the same server do not ask it more often
const playersFreshness = 2 * time.Second

// PlayerService implements the Player service
type PlayerService struct {
	servers *ServerService
	faces   *players.Faces
	logins  *players.Logins

	mu     sync.Mutex
	online map[string]*onlinePlayers
}

type onlinePlayers struct {
	mu      sync.Mutex
	read    time.Time
	players []players.Player
	pings   map[string]float64
}

// NewPlayerService creates a new player service
func NewPlayerService(servers *ServerService) *PlayerService {
	return &PlayerService{
		servers: servers,
		faces:   players.NewFaces(),
		logins:  players.NewLogins(),
		online:  make(map[string]*onlinePlayers),
	}
}

func (s *PlayerService) entry(serverID string) *onlinePlayers {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.online[serverID] == nil {
		s.online[serverID] = &onlinePlayers{}
	}
	return s.online[serverID]
}

// readOnline asks a running server for its players and how they are.
func (s *PlayerService) readOnline(ctx context.Context, server *storage.Server) ([]players.Player, map[string]float64) {
	entry := s.entry(server.ID)
	entry.mu.Lock()
	defer entry.mu.Unlock()
	if time.Since(entry.read) < playersFreshness {
		return entry.players, entry.pings
	}

	entry.players, entry.pings = nil, nil
	defer func() { entry.read = time.Now() }()
	log := s.servers.log

	output, err := s.servers.sender.SendCommand(ctx, server.ID, players.Prefix(server.ModLoader)+"list uuids")
	if err != nil {
		log.Debug("Failed to list the players of %s: %v", server.Name, err)
		return nil, nil
	}
	entry.players = players.ParseList(output)
	if len(entry.players) == 0 {
		return nil, nil
	}

	names := make([]string, len(entry.players))
	for i, p := range entry.players {
		names[i] = p.Name
	}
	outputs, err := s.servers.sender.SendCommands(ctx, server.ID, players.StatsCommands(server.MCVersion), 5*time.Second)
	if err != nil {
		log.Debug("Failed to read the state of the players of %s: %v", server.Name, err)
	}
	stats := players.ParseStats(names, outputs)
	for i := range entry.players {
		entry.players[i].Stats = stats[entry.players[i].Name]
	}

	// Behind the proxy of the panel all connections come from the panel
	if server.ProxyHostname == "" {
		output, err := s.servers.docker.Exec(ctx, server.ContainerID, players.PingCommand(server.Port))
		if err != nil {
			log.Debug("Failed to measure the ping of the players of %s: %v", server.Name, err)
		}
		pings := players.ParsePings(output)
		entry.pings = make(map[string]float64)
		for name, address := range s.logins.Addresses(server.DataPath) {
			if ping, ok := pings[address]; ok {
				entry.pings[name] = ping
			}
		}
	}
	return entry.players, entry.pings
}

// ListPlayers lists the players online and those who have been on the server
func (s *PlayerService) ListPlayers(ctx context.Context, req *connect.Request[v1.ListPlayersRequest]) (*connect.Response[v1.ListPlayersResponse], error) {
	server, err := s.servers.store.GetServer(ctx, req.Msg.ServerId)
	if err != nil {
		return nil, connect.NewError(connect.CodeNotFound, errors.New("server not found"))
	}

	resp := &v1.ListPlayersResponse{}
	var online []players.Player
	var pings map[string]float64
	if server.ContainerID != "" {
		if status, err := s.servers.docker.GetContainerStatus(ctx, server.ContainerID); err == nil && status == storage.StatusRunning {
			resp.Running = true
			online, pings = s.readOnline(ctx, server)
		}
	}

	joined := s.servers.metricsCollector.JoinTimes(server.ID)
	for _, p := range players.Known(server, online) {
		player := &v1.Player{
			Name:        p.Name,
			Uuid:        p.UUID,
			Online:      p.Online,
			Bedrock:     players.IsBedrock(p.UUID),
			Face:        s.faces.Get(p.Name, p.UUID),
			Operator:    p.Operator,
			Whitelisted: p.Whitelisted,
			Banned:      p.Banned,
			BanReason:   p.BanReason,
		}
		if p.Stats != nil {
			player.Stats = &v1.PlayerStats{
				Health:    p.Stats.Health,
				MaxHealth: p.Stats.MaxHealth,
				Food:      int32(p.Stats.Food),
				Level:     int32(p.Stats.Level),
				Gamemode:  p.Stats.GameMode,
				Dimension: p.Stats.Dimension,
				X:         p.Stats.Position[0],
				Y:         p.Stats.Position[1],
				Z:         p.Stats.Position[2],
			}
		}
		if p.Online {
			if ping, ok := pings[p.Name]; ok {
				player.PingMs = &ping
			}
			if since, ok := joined[p.Name]; ok {
				player.ConnectedSince = timestamppb.New(since)
			}
		}
		if !p.LastSeen.IsZero() {
			player.LastSeen = timestamppb.New(p.LastSeen)
		}
		resp.Players = append(resp.Players, player)
	}
	return connect.NewResponse(resp), nil
}

var playerActions = map[v1.PlayerAction]players.Action{
	v1.PlayerAction_PLAYER_ACTION_MESSAGE:          players.ActionMessage,
	v1.PlayerAction_PLAYER_ACTION_KICK:             players.ActionKick,
	v1.PlayerAction_PLAYER_ACTION_BAN:              players.ActionBan,
	v1.PlayerAction_PLAYER_ACTION_PARDON:           players.ActionPardon,
	v1.PlayerAction_PLAYER_ACTION_OP:               players.ActionOp,
	v1.PlayerAction_PLAYER_ACTION_DEOP:             players.ActionDeop,
	v1.PlayerAction_PLAYER_ACTION_WHITELIST_ADD:    players.ActionWhitelistAdd,
	v1.PlayerAction_PLAYER_ACTION_WHITELIST_REMOVE: players.ActionWhitelistRemove,
	v1.PlayerAction_PLAYER_ACTION_GAMEMODE:         players.ActionGameMode,
	v1.PlayerAction_PLAYER_ACTION_HEAL:             players.ActionHeal,
	v1.PlayerAction_PLAYER_ACTION_FEED:             players.ActionFeed,
	v1.PlayerAction_PLAYER_ACTION_TELEPORT:         players.ActionTeleport,
	v1.PlayerAction_PLAYER_ACTION_KILL:             players.ActionKill,
}

// RunPlayerAction runs an everyday command on a player
func (s *PlayerService) RunPlayerAction(ctx context.Context, req *connect.Request[v1.RunPlayerActionRequest]) (*connect.Response[v1.RunPlayerActionResponse], error) {
	msg := req.Msg
	server, err := s.servers.store.GetServer(ctx, msg.ServerId)
	if err != nil {
		return nil, connect.NewError(connect.CodeNotFound, errors.New("server not found"))
	}
	command, err := players.Command(server.ModLoader, playerActions[msg.Action], msg.Name, msg.Uuid, msg.Value)
	if err != nil {
		return nil, connect.NewError(connect.CodeInvalidArgument, err)
	}

	// The same path as the console, so the command also shows up there
	result, err := s.servers.SendCommand(ctx, connect.NewRequest(&v1.SendCommandRequest{Id: server.ID, Command: command}))
	if err != nil {
		return nil, err
	}

	entry := s.entry(server.ID)
	entry.mu.Lock()
	entry.read = time.Time{}
	entry.mu.Unlock()

	output := strings.TrimSpace(result.Msg.Output)
	if !result.Msg.Success {
		output = result.Msg.Error
	}
	return connect.NewResponse(&v1.RunPlayerActionResponse{
		Success: result.Msg.Success && !players.Failed(output),
		Output:  output,
	}), nil
}
