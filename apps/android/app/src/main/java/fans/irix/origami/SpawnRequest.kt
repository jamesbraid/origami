package fans.irix.origami

import java.io.DataInputStream
import java.io.IOException

/** A request as spawn_backend/android_spawn.rs sends it; [kinds] is stdin, stdout, stderr: 0 for /dev/null, 1 for the next descriptor. */
internal class SpawnRequest(
    val tied: Boolean,
    val program: String,
    val args: List<String>,
    val env: Map<String, String>,
    val cwd: String?,
    val kinds: IntArray,
)

private const val MAX_STRING = 1 shl 20
private const val MAX_COUNT = 1 shl 16

private fun DataInputStream.string(): String {
    val length = readInt()
    if (length !in 0..MAX_STRING) throw IOException("bad string length $length")
    return String(ByteArray(length).also(::readFully), Charsets.UTF_8)
}

private fun DataInputStream.count(): Int =
    readInt().also { if (it !in 0..MAX_COUNT) throw IOException("bad count $it") }

internal fun readSpawnRequest(input: DataInputStream): SpawnRequest {
    val tied = input.readUnsignedByte() == 1
    val program = input.string()
    val args = List(input.count()) { input.string() }
    val env = LinkedHashMap<String, String>()
    repeat(input.count()) { env[input.string()] = input.string() }
    val cwd = if (input.readUnsignedByte() == 1) input.string() else null
    val kinds = IntArray(3) { input.readUnsignedByte().also { kind -> if (kind > 1) throw IOException("bad stream kind $kind") } }
    return SpawnRequest(tied, program, args, env, cwd, kinds)
}
