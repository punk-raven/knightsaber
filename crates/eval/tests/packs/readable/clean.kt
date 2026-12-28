package shop

private const val ARCHIVE_AFTER_DAYS = 47

@JvmInline
value class Email private constructor(val text: String) {
    companion object {
        fun parse(text: String): Email? = if (text.contains('@')) Email(text) else null
    }
}

class Orders(private val db: Database, private val mail: Mail) {
    fun archiveOld(orders: List<Order>) {
        for (order in orders) {
            if (order.ageInDays > ARCHIVE_AFTER_DAYS) {
                db.archive(order.id)
            }
        }
    }

    fun notifyIfReady(order: Order) {
        if (order.status == Status.AWAITING_PICKUP) {
            mail.send(order.owner, "Your order is ready")
        }
    }

    fun ship(order: Order) {
        if (!order.isPaid || order.items.isEmpty()) {
            return
        }
        db.book(db.pack(order.id))
        mail.send(order.owner, "Your order is on its way")
    }

    fun pay(order: Order, kind: Kind) {
        when (kind) {
            Kind.CARD -> db.payByCard(order.id)
            Kind.BANK -> db.payByBank(order.id)
            Kind.CASH -> db.payInCash(order.id)
        }
    }

    fun remind(order: Order) {
        sendInvoice(order, isReminder = true)
    }

    private fun sendInvoice(order: Order, isReminder: Boolean) {
        if (!order.isPaid) {
            mail.invoice(order.owner, isReminder)
        }
    }
}
