package com.quangtran.masteragent

import android.content.ActivityNotFoundException
import android.content.Intent
import android.net.ConnectivityManager
import android.net.Network
import android.net.Uri
import android.os.Handler
import android.os.Looper
import com.android.billingclient.api.AcknowledgePurchaseParams
import com.android.billingclient.api.BillingClient
import com.android.billingclient.api.BillingClientStateListener
import com.android.billingclient.api.BillingFlowParams
import com.android.billingclient.api.BillingResult
import com.android.billingclient.api.PendingPurchasesParams
import com.android.billingclient.api.ProductDetails
import com.android.billingclient.api.Purchase
import com.android.billingclient.api.PurchasesUpdatedListener
import com.android.billingclient.api.QueryProductDetailsParams
import com.android.billingclient.api.QueryPurchasesParams
import io.github.trmquang93.rustcanvas.plugin.RustCanvasCall
import io.github.trmquang93.rustcanvas.plugin.RustCanvasEnv
import io.github.trmquang93.rustcanvas.plugin.RustCanvasPlugin

/**
 * Kotlin half of the app's `remote` plugin (src/remote.rs): the Remote Access subscription through Google Play (Play Billing) and
 * the news that the phone changed networks. Nothing of a purchase is kept here: Play is asked each time.
 */
class RemotePlugin : RustCanvasPlugin {
    override val ns = "remote"
    override val api = 1
    private var env: RustCanvasEnv? = null
    private val main = Handler(Looper.getMainLooper())
    private var client: BillingClient? = null
    private var watcher: ConnectivityManager.NetworkCallback? = null
    private var network: Network? = null
    /** what Play last said is for sale, by product id */
    private val details = HashMap<String, ProductDetails>()

    private val listener = PurchasesUpdatedListener { result, purchases -> main.post { updated(result, purchases) } }

    override fun start(env: RustCanvasEnv) {
        this.env = env
        val main = this.main
        watcher = object : ConnectivityManager.NetworkCallback() {
            override fun onAvailable(now: Network) {
                main.post {
                    if (network != null && network != now) env.ctx.emit("path")
                    network = now
                }
            }
        }.also { env.activity.getSystemService(ConnectivityManager::class.java).registerDefaultNetworkCallback(it) }
    }

    override fun call(call: RustCanvasCall) {
        when (call.op) {
            // the app asks at start: a phone with no Play Store or no network still shows the offer, with its prices as …
            "status" -> connected({ report(emptyList()) }) { c -> refresh(c) { report(it) } }
            "buy" -> connected({ say("Google Play did not answer. Try again.") }) { c ->
                val product = if (call.args.optString("plan") == "yearly") PlayBilling.YEARLY else PlayBilling.MONTHLY
                val known = details[product]
                if (known != null) launch(c, known) else queryDetails(c, product) { found ->
                    if (found == null) say("Google Play did not answer. Try again.") else launch(c, found)
                }
            }
            "restore" -> connected({ say("Google Play did not answer. Try again.") }) { c ->
                refresh(c) { purchases ->
                    if (purchases == null) say("Google Play did not answer. Try again.") else report(purchases)
                }
            }
            // Google Play has no redeem sheet inside the app: codes are entered in the Play Store
            "redeem" -> say("Redeem a code in the Play Store, under Payments & subscriptions.")
            "manage" -> manage()
            else -> env?.ctx?.fail(call.token, "unknown op '${call.op}'")
        }
    }

    override fun stop() {
        val env = env ?: return
        watcher?.let { env.activity.getSystemService(ConnectivityManager::class.java).unregisterNetworkCallback(it) }
        watcher = null
        client?.endConnection()
        client = null
        details.clear()
    }

    private fun say(why: String) {
        env?.ctx?.emit("failed", mapOf("why" to why))
    }

    private fun connected(failed: () -> Unit, then: (BillingClient) -> Unit) {
        val e = env ?: return failed()
        val c = client ?: BillingClient.newBuilder(e.activity.applicationContext)
            .setListener(listener)
            .enablePendingPurchases(PendingPurchasesParams.newBuilder().enableOneTimeProducts().build())
            .enableAutoServiceReconnection()
            .build()
            .also { client = it }
        if (c.isReady) return then(c)
        var answered = false
        c.startConnection(object : BillingClientStateListener {
            override fun onBillingSetupFinished(result: BillingResult) {
                main.post {
                    if (answered) return@post
                    answered = true
                    if (result.responseCode == BillingClient.BillingResponseCode.OK) then(c) else failed()
                }
            }

            override fun onBillingServiceDisconnected() {}
        })
    }

    private fun queryDetails(c: BillingClient, product: String, then: (ProductDetails?) -> Unit) {
        val params = QueryProductDetailsParams.newBuilder()
            .setProductList(listOf(QueryProductDetailsParams.Product.newBuilder().setProductId(product).setProductType(BillingClient.ProductType.SUBS).build()))
            .build()
        c.queryProductDetailsAsync(params) { result, found ->
            main.post {
                val d = if (result.responseCode == BillingClient.BillingResponseCode.OK) found.productDetailsList.firstOrNull { it.productId == product } else null
                if (d != null) details[product] = d
                then(d)
            }
        }
    }

