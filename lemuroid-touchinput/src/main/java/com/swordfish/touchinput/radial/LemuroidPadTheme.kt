package com.swordfish.touchinput.radial

import androidx.compose.runtime.compositionLocalOf
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.DefaultShadowColor
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp

class LemuroidPadTheme(
    private val solidDeck: Boolean = false,
) {
    private fun gray(
        luminosity: Float,
        opacity: Float,
    ): Color {
        return Color(luminosity, luminosity, luminosity, opacity)
    }

    val foregroundPadding: Dp = 8.dp
    val padding: Dp = 4.dp

    private val icons = if (solidDeck) Color(0xFFF1F5F9) else gray(0.0f, 0.50f)
    private val iconsPressed = if (solidDeck) Color(0xFF0B0D12) else gray(1.0f, 0.50f)

    private val level3Fill = if (solidDeck) Color(0xFF2B3140) else gray(1.0f, 0.50f)
    private val level3FillPressed = if (solidDeck) Color(0xFF38BDF8) else gray(0.0f, 0.50f)
    val level3Shadow = if (solidDeck) Color(0x66000000) else DefaultShadowColor.copy(0.05f)
    val level3ShadowWidth = 4.dp

    private val level2Fill = if (solidDeck) Color(0xFF1E2330) else gray(1.0f, 0.125f)
    private val level2FillPressed = if (solidDeck) Color(0xFF0284C7) else gray(0.0f, 0.125f)
    val level2Shadow = if (solidDeck) Color(0x55000000) else DefaultShadowColor.copy(0.05f)
    val level2ShadowWidth = 4.dp

    val level1Fill = if (solidDeck) Color(0xFF191D28) else gray(1.0f, 0.10f)
    val level1Shadow = if (solidDeck) Color(0x55000000) else DefaultShadowColor.copy(0.10f)
    val level1ShadowWidth = 4.dp

    val level0CornerRadius = 0.dp
    val level0Fill = if (solidDeck) Color(0xFF111319) else gray(1.0f, 0.05f)
    val level0Shadow = DefaultShadowColor.copy(0.10f)
    val level0ShadowWidth = 2.dp

    fun compositeFill(pressed: Boolean): Color {
        return if (pressed) {
            level2FillPressed
        } else {
            level2Fill
        }
    }

    fun foregroundFill(pressed: Boolean): Color {
        return if (pressed) {
            level3FillPressed
        } else {
            level3Fill
        }
    }

    fun icons(pressed: Boolean): Color {
        return if (pressed) {
            iconsPressed
        } else {
            icons
        }
    }
}

val LocalLemuroidPadTheme =
    compositionLocalOf<LemuroidPadTheme> {
        LemuroidPadTheme()
    }
