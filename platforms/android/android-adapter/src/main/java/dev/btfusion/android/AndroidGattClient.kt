package dev.btfusion.android

import android.Manifest
import android.annotation.SuppressLint
import android.bluetooth.BluetoothDevice
import android.bluetooth.BluetoothGatt
import android.bluetooth.BluetoothGattCallback
import android.bluetooth.BluetoothGattCharacteristic
import android.bluetooth.BluetoothGattDescriptor
import android.bluetooth.BluetoothProfile
import android.bluetooth.BluetoothStatusCodes
import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import java.io.Closeable
import java.util.ArrayDeque
import java.util.UUID

/**
 * GATT central for the BT-Fusion service. It sends framed messages as ordered ATT-value chunks
 * using Write Request (acknowledged) semantics. Write Without Response is deliberately not the
 * default: Android does not expose a portable per-packet credit counter for safe unpaced bursts.
 */
class AndroidGattClient(
    context: Context,
    private val listener: Listener,
    private val maxQueuedBytes: Int = 2 * 1024 * 1024,
    private val deliveryMode: GattDeliveryMode = GattDeliveryMode.RELIABLE_INDICATION,
) : Closeable {
    interface Listener {
        fun onReady(capabilities: AndroidCapabilitySnapshot)
        fun onFrame(frame: ByteArray)
        /** Called after the acknowledged ATT write queue drains; hosts may enqueue another frame batch. */
        fun onWriteQueueDrained() {}
        fun onCapabilitiesChanged(capabilities: AndroidCapabilitySnapshot) {}
        fun onDisconnected(status: Int)
        fun onError(message: String, cause: Throwable? = null)
    }

    private val appContext = context.applicationContext
    private val adapter = appContext.getSystemService(android.bluetooth.BluetoothManager::class.java)?.adapter
    private var gatt: BluetoothGatt? = null
    private var rx: BluetoothGattCharacteristic? = null
    private var tx: BluetoothGattCharacteristic? = null
    private val assembler = GattChunkAssembler()
    private val writes = ArrayDeque<ByteArray>()
    private var queuedBytes = 0
    private var nextTransferId = 1
    private var mtu = 23
    private var ready = false
    private var writeInFlight = false
    private var activeTxPhy: Int? = null
    private var activeRxPhy: Int? = null
    private var highThroughputPriorityRequested = false

    /** Current negotiated ATT MTU. It starts at the BLE minimum (23) until Android reports otherwise. */
    val negotiatedAttMtu: Int
        @Synchronized get() = mtu

    @SuppressLint("MissingPermission")
    @Synchronized
    fun connect(device: BluetoothDevice) {
        checkPermission(Manifest.permission.BLUETOOTH_CONNECT)
        check(gatt == null) { "Already connecting or connected" }
        if (adapter == null || adapter.isEnabled != true) error("Bluetooth is unavailable or disabled")
        gatt = if (Build.VERSION.SDK_INT >= 23) {
            device.connectGatt(appContext, false, callback, BluetoothDevice.TRANSPORT_LE)
        } else {
            device.connectGatt(appContext, false, callback)
        }
        if (gatt == null) error("connectGatt returned null")
    }

    enum class PhyPreference { LE_2M, LE_CODED_S2, LE_CODED_S8, LE_HDT, CONTROLLER_DEFAULT }

    /** Ask the controller for a PHY. This is a preference; onPhyUpdate reports what became active. */
    @SuppressLint("MissingPermission")
    fun requestPreferredPhy(preference: PhyPreference, peerSupportsHdt: Boolean = false): Boolean {
        checkPermission(Manifest.permission.BLUETOOTH_CONNECT)
        if (Build.VERSION.SDK_INT < 26) return false
        val connection = synchronized(this) { gatt } ?: return false
        val local = AndroidCapabilityProbe.inspect(appContext, adapter)
        val (mask, options) = when (preference) {
            PhyPreference.LE_2M -> { if (!local.le2mSupported) return false; BluetoothDevice.PHY_LE_2M_MASK to BluetoothDevice.PHY_OPTION_NO_PREFERRED }
            PhyPreference.LE_CODED_S2 -> { if (!local.leCodedSupported) return false; BluetoothDevice.PHY_LE_CODED_MASK to BluetoothDevice.PHY_OPTION_S2 }
            PhyPreference.LE_CODED_S8 -> { if (!local.leCodedSupported) return false; BluetoothDevice.PHY_LE_CODED_MASK to BluetoothDevice.PHY_OPTION_S8 }
            PhyPreference.LE_HDT -> {
                // The local API probe is only half of the negotiation. Never request HDT
                // until the Rust peer exchange confirms that the remote endpoint also supports it.
                if (!canRequestLeHdt(local.leHdtSupported, peerSupportsHdt)) return false
                (AndroidCapabilityProbe.hdtPhyMaskOrNull() ?: return false) to BluetoothDevice.PHY_OPTION_NO_PREFERRED
            }
            PhyPreference.CONTROLLER_DEFAULT -> 0 to BluetoothDevice.PHY_OPTION_NO_PREFERRED
        }
        connection.setPreferredPhy(mask, mask, options)
        return true
    }

    /** Request a short high-priority connection interval during a transfer burst. */
    @SuppressLint("MissingPermission")
    fun requestHighThroughputPriority(): Boolean {
        checkPermission(Manifest.permission.BLUETOOTH_CONNECT)
        val connection = synchronized(this) { gatt } ?: return false
        val accepted = if (Build.VERSION.SDK_INT >= 21) connection.requestConnectionPriority(BluetoothGatt.CONNECTION_PRIORITY_HIGH) else false
        if (accepted) synchronized(this) { highThroughputPriorityRequested = true }
        return accepted
    }

    @SuppressLint("MissingPermission")
    fun requestBalancedPriority(): Boolean {
        checkPermission(Manifest.permission.BLUETOOTH_CONNECT)
        val connection = synchronized(this) { gatt } ?: return false
        val accepted = connection.requestConnectionPriority(BluetoothGatt.CONNECTION_PRIORITY_BALANCED)
        if (accepted) synchronized(this) { highThroughputPriorityRequested = false }
        return accepted
    }

    /** Queues one logical BTF2 frame; chunks are sent serially with ATT write acknowledgements. */
    @Synchronized
    fun sendFrame(frame: ByteArray) {
        check(ready) { "GATT service is not ready" }
        BtfStreamFramer.validateOutbound(frame)
        val lane = frame[6].toInt() and 0xFF
        require(lane in 0..2) { "Invalid BTF2 lane" }
        val chunks = GattChunkCodec.fragment(frame, mtu - 3, nextTransferId++ and 0xFFFF)
        val bytes = chunks.sumOf { it.size }
        require(queuedBytes + bytes <= maxQueuedBytes) { "GATT transmit queue is full" }
        if (lane == 2) requestBulkPriorityLocked()
        chunks.forEach { writes.addLast(it) }
        queuedBytes += bytes
        pumpWriteLocked()
    }

    @SuppressLint("MissingPermission")
    @Synchronized
    private fun pumpWriteLocked() {
        if (!ready || writeInFlight || writes.isEmpty()) return
        val connection = gatt ?: return
        val characteristic = rx ?: return
        val next = writes.first()
        val accepted = if (Build.VERSION.SDK_INT >= 33) {
            connection.writeCharacteristic(characteristic, next, BluetoothGattCharacteristic.WRITE_TYPE_DEFAULT) == BluetoothStatusCodes.SUCCESS
        } else {
            @Suppress("DEPRECATION")
            characteristic.writeType = BluetoothGattCharacteristic.WRITE_TYPE_DEFAULT
            @Suppress("DEPRECATION")
            characteristic.setValue(next)
            @Suppress("DEPRECATION")
            connection.writeCharacteristic(characteristic)
        }
        if (!accepted) {
            writes.clear()
            queuedBytes = 0
            restoreBalancedPriorityLocked()
            listener.onError("Android rejected GATT write; queued transfer fragments discarded")
            return
        }
        writeInFlight = true
    }

    @SuppressLint("MissingPermission")
    private fun requestBulkPriorityLocked() {
        if (highThroughputPriorityRequested) return
        val connection = gatt ?: return
        if (connection.requestConnectionPriority(BluetoothGatt.CONNECTION_PRIORITY_HIGH)) {
            highThroughputPriorityRequested = true
        }
    }

    @SuppressLint("MissingPermission")
    private fun restoreBalancedPriorityLocked() {
        if (!highThroughputPriorityRequested) return
        val connection = gatt
        if (connection != null) connection.requestConnectionPriority(BluetoothGatt.CONNECTION_PRIORITY_BALANCED)
        highThroughputPriorityRequested = false
    }

    private val callback = object : BluetoothGattCallback() {
        @SuppressLint("MissingPermission")
        override fun onConnectionStateChange(g: BluetoothGatt, status: Int, newState: Int) {
            if (status != BluetoothGatt.GATT_SUCCESS || newState == BluetoothProfile.STATE_DISCONNECTED) {
                synchronized(this@AndroidGattClient) { ready = false; writeInFlight = false; writes.clear(); queuedBytes = 0; assembler.clear(); highThroughputPriorityRequested = false }
                listener.onDisconnected(status)
                g.close()
                synchronized(this@AndroidGattClient) { if (gatt === g) gatt = null }
                return
            }
            if (newState == BluetoothProfile.STATE_CONNECTED) {
                try {
                    val mtuRequestAccepted = Build.VERSION.SDK_INT >= 21 && g.requestMtu(517)
                    if (!mtuRequestAccepted) g.discoverServices()
                    if (Build.VERSION.SDK_INT >= 26 && adapter?.isLe2MPhySupported() == true) {
                        // Start from a conventional PHY. HDT is requested only after the peer
                        // capability exchange completes and the caller explicitly opts in.
                        g.setPreferredPhy(BluetoothDevice.PHY_LE_2M_MASK, BluetoothDevice.PHY_LE_2M_MASK, BluetoothDevice.PHY_OPTION_NO_PREFERRED)
                    }
                    if (Build.VERSION.SDK_INT >= 26) g.readPhy()
                } catch (t: Throwable) { listener.onError("GATT connection setup failed", t) }
            }
        }

        @SuppressLint("MissingPermission")
        override fun onMtuChanged(g: BluetoothGatt, newMtu: Int, status: Int) {
            val state = synchronized(this@AndroidGattClient) {
                if (status == BluetoothGatt.GATT_SUCCESS && newMtu >= 23) mtu = newMtu
                val alreadyReady = ready
                val snapshot = if (alreadyReady && status == BluetoothGatt.GATT_SUCCESS) {
                    adapter?.let {
                        AndroidCapabilityProbe.inspect(appContext, it).copy(
                            activeTxPhy = activeTxPhy,
                            activeRxPhy = activeRxPhy,
                            activeTransport = "GATT",
                        )
                    }
                } else null
                alreadyReady to snapshot
            }
            if (state.second != null) listener.onCapabilitiesChanged(state.second!!)
            // The first MTU callback precedes service discovery. A later MTU update only
            // refreshes the existing Rust session; it must not rediscover/re-subscribe.
            if (!state.first) g.discoverServices()
        }

        @SuppressLint("MissingPermission")
        override fun onServicesDiscovered(g: BluetoothGatt, status: Int) {
            if (status != BluetoothGatt.GATT_SUCCESS) { listener.onError("GATT service discovery failed: $status"); return }
            val service = g.getService(SERVICE_UUID)
            val rxChar = service?.getCharacteristic(RX_UUID)
            val txChar = service?.getCharacteristic(TX_UUID)
            if (rxChar == null || txChar == null) { listener.onError("Peer does not expose the BT-Fusion GATT service"); return }
            if (rxChar.properties and BluetoothGattCharacteristic.PROPERTY_WRITE == 0) {
                listener.onError("Peer RX characteristic does not support acknowledged Write Requests")
                return
            }
            synchronized(this@AndroidGattClient) { rx = rxChar; tx = txChar }
            if (!g.setCharacteristicNotification(txChar, true)) { listener.onError("Could not enable TX notifications"); return }
            val cccd = txChar.getDescriptor(CCCD_UUID)
            if (cccd == null) { listener.onError("Peer TX characteristic has no CCCD"); return }
            val property = if (deliveryMode == GattDeliveryMode.RELIABLE_INDICATION) BluetoothGattCharacteristic.PROPERTY_INDICATE else BluetoothGattCharacteristic.PROPERTY_NOTIFY
            if (txChar.properties and property == 0) { listener.onError("Peer does not support requested GATT delivery mode: $deliveryMode"); return }
            val cccdValue = if (deliveryMode == GattDeliveryMode.RELIABLE_INDICATION) BluetoothGattDescriptor.ENABLE_INDICATION_VALUE else BluetoothGattDescriptor.ENABLE_NOTIFICATION_VALUE
            val queued = if (Build.VERSION.SDK_INT >= 33) {
                g.writeDescriptor(cccd, cccdValue) == BluetoothStatusCodes.SUCCESS
            } else {
                @Suppress("DEPRECATION")
                cccd.value = cccdValue
                @Suppress("DEPRECATION")
                g.writeDescriptor(cccd)
            }
            if (!queued) listener.onError("Could not subscribe to peer TX notifications")
        }

        override fun onDescriptorWrite(g: BluetoothGatt, descriptor: BluetoothGattDescriptor, status: Int) {
            if (descriptor.uuid == CCCD_UUID && status == BluetoothGatt.GATT_SUCCESS) {
                synchronized(this@AndroidGattClient) { ready = true }
                val base = adapter?.let { AndroidCapabilityProbe.inspect(appContext, it) }
                if (base == null) { listener.onError("BluetoothAdapter became unavailable after GATT connection"); return }
                listener.onReady(base.copy(activeTxPhy = activeTxPhy, activeRxPhy = activeRxPhy, activeTransport = "GATT"))
                synchronized(this@AndroidGattClient) { pumpWriteLocked() }
            } else if (status != BluetoothGatt.GATT_SUCCESS) listener.onError("CCCD subscription failed: $status")
        }

        override fun onCharacteristicWrite(g: BluetoothGatt, characteristic: BluetoothGattCharacteristic, status: Int) {
            val queueDrained = synchronized(this@AndroidGattClient) {
                writeInFlight = false
                if (status == BluetoothGatt.GATT_SUCCESS) {
                    if (writes.isNotEmpty()) queuedBytes -= writes.removeFirst().size
                    if (writes.isEmpty()) restoreBalancedPriorityLocked()
                    pumpWriteLocked()
                    ready && writes.isEmpty() && !writeInFlight
                } else {
                    // Later fragments depend on the failed fragment. Drop the remaining logical
                    // transfer tail rather than delivering an unreassemblable partial message.
                    writes.clear()
                    queuedBytes = 0
                    restoreBalancedPriorityLocked()
                    listener.onError("GATT write failed: $status; queued transfer fragments discarded")
                    false
                }
            }
            if (queueDrained) listener.onWriteQueueDrained()
        }

        override fun onCharacteristicChanged(g: BluetoothGatt, characteristic: BluetoothGattCharacteristic, value: ByteArray) {
            if (characteristic.uuid == TX_UUID) receiveChunk(value)
        }

        @Suppress("DEPRECATION")
        override fun onCharacteristicChanged(g: BluetoothGatt, characteristic: BluetoothGattCharacteristic) {
            if (Build.VERSION.SDK_INT < 33 && characteristic.uuid == TX_UUID) {
                @Suppress("DEPRECATION")
                characteristic.value?.let(::receiveChunk)
            }
        }

        override fun onPhyUpdate(g: BluetoothGatt, txPhy: Int, rxPhy: Int, status: Int) {
            if (status == BluetoothGatt.GATT_SUCCESS) {
                val snapshot = synchronized(this@AndroidGattClient) {
                    activeTxPhy = txPhy; activeRxPhy = rxPhy
                    adapter?.let { AndroidCapabilityProbe.inspect(appContext, it).copy(activeTxPhy = txPhy, activeRxPhy = rxPhy, activeTransport = "GATT") }
                }
                if (snapshot != null) listener.onCapabilitiesChanged(snapshot)
            }
        }

        override fun onPhyRead(g: BluetoothGatt, txPhy: Int, rxPhy: Int, status: Int) = onPhyUpdate(g, txPhy, rxPhy, status)
    }

    private fun receiveChunk(value: ByteArray) {
        try { assembler.push(value)?.let(listener::onFrame) }
        catch (t: Throwable) { listener.onError("Invalid or incomplete GATT fragment", t) }
    }

    @SuppressLint("MissingPermission")
    @Synchronized
    override fun close() {
        ready = false
        writes.clear(); queuedBytes = 0; writeInFlight = false; assembler.clear()
        restoreBalancedPriorityLocked()
        gatt?.disconnect(); gatt?.close(); gatt = null
        rx = null; tx = null
    }

    private fun checkPermission(permission: String) {
        if (Build.VERSION.SDK_INT >= 31 && appContext.checkSelfPermission(permission) != PackageManager.PERMISSION_GRANTED) {
            throw SecurityException("Host app must request $permission at runtime")
        }
    }

    companion object {
        val SERVICE_UUID: UUID = UUID.fromString("f7b10000-7b3a-4d5e-9c2a-5e7c3b5a0001")
        val RX_UUID: UUID = UUID.fromString("f7b10001-7b3a-4d5e-9c2a-5e7c3b5a0001")
        val TX_UUID: UUID = UUID.fromString("f7b10002-7b3a-4d5e-9c2a-5e7c3b5a0001")
        val CCCD_UUID: UUID = UUID.fromString("00002902-0000-1000-8000-00805f9b34fb")
    }
}
