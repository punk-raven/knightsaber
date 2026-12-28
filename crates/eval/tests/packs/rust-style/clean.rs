//! The kitchen of a restaurant.

use std::fmt;
use std::str::FromStr;

use crate::menu::{Dish, MenuError, parse_order, parse_orders};

/// Identifies a table, and is not the number of a dish.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TableId(u32);

/// What one table wants to eat.
#[derive(Debug)]
pub struct Order {
    table: TableId,
    dishes: Vec<Dish>,
}

impl FromStr for Order {
    type Err = MenuError;

    /// Reads an order such as `7: soup, bread`.
    fn from_str(text: &str) -> Result<Self, MenuError> {
        parse_order(text)
    }
}

impl fmt::Display for Order {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.table.0, self.dishes.len())
    }
}

/// Collects what goes onto a bill.
#[must_use = "nothing is printed before print"]
#[derive(Debug, Default)]
pub struct BillBuilder {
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
#[derive(Debug, Default)]
pub struct Kitchen {
    waiting: Vec<Order>,
    chef: Option<String>,
}

impl Kitchen {
    pub fn new() -> Self {
        Self::default()
    }

    /// Reads the orders that were saved last night.
    pub fn try_from_text(text: &str) -> Result<Self, MenuError> {
        let waiting = parse_orders(text)?;
        Ok(Self {
            waiting,
            chef: None,
        })
    }

    pub fn len(&self) -> usize {
        self.waiting.len()
    }

    pub fn is_empty(&self) -> bool {
        self.waiting.is_empty()
    }

    pub fn chef(&self) -> Option<&str> {
        self.chef.as_deref()
    }

    pub fn has_table(&self, tables: &[TableId]) -> bool {
        self.waiting
            .iter()
            .any(|order| tables.contains(&order.table))
    }

    pub fn greet(&self) -> String {
        match &self.chef {
            Some(chef) => format!("Chef {chef} cooks for {}", self.len()),
            None => String::new(),
        }
    }

    pub fn first_word(line: &str) -> &str {
        let mut words = line.split(' ');
        words.next().expect("split gives at least one part")
    }

    pub fn remind(&self) {
        let large = self.waiting.iter().filter(|order| order.dishes.len() > 4);
        for order in large {
            crate::floor::remind(order.table);
        }
    }

    /// Looks at an order without asking whether it is there.
    ///
    /// # Safety
    ///
    /// `at` is less than `self.len()`.
    pub unsafe fn order_at(&self, at: usize) -> &Order {
        // SAFETY: The caller has made sure that `at` is less than the number of orders.
        unsafe { self.waiting.get_unchecked(at) }
    }
}