    /** What is for sale, then what this Google account holds; prices and purchases both, then `done`. */
    private fun refresh(c: BillingClient, done: (List<Purchase>?) -> Unit) {
        val params = QueryProductDetailsParams.newBuilder()
            .setProductList(PlayBilling.PRODUCTS.map {
                QueryProductDetailsParams.Product.newBuilder().setProductId(it).setProductType(BillingClient.ProductType.SUBS).build()
            })
            .build()
        c.queryProductDetailsAsync(params) { result, found ->
            main.post {
                details.clear()
                if (result.responseCode == BillingClient.BillingResponseCode.OK) found.productDetailsList.forEach { details[it.productId] = it }
                queryPurchases(c, done)
            }
        }
    }

    /** This account's purchases; null when Play could not say. Acknowledgement is sent for anything still unacknowledged. */
    private fun queryPurchases(c: BillingClient, then: (List<Purchase>?) -> Unit) {
        val params = QueryPurchasesParams.newBuilder().setProductType(BillingClient.ProductType.SUBS).build()
        c.queryPurchasesAsync(params) { result, purchases ->
            main.post {
                if (result.responseCode != BillingClient.BillingResponseCode.OK) return@post then(null)
                // Google refunds a purchase left unacknowledged for three days
                purchases.filter { it.purchaseState == Purchase.PurchaseState.PURCHASED && !it.isAcknowledged }.forEach { ack(c, it.purchaseToken) }
                then(purchases)
            }
        }
    }

    private fun offers(d: ProductDetails?): List<PlayBilling.Offer> =
        d?.subscriptionOfferDetails.orEmpty().map { offer ->
            PlayBilling.Offer(
                token = offer.offerToken,
                id = offer.offerId,
                phases = offer.pricingPhases.pricingPhaseList.map { phase ->
                    PlayBilling.Phase(phase.formattedPrice, phase.priceAmountMicros, phase.billingPeriod, phase.recurrenceMode)
                })
        }

    private fun launch(c: BillingClient, d: ProductDetails) {
        val e = env ?: return
        val a = e.activity
        if (a.isFinishing || a.isDestroyed) return say("The purchase did not go through.")
        val choice = PlayBilling.choose(offers(d)) ?: return say("Google Play did not answer. Try again.")
        val params = BillingFlowParams.newBuilder()
            .setProductDetailsParamsList(listOf(
                BillingFlowParams.ProductDetailsParams.newBuilder().setProductDetails(d).setOfferToken(choice.offerToken).build()))
            .build()
        if (c.launchBillingFlow(a, params).responseCode != BillingClient.BillingResponseCode.OK) say("The purchase did not go through.")
    }

    private fun updated(result: BillingResult, purchases: List<Purchase>?) {
        val c = client
        val mine = purchases.orEmpty()
        when (result.responseCode) {
            BillingClient.BillingResponseCode.OK -> {
                mine.filter { it.purchaseState == Purchase.PurchaseState.PURCHASED && !it.isAcknowledged }.forEach { p -> if (c != null) ack(c, p.purchaseToken) }
                if (mine.any { it.purchaseState == Purchase.PurchaseState.PENDING }) say("Waiting for approval. Remote access starts when it is given.")
                if (c != null) queryPurchases(c) { report(it) } else report(mine)
            }
            // closing the Play sheet is not an error
            BillingClient.BillingResponseCode.USER_CANCELED -> {}
            // bought earlier on this account: hand it over as a restore would
            BillingClient.BillingResponseCode.ITEM_ALREADY_OWNED -> if (c != null) queryPurchases(c) { report(it) } else report(emptyList())
            else -> say("The purchase did not go through.")
        }
    }

    private fun ack(c: BillingClient, token: String) {
        c.acknowledgePurchase(AcknowledgePurchaseParams.newBuilder().setPurchaseToken(token).build()) { _ -> }
    }

    private fun report(purchases: List<Purchase>?) {
        val e = env ?: return
        val monthly = PlayBilling.choose(offers(details[PlayBilling.MONTHLY]))
        val yearly = PlayBilling.choose(offers(details[PlayBilling.YEARLY]))
        val bought = purchases.orEmpty().flatMap { p ->
            p.productsList.map { PlayBilling.Bought(it.productId, p.purchaseToken, it.isAutoRenewing ?: false, p.purchaseState == Purchase.PurchaseState.PURCHASED, p.purchaseTime) }
        }
        e.ctx.emit("state", PlayBilling.state(
            price = monthly?.price.orEmpty(),
            yearly = yearly?.price.orEmpty(),
            // one free week is shown on both cards, so it is offered only when Play lists it on both plans
            trial = monthly?.trial == true && yearly?.trial == true,
            running = PlayBilling.running(bought)))
    }

    private fun manage() {
        val e = env ?: return
        val uri = Uri.parse("https://play.google.com/store/account/subscriptions?package=${e.activity.packageName}")
        try {
            e.activity.startActivity(Intent(Intent.ACTION_VIEW, uri))
        } catch (ex: ActivityNotFoundException) {
            say("Google Play did not answer. Try again.")
        }
    }
}
