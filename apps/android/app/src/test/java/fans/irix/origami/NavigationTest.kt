package fans.irix.origami

import org.junit.Assert.assertEquals
import org.junit.Test

class NavigationTest {
    @Test fun selectionReturnsToLibrary() {
        val navigation = LibraryNavigation()
        navigation.select("indigo")
        assertEquals("indigo", navigation.selectedKey)
        navigation.showLibrary()
        assertEquals(null, navigation.selectedKey)
    }
}
