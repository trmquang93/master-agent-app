package com.quangtran.masteragent

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** The rules of the Google Play plan: which offer is bought, what price and trial it shows, and what the Rust app is told. */
class PlayBillingTest {
    private fun phase(price: String, micros: Long, period: String, mode: Int) = PlayBilling.Phase(price, micros, period, mode)
    // Google's values as Play reports them: 1 is INFINITE_RECURRING, 2 is FINITE_RECURRING (the trial)
    private val freeWeek = phase("$0.00", 0, "P7D", 2)
    private val monthly = phase("$0.99", 990_000, "P1M", PlayBilling.INFINITE_RECURRING)
    private val yearly = phase("$9.99", 9_990_000, "P1Y", PlayBilling.INFINITE_RECURRING)

    @Test
    fun aFreeTrialOfferIsChosenForItsRecurringPriceNotItsFreePhase() {
        // Play lists the base plan and the new-customer trial offer; the trial offer is the one to buy
        val base = PlayBilling.Offer("tok-base", null, listOf(monthly))
        val trial = PlayBilling.Offer("tok-trial", "free-trial", listOf(freeWeek, monthly))
        val chosen = PlayBilling.choose(listOf(base, trial))!!
        assertEquals("tok-trial", chosen.offerToken)
        assertEquals("$0.99", chosen.price)
        assertTrue(chosen.trial)

        val annual = PlayBilling.choose(listOf(
            PlayBilling.Offer("tok-year", null, listOf(yearly)),
            PlayBilling.Offer("tok-year-trial", "free-trial", listOf(freeWeek, yearly)),
        ))!!
        assertEquals("tok-year-trial", annual.offerToken)
        assertEquals("$9.99", annual.price)
        assertTrue(annual.trial)
    }

    @Test
    fun theTrialPhaseComesFirstAndTheRecurringPriceIsShown() {
        val offer = PlayBilling.Offer("tok", "free-trial", listOf(freeWeek, phase("$0.99", 990_000, "P1M", 1)))
        assertEquals(PlayBilling.Choice("tok", "$0.99", true), PlayBilling.choose(listOf(offer)))
    }

    @Test
    fun withoutATrialOfferTheBasePlanIsBoughtAndShownAtItsPrice() {
        val only = PlayBilling.choose(listOf(PlayBilling.Offer("tok", null, listOf(monthly))))!!
        assertEquals("tok", only.offerToken)
        assertEquals("$0.99", only.price)
        assertFalse(only.trial)
        assertNull(PlayBilling.choose(emptyList()))
    }

    @Test
    fun oneRunningPlanIsShownFromWhatPlayReports() {
        val bought = listOf(
            PlayBilling.Bought("remote.monthly", "t-month", false, true, 10),
            PlayBilling.Bought("remote.yearly", "t-year", false, true, 5),
        )
        // a yearly plan beats a monthly one, and a pending purchase or another product is not a subscription
        val running = PlayBilling.running(bought + PlayBilling.Bought("remote.weekly", "t-other", false, true, 99) +
            PlayBilling.Bought("remote.yearly", "t-pending", true, false, 100))!!
        assertEquals("remote.yearly", running.product)
        assertEquals("t-year", running.token)
        assertFalse(running.renews)

        val again = PlayBilling.running(bought + PlayBilling.Bought("remote.yearly", "t-renewed", true, true, 50))!!
        assertEquals("t-renewed", again.token)
        assertTrue(again.renews)
        assertNull(PlayBilling.running(emptyList()))
    }

    @Test
    fun theStateCarriesTheContractSrcRemoteRsReads() {
        val running = PlayBilling.Running("remote.yearly", "play-token", true)
        val on = PlayBilling.state("$0.99", "$9.99", true, running)
        assertEquals(
            mapOf(
                "price" to "$0.99", "yearly" to "$9.99", "trial" to true,
                "active" to true, "until" to 0, "renews" to true, "plan" to "yearly",
                "jws" to "", "token" to "play-token", "product" to "remote.yearly",
            ),
            on,
        )
        val off = PlayBilling.state("", "", false, null)
        assertEquals(false, off["active"])
        assertEquals("monthly", off["plan"])
        assertEquals("", off["token"])
        assertEquals("", off["product"])
        assertEquals("", off["jws"])
    }
}
