use super::{Pack, PackRule};

pub(super) static PACK: Pack = Pack {
    key: "go",
    name: "Go",
    files: &["*.go", "!*_test.go"],
    not_reported: "names, the order of imports, line length, how declarations are grouped, and speed \
                   outside of code that runs very often.",
    rules: &[
        PackRule {
            id: "go/shared-slice-or-map",
            text: "Copy a slice or map before keeping one that a caller passed in, and before handing out one that is kept inside, unless sharing it is the documented purpose.",
            reason: "Both sides then hold the same memory, so a later change on one side silently changes the other, also past a lock.",
            bad: "func (c *Cart) Items() []Item {\n\tc.mu.Lock()\n\tdefer c.mu.Unlock()\n\treturn c.items\n}",
            good: "func (c *Cart) Items() []Item {\n\tc.mu.Lock()\n\tdefer c.mu.Unlock()\n\treturn slices.Clone(c.items)\n}",
        },
        PackRule {
            id: "go/unstopped-goroutine",
            text: "Give every goroutine that can outlive its work a way to end, such as a context, a closed channel or a finite amount of work.",
            reason: "Nothing ever stops it, so every call leaves one more behind, with its memory and connections, and work goes on after a shutdown.",
            bad: "go func() {\n\tfor {\n\t\tsync()\n\t\ttime.Sleep(time.Minute)\n\t}\n}()",
            good: "go func() {\n\tfor {\n\t\tselect {\n\t\tcase <-ctx.Done():\n\t\t\treturn\n\t\tcase <-ticker.C:\n\t\t\tsync()\n\t\t}\n\t}\n}()",
        },
        PackRule {
            id: "go/unchecked-type-assertion",
            text: "Take the second result of a type assertion and handle the case that it is false, unless the lines before already prove the type.",
            reason: "With only one result, a value of any other type stops the program with a panic.",
            bad: "user := ctx.Value(userKey).(*User)",
            good: "user, ok := ctx.Value(userKey).(*User)\nif !ok {\n\treturn errNoUser\n}",
        },
        PackRule {
            id: "go/panic-or-exit",
            text: "Return an error for what can go wrong while the program runs. Do not call panic there, and call os.Exit or log.Fatal only in main.",
            reason: "One bad request or file ends the whole process, callers cannot react, and an exit also skips every deferred cleanup.",
            bad: "func load(path string) Config {\n\tdata, err := os.ReadFile(path)\n\tif err != nil {\n\t\tlog.Fatal(err)\n\t}",
            good: "func load(path string) (Config, error) {\n\tdata, err := os.ReadFile(path)\n\tif err != nil {\n\t\treturn Config{}, err\n\t}",
        },
        PackRule {
            id: "go/mixed-atomic",
            text: "Use sync/atomic for every access to a field that is accessed with it anywhere, or use a type such as atomic.Int64.",
            reason: "A plain read or write next to an atomic one is a data race, so it can see an old value or lose an update.",
            bad: "atomic.AddInt64(&s.open, 1)\n// in another method\nif s.open > limit {",
            good: "s.open.Add(1) // open is an atomic.Int64\n// in another method\nif s.open.Load() > limit {",
        },
        PackRule {
            id: "go/ignored-error",
            text: "Handle or return an error that means that work was not done. Neither drop it nor only log it and go on as if it had worked.",
            reason: "The caller believes that the work succeeded, so data is lost or a wrong value is used later, far from the cause.",
            bad: "tx.Commit()\nreturn nil",
            good: "return tx.Commit()",
        },
        PackRule {
            id: "go/unmatchable-error",
            text: "Keep the original error inside a new one with %w when callers look for it with errors.Is, errors.As or a comparison.",
            reason: "With %v or a new text the original is gone, so the check of the caller never matches and it takes the wrong path.",
            bad: "return fmt.Errorf(\"find user: %v\", err) // callers check for sql.ErrNoRows",
            good: "return fmt.Errorf(\"find user: %w\", err)",
        },
        PackRule {
            id: "go/day-as-24-hours",
            text: "Use AddDate to get to the same time on another day. Add 24 hours only when exactly that much time is meant.",
            reason: "On days when the clocks change, a day has 23 or 25 hours, so the result has the wrong hour or even the wrong date.",
            bad: "nextRun := lastRun.Add(24 * time.Hour) // every day at 9:00",
            good: "nextRun := lastRun.AddDate(0, 0, 1)",
        },
        PackRule {
            id: "go/valid-zero-enum",
            text: "Let the zero value of an enum mean unknown or not set, unless it is a default that is safe when somebody forgets to set it.",
            reason: "A field that nobody filled in is zero, so it silently counts as the first real value.",
            bad: "const (\n\tAdmin Role = iota\n\tMember\n)",
            good: "const (\n\tUnknownRole Role = iota\n\tAdmin\n\tMember\n)",
        },
        PackRule {
            id: "go/unclosed-resource",
            text: "Close files, response bodies and database rows on every path once they were opened without an error, also when a later step fails.",
            reason: "Each one that stays open holds a file handle or a connection, until no new one can be opened.",
            bad: "resp, err := client.Get(url)\nif err != nil {\n\treturn err\n}\nif resp.StatusCode != http.StatusOK {\n\treturn errStatus\n}\ndefer resp.Body.Close()",
            good: "resp, err := client.Get(url)\nif err != nil {\n\treturn err\n}\ndefer resp.Body.Close()\nif resp.StatusCode != http.StatusOK {\n\treturn errStatus\n}",
        },
    ],
};
