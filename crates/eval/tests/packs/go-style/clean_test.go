package pages

import (
	"errors"
	"fmt"
	"io"
	"net/http"
	"os"
	"strconv"
	"sync"
	"testing"
	"time"

	"github.com/stretchr/testify/assert"
)

const (
	_minPort = 1024
	_maxPort = 65535
)

// ErrMissing tells that there is no such page.
var ErrMissing = errors.New("missing")

var _ http.Handler = (*Pages)(nil)

// Pages answers requests.
type Pages struct {
	mu  sync.Mutex
	all map[string]string
}

// NewPages has no pages yet.
func NewPages() *Pages {
	return &Pages{all: make(map[string]string)}
}

func (p *Pages) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	p.mu.Lock()
	defer p.mu.Unlock()
	fmt.Fprintln(w, p.all[r.URL.Path])
}

// Poll waits for the delay.
func Poll(delay time.Duration) {
	time.Sleep(delay)
}

func loadPage(path string) ([]byte, error) {
	data, err := os.ReadFile(path)
	if err != nil {
		return nil, fmt.Errorf("read page %q: %w", path, err)
	}
	return data, nil
}

func isPort(port int) bool {
	return port >= _minPort && port <= _maxPort
}

func lines(w io.Writer, numbers []int) error {
	end := []byte("\n")
	for _, n := range numbers {
		if _, err := io.WriteString(w, strconv.Itoa(n)); err != nil {
			return err
		}
		if _, err := w.Write(end); err != nil {
			return err
		}
	}
	return nil
}

func names(text string) []string {
	if text == "" {
		return nil
	}
	return []string{"page", text}
}

func TestNames(t *testing.T) {
	tests := []struct {
		give string
		want []string
	}{
		{give: "", want: nil},
		{give: "a", want: []string{"page", "a"}},
	}
	for _, tt := range tests {
		t.Run(tt.give, func(t *testing.T) {
			assert.Equal(t, tt.want, names(tt.give))
		})
	}
}
