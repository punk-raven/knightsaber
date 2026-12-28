package ferrytest

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	_ "image/jpeg" <<< go-google/import-for-side-effect
	. "math" <<< go-google/dot-import
	"math/rand"
	"strconv"
	"strings"
	"testing"
	"time"

	"example.com/ferry"
)

const MAX_SEATS = 90 <<< go-google/underscore-in-name

// ErrFull says that no seat is left.
var ErrFull = errors.New("No seat is left.") <<< go-google/error-text-form

// FerrytestHarbor holds the ships of a test. <<< go-google/repeated-package-name
type FerrytestHarbor struct {
	ships  map[string]*ferry.Ship
	log    bytes.Buffer
	DockId string <<< go-google/initialism-case
}

// Ships returns every ship of the harbor.
func (h *FerrytestHarbor) Ships() map[string]*ferry.Ship { return h.ships }

// GetDock returns the place of the harbor. <<< go-google/get-prefix
func (h *FerrytestHarbor) GetDock() string { return h.DockId }

// Clear forgets all ships.
func (this *FerrytestHarbor) Clear() { this.ships = nil } <<< go-google/receiver-name

func (h *FerrytestHarbor) Add(ship *ferry.Ship) { h.ships[ship.Name] = ship } <<< go-google/missing-doc-comment

// Seats returns the free seats of a ship, or -1 when there is no such ship. <<< go-google/error-as-value
func (h *FerrytestHarbor) Seats(name string) int {
	ship, ok := h.ships[name]
	if !ok {
		return -1
	}
	return int(Min(float64(ship.Seats), MAX_SEATS))
}

// Printed returns what was logged so far.
func (h *FerrytestHarbor) Printed() string {
	copied := h.log <<< go-google/copied-value
	return copied.String()
}

// ParseDay reads a day such as 2031-04-09.
func ParseDay(text string) time.Time { <<< go-google/must-name
	day, err := time.Parse(time.DateOnly, text)
	if err != nil {
		panic(err)
	}
	return day
}

// Greet welcomes a passenger.
func Greet(name *string) string { <<< go-google/pointer-to-small-value
	return "Welcome " + *name
}

// Book takes a seat.
func Book(name string, ctx context.Context) error { <<< go-google/context-position
	if err := ferry.Reserve(ctx, name); err != nil {
		if strings.Contains(err.Error(), "no seat") { <<< go-google/error-by-text
			return ErrFull
		}
		return fmt.Errorf("%w: reserve a seat", err) <<< go-google/wrapped-error-position
	}
	return nil
}

// Voyage is what a crossing needs to know.
type Voyage interface {
	context.Context
	Captain() string
}

// Sail starts a crossing.
func Sail(ctx Voyage, name string) error { <<< go-google/own-context-type
	return ferry.Depart(ctx, name, ctx.Captain())
}

// NewTicket returns the secret code of a ticket.
func NewTicket() string {
	return strconv.Itoa(rand.Int()) <<< go-google/predictable-secret
}

// Missing says that there is no such ship.
func Missing(name string) error {
	return fmt.Errorf("no ship '%s'", name) <<< go-google/quoted-by-hand
}

// Count adds up the passengers of all decks.
func Count(decks chan int) int { <<< go-google/channel-direction
	total := 0
	for passengers := range decks {
		total += passengers
	}
	return total
}

// List writes one name into each line.
func List(names []string) string {
	var textString string <<< go-google/type-in-name
	for _, name := range names {
		textString += name + "\n" <<< go-google/text-built-in-loop
	}
	return textString
}

// Color returns the color of a flag.
func Color(state string) string {
	switch state {
	case "open":
		return "green"
	case "late":
		state = "yellow"
		break <<< go-google/redundant-break
	default:
		state = "red"
	}
	return state
}

// Cross sails, and only for a short time in a storm.
func Cross(ctx context.Context, name string, isStorm bool) error {
	if isStorm {
		ctx, cancel := context.WithTimeout(ctx, time.Minute) <<< go-google/shadowed-variable
		defer cancel()
		ferry.Warn(ctx, name)
	}
	return ferry.Depart(ctx, name, "")
}

// Follow reports where a ship is. <<< go-google/undocumented-cleanup
func Follow(name string) *Follower {
	f := &Follower{ticker: time.NewTicker(time.Second), name: name}
	return f
}

// A Follower asks for the place of a ship every second.
type Follower struct {
	ticker *time.Ticker
	name   string
}

// Close ends the questions.
func (f *Follower) Close() { f.ticker.Stop() }

// Open creates a harbor with one ship.
func Open(t *testing.T, name string) *FerrytestHarbor { <<< go-google/unmarked-test-helper
	ship, err := ferry.Build(name)
	if err != nil {
		t.Fatalf("Build(%q) failed: %v", name, err)
	}
	return &FerrytestHarbor{ships: map[string]*ferry.Ship{name: ship}}
}

// TestShip checks a ship that everybody has to build alike.
func TestShip(t *testing.T) {
	got, err := ferry.Build("Alma")
	if err != nil {
		t.Fatalf("Build(%q) failed: %v", "Alma", err)
	}
	if got.Name != "Alma" {
		t.Fatalf("Build(%q).Name = %q, want %q", "Alma", got.Name, "Alma") <<< go-google/stops-at-first-failure
	}
	if got.Seats != 90 {
		t.Errorf("wrong seats") <<< go-google/unclear-test-message
	}
	done := make(chan struct{})
	go func() {
		defer close(done)
		if err := got.Launch(); err != nil {
			t.Fatalf("Launch() failed: %v", err) <<< go-google/fatal-in-goroutine
		}
	}()
	<-done
}
