package shop

import java.io.File

class Shop(private val db: Database, private val mail: Mail) { <<< readable/too-many-duties
    fun archiveOld(orders: List<Order>) {
        for (order in orders) {
            if (order.ageInDays > 47) { <<< readable/magic-number
                db.archive(order.id)
            }
        }
    }

    fun notifyIfReady(order: Order) {
        if (order.status == "awaiting_pickup") { <<< readable/magic-string
            mail.send(order.owner, "Your order is ready")
        }
    }

    fun transfer(sourceId: String, targetId: String, amount: Double, currency: String) { <<< readable/primitive-obsession
        db.move(sourceId, targetId, amount, currency)
    }

    fun remind(order: Order) {
        sendInvoice(order, true, false) <<< readable/unnamed-boolean
    }

    fun sendInvoice(order: Order, isReminder: Boolean, hasPdf: Boolean) {
        order.isPaid || mail.invoice(order.owner, isReminder, hasPdf) <<< readable/hidden-condition
    }

    fun checkEmail(text: String) { <<< readable/lost-check
        if (!text.contains('@')) {
            throw IllegalArgumentException("not an email address")
        }
    }

    fun ship(order: Order) {
        if (order.isPaid) { <<< readable/missing-guard-clause
            if (order.items.isNotEmpty()) {
                val parcel = db.pack(order.id)
                db.book(parcel)
                mail.send(order.owner, "Your order is on its way")
            }
        }
    }

    fun pay(order: Order, kind: Kind) {
        if (kind == Kind.CARD) { <<< readable/long-condition-chain
            db.payByCard(order.id)
        } else if (kind == Kind.BANK) {
            db.payByBank(order.id)
        } else if (kind == Kind.CASH) {
            db.payInCash(order.id)
        }
    }

    fun rotateApiKeys() {
        db.replaceKeys()
    }

    fun renderSitemap(pages: List<String>): String = pages.joinToString("\n")
}

fun priceInCents(cart: Cart): Int = cart.items.sumOf { it.cents } <<< readable/awkward-interface

fun cartLine(cart: Cart): String = "Cart: " + "%.2f".format(priceInCents(cart) / 100.0)

fun savedLine(cart: Cart): String = "Saved: " + "%.2f".format(priceInCents(cart) / 100.0)

fun totalLine(cart: Cart): String = "Total: " + "%.2f".format(priceInCents(cart) / 100.0)

fun resizeAvatar(image: File, width: Int): File = Images.scale(image, width) <<< readable/mixed-file
