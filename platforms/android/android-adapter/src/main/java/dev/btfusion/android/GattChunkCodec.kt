package dev.btfusion.android

import java.io.ByteArrayOutputStream
import java.util.LinkedHashMap

/** ATT delivery trade-off; both BT-Fusion peers must agree on the selected CCCD mode. */
enum class GattDeliveryMode { RELIABLE_INDICATION, LOW_LATENCY_NOTIFICATION }

/** Byte-for-byte compatible with src/transport.rs GATT envelope v1. */
object GattChunkCodec {
    private const val MAGIC = 0xB7
    private const val VERSION = 1
    private const val HEADER_BYTES = 8
    private const val MAX_CHUNKS = 0xFFFF
    const val MAX_FRAME_BYTES = 2 * 1024 * 1024

    @JvmStatic
    fun fragment(frame: ByteArray, attValueLimit: Int, transferId: Int): List<ByteArray> {
        require(frame.isNotEmpty()) { "Cannot fragment an empty BTF frame" }
        require(frame.size <= MAX_FRAME_BYTES) { "BTF frame exceeds the configured 2 MiB GATT reassembly limit" }
        require(attValueLimit > HEADER_BYTES) { "ATT value limit must exceed $HEADER_BYTES bytes" }
        require(transferId in 0..0xFFFF)
        val bodySize = attValueLimit - HEADER_BYTES
        val count = (frame.size + bodySize - 1) / bodySize
        require(count in 1..MAX_CHUNKS) { "Too many GATT fragments" }
        return List(count) { index ->
            val start = index * bodySize
            val end = minOf(frame.size, start + bodySize)
            ByteArray(HEADER_BYTES + end - start).also { out ->
                out[0] = MAGIC.toByte()
                out[1] = VERSION.toByte()
                putU16(out, 2, transferId)
                putU16(out, 4, index)
                putU16(out, 6, count)
                frame.copyInto(out, HEADER_BYTES, start, end)
            }
        }
    }

    private fun putU16(out: ByteArray, offset: Int, value: Int) {
        out[offset] = (value and 0xFF).toByte()
        out[offset + 1] = ((value ushr 8) and 0xFF).toByte()
    }

    internal fun u16(input: ByteArray, offset: Int): Int =
        (input[offset].toInt() and 0xFF) or ((input[offset + 1].toInt() and 0xFF) shl 8)

    internal const val HEADER_LENGTH = HEADER_BYTES
    internal const val EXPECTED_MAGIC = MAGIC
    internal const val EXPECTED_VERSION = VERSION
}

/** Bounded, out-of-order-safe GATT fragment assembler. One instance per peer/direction. */
class GattChunkAssembler(
    private val maxTransfers: Int = 4,
    private val maxBytes: Int = 2 * 1024 * 1024,
    private val timeoutMillis: Long = 30_000,
) {
    private data class Pending(
        val count: Int,
        val chunks: Array<ByteArray?>,
        var bytes: Int,
        val createdAt: Long,
    )

    private val pending = LinkedHashMap<Int, Pending>()
    private var pendingBytes = 0

    init {
        require(maxTransfers > 0 && maxBytes > 0 && timeoutMillis > 0)
    }

    @Synchronized
    fun push(value: ByteArray, nowMillis: Long = System.currentTimeMillis()): ByteArray? {
        expire(nowMillis)
        require(value.size > GattChunkCodec.HEADER_LENGTH) { "GATT chunk is truncated or empty" }
        require((value[0].toInt() and 0xFF) == GattChunkCodec.EXPECTED_MAGIC) { "Invalid GATT chunk magic" }
        require((value[1].toInt() and 0xFF) == GattChunkCodec.EXPECTED_VERSION) { "Unsupported GATT chunk version" }

        val id = GattChunkCodec.u16(value, 2)
        val index = GattChunkCodec.u16(value, 4)
        val count = GattChunkCodec.u16(value, 6)
        require(count > 0 && index < count) { "Invalid GATT fragment index/count" }

        var entry = pending[id]
        if (entry == null) {
            require(pending.size < maxTransfers) { "GATT reassembly transfer limit reached" }
            entry = Pending(count, arrayOfNulls(count), 0, nowMillis)
            pending[id] = entry
        }
        if (entry.count != count) {
            discard(id)
            throw IllegalArgumentException("Inconsistent GATT fragment count; transfer discarded")
        }
        val chunk = value.copyOfRange(GattChunkCodec.HEADER_LENGTH, value.size)
        val previous = entry.chunks[index]
        if (previous != null) {
            if (previous.contentEquals(chunk)) return null // Identical retransmission is idempotent.
            discard(id)
            throw IllegalArgumentException("Conflicting duplicate GATT fragment; transfer discarded")
        }
        if (pendingBytes + chunk.size > maxBytes) {
            discard(id)
            throw IllegalArgumentException("GATT reassembly byte limit reached; transfer discarded")
        }
        entry.chunks[index] = chunk
        entry.bytes += chunk.size
        pendingBytes += chunk.size
        if (entry.chunks.any { it == null }) return null

        pending.remove(id)
        pendingBytes -= entry.bytes
        val output = ByteArrayOutputStream(entry.bytes)
        entry.chunks.forEach { output.write(it!!) }
        return output.toByteArray()
    }

    private fun discard(id: Int) {
        pending.remove(id)?.let { pendingBytes -= it.bytes }
    }

    @Synchronized
    fun pendingTransfers(): Int = pending.size

    @Synchronized
    fun pendingBytes(): Int = pendingBytes

    @Synchronized
    fun expire(nowMillis: Long = System.currentTimeMillis()): Int {
        val expired = pending.filterValues { nowMillis - it.createdAt >= timeoutMillis }.keys.toList()
        expired.forEach { id -> pending.remove(id)?.let { pendingBytes -= it.bytes } }
        return expired.size
    }

    @Synchronized
    fun clear() {
        pending.clear()
        pendingBytes = 0
    }
}
