package dev.btfusion.android

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import android.bluetooth.BluetoothStatusCodes
import org.junit.Test
import java.io.ByteArrayInputStream
import java.io.InputStream

class AndroidFramingTest {
    @Test fun api37HdtStatusIsTriStateAndOnlyFeatureSupportedEnablesHdt() {
        assertTrue(mapLeHdtSupportStatus(BluetoothStatusCodes.FEATURE_SUPPORTED) == true)
        assertFalse(mapLeHdtSupportStatus(BluetoothStatusCodes.FEATURE_NOT_SUPPORTED) == true)
        assertNull(mapLeHdtSupportStatus(BluetoothStatusCodes.ERROR_UNKNOWN))
        assertNull(mapLeHdtSupportStatus(BluetoothStatusCodes.ERROR_BLUETOOTH_NOT_ENABLED))
        assertNull(mapLeHdtSupportStatus(null))
    }

    @Test fun hdtRequestRequiresPositiveLocalSupportAndPeerAgreement() {
        assertFalse(canRequestLeHdt(null, true))
        assertFalse(canRequestLeHdt(false, true))
        assertFalse(canRequestLeHdt(true, false))
        assertTrue(canRequestLeHdt(true, true))
    }

    @Test fun gattChunksRoundTripAtCommonAttMtusOutOfOrder() {
        val source = ByteArray(64 * 1024) { ((it * 31) and 0xFF).toByte() }
        for (mtu in listOf(23, 64, 185, 247, 517)) {
            val chunks = GattChunkCodec.fragment(source, mtu - 3, 0x4321)
            assert(chunks.all { it.size <= mtu - 3 })
            val assembler = GattChunkAssembler()
            var output: ByteArray? = null
            chunks.reversed().forEach { output = assembler.push(it) ?: output }
            assertArrayEquals(source, output)
        }
    }

    @Test fun gattAssemblerTreatsIdenticalDuplicateAsIdempotentAndDropsConflicts() {
        val chunks = GattChunkCodec.fragment(ByteArray(100) { it.toByte() }, 20, 17)
        val assembler = GattChunkAssembler(timeoutMillis = 100)
        assertEquals(null, assembler.push(chunks.first(), nowMillis = 1_000))
        assertEquals(null, assembler.push(chunks.first(), nowMillis = 1_001))
        val conflicting = chunks.first().copyOf().also { it[it.lastIndex] = (it.last().toInt() xor 0x7F).toByte() }
        assertThrows(IllegalArgumentException::class.java) { assembler.push(conflicting, nowMillis = 1_002) }
        assertEquals(0, assembler.pendingBytes())

        val abandoned = GattChunkCodec.fragment(ByteArray(100) { it.toByte() }, 20, 18).first()
        assertEquals(null, assembler.push(abandoned, nowMillis = 2_000))
        assertEquals(1, assembler.expire(nowMillis = 2_101))
        assertEquals(0, assembler.pendingBytes())
    }

    @Test fun gattCodecRejectsFramesAboveNegotiatedMemoryLimit() {
        assertThrows(IllegalArgumentException::class.java) {
            GattChunkCodec.fragment(ByteArray(GattChunkCodec.MAX_FRAME_BYTES + 1), 244, 1)
        }
    }

    @Test fun streamFramerReadsOneFrameAcrossShortReads() {
        val frame = btfFrame(byteArrayOf(1, 2, 3, 4, 5))
        val input = object : ByteArrayInputStream(frame) {
            override fun read(b: ByteArray, off: Int, len: Int): Int = super.read(b, off, minOf(3, len))
        }
        assertArrayEquals(frame, BtfStreamFramer.readFrame(input))
    }

    @Test fun streamFramerRejectsDeclaredPayloadAboveBound() {
        val frame = btfFrame(ByteArray(32))
        assertThrows(java.io.IOException::class.java) {
            BtfStreamFramer.readFrame(ByteArrayInputStream(frame), BtfStreamFramer.HEADER_BYTES + 8)
        }
    }

    private fun btfFrame(payload: ByteArray): ByteArray = ByteArray(32 + payload.size).also { frame ->
        frame[0] = 'B'.code.toByte(); frame[1] = 'T'.code.toByte()
        frame[2] = 'F'.code.toByte(); frame[3] = '2'.code.toByte()
        frame[4] = 2
        val n = payload.size
        frame[20] = (n and 0xFF).toByte()
        frame[21] = ((n ushr 8) and 0xFF).toByte()
        frame[22] = ((n ushr 16) and 0xFF).toByte()
        frame[23] = ((n ushr 24) and 0xFF).toByte()
        payload.copyInto(frame, 32)
    }
}
