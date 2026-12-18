package com.tuxflow.android

import org.junit.Assert.assertEquals
import org.junit.Test

class ImagesTest {
    @Test
    fun a_camera_shot_shrinks_to_the_long_side_with_its_aspect() {
        assertEquals(2000 to 1500, Images.fitted(4000, 3000))
        assertEquals(900 to 2000, Images.fitted(1080, 2400))
    }

    @Test
    fun a_small_image_is_never_enlarged() {
        assertEquals(1080 to 1920, Images.fitted(1080, 1920))
        assertEquals(2000 to 10, Images.fitted(2000, 10))
    }
}
