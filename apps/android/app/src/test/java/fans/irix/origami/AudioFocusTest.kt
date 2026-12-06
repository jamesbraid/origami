package fans.irix.origami

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class AudioFocusTest {
    @Test fun muteTracksCommittedRunStateAndFocus() {
        val audio = AudioFocusState()
        val session = audio.begin()
        audio.focusChanged(session, true)
        assertTrue(audio.muted)
        audio.started(session)
        assertFalse(audio.muted)
        audio.focusChanged(session, false)
        assertTrue(audio.muted)
        audio.focusChanged(session, true)
        audio.paused(session)
        assertTrue(audio.muted)
        audio.resumed(session)
        assertFalse(audio.muted)
    }

    @Test fun failedCommandsDoNotCommitAudioTransitions() {
        val audio = AudioFocusState()
        val session = audio.begin()
        audio.focusChanged(session, true)
        audio.started(session)
        try {
            afterAudioCommand({ throw IllegalStateException("pause failed") }) { audio.paused(session) }
        } catch (_: IllegalStateException) { }
        assertFalse(audio.muted)
        afterAudioCommand({}, { audio.paused(session) })
        try {
            afterAudioCommand({ throw IllegalStateException("resume failed") }) { audio.resumed(session) }
        } catch (_: IllegalStateException) { }
        assertTrue(audio.muted)
    }

    @Test fun queuedPauseAndResumeMuteBeforeResume() {
        val events = mutableListOf<String>()
        pauseAudio({ events.add("pause") }, { events.add("mute") }, { events.add("release") })
        resumeAudio({ events.add("mute") }, { events.add("resume") }, { events.add("acquire") })
        org.junit.Assert.assertEquals(listOf("pause", "mute", "release", "mute", "resume", "acquire"), events)
    }

    @Test fun failedMutePreventsResume() {
        var resumed = false
        try {
            resumeAudio({ throw IllegalStateException("mute failed") }, { resumed = true }, {})
        } catch (_: IllegalStateException) { }
        assertFalse(resumed)
    }

    @Test fun staleCallbacksCannotChangeTheNextSession() {
        val audio = AudioFocusState()
        val old = audio.begin()
        audio.started(old)
        audio.ended(old)
        val current = audio.begin()
        audio.focusChanged(current, true)
        audio.started(current)
        audio.paused(old)
        audio.ended(old)
        audio.focusChanged(old, false)
        assertFalse(audio.muted)
        audio.ended(current)
        assertTrue(audio.muted)
    }
}
