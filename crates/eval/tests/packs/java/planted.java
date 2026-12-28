package com.example.depot;

import java.io.IOException;
import java.math.BigDecimal;
import java.nio.file.Files;
import java.nio.file.Path;
import java.text.DateFormat;
import java.text.SimpleDateFormat;
import java.util.Date;
import java.util.List;
import java.util.concurrent.BlockingQueue;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.locks.ReentrantLock;

/** Takes parcels in and hands them out. */
public class Depot {
  private static final DateFormat DAY = new SimpleDateFormat("yyyy-MM-dd"); <<< java/shared-date-format
  private static final BigDecimal FEE = new BigDecimal(0.35); <<< java/decimal-from-double

  private final ReentrantLock lock = new ReentrantLock();
  private final BlockingQueue<Parcel> waiting;
  private final ExecutorService executor;
  private final List<Parcel> parcels;
  private volatile int accepted;
  private Labels labels;

  Depot(BlockingQueue<Parcel> waiting, ExecutorService executor, List<Parcel> parcels) {
    this.waiting = waiting;
    this.executor = executor;
    this.parcels = parcels;
  }

  void accept(Parcel parcel) {
    try {
      waiting.put(parcel);
    } catch (InterruptedException e) { <<< java/lost-interrupt
      System.err.println("interrupted");
    }
    accepted++; <<< java/volatile-counter
  }

  boolean isFor(Parcel parcel, Long customerId) {
    return parcel.customerId() == customerId; <<< java/compared-by-reference
  }

  void move(Parcel parcel, String shelf) {
    lock.lock(); <<< java/lock-not-released
    parcel.moveTo(shelf);
    lock.unlock();
  }

  void removeOld(Date day) {
    for (Parcel parcel : parcels) {
      if (parcel.arrived().before(day)) {
        parcels.remove(parcel); <<< java/changed-while-iterating
      }
    }
  }

  Labels labels() {
    if (labels == null) { <<< java/unsafe-lazy-field
      synchronized (this) {
        if (labels == null) {
          labels = Labels.load();
        }
      }
    }
    return labels;
  }

  synchronized Parcel next() throws InterruptedException {
    if (parcels.isEmpty()) { <<< java/wait-without-loop
      wait();
    }
    return parcels.get(0);
  }

  long storageMillis(int days) {
    return days * 24 * 60 * 60 * 1000; <<< java/int-overflow
  }

  String shelfOf(String label) {
    label.trim(); <<< java/ignored-return-value
    return label.substring(0, 2);
  }

  long countLines(Path file) throws IOException {
    return Files.lines(file).count(); <<< java/unclosed-resource
  }

  boolean save(Path file) {
    try {
      Files.writeString(file, DAY.format(new Date()) + " " + accepted + " " + FEE);
    } catch (IOException e) { <<< java/swallowed-exception
      e.printStackTrace();
    }
    return true;
  }

  void report(Path file) {
    executor.submit(() -> Files.writeString(file, "parcels: " + parcels.size())); <<< java/lost-task-error
  }

  Parcel read(Path file) throws IOException {
    try {
      return Parcel.parse(Files.readString(file));
    } finally {
      return null; <<< java/exit-from-finally
    }
  }

  static final class Shelf {
    private final String code;

    Shelf(String code) {
      this.code = code;
    }

    @Override
    public boolean equals(Object other) { <<< java/equals-without-hash-code
      return other instanceof Shelf shelf && shelf.code.equals(code);
    }
  }
}
