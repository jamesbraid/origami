package fans.irix.origami

import java.io.Serializable

internal enum class AndroidIdentityMode { AUTOMATIC, MANUAL }
internal enum class AndroidAddressMode { FROM_ID, CUSTOM }

internal data class AndroidIdentityDraft(
    val mode: AndroidIdentityMode = AndroidIdentityMode.AUTOMATIC,
    val id: String = "",
    val addressMode: AndroidAddressMode = AndroidAddressMode.FROM_ID,
    val address: String = "",
) : Serializable {
    fun previewInput(): Pair<String, String?> = when (mode) {
        AndroidIdentityMode.AUTOMATIC -> "" to null
        AndroidIdentityMode.MANUAL -> id to if (addressMode == AndroidAddressMode.CUSTOM) address else null
    }
}
