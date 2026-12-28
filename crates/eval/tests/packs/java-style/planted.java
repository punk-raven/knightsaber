package com.example.library;

import java.io.*; <<< java-style/wildcard-import
import java.time.LocalDate;
import java.util.ArrayList;
import java.util.List;
import java.util.Objects;

/** The books of one library. */
public class Shelf {
  private static final List<String> LANGUAGES = new ArrayList<>(); <<< java-style/constant-name
  private static final long MAX_BYTES = 5000000000l; <<< java-style/lowercase-long

  private final List<Book> books = new ArrayList<>();
  private final Reader source;
  private int lent, reserved = 0; <<< java-style/several-variables

  Shelf(Reader source) {
    this.source = source;
  }

  public List<Book> overdue(LocalDate day, int graceDays, boolean withReserved) { <<< java-style/missing-javadoc
    List<Book> found = new ArrayList<>();
    for (Book book : books) {
      if (book.dueOn().plusDays(graceDays).isBefore(day)) found.add(book); <<< java-style/missing-braces
    }
    return found;
  }

  void lend(Book book) {
    String message; <<< java-style/early-declaration
    lent++;
    books.remove(book);
    LANGUAGES.add(book.language());
    message = "Lent " + book.title();
    System.out.println(message);
  }

  void giveBack(Book book) {
    lent--;
    books.add(book);
  }

  void lend(Book book, LocalDate until) { <<< java-style/split-overloads
    lend(book.dueOn(until));
  }

  int TotalNumber() { <<< java-style/method-name
    return books.size() + lent + reserved;
  }

  String firstTitle() {
    String titles[] = books.stream().map(Book::title).toArray(String[]::new); <<< java-style/array-brackets
    return titles.length == 0 ? "" : titles[0];
  }

  String summary() {
    return "This library has " + books.size() + " books on its shelves, " + lent + " that are lent and " + reserved + " reserved ones"; <<< java-style/long-line
  }

  void pause(Thread worker) throws InterruptedException {
    worker.sleep(MAX_BYTES / 1000000000L); <<< java-style/static-through-object
  }

  void close() {
    try {
      source.close();
    } catch (IOException e) {
      throw new UncheckedIOException(e);
    }
  }

  public int hashCode() { <<< java-style/missing-override
    return Objects.hash(books);
  }

  @Override
  protected void finalize() { <<< java-style/finalizer
    close();
  }
}

class ShelfPrinter { <<< java-style/several-top-level-classes
  void print(Shelf shelf) {
    System.out.println(shelf.summary());
  }
}
