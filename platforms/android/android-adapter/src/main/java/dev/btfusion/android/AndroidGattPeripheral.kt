package dev.btfusion.android

import android.Manifest
import android.annotation.SuppressLint
import android.bluetooth.BluetoothDevice
import android.bluetooth.BluetoothGatt
import android.bluetooth.BluetoothGattCharacteristic
import android.bluetooth.BluetoothGattDescriptor
import android.bluetooth.BluetoothGattServer
import android.bluetooth.BluetoothGattServerCallback
import android.bluetooth.BluetoothManager
import android.bluetooth.BluetoothProfile
import android.bluetooth.BluetoothStatusCodes
import android.bluetooth.le.AdvertiseCallback
import android.bluetooth.le.AdvertiseData
import android.bluetooth.le.AdvertiseSettings
import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import java.io.Closeable
import java.util.ArrayDeque

/** GATT peripheral for another BT-Fusion endpoint to connect to as a central. */
class AndroidGattPeripheral(
    context: Context,
    private val listener: Listener,
    private val maxQueuedBytesPerPeer: Int = 2 * 1024 * 1024,
    private val maxPeers: Int = 4,
    /** When true, Android enforces an encrypted BLE link before characteristic/CCCD access. */
    private val requireEncryptedLink: Boolean = true,
) : Closeable {
    interface Listener {
        fun onPeerConnected(device: BluetoothDevice)
        fun onFrame(device: BluetoothDevice, frame: ByteArray)
        fun onPeerDisconnected(device: BluetoothDevice)
        /** Called when a previously subscribed peer disables its CCCD. */
        fun onPeerNotReady(device: BluetoothDevice) {}
        /** Called after the peer enables CCCD notifications/indications; outbound frames are now accepted. */
        fun onPeerReady(device: BluetoothDevice, capabilities: AndroidCapabilitySnapshot, negotiatedAttMtu: Int) {}
        /** Called when this peer's acknowledged indication/notification queue becomes empty. */
        fun onWriteQueueDrained(device: BluetoothDevice) {}
        fun onCapabilitiesChanged(device: BluetoothDevice, capabilities: AndroidCapabilitySnapshot) {}
        fun onError(message: String, cause: Throwable? = null)
    }

    private data class Peer(
        val device: BluetoothDevice,
        var mtu: Int = 23,
        val assembler: GattChunkAssembler = GattChunkAssembler(),
        val notifications: ArrayDeque<ByteArray> = ArrayDeque(),
        var queuedBytes: Int = 0,
        var notificationInFlight: Boolean = false,
        var subscribed: Boolean = false,
        var useIndications: Boolean = true,
        var activeTxPhy: Int? = null,
        var activeRxPhy: Int? = null,
    )

    private val appContext = context.applicationContext
    private val manager = appContext.getSystemService(BluetoothManager::class.java)
    private val adapter = manager?.adapter
    private var server: BluetoothGattServer? = null
    private var advertiser: android.bluetooth.le.BluetoothLeAdvertiser? = null
    private var advertising = false
    private var tx: BluetoothGattCharacteristic? = null
    private val peers = LinkedHashMap<String, Peer>()
    private var nextTransferId = 1
    private var legacyNotificationInFlight = false

    init {
        require(maxQueuedBytesPerPeer > 0 && maxPeers > 0)
    }

    /** Current per-peer ATT MTU, defaulting to 23 until Android reports a larger exchange. */
    @Synchronized
    fun negotiatedAttMtu(device: BluetoothDevice): Int? = peers[device.address]?.mtu

    /** A fresh snapshot scoped to this peripheral's connected peer. */
    @Synchronized
    fun peerCapabilities(device: BluetoothDevice): AndroidCapabilitySnapshot? {
        val peer = peers[device.address] ?: return null
        return AndroidCapabilityProbe.inspect(appContext, adapter).copy(
            activeTxPhy = peer.activeTxPhy,
            activeRxPhy = peer.activeRxPhy,
            activeTransport = "GATT",
        )
    }

    @SuppressLint("MissingPermission")
    @Synchronized
    fun start() {
        checkPermission(Manifest.permission.BLUETOOTH_CONNECT)
        checkPermission(Manifest.permission.BLUETOOTH_ADVERTISE)
        check(server == null) { "GATT peripheral already started" }
        val btManager = manager ?: error("BluetoothManager unavailable")
        val btAdapter = adapter ?: error("BluetoothAdapter unavailable")
        check(btAdapter.isEnabled) { "Bluetooth is disabled" }
        val gattServer = btManager.openGattServer(appContext, callback) ?: error("openGattServer returned null")
        server = gattServer

        val writePermission = if (requireEncryptedLink) BluetoothGattCharacteristic.PERMISSION_WRITE_ENCRYPTED
            else BluetoothGattCharacteristic.PERMISSION_WRITE
        val readPermission = if (requireEncryptedLink) BluetoothGattCharacteristic.PERMISSION_READ_ENCRYPTED
            else BluetoothGattCharacteristic.PERMISSION_READ
        val rx = BluetoothGattCharacteristic(
            AndroidGattClient.RX_UUID,
            BluetoothGattCharacteristic.PROPERTY_WRITE or BluetoothGattCharacteristic.PROPERTY_WRITE_NO_RESPONSE,
            writePermission,
        )
        val txCharacteristic = BluetoothGattCharacteristic(
            AndroidGattClient.TX_UUID,
            BluetoothGattCharacteristic.PROPERTY_NOTIFY or BluetoothGattCharacteristic.PROPERTY_INDICATE,
            readPermission,
        )
        val descriptorPermissions = if (requireEncryptedLink) {
            BluetoothGattDescriptor.PERMISSION_READ_ENCRYPTED or BluetoothGattDescriptor.PERMISSION_WRITE_ENCRYPTED
        } else BluetoothGattDescriptor.PERMISSION_READ or BluetoothGattDescriptor.PERMISSION_WRITE
        txCharacteristic.addDescriptor(BluetoothGattDescriptor(
            AndroidGattClient.CCCD_UUID,
            descriptorPermissions,
        ))
        val service = android.bluetooth.BluetoothGattService(
            AndroidGattClient.SERVICE_UUID,
            android.bluetooth.BluetoothGattService.SERVICE_TYPE_PRIMARY,
        )
        service.addCharacteristic(rx)
        service.addCharacteristic(txCharacteristic)
        tx = txCharacteristic
        if (!gattServer.addService(service)) {
            tx = null
            server = null
            gattServer.close()
            error("Could not add BT-Fusion GATT service")
        }
    }

    /** Advertises the service UUID after Android confirms the service has been registered. */
    @SuppressLint("MissingPermission")
    private fun startAdvertising() {
        if (advertising) return
        val btAdapter = adapter ?: return
        val leAdvertiser = btAdapter.bluetoothLeAdvertiser
        if (leAdvertiser == null) { listener.onError("This controller does not expose a BLE advertiser"); return }
        advertiser = leAdvertiser
        val settings = AdvertiseSettings.Builder()
            .setAdvertiseMode(AdvertiseSettings.ADVERTISE_MODE_LOW_LATENCY)
            .setTxPowerLevel(AdvertiseSettings.ADVERTISE_TX_POWER_MEDIUM)
            .setConnectable(true)
            .setTimeout(0)
            .build()
        val data = AdvertiseData.Builder()
            .setIncludeDeviceName(false)
            .addServiceUuid(android.os.ParcelUuid(AndroidGattClient.SERVICE_UUID))
            .build()
        leAdvertiser.startAdvertising(settings, data, advertiseCallback)
    }

    enum class PhyPreference { LE_2M, LE_CODED_S2, LE_CODED_S8, LE_HDT, CONTROLLER_DEFAULT }

    /** Requests a PHY for one connected peer; actual use is reported asynchronously by callbacks. */
    @SuppressLint("MissingPermission")
    fun requestPreferredPhy(device: BluetoothDevice, preference: PhyPreference, peerSupportsHdt: Boolean = false): Boolean {
        if (Build.VERSION.SDK_INT < 26) return false
        checkPermission(Manifest.permission.BLUETOOTH_CONNECT)
        val snapshot = AndroidCapabilityProbe.inspect(appContext, adapter)
        val (mask, options) = when (preference) {
            PhyPreference.LE_2M -> { if (!snapshot.le2mSupported) return false; BluetoothDevice.PHY_LE_2M_MASK to BluetoothDevice.PHY_OPTION_NO_PREFERRED }
            PhyPreference.LE_CODED_S2 -> { if (!snapshot.leCodedSupported) return false; BluetoothDevice.PHY_LE_CODED_MASK to BluetoothDevice.PHY_OPTION_S2 }
            PhyPreference.LE_CODED_S8 -> { if (!snapshot.leCodedSupported) return false; BluetoothDevice.PHY_LE_CODED_MASK to BluetoothDevice.PHY_OPTION_S8 }
            PhyPreference.LE_HDT -> { if (!canRequestLeHdt(snapshot.leHdtSupported, peerSupportsHdt)) return false; (AndroidCapabilityProbe.hdtPhyMaskOrNull() ?: return false) to BluetoothDevice.PHY_OPTION_NO_PREFERRED }
            PhyPreference.CONTROLLER_DEFAULT -> 0 to BluetoothDevice.PHY_OPTION_NO_PREFERRED
        }
        val gattServer = synchronized(this) { server } ?: return false
        gattServer.setPreferredPhy(device, mask, mask, options)
        return true
    }

    @SuppressLint("MissingPermission")
    fun sendFrame(device: BluetoothDevice, frame: ByteArray) {
        val rejected = synchronized(this) {
            val peer = peers[device.address] ?: error("Peer is not connected")
            check(peer.subscribed) { "Peer has not subscribed to TX notifications" }
            val mtuLimit = peer.mtu - 3
            val chunks = GattChunkCodec.fragment(frame, mtuLimit, nextTransferId++ and 0xFFFF)
            val bytes = chunks.sumOf { it.size }
            require(peer.queuedBytes + bytes <= maxQueuedBytesPerPeer) { "GATT notification queue is full" }
            chunks.forEach { peer.notifications.addLast(it) }
            peer.queuedBytes += bytes
            !pumpNotifications(peer)
        }
        if (rejected) listener.onError("Android rejected GATT notification; queue retained")
    }

    @SuppressLint("MissingPermission")
    private fun pumpNotifications(peer: Peer): Boolean {
        val gattServer = server ?: return true
        val characteristic = tx ?: return true
        if (!peer.subscribed || peer.notificationInFlight || peer.notifications.isEmpty()) return true
        if (Build.VERSION.SDK_INT < 33 && legacyNotificationInFlight) return true
        val value = peer.notifications.first()
        val accepted = if (Build.VERSION.SDK_INT >= 33) {
            gattServer.notifyCharacteristicChanged(peer.device, characteristic, peer.useIndications, value) == BluetoothStatusCodes.SUCCESS
        } else {
            @Suppress("DEPRECATION")
            characteristic.setValue(value)
            @Suppress("DEPRECATION")
            gattServer.notifyCharacteristicChanged(peer.device, characteristic, peer.useIndications)
        }
        if (accepted) {
            peer.notificationInFlight = true
            if (Build.VERSION.SDK_INT < 33) legacyNotificationInFlight = true
        }
        return accepted
    }

    @SuppressLint("MissingPermission")
    private val callback = object : BluetoothGattServerCallback() {
        @SuppressLint("MissingPermission")
        override fun onServiceAdded(status: Int, service: android.bluetooth.BluetoothGattService) {
            if (status == BluetoothGatt.GATT_SUCCESS && service.uuid == AndroidGattClient.SERVICE_UUID) {
                try { startAdvertising() } catch (t: Throwable) { listener.onError("Could not start BLE advertising", t) }
            } else if (status != BluetoothGatt.GATT_SUCCESS) {
                listener.onError("Could not register BT-Fusion GATT service: $status")
            }
        }

        override fun onConnectionStateChange(device: BluetoothDevice, status: Int, newState: Int) {
            var peerConnected = false
            var peerDisconnected = false
            var peerLimitExceeded = false
            val pumpErrors = ArrayList<String>()
            synchronized(this@AndroidGattPeripheral) {
                if (newState == BluetoothProfile.STATE_CONNECTED && status == BluetoothGatt.GATT_SUCCESS) {
                    if (!peers.containsKey(device.address) && peers.size >= maxPeers) {
                        peerLimitExceeded = true
                    } else {
                        peerConnected = peers.putIfAbsent(device.address, Peer(device)) == null
                        if (Build.VERSION.SDK_INT >= 26) {
                            // Start on a conventional PHY. HDT may be requested only after
                            // this peer's own Rust capability negotiation completes.
                            val snapshot = AndroidCapabilityProbe.inspect(appContext, adapter)
                            if (snapshot.le2mSupported) requestPreferredPhy(device, PhyPreference.LE_2M)
                        }
                    }
                } else if (newState == BluetoothProfile.STATE_DISCONNECTED) {
                    peers.remove(device.address)?.let {
                        it.assembler.clear()
                        it.notifications.clear()
                        it.queuedBytes = 0
                        peerDisconnected = true
                    }
                    if (Build.VERSION.SDK_INT < 33 && legacyNotificationInFlight) legacyNotificationInFlight = false
                    peers.values.forEach { peer ->
                        if (!pumpNotifications(peer)) pumpErrors.add(peer.device.address)
                    }
                }
            }
            pumpErrors.forEach { listener.onError("Android rejected a queued GATT notification for $it") }
            // Never call host/session listeners while holding the peripheral monitor.
            // The managed wrapper acquires its own lock before invoking peripheral methods.
            if (peerLimitExceeded) {
                server?.cancelConnection(device)
                listener.onError("GATT peer limit ($maxPeers) reached")
            } else if (peerConnected) {
                listener.onPeerConnected(device)
            }
            if (peerDisconnected) listener.onPeerDisconnected(device)
        }

        override fun onMtuChanged(device: BluetoothDevice, mtu: Int) {
            val update = synchronized(this@AndroidGattPeripheral) {
                val peer = peers[device.address] ?: return
                peer.mtu = mtu.coerceAtLeast(23)
                if (peer.subscribed) {
                    val snapshot = AndroidCapabilityProbe.inspect(appContext, adapter).copy(
                        activeTxPhy = peer.activeTxPhy,
                        activeRxPhy = peer.activeRxPhy,
                        activeTransport = "GATT",
                    )
                    snapshot to peer.mtu
                } else null
            }
            update?.let { listener.onCapabilitiesChanged(device, it.first) }
        }

        override fun onPhyUpdate(device: BluetoothDevice, txPhy: Int, rxPhy: Int, status: Int) {
            if (status == BluetoothGatt.GATT_SUCCESS) {
                val snapshot = synchronized(this@AndroidGattPeripheral) {
                    val peer = peers[device.address] ?: return
                    peer.activeTxPhy = txPhy
                    peer.activeRxPhy = rxPhy
                    AndroidCapabilityProbe.inspect(appContext, adapter).copy(
                        activeTxPhy = txPhy,
                        activeRxPhy = rxPhy,
                        activeTransport = "GATT",
                    )
                }
                listener.onCapabilitiesChanged(device, snapshot)
            }
        }

        override fun onCharacteristicWriteRequest(
            device: BluetoothDevice,
            requestId: Int,
            characteristic: BluetoothGattCharacteristic,
            preparedWrite: Boolean,
            responseNeeded: Boolean,
            offset: Int,
            value: ByteArray,
        ) {
            var assemblyError: Throwable? = null
            val writeResult = synchronized(this@AndroidGattPeripheral) {
                val peer = peers[device.address]
                if (characteristic.uuid != AndroidGattClient.RX_UUID || preparedWrite || offset != 0 || peer == null) {
                    BluetoothGatt.GATT_REQUEST_NOT_SUPPORTED to null
                } else {
                    try {
                        BluetoothGatt.GATT_SUCCESS to peer.assembler.push(value)
                    } catch (t: Throwable) {
                        assemblyError = t
                        BluetoothGatt.GATT_INVALID_ATTRIBUTE_LENGTH to null
                    }
                }
            }
            val status = writeResult.first
            // Complete the ATT Write Request before the Rust session schedules a response
            // indication. This keeps the GATT transaction ordered on the shared bearer.
            if (responseNeeded) server?.sendResponse(device, requestId, status, 0, null)
            assemblyError?.let { listener.onError("Invalid GATT frame fragment", it) }
            if (status == BluetoothGatt.GATT_SUCCESS) writeResult.second?.let { listener.onFrame(device, it) }
        }

        override fun onDescriptorWriteRequest(
            device: BluetoothDevice,
            requestId: Int,
            descriptor: BluetoothGattDescriptor,
            preparedWrite: Boolean,
            responseNeeded: Boolean,
            offset: Int,
            value: ByteArray,
        ) {
            var status = BluetoothGatt.GATT_SUCCESS
            val enableNotify = value.contentEquals(BluetoothGattDescriptor.ENABLE_NOTIFICATION_VALUE)
            val enableIndicate = value.contentEquals(BluetoothGattDescriptor.ENABLE_INDICATION_VALUE)
            val disable = value.contentEquals(BluetoothGattDescriptor.DISABLE_NOTIFICATION_VALUE)
            var peerBecameNotReady = false
            val readyInfo = synchronized(this@AndroidGattPeripheral) {
                val peer = peers[device.address]
                if (descriptor.uuid != AndroidGattClient.CCCD_UUID || preparedWrite || offset != 0 || peer == null || (!enableNotify && !enableIndicate && !disable)) {
                    status = BluetoothGatt.GATT_REQUEST_NOT_SUPPORTED
                    null
                } else {
                    val wasSubscribed = peer.subscribed
                    peer.subscribed = enableNotify || enableIndicate
                    peer.useIndications = enableIndicate || disable
                    peerBecameNotReady = wasSubscribed && disable
                    if ((enableNotify || enableIndicate) && !wasSubscribed) {
                        val snapshot = AndroidCapabilityProbe.inspect(appContext, adapter).copy(
                            activeTxPhy = peer.activeTxPhy,
                            activeRxPhy = peer.activeRxPhy,
                            activeTransport = "GATT",
                        )
                        Triple(peer.device, snapshot, peer.mtu)
                    } else null
                }
            }
            if (responseNeeded) server?.sendResponse(device, requestId, status, 0, null)
            if (status == BluetoothGatt.GATT_SUCCESS && peerBecameNotReady) listener.onPeerNotReady(device)
            if (status == BluetoothGatt.GATT_SUCCESS && readyInfo != null) {
                listener.onPeerReady(readyInfo.first, readyInfo.second, readyInfo.third)
            }
        }

        override fun onNotificationSent(device: BluetoothDevice, status: Int) {
            var notificationError: String? = null
            val pumpErrors = ArrayList<String>()
            val queueDrained = synchronized(this@AndroidGattPeripheral) {
                if (Build.VERSION.SDK_INT < 33) legacyNotificationInFlight = false
                val peer = peers[device.address]
                if (peer == null) {
                    peers.values.forEach { queuedPeer ->
                        if (!pumpNotifications(queuedPeer)) pumpErrors.add(queuedPeer.device.address)
                    }
                    false
                } else {
                    peer.notificationInFlight = false
                    if (status == BluetoothGatt.GATT_SUCCESS) {
                        if (peer.notifications.isNotEmpty()) peer.queuedBytes -= peer.notifications.removeFirst().size
                    } else {
                        peer.notifications.clear()
                        peer.queuedBytes = 0
                        notificationError = "GATT notification failed: $status; queued transfer fragments discarded"
                    }
                    peers.values.forEach { queuedPeer ->
                        if (!pumpNotifications(queuedPeer)) pumpErrors.add(queuedPeer.device.address)
                    }
                    status == BluetoothGatt.GATT_SUCCESS && peer.subscribed && peer.notifications.isEmpty()
                }
            }
            notificationError?.let { listener.onError(it) }
            pumpErrors.forEach { listener.onError("Android rejected a queued GATT notification for $it") }
            if (queueDrained) listener.onWriteQueueDrained(device)
        }
    }

    private val advertiseCallback = object : AdvertiseCallback() {
        override fun onStartSuccess(settingsInEffect: AdvertiseSettings) {
            synchronized(this@AndroidGattPeripheral) { advertising = true }
        }
        override fun onStartFailure(errorCode: Int) {
            listener.onError("BLE advertising failed: $errorCode")
        }
    }

    @SuppressLint("MissingPermission")
    @Synchronized
    override fun close() {
        if (advertising) advertiser?.stopAdvertising(advertiseCallback)
        advertising = false
        advertiser = null
        peers.values.forEach { it.assembler.clear(); it.notifications.clear() }
        peers.clear()
        server?.clearServices()
        server?.close()
        server = null
        tx = null
    }

    private fun checkPermission(permission: String) {
        if (Build.VERSION.SDK_INT >= 31 && appContext.checkSelfPermission(permission) != PackageManager.PERMISSION_GRANTED) {
            throw SecurityException("Host app must request $permission at runtime")
        }
    }
}
