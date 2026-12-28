package com.example.depot;

import java.io.IOException;
import java.math.BigDecimal;
import java.nio.file.Files;
import java.nio.file.Path;
import java.time.Duration;
import java.time.LocalDate;
import java.time.format.DateTimeFormatter;
import java.util.List;
import java.util.concurrent.BlockingQueue;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.concurrent.locks.ReentrantLock;

/** Takes parcels in and hands them out. */
public class Depot {
  private static final DateTimeFormatter DAY = DateTimeFormatter.ISO_LOCAL_DATE;
  private static final BigDecimal FEE = new BigDecimal("0.35");

  private final ReentrantLock lock = new ReentrantLock();
  private final AtomicInteger accepted = new AtomicInteger();
  private final BlockingQueue<Parcel> waiting;
  private final List<Parcel> parcels;

  Depot(BlockingQueue<Parcel> waiting, List<Parcel> parcels) {
    this.waiting = waiting;
    this.parcels = parcels;
  }

  void accept(Parcel parcel) throws InterruptedException {
    waiting.put(parcel);
    accepted.incrementAndGet();
  }

  boolean isFor(Parcel parcel, Long customerId) {
    return parcel.customerId().equals(customerId);
  }

  boolean isLate(Parcel parcel) {
    return parcel.state() == State.LATE;
  }

  void move(Parcel parcel, String shelf) {
    lock.lock();
    try {
      parcel.moveTo(shelf.trim());
    } finally {
      lock.unlock();
    }
  }

  synchronized void removeOld(LocalDate day) {
    parcels.removeIf(parcel -> parcel.arrivedOn().isBefore(day));
  }

  synchronized Parcel next() throws InterruptedException {
    while (parcels.isEmpty()) {
      wait();
    }
    return parcels.get(0);
  }

  long storageMillis(int days) {
    return Duration.ofDays(days).toMillis();
  }

  long countLines(Path file) throws IOException {
    try (var lines = Files.lines(file)) {
      return lines.count();
    }
  }

  void save(Path file, LocalDate day) throws IOException {
    Files.writeString(file, DAY.format(day) + " " + accepted.get() + " " + FEE);
  }

  record Shelf(String code) {}

  enum State {
    ON_TIME,
    LATE
  }
}
