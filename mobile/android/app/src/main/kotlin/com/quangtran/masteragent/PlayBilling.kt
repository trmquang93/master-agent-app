package com.quangtran.masteragent

/**
 * The rules of the Google Play Remote Access subscription, kept apart from the Billing library's Android types so the JVM tests can
 * run them. The product ids are the App Store's too: the same relay accepts either store's proof.
 */
object PlayBilling {
    const val MONTHLY = "remote.monthly"
    const val YEARLY = "remote.yearly"
    val PRODUCTS = listOf(MONTHLY, YEARLY)

    /** ProductDetails.RecurrenceMode.INFINITE_RECURRING: the recurring phase, the plan's real price. */
    const val INFINITE_RECURRING = 2

    /** A pricing phase of an offer, as the Billing library reports it. */
    data class Phase(val price: String, val priceMicros: Long, val billingPeriod: String, val recurrenceMode: Int)

    /** One offer of a subscription product; the base plan itself is one too. */
    data class Offer(val token: String, val id: String?, val phases: List<Phase>)

    data class Choice(val offerToken: String, val price: String, val trial: Boolean)

    /**
     * Which offer to buy and how the plan reads: the free-trial offer when Play offers one (its first phase costs 0), else the base
     * plan. `price` is the recurring price (`$0.99`), never the free phase's `$0.00`. Play applies a new-customer offer only to
     * buyers still eligible for it, and charges the base price otherwise.
     */
    fun choose(offers: List<Offer>): Choice? {
        if (offers.isEmpty()) return null
        val trialOffer = offers.firstOrNull { it.phases.firstOrNull()?.priceMicros == 0L }
        val chosen = trialOffer ?: offers.first()
        val recurring = chosen.phases.lastOrNull { it.recurrenceMode == INFINITE_RECURRING }
            ?: offers.asSequence().flatMap { it.phases.asSequence() }.lastOrNull { it.recurrenceMode == INFINITE_RECURRING }
        val price = (recurring ?: chosen.phases.lastOrNull())?.price.orEmpty()
        return Choice(chosen.token, price, trialOffer != null)
    }

    /** A purchase Play reports for the app; `paid` is Purchase.PURCHASE_STATE_PURCHASED. */
    data class Bought(val product: String, val token: String, val autoRenewing: Boolean, val paid: Boolean, val at: Long)

    data class Running(val product: String, val token: String, val renews: Boolean)

    /** The subscription to show when more than one is held: a paid one of ours; the yearly plan over the monthly, the latest of a plan. */
    fun running(bought: List<Bought>): Running? = bought
        .filter { it.paid && it.product in PRODUCTS }
        .maxWithOrNull(compareBy<Bought> { if (it.product == YEARLY) 1 else 0 }.thenBy { it.at })
        ?.let { Running(it.product, it.token, it.autoRenewing) }

    /** What src/remote.rs reads out of a `state` event. */
    fun state(price: String, yearly: String, trial: Boolean, running: Running?): Map<String, Any?> = mapOf(
        "price" to price,
        "yearly" to yearly,
        "trial" to trial,
        "active" to (running != null),
        // Google Play's purchase has no period end in the app (the relay's pass carries it)
        "until" to 0,
        "renews" to (running?.renews ?: false),
        "plan" to if (running?.product == YEARLY) "yearly" else "monthly",
        "jws" to "",
        "token" to (running?.token ?: ""),
        "product" to (running?.product ?: ""),
    )
}
