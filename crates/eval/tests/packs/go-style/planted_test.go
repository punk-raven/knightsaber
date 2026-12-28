package string_utils <<< go-style/package-name

import (
	"github.com/stretchr/testify/assert" <<< go-style/import-order
	"context"
	"errors"
	"fmt"
	"io"
	"log"
	"net/http"
	"os"
	runtimetrace "runtime/trace" <<< go-style/import-alias
	"sync"
	"testing"
)

const minPort = 1024 <<< go-style/ungrouped-declarations
const maxPort = 65535

const retries = 3 <<< go-style/unmarked-global

var started bool = isStarted() <<< go-style/repeated-type

// Missing tells that there is no such page.
var Missing = errors.New("missing") <<< go-style/error-name

func isStarted() bool { return runtimetrace.IsEnabled() }

func (p *Pages) Count() int { <<< go-style/function-order
	return len(p.all)
}

// NewPages has no pages yet.
func NewPages() *Pages {
	p := new(Pages) <<< go-style/new-for-struct
	p.all = map[string]string{} <<< go-style/map-creation
	return p
}

// Pages answers requests. The server takes it as an http.Handler.
type Pages struct { <<< go-style/unverified-interface
	sync.Mutex <<< go-style/mutex-in-api
	all map[string]string
}

func (p *Pages) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	fmt.Fprintln(w, p.all[r.URL.Path])
}

type client struct {
	version int
	http.Client <<< go-style/unclear-embedding
}

func write(w *io.Writer, text string) error { <<< go-style/pointer-to-interface
	_, err := io.WriteString(*w, text)
	return err
}

// Poll asks again after each delay.
func Poll(delay int) error { <<< go-style/time-as-number
	return nil
}

func load_page(ctx context.Context, path string) ([]byte, error) { <<< go-style/function-name
	data, err := os.ReadFile(path)
	if err != nil {
		log.Printf("read page: %v", err)
		return nil, err <<< go-style/error-handled-twice
	}
	if err := ctx.Err(); err != nil {
		return nil, fmt.Errorf("failed to load page: %w", err) <<< go-style/failed-to-prefix
	}
	return data, nil
}

func warm(pages []string) {
	go func() { <<< go-style/goroutine-without-wait
		for _, page := range pages {
			_, _ = load_page(context.Background(), page)
		}
	}()
}

func show(error string) { <<< go-style/built-in-name
	fmt.Println(error)
}

func main() {
	if len(os.Args) < 2 {
		log.Fatal("no path")
	}
	if err := Poll(retries); err != nil {
		log.Fatal(err) <<< go-style/several-exits
	}
}

func lines(w io.Writer, numbers []int) {
	for _, n := range numbers {
		_, _ = io.WriteString(w, fmt.Sprint(n)) <<< go-style/fmt-for-conversion
		_, _ = w.Write([]byte("\n")) <<< go-style/repeated-conversion
	}
}

func titles(pages []client) []string {
	found := make([]string, 0) <<< go-style/missing-capacity
	for _, page := range pages {
		found = append(found, fmt.Sprintf("v%d", page.version))
	}
	return found
}

func send(ctx context.Context, sender string, receivers []string, subject string, text string, attachments [][]byte) error { <<< go-style/long-line
	return ctx.Err()
}

func sendAll(ctx context.Context, all map[string]string) error {
	for to, text := range all { <<< go-style/deep-nesting
		if text != "" {
			if to != "" {
				if err := send(ctx, "shop", []string{to}, "News", text, nil); err != nil {
					return err
				}
			}
		}
	}
	return nil
}

func limit(isLarge bool) int {
	var most int
	if isLarge {
		most = 100
	} else { <<< go-style/needless-else
		most = 10
	}
	return most
}

func names(text string) []string {
	var prefix = "page" <<< go-style/local-declaration
	if text == "" {
		return []string{} <<< go-style/empty-slice
	}
	return []string{prefix, text}
}

func save(path string, data []byte) error {
	err := os.WriteFile(path, data, 0o600) <<< go-style/wide-scope
	if err != nil {
		return err
	}
	return nil
}

func printPage(name string, isLocal, isDone bool) { fmt.Println(name, isLocal, isDone) }

func printHome() {
	printPage("home", true, false) <<< go-style/naked-parameter
}

type user struct {
	first, last, middle string
	isAdmin             bool
}

func users() []user {
	var empty = user{} <<< go-style/empty-struct
	return []user{
		empty,
		{"Ada", "Lovelace", "King", true}, <<< go-style/unnamed-fields
		{first: "Alan", last: "Turing", middle: "", isAdmin: false}, <<< go-style/zero-field
	}
}

func unknown() string {
	return "unknown name:\"home\", \"start\"" <<< go-style/escaped-string
}

func warn(values ...any) {
	msg := "unexpected values %v, %v\n"
	fmt.Printf(msg, values...) <<< go-style/variable-format-string
}

// Report writes a line for people.
func Report(format string, args ...any) { <<< go-style/printf-name
	fmt.Printf(format+"\n", args...)
}

// Open connects to a server. Most callers want the usual cache and log.
func Open(addr string, hasCache bool, out *log.Logger, tries int) (*client, error) { <<< go-style/many-optional-parameters
	return &client{version: tries}, nil
}

func TestNames(t *testing.T) {
	assert.Len(t, names(""), 0) <<< go-style/repeated-test
	assert.Len(t, names("a"), 2)
	assert.Len(t, names("b"), 2)
	assert.Len(t, names("c"), 2)
}
