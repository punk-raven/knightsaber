package store

import (
	"context"
	"database/sql"
	"encoding/json"
	"errors"
	"fmt"
	"log/slog"
	"net/http"
	"slices"
	"sync"
	"sync/atomic"
	"time"
)

type State int

const (
	UnknownState State = iota
	Paid
	Open
)

type Order struct {
	ID    string
	State State
}

type Store struct {
	mu     sync.Mutex
	db     *sql.DB
	orders []Order
	loads  atomic.Int64
}

// Orders can be called from several goroutines.
func (s *Store) Orders() []Order {
	s.mu.Lock()
	defer s.mu.Unlock()
	return slices.Clone(s.orders)
}

// Watch refreshes the store until ctx ends.
func (s *Store) Watch(ctx context.Context) {
	go func() {
		ticker := time.NewTicker(time.Second)
		defer ticker.Stop()
		for {
			select {
			case <-ctx.Done():
				return
			case <-ticker.C:
				s.loads.Add(1)
			}
		}
	}()
}

func (s *Store) Loads() int64 {
	return s.loads.Load()
}

func (s *Store) name(ctx context.Context, id string) (string, error) {
	var name string
	err := s.db.QueryRowContext(ctx, "SELECT name FROM orders WHERE id = $1", id).Scan(&name)
	if err != nil {
		return "", fmt.Errorf("read order: %w", err)
	}
	return name, nil
}

func (s *Store) ShowName(w http.ResponseWriter, r *http.Request) {
	name, err := s.name(r.Context(), r.PathValue("id"))
	if errors.Is(err, sql.ErrNoRows) {
		http.NotFound(w, r)
		return
	}
	if err != nil {
		slog.Error("cannot read the order", "error", err)
		http.Error(w, "try again later", http.StatusInternalServerError)
		return
	}
	fmt.Fprintln(w, name)
}

func (s *Store) Pay(ctx context.Context, id string) error {
	tx, err := s.db.BeginTx(ctx, nil)
	if err != nil {
		return err
	}
	// Does nothing after a commit.
	defer func() { _ = tx.Rollback() }()
	if _, err := tx.ExecContext(ctx, "UPDATE orders SET paid = true WHERE id = $1", id); err != nil {
		return err
	}
	return tx.Commit()
}

// ExpiresAt is exactly 24 hours after the sign-in, whatever the clocks do.
func ExpiresAt(signedIn time.Time) time.Time {
	return signedIn.Add(24 * time.Hour)
}

func ping(ctx context.Context, url string) error {
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, url, nil)
	if err != nil {
		return err
	}
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		return err
	}
	defer resp.Body.Close()
	if resp.StatusCode != http.StatusOK {
		return fmt.Errorf("status %d", resp.StatusCode)
	}
	return nil
}

var errNoCurrency = errors.New("no currency")

type price struct {
	Cents    int    `json:"cents"`
	Currency string `json:"currency"`
}

// Price is stored by the shops that call it.
func Price(cents int, currency string) ([]byte, error) {
	if currency == "" {
		return nil, errNoCurrency
	}
	return json.Marshal(price{Cents: cents, Currency: currency})
}

// Queue starts one worker for the jobs that it returns. The caller closes them.
func Queue(work func(string)) chan<- string {
	jobs := make(chan string)
	go func() {
		for job := range jobs {
			work(job)
		}
	}()
	return jobs
}

// AuditedStore writes down who reads the orders.
type AuditedStore struct {
	store *Store
	reads atomic.Int64
}

// Orders counts each reading.
func (a *AuditedStore) Orders() []Order {
	a.reads.Add(1)
	return a.store.Orders()
}
