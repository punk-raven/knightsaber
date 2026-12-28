package store

import (
	"context"
	"database/sql"
	"encoding/json"
	"errors"
	"fmt"
	"log"
	"net/http"
	"os"
	"sync"
	"sync/atomic"
	"time"
)

type State int

const (
	Paid State = iota <<< go/valid-zero-enum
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
	loads  int64
}

// Orders can be called from several goroutines.
func (s *Store) Orders() []Order {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.orders <<< go/shared-slice-or-map
}

// Watch refreshes the store for one connection. The server calls it for each new one.
func (s *Store) Watch() {
	go func() { <<< go/unstopped-goroutine
		for {
			s.refresh()
			time.Sleep(time.Second)
		}
	}()
}

func (s *Store) refresh() {
	atomic.AddInt64(&s.loads, 1)
}

func (s *Store) Loads() int64 {
	return s.loads <<< go/mixed-atomic
}

func userOf(r *http.Request) string {
	return r.Context().Value("user").(string) <<< go/unchecked-type-assertion
}

func (s *Store) name(ctx context.Context, id string) (string, error) {
	var name string
	err := s.db.QueryRowContext(ctx, "SELECT name FROM orders WHERE id = $1", id).Scan(&name)
	if err != nil {
		return "", fmt.Errorf("read order: %v", err) <<< go/unmatchable-error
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
		log.Fatal(err) <<< go/panic-or-exit
	}
	fmt.Fprintln(w, name, userOf(r))
}

func (s *Store) Pay(ctx context.Context, id string) error {
	tx, err := s.db.BeginTx(ctx, nil)
	if err != nil {
		return err
	}
	defer tx.Rollback()
	if _, err := tx.ExecContext(ctx, "UPDATE orders SET paid = true WHERE id = $1", id); err != nil {
		return err
	}
	tx.Commit() <<< go/ignored-error
	return nil
}

// NextReport is at the same time on the next day, where the shop is.
func NextReport(last time.Time) time.Time {
	return last.Add(24 * time.Hour) <<< go/day-as-24-hours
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
	if resp.StatusCode != http.StatusOK {
		return fmt.Errorf("status %d", resp.StatusCode) <<< go/unclosed-resource
	}
	return resp.Body.Close()
}

var currency string

func init() {
	raw, _ := os.ReadFile("currency.txt") <<< go/work-in-init
	currency = string(raw)
}

// SetCurrency changes what every later price is shown in.
func SetCurrency(name string) {
	currency = name <<< go/mutable-global
}

type price struct {
	Cents    int <<< go/missing-field-tag
	Currency string
}

// Price is stored by the shops that call it.
func Price(cents int) ([]byte, error) {
	return json.Marshal(price{Cents: cents, Currency: currency})
}

// Queue starts one worker for the jobs that it returns. The caller closes them.
func Queue(work func(string)) chan<- string {
	jobs := make(chan string, 500) <<< go/large-channel-buffer
	go func() {
		for job := range jobs {
			work(job)
		}
	}()
	return jobs
}

// AuditedStore writes down who reads the orders.
type AuditedStore struct {
	*Store <<< go/embedded-type-in-public-struct
	reads atomic.Int64
}
