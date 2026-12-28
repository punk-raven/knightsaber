// Package ferrytest helps to test programs that use ferries.
package ferrytest

import (
	"context"
	"crypto/rand"
	"errors"
	"fmt"
	"strings"
	"testing"
	"time"

	"example.com/ferry"
)

const maxSeats = 90

// ErrFull says that no seat is left.
var ErrFull = errors.New("no seat is left")

// Harbor holds the ships of a test.
type Harbor struct {
	ships  map[string]*ferry.Ship
	DockID string
}

// Dock returns the place of the harbor.
func (h *Harbor) Dock() string { return h.DockID }

// Add lets a ship in.
func (h *Harbor) Add(ship *ferry.Ship) { h.ships[ship.Name] = ship }

// Seats returns the free seats of a ship, and ok=false when there is no such ship.
func (h *Harbor) Seats(name string) (seats int, ok bool) {
	ship, ok := h.ships[name]
	if !ok {
		return 0, false
	}
	return min(ship.Seats, maxSeats), true
}

// MustParseDay reads a day such as 2031-04-09, and panics when it is none.
func MustParseDay(text string) time.Time {
	day, err := time.Parse(time.DateOnly, text)
	if err != nil {
		panic(err)
	}
	return day
}

// Book takes a seat.
func Book(ctx context.Context, name string) error {
	err := ferry.Reserve(ctx, name)
	if errors.Is(err, ferry.ErrNoSeat) {
		return ErrFull
	}
	if err != nil {
		return fmt.Errorf("reserve a seat for %q: %w", name, err)
	}
	return nil
}

// NewTicket returns the secret code of a ticket.
func NewTicket() string { return rand.Text() }

// Count adds up the passengers of all decks.
func Count(decks <-chan int) int {
	total := 0
	for passengers := range decks {
		total += passengers
	}
	return total
}

// List writes one name into each line.
func List(names []string) string {
	var lines strings.Builder
	for _, name := range names {
		lines.WriteString(name)
		lines.WriteByte('\n')
	}
	return lines.String()
}

// Cross sails, and only for a short time in a storm.
func Cross(ctx context.Context, name string, isStorm bool) error {
	if isStorm {
		var cancel context.CancelFunc
		ctx, cancel = context.WithTimeout(ctx, time.Minute)
		defer cancel()
	}
	return ferry.Depart(ctx, name, "")
}

// Open creates a harbor with one ship.
func Open(t *testing.T, name string) *Harbor {
	t.Helper()
	ship, err := ferry.Build(name)
	if err != nil {
		t.Fatalf("Build(%q) failed: %v", name, err)
	}
	return &Harbor{ships: map[string]*ferry.Ship{name: ship}}
}

// TestShip checks a ship that everybody has to build alike.
func TestShip(t *testing.T) {
	got, err := ferry.Build("Alma")
	if err != nil {
		t.Fatalf("Build(%q) failed: %v", "Alma", err)
	}
	if got.Name != "Alma" {
		t.Errorf("Build(%q).Name = %q, want %q", "Alma", got.Name, "Alma")
	}
	done := make(chan struct{})
	go func() {
		defer close(done)
		if err := got.Launch(); err != nil {
			t.Errorf("Launch() failed: %v", err)
		}
	}()
	<-done
}
