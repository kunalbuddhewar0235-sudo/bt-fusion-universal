package dev.btfusion.android

import android.Manifest
import android.annotation.SuppressLint
import android.bluetooth.BluetoothAdapter
import android.bluetooth.BluetoothDevice
import android.bluetooth.BluetoothServerSocket
import android.bluetooth.BluetoothSocket
import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import java.io.Closeable
import java.io.EOFException
import java.io.InputStream
import java.io.OutputStream
import java.io.IOException
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.ConcurrentHashMap

interface AndroidSocketListener {
    fun onFrame(frame: ByteArray)
    fun onClosed(cause: Throwable?)
}

/**
 * Adapter for BluetoothSocket stream transports (LE L2CAP CoC and Classic RFCOMM).
 * BTF2 frames are self-delimiting: the 32-byte header contains the encoded payload length.
 */
class AndroidFramedSocketTransport internal constructor(
    private val socket: BluetoothSocket,
    private val listener: AndroidSocketListener,
    private val maxFrameBytes: Int = 4 * 1024 * 1024 + 32,
    autoStartReader: Boolean = true,
) : Closeable {
    private val closed = AtomicBoolean(false)
    private val outputLock = Any()
    private val input: InputStream = socket.inputStream
    private val output: OutputStream = socket.outputStream
    @Volatile private var readerThread: Thread? = null

    init { if (autoStartReader) startReading() }

    /** Start the inbound stream reader. Server acceptors can register the session before callbacks begin. */
    @Synchronized
    fun startReading() {
        if (readerThread != null || closed.get()) return
        readerThread = Thread({ readLoop() }, "btfusion-socket-reader").apply { isDaemon = true; start() }
    }

    /** Invoke from a worker thread: OutputStream.write may block under radio backpressure. */
    fun sendFrame(frame: ByteArray) {
        BtfStreamFramer.validateOutbound(frame, maxFrameBytes)
        synchronized(outputLock) {
            check(!closed.get()) { "Bluetooth socket is closed" }
            output.write(frame)
            output.flush()
        }
    }

    private fun readLoop() {
        var terminal: Throwable? = null
        try {
            while (!closed.get()) {
                val frame = BtfStreamFramer.readFrame(input, maxFrameBytes)
                listener.onFrame(frame) // Rust BtFusionReceiver performs full field + CRC validation.
            }
        } catch (t: Throwable) {
            if (!closed.get() && t !is EOFException) terminal = t
        } finally {
            closeSocketOnly()
            listener.onClosed(terminal)
        }
    }

    override fun close() { closeSocketOnly() }

    private fun closeSocketOnly() {
        if (closed.compareAndSet(false, true)) try { socket.close() } catch (_: IOException) { }
    }

}

private fun activeTransportClose(transport: AndroidFramedSocketTransport?, socket: BluetoothSocket) {
    try { transport?.close() ?: socket.close() } catch (_: Throwable) { }
}

/** A running secure CoC listener. Publish [psm] to the peer over a separate control channel. */
class AndroidL2capServer private constructor(
    private val serverSocket: BluetoothServerSocket,
    val psm: Int,
    private val listenerForPeer: (BluetoothDevice) -> AndroidSocketListener,
    private val onAccepted: (BluetoothDevice, AndroidFramedSocketTransport) -> Unit,
    private val onError: (Throwable) -> Unit,
    private val maxConnections: Int = 4,
) : Closeable {
    private val closed = AtomicBoolean(false)
    private val activePeers = ConcurrentHashMap.newKeySet<String>()
    private val activeTransports = ConcurrentHashMap<String, AndroidFramedSocketTransport>()
    @SuppressLint("MissingPermission")
    private val acceptThread = Thread({
        while (!closed.get()) {
            try {
                val socket = serverSocket.accept()
                if (closed.get()) { socket.close(); break }
                var acceptedTransport: AndroidFramedSocketTransport? = null
                var peerAddress: String? = null
                try {
                    val peer = socket.remoteDevice
                    val address = peer.address
                    peerAddress = address
                    if (activePeers.size >= maxConnections || !activePeers.add(address)) {
                        socket.close()
                        continue
                    }
                    val downstream = listenerForPeer(peer)
                    val forwarding = object : AndroidSocketListener {
                        override fun onFrame(frame: ByteArray) = downstream.onFrame(frame)
                        override fun onClosed(cause: Throwable?) { activePeers.remove(address); activeTransports.remove(address); downstream.onClosed(cause) }
                    }
                    val transport = AndroidFramedSocketTransport(socket, forwarding, autoStartReader = false)
                    acceptedTransport = transport
                    activeTransports[address] = transport
                    onAccepted(peer, transport)
                    transport.startReading()
                }
                catch (t: Throwable) { activeTransportClose(acceptedTransport, socket); peerAddress?.let { activePeers.remove(it); activeTransports.remove(it) }; onError(t) }
            } catch (t: Throwable) {
                if (!closed.get()) onError(t)
                break
            }
        }
    }, "btfusion-l2cap-accept").apply { isDaemon = true; start() }

    override fun close() {
        if (closed.compareAndSet(false, true)) {
            try { serverSocket.close() } catch (_: IOException) { }
            activeTransports.values.forEach { it.close() }
            activeTransports.clear(); activePeers.clear()
        }
    }

    companion object {
        @SuppressLint("MissingPermission", "NewApi")
        fun listen(context: Context, adapter: BluetoothAdapter, listenerForPeer: (BluetoothDevice) -> AndroidSocketListener, onAccepted: (BluetoothDevice, AndroidFramedSocketTransport) -> Unit, onError: (Throwable) -> Unit, maxConnections: Int = 4): AndroidL2capServer {
            checkConnectPermission(context)
            check(Build.VERSION.SDK_INT >= 29) { "LE L2CAP CoC requires Android API 29+" }
            val server = adapter.listenUsingL2capChannel()
            return try { AndroidL2capServer(server, server.getPsm(), listenerForPeer, onAccepted, onError, maxConnections.coerceAtLeast(1)) }
            catch (t: Throwable) { server.close(); throw t }
        }

        @SuppressLint("MissingPermission", "NewApi")
        fun connect(
            context: Context,
            device: BluetoothDevice,
            psm: Int,
            listener: AndroidSocketListener,
            autoStartReader: Boolean = true,
        ): AndroidFramedSocketTransport {
            checkConnectPermission(context)
            check(Build.VERSION.SDK_INT >= 29) { "LE L2CAP CoC requires Android API 29+" }
            require(psm in 1..0xFFFF) { "Invalid L2CAP PSM" }
            val socket = device.createL2capChannel(psm)
            try {
                socket.connect()
                return AndroidFramedSocketTransport(socket, listener, autoStartReader = autoStartReader)
            } catch (t: Throwable) {
                socket.close()
                throw t
            }
        }
    }
}

