package dev.btfusion.android

import android.bluetooth.BluetoothAdapter
import android.bluetooth.BluetoothDevice
import android.bluetooth.BluetoothStatusCodes
import android.content.Context
import android.content.pm.PackageManager
import android.os.Build

/** Reports only capabilities exposed by Android/controller APIs. Unknown is not treated as supported. */
data class AndroidCapabilitySnapshot(
    val apiLevel: Int,
    val bleSupported: Boolean,
    val classicSupported: Boolean,
    val bluetoothEnabled: Boolean?,
    val le1mSupported: Boolean,
    val le2mSupported: Boolean,
    val leCodedSupported: Boolean,
    val extendedAdvertisingSupported: Boolean,
    val periodicAdvertisingSupported: Boolean,
    val dataLengthExtensionSupported: Boolean?,
    val leHdtSupportStatus: Int?,
    val leHdtSupported: Boolean?,
    val leAudioSupported: Boolean?,
    val leIsochronousSupported: Boolean?,
    val channelSoundingSupported: Boolean?,
    val pawrSupported: Boolean?,
    val periodicAdvertisingSyncTransferSupported: Boolean?,
    val eattSupported: Boolean?,
    val shorterConnectionIntervalSupported: Boolean?,
    val connectionSubratingSupported: Boolean?,
    val pathLossMonitoringSupported: Boolean?,
    val powerControlSupported: Boolean?,
    val leL2capCocAvailable: Boolean,
    val gattAvailable: Boolean,
    val classicRfcommAvailable: Boolean,
    val activeTxPhy: Int? = null,
    val activeRxPhy: Int? = null,
    val activeTransport: String? = null,
)

object AndroidCapabilityProbe {
    fun inspect(context: Context, adapter: BluetoothAdapter?): AndroidCapabilitySnapshot {
        val pm = context.packageManager
        val ble = pm.hasSystemFeature(PackageManager.FEATURE_BLUETOOTH_LE)
        val classic = pm.hasSystemFeature(PackageManager.FEATURE_BLUETOOTH)
        val enabled = safeEnabled(adapter)
        val le2m = Build.VERSION.SDK_INT >= 26 && safeBoolean(adapter, "isLe2MPhySupported") == true
        val coded = Build.VERSION.SDK_INT >= 26 && safeBoolean(adapter, "isLeCodedPhySupported") == true
        val extAdv = Build.VERSION.SDK_INT >= 26 && safeBoolean(adapter, "isLeExtendedAdvertisingSupported") == true
        val periodic = Build.VERSION.SDK_INT >= 26 && safeBoolean(adapter, "isLePeriodicAdvertisingSupported") == true
        val dle = safeBoolean(adapter, "isLeDataLengthExtensionSupported")
        // API 37 returns a BluetoothStatusCodes value, not a Boolean. Reflection keeps
        // compileSdk 36 compatibility while querying the real API 37 method on newer devices.
        val hdtStatus = if (Build.VERSION.SDK_INT >= 37) safeInt(adapter, "isLeHighDataThroughputPhySupported") else null
        val hdt = mapLeHdtSupportStatus(hdtStatus)
        val leAudio = safeBoolean(adapter, "isLeAudioSupported")
        val leIso = safeBoolean(adapter, "isLeIsochronousSupported")
        val channelSounding = safeBoolean(adapter, "isLeChannelSoundingSupported")
        val pawr = safeBoolean(adapter, "isLePawrSupported") ?: safeBoolean(adapter, "isLePeriodicAdvertisingResponseSupported")
        val periodicSyncTransfer = safeBoolean(adapter, "isLePeriodicAdvertisingSyncTransferSupported")
        val eatt = safeBoolean(adapter, "isEattSupported")
        val shortInterval = safeBoolean(adapter, "isLeShorterConnectionIntervalsSupported")
        val subrating = safeBoolean(adapter, "isLeConnectionSubratingSupported") ?: safeBoolean(adapter, "isLeSubratingSupported")
        val pathLoss = safeBoolean(adapter, "isLePathLossMonitoringSupported")
        val powerControl = safeBoolean(adapter, "isLePowerControlSupported")
        val l2cap = Build.VERSION.SDK_INT >= 29 && ble
        return AndroidCapabilitySnapshot(
            apiLevel = Build.VERSION.SDK_INT,
            bleSupported = ble,
            classicSupported = classic,
            bluetoothEnabled = enabled,
            le1mSupported = ble,
            le2mSupported = le2m,
            leCodedSupported = coded,
            extendedAdvertisingSupported = extAdv,
            periodicAdvertisingSupported = periodic,
            dataLengthExtensionSupported = dle,
            leHdtSupportStatus = hdtStatus,
            leHdtSupported = hdt,
            leAudioSupported = leAudio,
            leIsochronousSupported = leIso,
            channelSoundingSupported = channelSounding,
            pawrSupported = pawr,
            periodicAdvertisingSyncTransferSupported = periodicSyncTransfer,
            eattSupported = eatt,
            shorterConnectionIntervalSupported = shortInterval,
            connectionSubratingSupported = subrating,
            pathLossMonitoringSupported = pathLoss,
            powerControlSupported = powerControl,
            leL2capCocAvailable = l2cap && enabled == true,
            gattAvailable = ble && enabled == true,
            classicRfcommAvailable = classic && enabled == true,
        )
    }

    /** HDT mask is intentionally discovered reflectively: older SDKs do not define it. */
    fun hdtPhyMaskOrNull(): Int? = try {
        BluetoothDevice::class.java.getField("PHY_LE_HDT_MASK").getInt(null)
    } catch (_: ReflectiveOperationException) {
        null
    }

    private fun safeEnabled(adapter: BluetoothAdapter?): Boolean? {
        if (adapter == null) return null
        return try { adapter.isEnabled } catch (_: SecurityException) { null }
    }

    private fun safeBoolean(target: Any?, method: String): Boolean? {
        if (target == null) return null
        return try {
            (target.javaClass.getMethod(method).invoke(target) as? Boolean)
        } catch (_: ReflectiveOperationException) {
            null
        } catch (_: SecurityException) {
            null
        }
    }

    private fun safeInt(target: Any?, method: String): Int? {
        if (target == null) return null
        return try {
            target.javaClass.getMethod(method).invoke(target) as? Int
        } catch (_: ReflectiveOperationException) {
            null
        } catch (_: SecurityException) {
            null
        }
    }
}

internal fun mapLeHdtSupportStatus(status: Int?): Boolean? = when (status) {
    BluetoothStatusCodes.FEATURE_SUPPORTED -> true
    BluetoothStatusCodes.FEATURE_NOT_SUPPORTED -> false
    // ERROR_UNKNOWN, ERROR_BLUETOOTH_NOT_ENABLED, FEATURE_NOT_CONFIGURED and future
    // statuses mean "unknown now", never "supported" or "not supported".
    else -> null
}

internal fun canRequestLeHdt(localSupported: Boolean?, peerSupports: Boolean): Boolean =
    localSupported == true && peerSupports
