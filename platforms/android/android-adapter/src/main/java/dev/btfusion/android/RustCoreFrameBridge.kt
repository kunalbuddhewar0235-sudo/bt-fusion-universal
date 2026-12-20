package dev.btfusion.android

import android.bluetooth.BluetoothDevice
import java.io.Closeable
import java.nio.ByteBuffer
import java.nio.ByteOrder

enum class RustCoreWorkload(internal val nativeValue: Int) {
    INTERACTIVE(0),
    BALANCED(1),
    BULK(2),
    RANGE_RELIABLE(3),
    MEDIA(4),
}

enum class RustCoreLane(val nativeValue: Int) {
    CONTROL(0),
    MEDIA(1),
    BULK(2),
}

data class RustCoreMessage(
    val lane: RustCoreLane,
    val sequence: Long,
    val payload: ByteArray,
)

/**
 * Concrete JNI-backed owner for one connected Android GATT session.
 *
 * Create it after the GATT service is ready, using the latest capability snapshot and
 * negotiated ATT MTU. Both peers must use the same per-connection streamId.
 */
class JniRustCoreFrameBridge(
    private val capabilities: AndroidCapabilitySnapshot,
    private val streamId: Int,
    workload: RustCoreWorkload = RustCoreWorkload.BALANCED,
    attMtu: Int = 23,
) : RustCoreFrameBridge, Closeable {
    private var nativeHandle: Long

    init {
        require(capabilities.bleSupported) { "Bluetooth LE is not supported by this device" }
        require(capabilities.bluetoothEnabled == true) { "Bluetooth must be enabled before creating a GATT bridge" }
        require(attMtu in 23..517) { "ATT MTU must be between 23 and 517" }

        nativeHandle = nativeCreateSession(
            streamId,
            workload.nativeValue,
            capabilities.bleSupported,
            capabilities.bluetoothEnabled == true,
            capabilities.le2mSupported,
            capabilities.leCodedSupported,
            capabilities.leHdtSupported == true,
            AndroidCapabilityProbe.hdtPhyMaskOrNull() != null,
            capabilities.dataLengthExtensionSupported == true,
            capabilities.extendedAdvertisingSupported,
            capabilities.eattSupported == true,
            capabilities.leIsochronousSupported == true,
            capabilities.shorterConnectionIntervalSupported == true,
            attMtu,
            normalizeAndroidPhy(capabilities.activeTxPhy),
            normalizeAndroidPhy(capabilities.activeRxPhy),
        )
        check(nativeHandle != 0L) { "Rust native bridge could not create a session" }
    }

    @Synchronized
    override fun pushIncomingFrame(frame: ByteArray) {
        checkOpen()
        nativePushIncomingFrame(nativeHandle, frame)
    }

    @Synchronized
    override fun pollOutgoingFrames(maxFrames: Int): List<ByteArray> {
        checkOpen()
        require(maxFrames in 1..1024)
        return nativePollOutgoingFrames(nativeHandle, maxFrames).toList()
    }

    /** Enqueue an application payload after both peers have completed the BFC1 hello. */
    @Synchronized
    fun enqueueMessage(
        lane: RustCoreLane,
        payload: ByteArray,
        ttlMillis: Long = 0,
    ): Int {
        checkOpen()
        require(ttlMillis >= 0)
        return nativeEnqueueMessage(nativeHandle, lane.nativeValue, payload, ttlMillis)
    }

    /** Drain decoded payloads from Rust while preserving the protocol lane and sequence. */
    @Synchronized
    fun pollIncomingMessages(maxMessages: Int = 16): List<RustCoreMessage> {
        checkOpen()
        require(maxMessages in 1..1024)
        return nativePollIncomingMessages(nativeHandle, maxMessages).map { packed ->
            require(packed.size >= 5) { "Native bridge returned a truncated message envelope" }
            val sequence = ByteBuffer.wrap(packed, 1, 4)
                .order(ByteOrder.LITTLE_ENDIAN)
                .int.toLong() and 0xffff_ffffL
            val lane = RustCoreLane.entries.firstOrNull { it.nativeValue == (packed[0].toInt() and 0xff) }
                ?: error("Native bridge returned an unknown message lane")
            RustCoreMessage(lane, sequence, packed.copyOfRange(5, packed.size))
        }
    }

    @Synchronized
    fun isNegotiated(): Boolean {
        checkOpen()
        return nativeIsNegotiated(nativeHandle)
    }

    /** Intersection of peer-confirmed feature bits, not controller activation state. */
    @Synchronized
    fun negotiatedFeatureMask(): Long {
        checkOpen()
        return nativeNegotiatedFeatureMask(nativeHandle)
    }

    /** True only when local API 37 support and the mutual Rust BFC1 intersection agree. */
    @Synchronized
    fun canRequestLeHdt(): Boolean {
        checkOpen()
        val mutualHdt = negotiatedFeatureMask() and HDT_FEATURE_BIT != 0L
        return capabilities.leHdtSupported == true &&
            AndroidCapabilityProbe.hdtPhyMaskOrNull() != null &&
            isNegotiated() &&
            mutualHdt
    }

    @Synchronized
    override fun close() {
        if (nativeHandle != 0L) {
            nativeDestroySession(nativeHandle)
            nativeHandle = 0L
        }
    }

    private fun checkOpen() {
        check(nativeHandle != 0L) { "Rust native bridge session is closed" }
    }

    private external fun nativeCreateSession(
        streamId: Int,
        workload: Int,
        bleSupported: Boolean,
        bluetoothEnabled: Boolean,
        le2mSupported: Boolean,
        leCodedSupported: Boolean,
        leHdtSupported: Boolean,
        hdtPhyMaskAvailable: Boolean,
        dataLengthExtensionSupported: Boolean,
        extendedAdvertisingSupported: Boolean,
        eattSupported: Boolean,
        leIsochronousSupported: Boolean,
        shorterConnectionIntervalSupported: Boolean,
        attMtu: Int,
        activeTxPhy: Int,
        activeRxPhy: Int,
    ): Long

    private external fun nativeDestroySession(handle: Long)
    private external fun nativePushIncomingFrame(handle: Long, frame: ByteArray)
    private external fun nativePollOutgoingFrames(handle: Long, maxFrames: Int): Array<ByteArray>
    private external fun nativeEnqueueMessage(handle: Long, lane: Int, payload: ByteArray, ttlMillis: Long): Int
    private external fun nativePollIncomingMessages(handle: Long, maxMessages: Int): Array<ByteArray>
    private external fun nativeIsNegotiated(handle: Long): Boolean
    private external fun nativeNegotiatedFeatureMask(handle: Long): Long

    companion object {
        private const val HDT_FEATURE_BIT = 1L shl 6

        init {
            System.loadLibrary("bt_fusion_core")
        }

        private fun normalizeAndroidPhy(phy: Int?): Int = when (phy) {
            BluetoothDevice.PHY_LE_1M -> 0
            BluetoothDevice.PHY_LE_2M -> 1
            BluetoothDevice.PHY_LE_CODED -> 2
            else -> -1
        }
    }
}