/** A running secure Classic RFCOMM listener/client. */
class AndroidRfcommServer private constructor(
    private val serverSocket: BluetoothServerSocket,
    private val listenerForPeer: (BluetoothDevice) -> AndroidSocketListener,
    private val onAccepted: (BluetoothDevice, AndroidFramedSocketTransport) -> Unit,
    private val onError: (Throwable) -> Unit,
    private val maxConnections: Int = 4,
) : Closeable {
    private val closed = AtomicBoolean(false)
    private val activePeers = ConcurrentHashMap.newKeySet<String>()
    private val activeTransports = ConcurrentHashMap<String, AndroidFramedSocketTransport>()
    @SuppressLint("MissingPermission")
    private val acceptThread = Thread({
        while (!closed.get()) {
            try {
                val socket = serverSocket.accept()
                if (closed.get()) { socket.close(); break }
                var acceptedTransport: AndroidFramedSocketTransport? = null
                var peerAddress: String? = null
                try {
                    val peer = socket.remoteDevice
                    val address = peer.address
                    peerAddress = address
                    if (activePeers.size >= maxConnections || !activePeers.add(address)) {
                        socket.close()
                        continue
                    }
                    val downstream = listenerForPeer(peer)
                    val forwarding = object : AndroidSocketListener {
                        override fun onFrame(frame: ByteArray) = downstream.onFrame(frame)
                        override fun onClosed(cause: Throwable?) { activePeers.remove(address); activeTransports.remove(address); downstream.onClosed(cause) }
                    }
                    val transport = AndroidFramedSocketTransport(socket, forwarding, autoStartReader = false)
                    acceptedTransport = transport
                    activeTransports[address] = transport
                    onAccepted(peer, transport)
                    transport.startReading()
                }
                catch (t: Throwable) { activeTransportClose(acceptedTransport, socket); peerAddress?.let { activePeers.remove(it); activeTransports.remove(it) }; onError(t) }
            } catch (t: Throwable) {
                if (!closed.get()) onError(t)
                break
            }
        }
    }, "btfusion-rfcomm-accept").apply { isDaemon = true; start() }

    override fun close() {
        if (closed.compareAndSet(false, true)) {
            try { serverSocket.close() } catch (_: IOException) { }
            activeTransports.values.forEach { it.close() }
            activeTransports.clear(); activePeers.clear()
        }
    }

    companion object {
        @SuppressLint("MissingPermission", "NewApi")
        fun listen(context: Context, adapter: BluetoothAdapter, serviceName: String = "BT-Fusion", listenerForPeer: (BluetoothDevice) -> AndroidSocketListener, onAccepted: (BluetoothDevice, AndroidFramedSocketTransport) -> Unit, onError: (Throwable) -> Unit, maxConnections: Int = 4): AndroidRfcommServer {
            checkConnectPermission(context)
            val server = adapter.listenUsingRfcommWithServiceRecord(serviceName, AndroidGattClient.SERVICE_UUID)
            return AndroidRfcommServer(server, listenerForPeer, onAccepted, onError, maxConnections.coerceAtLeast(1))
        }

        @SuppressLint("MissingPermission", "NewApi")
        fun connect(
            context: Context,
            device: BluetoothDevice,
            listener: AndroidSocketListener,
            autoStartReader: Boolean = true,
        ): AndroidFramedSocketTransport {
            checkConnectPermission(context)
            val socket = device.createRfcommSocketToServiceRecord(AndroidGattClient.SERVICE_UUID)
            try {
                socket.connect()
                return AndroidFramedSocketTransport(socket, listener, autoStartReader = autoStartReader)
            } catch (t: Throwable) {
                socket.close()
                throw t
            }
        }
    }
}

private fun checkConnectPermission(context: Context) {
    if (Build.VERSION.SDK_INT >= 31 && context.checkSelfPermission(Manifest.permission.BLUETOOTH_CONNECT) != PackageManager.PERMISSION_GRANTED) {
        throw SecurityException("Host app must request BLUETOOTH_CONNECT at runtime")
    }
}
