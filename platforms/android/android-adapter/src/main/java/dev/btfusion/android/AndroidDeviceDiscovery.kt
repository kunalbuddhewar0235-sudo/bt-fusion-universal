package dev.btfusion.android

import android.Manifest
import android.annotation.SuppressLint
import android.bluetooth.BluetoothAdapter
import android.bluetooth.BluetoothDevice
import android.bluetooth.le.ScanCallback
import android.bluetooth.le.ScanFilter
import android.bluetooth.le.ScanResult
import android.bluetooth.le.ScanSettings
import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import android.os.ParcelUuid
import java.io.Closeable

/** BLE discovery restricted to BT-Fusion's service UUID. The host app owns permission UI. */
class AndroidDeviceDiscovery(context: Context, private val adapter: BluetoothAdapter) : Closeable {
    interface Listener {
        fun onDevice(device: BluetoothDevice, rssi: Int)
        fun onScanFailure(errorCode: Int)
    }

    private val appContext = context.applicationContext
    private var callback: ScanCallback? = null

    @SuppressLint("MissingPermission")
    @Synchronized
    fun start(listener: Listener) {
        checkPermission(Manifest.permission.BLUETOOTH_SCAN)
        check(Build.VERSION.SDK_INT >= 21) { "BLE scan requires API 21+" }
        check(callback == null) { "Scan already active" }
        val scanner = adapter.bluetoothLeScanner ?: error("BLE scanner is unavailable")
        val filters = listOf(ScanFilter.Builder().setServiceUuid(ParcelUuid(AndroidGattClient.SERVICE_UUID)).build())
        val settings = ScanSettings.Builder()
            .setScanMode(ScanSettings.SCAN_MODE_LOW_LATENCY)
            .build()
        val cb = object : ScanCallback() {
            override fun onScanResult(callbackType: Int, result: ScanResult) {
                listener.onDevice(result.device, result.rssi)
            }
            override fun onBatchScanResults(results: MutableList<ScanResult>) {
                results.forEach { listener.onDevice(it.device, it.rssi) }
            }
            override fun onScanFailed(errorCode: Int) { listener.onScanFailure(errorCode) }
        }
        callback = cb
        scanner.startScan(filters, settings, cb)
    }


    /** Paired BR/EDR devices can be used with the secure RFCOMM adapter. */
    @SuppressLint("MissingPermission")
    fun bondedDevices(): Set<BluetoothDevice> {
        if (Build.VERSION.SDK_INT >= 31 && appContext.checkSelfPermission(Manifest.permission.BLUETOOTH_CONNECT) != PackageManager.PERMISSION_GRANTED) {
            throw SecurityException("Host app must request BLUETOOTH_CONNECT to list bonded devices")
        }
        return adapter.bondedDevices ?: emptySet()
    }

    @SuppressLint("MissingPermission")
    @Synchronized
    fun stop() {
        callback?.let { adapter.bluetoothLeScanner?.stopScan(it) }
        callback = null
    }

    override fun close() = stop()

    private fun checkPermission(permission: String) {
        val required = if (Build.VERSION.SDK_INT >= 31) permission else Manifest.permission.ACCESS_FINE_LOCATION
        if (appContext.checkSelfPermission(required) != PackageManager.PERMISSION_GRANTED) {
            throw SecurityException("Host app must grant $required before BLE scanning")
        }
    }
}
