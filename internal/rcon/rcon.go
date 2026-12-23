package rcon

import (
	"context"
	"fmt"

	"github.com/jltobler/go-rcon"
)

type rconResult struct {
	outputs []string
	err     error
}

// SendCommands runs commands one after another over one connection.
func SendCommands(ctx context.Context, RCONHost string, RCONPort int, RCONPassword string, commands []string) ([]string, error) {
	// Run the commands in a goroutine to allow for timeout handling
	resultCh := make(chan rconResult, 1)
	go func() {
		conn, err := rcon.Dial(fmt.Sprintf("rcon://%s:%d", RCONHost, RCONPort), RCONPassword)
		if err != nil {
			resultCh <- rconResult{err: fmt.Errorf("failed to establish connection: %w", err)}
			return
		}
		defer conn.Close()

		outputs := make([]string, 0, len(commands))
		for _, command := range commands {
			if ctx.Err() != nil {
				return
			}
			output, err := conn.SendCommand(command)
			if err != nil {
				resultCh <- rconResult{err: err}
				return
			}
			outputs = append(outputs, output)
		}
		resultCh <- rconResult{outputs: outputs}
	}()

	// Wait for either the results or a timeout
	select {
	case <-ctx.Done():
		return nil, ctx.Err()
	case result := <-resultCh:
		return result.outputs, result.err
	}
}
