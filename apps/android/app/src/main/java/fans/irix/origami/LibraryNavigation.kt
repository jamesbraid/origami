package fans.irix.origami

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue

class LibraryNavigation {
    var selectedKey: String? by mutableStateOf(null)
        private set

    fun select(key: String) {
        selectedKey = key
    }

    fun showLibrary() {
        selectedKey = null
    }
}
