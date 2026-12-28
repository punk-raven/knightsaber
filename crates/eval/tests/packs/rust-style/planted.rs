//! The kitchen of a restaurant.

#![feature(let_chains)] <<< rust-style/unstable-feature

use std::collections::HashMap;
use std::ops::Add;
use std::sync::{Mutex, PoisonError};

use crate::menu::*; <<< rust-style/glob-import

/// Identifies a table, and is not the number of a dish.
pub type TableId = u32; <<< rust-style/alias-for-own-type

macro_rules! with_tip { <<< rust-style/needless-macro
    ($cents:expr) => {
        $cents + $cents / 10
    };
}

#[ctor::ctor] <<< rust-style/code-before-main
fn warm_up() {
    crate::oven::heat();
}

/// What one table wants to eat.
pub struct Order {
    table: TableId,
    dishes: Vec<Dish>,
}

impl Add<Dish> for Order { <<< rust-style/surprising-operator
    type Output = Order;

    fn add(mut self, dish: Dish) -> Order {
        self.dishes.push(dish);
        self
    }
}

/// How much the kitchen can do at once.
pub struct Limits {
    pans: u32,
    ovens: u32,
}

impl Default for Limits { <<< rust-style/handwritten-derive
    fn default() -> Self {
        Self { pans: 0, ovens: 0 }
    }
}

/// Collects what goes onto a bill. Nothing is printed before `print`.
pub struct BillBuilder { <<< rust-style/ignorable-result
    lines: Vec<String>,
}

impl BillBuilder {
    pub fn line(mut self, text: &str) -> Self {
        self.lines.push(text.to_owned());
        self
    }

    pub fn print(self) -> String {
        self.lines.join("\n")
    }
}

/// Orders that wait for a cook.
pub struct Kitchen {
    waiting: Vec<Order>,
    stock: Mutex<HashMap<String, u32>>,
    chef: Option<String>,
}

impl Kitchen {
    pub fn new() -> Self { <<< rust-style/missing-default
        Self {
            waiting: Vec::new(),
            stock: Mutex::new(HashMap::new()),
            chef: None,
        }
    }

    /// Reads the orders that were saved last night.
    pub fn new_from_text(text: &str) -> Result<Self, MenuError> { <<< rust-style/constructor-name
        let mut kitchen = Self::new();
        kitchen.waiting = parse_orders(text)?;
        Ok(kitchen)
    }

    pub fn len(&self) -> usize { <<< rust-style/missing-is-empty
        self.waiting.len()
    }

    pub fn get_chef(&self) -> Option<&str> { <<< rust-style/getter-name
        self.chef.as_deref()
    }

    /// Adds an order. <<< rust-style/comment-repeats-name
    pub fn add_order(&mut self, order: Order) {
        self.waiting.push(order);
    }

    pub fn as_report(&self) -> String { <<< rust-style/conversion-name
        self.waiting.iter().map(Order::to_line).collect()
    }

    /// The oldest and the newest table, and how many wait.
    pub fn summary(&self) -> Option<(TableId, TableId, usize)> { <<< rust-style/unnamed-fields
        let first = self.waiting.first()?.table;
        let last = self.waiting.last()?.table;
        Some((first, last, self.waiting.len()))
    }

    pub fn has_all(&self, names: &Vec<String>) -> bool { <<< rust-style/narrow-reference
        let stock = self.stock.lock().unwrap_or_else(PoisonError::into_inner); <<< rust-style/ignored-poison
        names.iter().all(|name| stock.contains_key(name))
    }

    pub fn greet(&self) -> String {
        if self.chef.is_some() {
            let chef = self.chef.as_ref().unwrap(); <<< rust-style/check-then-unwrap
            return "Chef ".to_owned() + chef + " cooks for " + &self.len().to_string(); <<< rust-style/joined-with-plus
        }
        String::new()
    }

    pub fn first_word(line: &str) -> &str {
        line.split(' ').next().unwrap() <<< rust-style/unexplained-unwrap
    }

    pub fn serve_all(&mut self) {
        assert!(self.stock.lock().is_ok_and(|stock| stock.len() > 3)); <<< rust-style/unexplained-assert
        self.waiting.drain(..).for_each(|order| crate::floor::serve(order)); <<< rust-style/for-each
    }

    pub fn remind(&self) {
        for order in self.waiting.iter().filter(|order| order.dishes.len() > 4).skip(1).take(7) { <<< rust-style/chain-in-loop-head
            crate::floor::remind(order.table);
        }
    }

    pub fn total(&self) -> (u32, u32) {
        let mut free = 0;
        let cents = self <<< rust-style/complicated-iterator-chain
            .waiting
            .iter()
            .flat_map(|order| &order.dishes)
            .map(|dish| {
                if dish.cents == 0 {
                    free += 1;
                }
                dish
            })
            .filter(|dish| dish.cents > 0)
            .map(|dish| with_tip!(dish.cents))
            .sum();
        (cents, free)
    }

    pub fn try_cook(&self, order: &Order) -> bool {
        std::panic::catch_unwind(|| crate::oven::cook(&order.dishes)).is_ok() <<< rust-style/caught-panic
    }

    /// Looks at an order without asking whether it is there.
    pub unsafe fn order_at(&self, at: usize) -> &Order { <<< rust-style/undocumented-contract
        // SAFETY: The caller has made sure that `at` is less than the number of orders.
        unsafe { self.waiting.get_unchecked(at) }
    }

    pub fn oldest(&self) -> Option<&Order> {
        if self.waiting.is_empty() {
            return None;
        }
        Some(unsafe { self.waiting.get_unchecked(0) }) <<< rust-style/unexplained-unsafe
    }
}

impl Order {
    fn to_line(&self) -> String {
        format!("{}: {}\n", self.table, self.dishes.len())
    }

    /// Reads an order such as `7: soup, bread`.
    pub fn from_str(text: &str) -> Result<Self, MenuError> { <<< rust-style/own-version-of-trait
        parse_order(text)
    }
}

/// Adds what the menu needs to texts.
pub trait TextTools { <<< rust-style/extension-trait-name
    fn shorten(&self) -> &str;
}

impl TextTools for str {
    fn shorten(&self) -> &str {
        self.split(',').next().unwrap_or(self)
    }
}
