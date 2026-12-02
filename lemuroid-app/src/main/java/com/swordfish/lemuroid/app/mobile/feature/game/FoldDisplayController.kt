package com.swordfish.lemuroid.app.mobile.feature.game

import android.app.Activity
import android.content.Context
import android.content.ContextWrapper
import android.content.SharedPreferences
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.State
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.ui.platform.LocalContext
import androidx.window.layout.FoldingFeature
import androidx.window.layout.WindowInfoTracker
import com.swordfish.lemuroid.lib.library.SystemID
import kotlin.math.min

enum class ScreenScaleMode(val label: String) {
    ORIGINAL("原比"),
    STRETCH("拉伸"),
    ;

    fun toggle(): ScreenScaleMode = if (this == ORIGINAL) STRETCH else ORIGINAL

    companion object {
        fun parse(raw: String?): ScreenScaleMode =
            values().firstOrNull { it.name == raw } ?: ORIGINAL
    }
}

fun defaultNativeAspectRatio(systemID: SystemID): Float =
    when (systemID) {
        SystemID.PSP -> 16f / 9f
        SystemID.GBA -> 3f / 2f
        SystemID.GB, SystemID.GBC -> 10f / 9f
        SystemID.WS, SystemID.WSC -> 224f / 144f
        SystemID.LYNX -> 160f / 102f
        SystemID.NDS -> 4f / 3f
        SystemID.NINTENDO_3DS -> 5f / 3f
        else -> 4f / 3f
    }

enum class FoldLayoutMode(val label: String) {
    AUTO("智能折"),
    FORCE_SPLIT("上画下手柄"),
    FULLSCREEN("全屏"),
    ;

    fun next(): FoldLayoutMode =
        when (this) {
            AUTO -> FORCE_SPLIT
            FORCE_SPLIT -> FULLSCREEN
            FULLSCREEN -> AUTO
        }

    companion object {
        fun parse(raw: String?): FoldLayoutMode =
            values().firstOrNull { it.name == raw } ?: AUTO
    }
}

data class FoldDisplayState(
    val isHalfOpenedHorizontal: Boolean = false,
    val hingeTopPx: Int = 0,
    val hingeBottomPx: Int = 0,
)

object FoldPreferences {
    private const val KEY_FOLD_MODE = "fold_layout_mode_v1"
    private const val KEY_SPLIT_RATIO = "fold_split_ratio_v1"
    private const val KEY_SCALE_MODE = "fold_scale_mode_v1"
    const val DEFAULT_SPLIT_RATIO = 0.52f
    const val MIN_SPLIT_RATIO = 0.38f
    const val MAX_SPLIT_RATIO = 0.64f

    fun loadMode(prefs: SharedPreferences): FoldLayoutMode =
        FoldLayoutMode.parse(prefs.getString(KEY_FOLD_MODE, FoldLayoutMode.AUTO.name))

    fun saveMode(
        prefs: SharedPreferences,
        mode: FoldLayoutMode,
    ) {
        prefs.edit().putString(KEY_FOLD_MODE, mode.name).apply()
    }

    fun loadSplitRatio(prefs: SharedPreferences): Float =
        prefs.getFloat(KEY_SPLIT_RATIO, DEFAULT_SPLIT_RATIO)
            .coerceIn(MIN_SPLIT_RATIO, MAX_SPLIT_RATIO)

    fun saveSplitRatio(
        prefs: SharedPreferences,
        ratio: Float,
    ) {
        prefs.edit()
            .putFloat(KEY_SPLIT_RATIO, ratio.coerceIn(MIN_SPLIT_RATIO, MAX_SPLIT_RATIO))
            .apply()
    }

    fun loadScaleMode(prefs: SharedPreferences): ScreenScaleMode =
        ScreenScaleMode.parse(prefs.getString(KEY_SCALE_MODE, ScreenScaleMode.ORIGINAL.name))

    fun saveScaleMode(
        prefs: SharedPreferences,
        mode: ScreenScaleMode,
    ) {
        prefs.edit().putString(KEY_SCALE_MODE, mode.name).apply()
    }
}

fun Context.findActivity(): Activity? {
    var ctx: Context? = this
    while (ctx is ContextWrapper) {
        if (ctx is Activity) return ctx
        ctx = ctx.baseContext
    }
    return null
}

@Composable
fun rememberFoldDisplayState(): State<FoldDisplayState> {
    val context = LocalContext.current
    val activity = remember(context) { context.findActivity() }
    val state = remember { mutableStateOf(FoldDisplayState()) }

    LaunchedEffect(activity) {
        if (activity == null) return@LaunchedEffect
        WindowInfoTracker.getOrCreate(activity)
            .windowLayoutInfo(activity)
            .collect { layoutInfo ->
                val horizontalFold =
                    layoutInfo.displayFeatures
                        .filterIsInstance<FoldingFeature>()
                        .firstOrNull { feature ->
                            feature.orientation == FoldingFeature.Orientation.HORIZONTAL &&
                                (feature.state == FoldingFeature.State.HALF_OPENED || feature.isSeparating)
                        }

                if (horizontalFold != null) {
                    state.value =
                        FoldDisplayState(
                            isHalfOpenedHorizontal = true,
                            hingeTopPx = horizontalFold.bounds.top,
                            hingeBottomPx = horizontalFold.bounds.bottom,
                        )
                } else {
                    state.value = FoldDisplayState(isHalfOpenedHorizontal = false)
                }
            }
    }

    return state
}

fun shouldUseTopBottomDeck(
    mode: FoldLayoutMode,
    foldState: FoldDisplayState,
    widthDp: Float,
    heightDp: Float,
): Boolean {
    return when (mode) {
        FoldLayoutMode.FORCE_SPLIT -> true
        FoldLayoutMode.FULLSCREEN -> false
        FoldLayoutMode.AUTO -> {
            if (foldState.isHalfOpenedHorizontal) {
                true
            } else {
                val aspectRatio = widthDp / heightDp.coerceAtLeast(1f)
                val minSideDp = min(widthDp, heightDp)
                val isUnfoldedSquareInnerScreen = minSideDp >= 480f && aspectRatio in 0.72f..1.35f
                val isPortrait = heightDp >= widthDp
                isUnfoldedSquareInnerScreen || isPortrait
            }
        }
    }
}
