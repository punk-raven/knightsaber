package com.example.library;

import java.io.IOException;
import java.io.Reader;
import java.time.LocalDate;
import java.util.ArrayList;
import java.util.List;

/** The books of one library. */
public class Shelf implements AutoCloseable {
  private static final long MAX_BYTES = 5000000000L;

  private final List<Book> books = new ArrayList<>();
  private final Reader source;
  private int lent = 0;

  Shelf(Reader source) {
    this.source = source;
  }

  /** Returns the books that were due before the day. */
  public List<Book> findOverdue(LocalDate day) {
    List<Book> found = new ArrayList<>();
    for (Book book : books) {
      if (book.dueOn().isBefore(day)) {
        found.add(book);
      }
    }
    return found;
  }

  void lend(Book book) {
    lent++;
    books.remove(book);
  }

  void lend(Book book, LocalDate until) {
    lend(book.dueOn(until));
  }

  boolean hasRoom(long bytes) {
    return bytes < MAX_BYTES;
  }

  @Override
  public void close() throws IOException {
    source.close();
  }
}
