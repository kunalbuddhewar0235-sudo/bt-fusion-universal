package dev.btfusion.android

import java.io.EOFException
import java.io.IOException
import java.io.InputStream

/** Pure Kotlin BTF2 stream framing shared by LE CoC and RFCOMM adapters. */
object BtfStreamFramer {
    const val HEADER_BYTES = 32
    const val MAX_WIRE_FRAME_BYTES = 4 * 1024 * 1024 + HEADER_BYTES
    private val MAGIC = byteArrayOf(0x42, 0x54, 0x46, 0x32)
    private const val VERSION = 2

    @JvmStatic
    fun validateOutbound(frame: ByteArray, maxFrameBytes: Int = MAX_WIRE_FRAME_BYTES) {
        require(frame.size in HEADER_BYTES..maxFrameBytes) { "Frame length outside configured bounds" }
        require(frame[0] == MAGIC[0] && frame[1] == MAGIC[1] && frame[2] == MAGIC[2] && frame[3] == MAGIC[3]) { "Not a BTF2 frame" }
        require((frame[4].toInt() and 0xFF) == VERSION) { "Unsupported BTF protocol version" }
        val declaredPayload = u32Le(frame, 20)
        require(declaredPayload + HEADER_BYTES == frame.size.toLong()) { "BTF2 frame length mismatch" }
    }

    /** Reads exactly one BTF2 frame, tolerating arbitrary stream read boundaries. */
    @JvmStatic
    @Throws(IOException::class)
    fun readFrame(input: InputStream, maxFrameBytes: Int = MAX_WIRE_FRAME_BYTES): ByteArray {
        require(maxFrameBytes >= HEADER_BYTES)
        val header = ByteArray(HEADER_BYTES)
        readFully(input, header, 0, header.size)
        if (!header.copyOfRange(0, 4).contentEquals(MAGIC)) throw IOException("Invalid BTF2 stream magic")
        if ((header[4].toInt() and 0xFF) != VERSION) throw IOException("Unsupported BTF stream version")
        val payloadLength = u32Le(header, 20)
        if (payloadLength > (maxFrameBytes - HEADER_BYTES).toLong()) throw IOException("BTF stream frame exceeds limit")
        val frame = ByteArray(HEADER_BYTES + payloadLength.toInt())
        header.copyInto(frame)
        readFully(input, frame, HEADER_BYTES, payloadLength.toInt())
        return frame
    }

    private fun u32Le(bytes: ByteArray, offset: Int): Long =
        (bytes[offset].toLong() and 0xFF) or
            ((bytes[offset + 1].toLong() and 0xFF) shl 8) or
            ((bytes[offset + 2].toLong() and 0xFF) shl 16) or
            ((bytes[offset + 3].toLong() and 0xFF) shl 24)

    private fun readFully(input: InputStream, target: ByteArray, offset: Int, length: Int) {
        var total = 0
        while (total < length) {
            val count = input.read(target, offset + total, length - total)
            if (count < 0) throw EOFException("Bluetooth stream closed mid-frame")
            if (count == 0) {
                val single = input.read()
                if (single < 0) throw EOFException("Bluetooth stream closed mid-frame")
                target[offset + total] = single.toByte()
                total += 1
            } else {
                total += count
            }
        }
    }
}
