package com.swordfish.lemuroid.app.mobile.feature.game

import android.graphics.RectF
import android.view.KeyEvent
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.waitForUpOrCancellation
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.displayCutout
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.layout.wrapContentHeight
import androidx.compose.foundation.layout.wrapContentSize
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Height
import androidx.compose.material.icons.filled.OpenInFull
import androidx.compose.material.icons.filled.RotateLeft
import androidx.compose.material.icons.filled.ViewAgenda
import androidx.compose.material3.Card
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.FilterChip
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Slider
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.hapticfeedback.HapticFeedbackType as ComposeHapticFeedbackType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.boundsInRoot
import androidx.compose.ui.layout.layoutId
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.compose.ui.window.Dialog
import androidx.constraintlayout.compose.ConstraintLayout
import androidx.lifecycle.compose.LocalLifecycleOwner
import com.swordfish.lemuroid.app.mobile.feature.lan.LanHostState
import com.swordfish.lemuroid.app.shared.game.BaseGameScreenViewModel
import com.swordfish.lemuroid.app.shared.game.viewmodel.GameViewModelTouchControls.Companion.MENU_LOADING_ANIMATION_MILLIS
import com.swordfish.lemuroid.app.shared.settings.HapticFeedbackMode
import com.swordfish.lemuroid.lib.controller.ControllerConfig
import com.swordfish.lemuroid.lib.library.SystemID
import com.swordfish.touchinput.controller.R
import com.swordfish.touchinput.radial.LemuroidPadTheme
import com.swordfish.touchinput.radial.LocalLemuroidPadTheme
import com.swordfish.touchinput.radial.sensors.TiltConfiguration
import com.swordfish.touchinput.radial.settings.TouchControllerSettingsManager
import com.swordfish.touchinput.radial.ui.GlassSurface
import com.swordfish.touchinput.radial.ui.LemuroidButtonPressFeedback
import gg.padkit.PadKit
import gg.padkit.config.HapticFeedbackType
import gg.padkit.inputstate.InputState
import kotlinx.coroutines.delay
import kotlin.math.roundToInt

@Composable
fun MobileGameScreen(viewModel: BaseGameScreenViewModel) {
    val foldDisplayState by rememberFoldDisplayState()
    var foldLayoutMode by remember {
        mutableStateOf(FoldPreferences.loadMode(viewModel.gameSharedPreferences))
    }
    var splitRatio by remember {
        mutableFloatStateOf(FoldPreferences.loadSplitRatio(viewModel.gameSharedPreferences))
    }
    var screenScaleMode by remember {
        mutableStateOf(FoldPreferences.loadScaleMode(viewModel.gameSharedPreferences))
    }
    var showTurboDialog by remember { mutableStateOf(false) }
    var showLanHostDialog by remember { mutableStateOf(false) }
    val lanHostState by viewModel.lanHostServer.state.collectAsState()

    val cycleFoldMode = {
        val next = foldLayoutMode.next()
        foldLayoutMode = next
        FoldPreferences.saveMode(viewModel.gameSharedPreferences, next)
    }

    val toggleScaleMode = {
        val next = screenScaleMode.toggle()
        screenScaleMode = next
        FoldPreferences.saveScaleMode(viewModel.gameSharedPreferences, next)
    }

    val updateSplitRatio: (Float) -> Unit = { newRatio ->
        val clamped = newRatio.coerceIn(FoldPreferences.MIN_SPLIT_RATIO, FoldPreferences.MAX_SPLIT_RATIO)
        splitRatio = clamped
        FoldPreferences.saveSplitRatio(viewModel.gameSharedPreferences, clamped)
    }

    BoxWithConstraints(modifier = Modifier.fillMaxSize().background(Color.Black)) {
        val density = LocalDensity.current
        val widthDp = maxWidth.value
        val heightDp = maxHeight.value

        val useTopBottomDeck =
            shouldUseTopBottomDeck(
                mode = foldLayoutMode,
                foldState = foldDisplayState,
                widthDp = widthDp,
                heightDp = heightDp,
            )

        val isLandscape = !useTopBottomDeck && constraints.maxWidth > constraints.maxHeight

        LaunchedEffect(useTopBottomDeck, isLandscape) {
            val orientation =
                if (useTopBottomDeck || !isLandscape) {
                    TouchControllerSettingsManager.Orientation.PORTRAIT
                } else {
                    TouchControllerSettingsManager.Orientation.LANDSCAPE
                }
            viewModel.onScreenOrientationChanged(orientation)
        }

        val controllerConfigState = viewModel.getTouchControllerConfig().collectAsState(null)
        val touchControlsVisibleState = viewModel.isTouchControllerVisible().collectAsState(false)
        val touchControllerSettingsState =
            viewModel
                .getTouchControlsSettings(density, WindowInsets.displayCutout)
                .collectAsState(null)

        val touchControllerSettings = touchControllerSettingsState.value
        val currentControllerConfig = controllerConfigState.value

        val tiltConfiguration = viewModel.getTiltConfiguration().collectAsState(TiltConfiguration.Disabled)
        val tiltSimulatedStates = viewModel.getSimulatedTiltEvents().collectAsState(InputState())
        val tiltSimulatedControls = remember { derivedStateOf { tiltConfiguration.value.controlIds() } }

        val touchGamePads = currentControllerConfig?.getTouchControllerConfig()
        val leftGamePad = touchGamePads?.leftComposable
        val rightGamePad = touchGamePads?.rightComposable

        val hapticFeedbackMode =
            viewModel
                .getTouchHapticFeedbackMode()
                .collectAsState(HapticFeedbackMode.PRESS)

        val padHapticFeedback =
            when (hapticFeedbackMode.value) {
                HapticFeedbackMode.NONE -> HapticFeedbackType.NONE
                HapticFeedbackMode.PRESS -> HapticFeedbackType.PRESS
                HapticFeedbackMode.PRESS_RELEASE -> HapticFeedbackType.PRESS_RELEASE
            }

        val isArcadeSystem =
            viewModel.gameSystem.id == SystemID.FBNEO ||
                viewModel.gameSystem.id == SystemID.MAME2003PLUS

        val nativeAspect = remember(viewModel.gameSystem.id) { defaultNativeAspectRatio(viewModel.gameSystem.id) }

        CompositionLocalProvider(
            LocalLemuroidPadTheme provides LemuroidPadTheme(solidDeck = useTopBottomDeck),
        ) {
            PadKit(
                modifier = Modifier.fillMaxSize(),
                onInputEvents = { viewModel.handleVirtualInputEvent(it) },
                hapticFeedbackType = padHapticFeedback,
                simulatedState = tiltSimulatedStates,
                simulatedControlIds = tiltSimulatedControls,
            ) {
                val localContext = LocalContext.current
                val lifecycle = LocalLifecycleOwner.current

                val fullScreenPosition = remember { mutableStateOf<Rect?>(null) }
                val viewportPosition = remember { mutableStateOf<Rect?>(null) }

                val fullPos = fullScreenPosition.value
                val viewPos = viewportPosition.value

                // Keep GLRetroView mounted at a stable position in the Compose tree,
                // sized directly to the target game display box so SurfaceHolder.setFixedSize
                // enables hardware-accelerated 60fps Stretch-to-Fill without restarting the core!
                Box(
                    modifier =
                        Modifier
                            .fillMaxSize()
                            .onGloballyPositioned { fullScreenPosition.value = it.boundsInRoot() },
                ) {
                    val retroModifier =
                        if (fullPos != null && viewPos != null && viewPos.width > 10f && viewPos.height > 10f) {
                            val offsetX = (viewPos.left - fullPos.left).roundToInt()
                            val offsetY = (viewPos.top - fullPos.top).roundToInt()
                            val wDp = with(density) { viewPos.width.toDp() }
                            val hDp = with(density) { viewPos.height.toDp() }
                            Modifier
                                .offset { IntOffset(offsetX, offsetY) }
                                .size(width = wDp, height = hDp)
                        } else {
                            Modifier.fillMaxSize()
                        }

                    AndroidView(
                        modifier = retroModifier,
                        factory = {
                            viewModel.createRetroView(localContext, lifecycle)
                        },
                    )
                }

                LaunchedEffect(fullPos, viewPos, screenScaleMode, nativeAspect) {
                    val gameView = viewModel.retroGameView.retroGameViewFlow()
                    gameView.viewport = RectF(0f, 0f, 1f, 1f)

                    val target = viewPos ?: fullPos ?: return@LaunchedEffect
                    if (target.width <= 16f || target.height <= 16f) return@LaunchedEffect

                    if (screenScaleMode == ScreenScaleMode.STRETCH) {
                        val viewAspect = target.width / target.height
                        val fixedW: Int
                        val fixedH: Int
                        if (viewAspect >= nativeAspect) {
                            fixedH = target.height.roundToInt().coerceAtLeast(64)
                            fixedW = (fixedH * nativeAspect).roundToInt().coerceAtLeast(64)
                        } else {
                            fixedW = target.width.roundToInt().coerceAtLeast(64)
                            fixedH = (fixedW / nativeAspect).roundToInt().coerceAtLeast(64)
                        }
                        gameView.holder.setFixedSize(fixedW, fixedH)
                    } else {
                        gameView.holder.setSizeFromLayout()
                    }
                }

                val isVisible =
                    touchControllerSettings != null &&
                        currentControllerConfig != null &&
                        touchControlsVisibleState.value

                if (useTopBottomDeck) {
                    val usePhysicalHinge =
                        foldDisplayState.isHalfOpenedHorizontal &&
                            foldDisplayState.hingeTopPx > 120 &&
                            foldDisplayState.hingeBottomPx < constraints.maxHeight - 120

                    val hingeTopDp = with(density) { foldDisplayState.hingeTopPx.toDp() }
                    val hingeGapDp =
                        with(density) {
                            (foldDisplayState.hingeBottomPx - foldDisplayState.hingeTopPx)
                                .coerceAtLeast(0)
                                .toDp()
                        }

                    Column(modifier = Modifier.fillMaxSize()) {
                        // Upper Half: Pure Game Viewport (zero overlap)
                        val upperModifier =
                            if (usePhysicalHinge) {
                                Modifier
                                    .fillMaxWidth()
                                    .height(hingeTopDp)
                            } else {
                                Modifier
                                    .fillMaxWidth()
                                    .weight(splitRatio)
                            }

                        Box(
                            modifier =
                                upperModifier
                                    .windowInsetsPadding(WindowInsets.displayCutout.only(WindowInsetsSides.Top))
                                    .onGloballyPositioned { viewportPosition.value = it.boundsInRoot() },
                        ) {
                            if (isVisible) {
                                GameScreenRunningCentralMenu(
                                    modifier = Modifier.align(Alignment.Center),
                                    controllerConfig = currentControllerConfig!!,
                                    touchControllerSettings = touchControllerSettings!!,
                                    viewModel = viewModel,
                                    splitRatio = splitRatio,
                                    showSplitSlider = !usePhysicalHinge,
                                    onSplitRatioChange = updateSplitRatio,
                                )
                            }
                        }

                        // Physical hinge dead-zone avoidance when half-opened
                        if (usePhysicalHinge && hingeGapDp > 0.dp) {
                            Spacer(
                                modifier =
                                    Modifier
                                        .fillMaxWidth()
                                        .height(hingeGapDp)
                                        .background(Color.Black),
                            )
                        }

                        // Lower Half: Handheld Console Controller Deck
                        val deckModifier =
                            if (usePhysicalHinge) {
                                Modifier
                                    .fillMaxWidth()
                                    .weight(1f)
                            } else {
                                Modifier
                                    .fillMaxWidth()
                                    .weight(1f - splitRatio)
                            }

                        Box(
                            modifier =
                                deckModifier
                                    .background(
                                        Brush.verticalGradient(
                                            colors = listOf(Color(0xFF171B24), Color(0xFF0D0F15)),
                                        ),
                                    )
                                    .windowInsetsPadding(WindowInsets.navigationBars.only(WindowInsetsSides.Bottom)),
                        ) {
                            // Top hinge trim line
                            Box(
                                modifier =
                                    Modifier
                                        .fillMaxWidth()
                                        .height(1.5.dp)
                                        .background(Color(0xFF334155))
                                        .align(Alignment.TopCenter),
                            )

                            Column(modifier = Modifier.fillMaxSize()) {
                                // Row 1: Handheld quick utility bar
                                HandheldUtilityBar(
                                    viewModel = viewModel,
                                    foldMode = foldLayoutMode,
                                    scaleMode = screenScaleMode,
                                    lanHostState = lanHostState,
                                    isHalfOpened = usePhysicalHinge,
                                    compactLabels = widthDp < 440f,
                                    onCycleFoldMode = cycleFoldMode,
                                    onToggleScaleMode = toggleScaleMode,
                                    onOpenTurboDialog = { showTurboDialog = true },
                                    onOpenLanHostDialog = { showLanHostDialog = true },
                                )

                                // Row 2 (Arcade only): PGM / Three Kingdoms macro bar
                                if (isArcadeSystem) {
                                    ArcadeMacroBar(viewModel = viewModel)
                                }

                                // Main controller area
                                if (isVisible) {
                                    Row(
                                        modifier =
                                            Modifier
                                                .fillMaxWidth()
                                                .weight(1f)
                                                .padding(horizontal = 6.dp, vertical = 4.dp),
                                        horizontalArrangement = Arrangement.SpaceBetween,
                                        verticalAlignment = Alignment.CenterVertically,
                                    ) {
                                        Box(
                                            modifier = Modifier.weight(1f),
                                            contentAlignment = Alignment.CenterStart,
                                        ) {
                                            leftGamePad?.invoke(
                                                this@PadKit,
                                                Modifier,
                                                touchControllerSettings!!,
                                            )
                                        }
                                        Box(
                                            modifier = Modifier.weight(1f),
                                            contentAlignment = Alignment.CenterEnd,
                                        ) {
                                            rightGamePad?.invoke(
                                                this@PadKit,
                                                Modifier,
                                                touchControllerSettings!!,
                                            )
                                        }
                                    }
                                } else {
                                    Box(
                                        modifier = Modifier.fillMaxWidth().weight(1f),
                                        contentAlignment = Alignment.Center,
                                    ) {
                                        Text(
                                            text = "已连接实体手柄 · 触屏手柄已隐藏",
                                            color = Color(0xFF64748B),
                                            fontSize = 12.sp,
                                        )
                                    }
                                }
                            }
                        }
                    }
                } else {
                    // Fullscreen / traditional landscape mode
                    Box(modifier = Modifier.fillMaxSize()) {
                        ConstraintLayout(
                            modifier = Modifier.fillMaxSize(),
                            constraintSet =
                                GameScreenLayout.buildConstraintSet(
                                    isLandscape,
                                    currentControllerConfig?.allowTouchOverlay ?: true,
                                ),
                        ) {
                            Box(
                                modifier =
                                    Modifier
                                        .layoutId(GameScreenLayout.CONSTRAINTS_GAME_VIEW)
                                        .windowInsetsPadding(WindowInsets.displayCutout.only(WindowInsetsSides.Top))
                                        .onGloballyPositioned { viewportPosition.value = it.boundsInRoot() },
                            )

                            if (isVisible) {
                                if (!isLandscape) {
                                    PadContainer(
                                        modifier = Modifier.layoutId(GameScreenLayout.CONSTRAINTS_BOTTOM_CONTAINER),
                                    )
                                } else if (!currentControllerConfig!!.allowTouchOverlay) {
                                    PadContainer(
                                        modifier = Modifier.layoutId(GameScreenLayout.CONSTRAINTS_LEFT_CONTAINER),
                                    )
                                    PadContainer(
                                        modifier = Modifier.layoutId(GameScreenLayout.CONSTRAINTS_RIGHT_CONTAINER),
                                    )
                                }

                                leftGamePad?.invoke(
                                    this@PadKit,
                                    Modifier.layoutId(GameScreenLayout.CONSTRAINTS_LEFT_PAD),
                                    touchControllerSettings!!,
                                )
                                rightGamePad?.invoke(
                                    this@PadKit,
                                    Modifier.layoutId(GameScreenLayout.CONSTRAINTS_RIGHT_PAD),
                                    touchControllerSettings!!,
                                )

                                GameScreenRunningCentralMenu(
                                    modifier = Modifier.layoutId(GameScreenLayout.CONSTRAINTS_GAME_CONTAINER),
                                    controllerConfig = currentControllerConfig!!,
                                    touchControllerSettings = touchControllerSettings!!,
                                    viewModel = viewModel,
                                    splitRatio = splitRatio,
                                    showSplitSlider = false,
                                    onSplitRatioChange = updateSplitRatio,
                                )
                            }
                        }

                        // Discrete floating pills in Fullscreen mode
                        Row(
                            modifier =
                                Modifier
                                    .align(Alignment.TopCenter)
                                    .windowInsetsPadding(WindowInsets.displayCutout.only(WindowInsetsSides.Top))
                                    .padding(top = 6.dp),
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            Surface(
                                modifier = Modifier.clickable { cycleFoldMode() },
                                color = Color(0x88111622),
                                shape = RoundedCornerShape(14.dp),
                                border = BorderStroke(1.dp, Color(0x4438BDF8)),
                            ) {
                                Text(
                                    text = "切回上下分屏",
                                    color = Color(0xFFE2E8F0),
                                    fontSize = 11.sp,
                                    modifier = Modifier.padding(horizontal = 10.dp, vertical = 4.dp),
                                )
                            }
                            Surface(
                                modifier = Modifier.clickable { toggleScaleMode() },
                                color = Color(0x88111622),
                                shape = RoundedCornerShape(14.dp),
                                border = BorderStroke(1.dp, Color(0x4410B981)),
                            ) {
                                Text(
                                    text = if (screenScaleMode == ScreenScaleMode.STRETCH) "铺满中" else "拉伸全屏",
                                    color = Color(0xFFE2E8F0),
                                    fontSize = 11.sp,
                                    modifier = Modifier.padding(horizontal = 10.dp, vertical = 4.dp),
                                )
                            }
                            Surface(
                                modifier = Modifier.clickable { showTurboDialog = true },
                                color = Color(0x88111622),
                                shape = RoundedCornerShape(14.dp),
                                border = BorderStroke(1.dp, Color(0x4406B6D4)),
                            ) {
                                Text(
                                    text = "连发",
                                    color = Color(0xFFE2E8F0),
                                    fontSize = 11.sp,
                                    modifier = Modifier.padding(horizontal = 10.dp, vertical = 4.dp),
                                )
                            }
                            Surface(
                                modifier = Modifier.clickable { showLanHostDialog = true },
                                color = if (lanHostState.isRunning) Color(0xAA15803D) else Color(0x88111622),
                                shape = RoundedCornerShape(14.dp),
                                border = BorderStroke(1.dp, Color(0x6622C55E)),
                            ) {
                                Text(
                                    text = if (lanHostState.isRunning) "联机(${1 + lanHostState.players.size}P)" else "联机",
                                    color = Color(0xFFE2E8F0),
                                    fontSize = 11.sp,
                                    modifier = Modifier.padding(horizontal = 10.dp, vertical = 4.dp),
                                )
                            }
                        }
                    }
                }
            }
        }

        if (showTurboDialog) {
            TurboSettingsDialog(
                viewModel = viewModel,
                onDismiss = { showTurboDialog = false },
            )
        }

        if (showLanHostDialog) {
            LanHostDialog(
                viewModel = viewModel,
                lanState = lanHostState,
                onDismiss = { showLanHostDialog = false },
            )
        }

        val isLoading =
            viewModel.loadingState
                .collectAsState(true)
                .value

        if (isLoading) {
            Box(
                modifier = Modifier.fillMaxSize(),
                contentAlignment = Alignment.Center,
            ) {
                CircularProgressIndicator()
            }
        }
    }
}

@Composable
private fun HandheldUtilityBar(
    viewModel: BaseGameScreenViewModel,
    foldMode: FoldLayoutMode,
    scaleMode: ScreenScaleMode,
    lanHostState: LanHostState,
    isHalfOpened: Boolean,
    compactLabels: Boolean,
    onCycleFoldMode: () -> Unit,
    onToggleScaleMode: () -> Unit,
    onOpenTurboDialog: () -> Unit,
    onOpenLanHostDialog: () -> Unit,
) {
    val haptic = LocalHapticFeedback.current
    val isFastForward by viewModel.fastForwardState.collectAsState()
    val turboKeys by viewModel.getTurboEnabledKeys().collectAsState()

    Row(
        modifier =
            Modifier
                .fillMaxWidth()
                .padding(horizontal = 5.dp, vertical = 5.dp),
        horizontalArrangement = Arrangement.spacedBy(4.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        DeckChipButton(
            text = if (compactLabels) "存" else "存档",
            modifier = Modifier.weight(0.9f),
            onClick = {
                haptic.performHapticFeedback(ComposeHapticFeedbackType.TextHandleMove)
                viewModel.saveQuickSave()
            },
        )
        DeckChipButton(
            text = if (compactLabels) "读" else "读档",
            modifier = Modifier.weight(0.9f),
            onClick = {
                haptic.performHapticFeedback(ComposeHapticFeedbackType.TextHandleMove)
                viewModel.loadQuickSave()
            },
        )
        DeckChipButton(
            text = if (isFastForward) "2x" else (if (compactLabels) "速" else "加速"),
            active = isFastForward,
            activeColor = Color(0xFFD97706),
            modifier = Modifier.weight(0.9f),
            onClick = {
                haptic.performHapticFeedback(ComposeHapticFeedbackType.TextHandleMove)
                viewModel.toggleFastForward()
            },
        )
        DeckChipButton(
            text =
                if (scaleMode == ScreenScaleMode.STRETCH) {
                    if (compactLabels) "满" else "已拉伸"
                } else {
                    if (compactLabels) "原" else "拉伸"
                },
            active = scaleMode == ScreenScaleMode.STRETCH,
            activeColor = Color(0xFF10B981),
            modifier = Modifier.weight(1.0f),
            onClick = {
                haptic.performHapticFeedback(ComposeHapticFeedbackType.TextHandleMove)
                onToggleScaleMode()
            },
        )
        DeckChipButton(
            text =
                if (turboKeys.isNotEmpty()) {
                    if (compactLabels) "连${turboKeys.size}" else "连发(${turboKeys.size})"
                } else {
                    if (compactLabels) "连" else "连发"
                },
            active = turboKeys.isNotEmpty(),
            activeColor = Color(0xFF06B6D4),
            modifier = Modifier.weight(1.0f),
            onClick = {
                haptic.performHapticFeedback(ComposeHapticFeedbackType.TextHandleMove)
                onOpenTurboDialog()
            },
        )
        DeckChipButton(
            text =
                if (lanHostState.isRunning) {
                    "${1 + lanHostState.players.size}P中"
                } else {
                    if (compactLabels) "联" else "联机"
                },
            active = lanHostState.isRunning,
            activeColor = Color(0xFF22C55E),
            modifier = Modifier.weight(1.0f),
            onClick = {
                haptic.performHapticFeedback(ComposeHapticFeedbackType.TextHandleMove)
                onOpenLanHostDialog()
            },
        )
        DeckChipButton(
            text =
                if (isHalfOpened) {
                    "悬停"
                } else if (compactLabels) {
                    when (foldMode) {
                        FoldLayoutMode.AUTO -> "折"
                        FoldLayoutMode.FORCE_SPLIT -> "分"
                        FoldLayoutMode.FULLSCREEN -> "全"
                    }
                } else {
                    foldMode.label
                },
            active = isHalfOpened || foldMode == FoldLayoutMode.FORCE_SPLIT,
            activeColor = Color(0xFF0284C7),
            modifier = Modifier.weight(1.1f),
            onClick = {
                haptic.performHapticFeedback(ComposeHapticFeedbackType.TextHandleMove)
                onCycleFoldMode()
            },
        )
        DeckChipButton(
            text = if (compactLabels) "调" else "调键",
            modifier = Modifier.weight(0.85f),
            onClick = {
                haptic.performHapticFeedback(ComposeHapticFeedbackType.TextHandleMove)
                viewModel.showEditControls(true)
            },
        )
        DeckChipButton(
            text = if (compactLabels) "菜" else "菜单",
            modifier = Modifier.weight(0.85f),
            onClick = {
                haptic.performHapticFeedback(ComposeHapticFeedbackType.TextHandleMove)
                viewModel.openMenuImmediately()
            },
        )
    }
}

@Composable
private fun LanHostDialog(
    viewModel: BaseGameScreenViewModel,
    lanState: LanHostState,
    onDismiss: () -> Unit,
) {
    Dialog(onDismissRequest = onDismiss) {
        Card(
            modifier =
                Modifier
                    .fillMaxWidth()
                    .wrapContentHeight(),
        ) {
            Column(
                modifier =
                    Modifier
                        .fillMaxWidth()
                        .padding(16.dp),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Text(
                    text = "局域网远程同乐 (最多4人)",
                    style = MaterialTheme.typography.titleMedium,
                    fontWeight = FontWeight.Bold,
                )
                if (!lanState.isRunning) {
                    Text(
                        text = "开启房间后，朋友连同一 Wi-Fi 或你的手机热点，在《折叠掌机》主页右上角点联机图标即可 0 秒加入当 2P/3P/4P，朋友无需拷 ROM！",
                        style = MaterialTheme.typography.bodySmall,
                    )
                    lanState.errorMessage?.let { err ->
                        Text(text = err, color = Color(0xFFEF4444), fontSize = 12.sp)
                    }
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.End,
                    ) {
                        TextButton(onClick = onDismiss) { Text("取消") }
                        androidx.compose.material3.Button(
                            onClick = { viewModel.lanHostServer.start() },
                        ) {
                            Text("开启联机房间")
                        }
                    }
                } else {
                    val ipText =
                        if (lanState.localIps.isNotEmpty()) {
                            lanState.localIps.joinToString(" / ")
                        } else {
                            "未检测到 Wi-Fi/热点 IP"
                        }
                    Text(
                        text = "房间已开启 · 本机 IP：$ipText",
                        style = MaterialTheme.typography.bodyMedium,
                        fontWeight = FontWeight.SemiBold,
                    )
                    Text(
                        text =
                            if (lanState.players.isEmpty()) {
                                "等待好友加入中（自动广播中，或让好友输入上方 IP 直连）..."
                            } else {
                                "联机推流中：${lanState.fps} FPS · 当前 ${1 + lanState.players.size}/4 人"
                            },
                        style = MaterialTheme.typography.bodySmall,
                    )
                    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                        Text("• 1P：房主（本机）", fontSize = 13.sp)
                        lanState.players.forEach { slot ->
                            Text("• ${slot.port + 1}P：${slot.name} (${slot.remoteIp})", fontSize = 13.sp)
                        }
                    }
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        FilterChip(
                            selected = !lanState.highQuality,
                            onClick = { viewModel.lanHostServer.setHighQuality(false) },
                            label = { Text("流畅低延迟") },
                        )
                        FilterChip(
                            selected = lanState.highQuality,
                            onClick = { viewModel.lanHostServer.setHighQuality(true) },
                            label = { Text("高清画质") },
                        )
                    }
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.End,
                    ) {
                        TextButton(
                            onClick = {
                                viewModel.lanHostServer.stop()
                                onDismiss()
                            },
                        ) {
                            Text("关闭房间", color = Color(0xFFEF4444))
                        }
                        TextButton(onClick = onDismiss) {
                            Text("后台保持并继续玩")
                        }
                    }
                }
            }
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun TurboSettingsDialog(
    viewModel: BaseGameScreenViewModel,
    onDismiss: () -> Unit,
) {
    val turboKeys by viewModel.getTurboEnabledKeys().collectAsState()
    val intervalMs by viewModel.getTurboIntervalMs().collectAsState()
    val isNes = viewModel.gameSystem.id == SystemID.NES

    val configurableButtons =
        remember(viewModel.gameSystem.id) {
            when (viewModel.gameSystem.id) {
                SystemID.NES ->
                    listOf(
                        KeyEvent.KEYCODE_BUTTON_A to "A 键",
                        KeyEvent.KEYCODE_BUTTON_B to "B 键",
                    )
                SystemID.FBNEO, SystemID.MAME2003PLUS ->
                    listOf(
                        KeyEvent.KEYCODE_BUTTON_B to "A (攻击)",
                        KeyEvent.KEYCODE_BUTTON_A to "B (跳跃)",
                        KeyEvent.KEYCODE_BUTTON_Y to "C (道具)",
                        KeyEvent.KEYCODE_BUTTON_X to "D (必杀)",
                        KeyEvent.KEYCODE_BUTTON_L1 to "L1",
                        KeyEvent.KEYCODE_BUTTON_R1 to "R1",
                    )
                else ->
                    listOf(
                        KeyEvent.KEYCODE_BUTTON_A to "A / ○",
                        KeyEvent.KEYCODE_BUTTON_B to "B / ×",
                        KeyEvent.KEYCODE_BUTTON_X to "X / △",
                        KeyEvent.KEYCODE_BUTTON_Y to "Y / □",
                        KeyEvent.KEYCODE_BUTTON_L1 to "L / L1",
                        KeyEvent.KEYCODE_BUTTON_R1 to "R / R1",
                        KeyEvent.KEYCODE_BUTTON_L2 to "L2",
                        KeyEvent.KEYCODE_BUTTON_R2 to "R2",
                    )
            }
        }

    val speedOptions =
        listOf(
            62L to "慢速 (8次/秒)",
            42L to "标准 (12次/秒)",
            25L to "极速 (20次/秒)",
        )

    Dialog(onDismissRequest = onDismiss) {
        Card(
            modifier =
                Modifier
                    .fillMaxWidth()
                    .wrapContentHeight(),
        ) {
            Column(
                modifier =
                    Modifier
                        .fillMaxWidth()
                        .padding(16.dp),
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Text(
                    text = "连发按键设置 (Turbo)",
                    style = MaterialTheme.typography.titleMedium,
                    fontWeight = FontWeight.Bold,
                )
                Text(
                    text =
                        if (isNes) {
                            "FC 手柄上的「连A」「连B」键已自带连发；你也可以在此把普通 A/B 键设为按住连发，或调节连发速度："
                        } else {
                            "勾选需要连发的按键，游戏中按住该键即自动高频连打（按主机独立记忆）："
                        },
                    style = MaterialTheme.typography.bodySmall,
                )
                FlowRow(
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    verticalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    configurableButtons.forEach { (code, label) ->
                        val selected = turboKeys.contains(code)
                        FilterChip(
                            selected = selected,
                            onClick = { viewModel.toggleTurboKey(code) },
                            label = { Text(label) },
                        )
                    }
                }
                Text(
                    text = "连发速度",
                    style = MaterialTheme.typography.labelLarge,
                    fontWeight = FontWeight.SemiBold,
                )
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    speedOptions.forEach { (ms, label) ->
                        FilterChip(
                            selected = intervalMs == ms,
                            onClick = { viewModel.updateTurboIntervalMs(ms) },
                            label = { Text(label, fontSize = 11.sp, maxLines = 1) },
                        )
                    }
                }
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.End,
                ) {
                    TextButton(onClick = { viewModel.clearAllTurboKeys() }) {
                        Text("全部关闭")
                    }
                    TextButton(onClick = onDismiss) {
                        Text("完成")
                    }
                }
            }
        }
    }
}

@Composable
private fun ArcadeMacroBar(viewModel: BaseGameScreenViewModel) {
    Row(
        modifier =
            Modifier
                .fillMaxWidth()
                .padding(start = 8.dp, end = 8.dp, bottom = 4.dp),
        horizontalArrangement = Arrangement.spacedBy(6.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        MacroHoldButton(
            label = "投币",
            keyCodes = listOf(KeyEvent.KEYCODE_BUTTON_SELECT),
            accentColor = Color(0xFFCA8A04),
            modifier = Modifier.weight(0.95f),
            viewModel = viewModel,
        )
        MacroHoldButton(
            label = "开始",
            keyCodes = listOf(KeyEvent.KEYCODE_BUTTON_START),
            accentColor = Color(0xFF16A34A),
            modifier = Modifier.weight(0.95f),
            viewModel = viewModel,
        )
        MacroHoldButton(
            label = "A+B 爆气",
            keyCodes = listOf(KeyEvent.KEYCODE_BUTTON_B, KeyEvent.KEYCODE_BUTTON_A),
            accentColor = Color(0xFFDC2626),
            modifier = Modifier.weight(1.35f),
            viewModel = viewModel,
        )
        MacroHoldButton(
            label = "B+C 道具",
            keyCodes = listOf(KeyEvent.KEYCODE_BUTTON_A, KeyEvent.KEYCODE_BUTTON_Y),
            accentColor = Color(0xFF7C3AED),
            modifier = Modifier.weight(1.35f),
            viewModel = viewModel,
        )
        MacroHoldButton(
            label = "A+B+C",
            keyCodes = listOf(KeyEvent.KEYCODE_BUTTON_B, KeyEvent.KEYCODE_BUTTON_A, KeyEvent.KEYCODE_BUTTON_Y),
            accentColor = Color(0xFFEA580C),
            modifier = Modifier.weight(1.1f),
            viewModel = viewModel,
        )
        TurboAttackHoldButton(
            label = "连发A",
            keyCode = KeyEvent.KEYCODE_BUTTON_B,
            modifier = Modifier.weight(1.1f),
            viewModel = viewModel,
        )
    }
}

@Composable
private fun DeckChipButton(
    text: String,
    modifier: Modifier = Modifier,
    active: Boolean = false,
    activeColor: Color = Color(0xFF0284C7),
    onClick: () -> Unit,
) {
    val bgColor = if (active) activeColor.copy(alpha = 0.28f) else Color(0xFF222836)
    val borderColor = if (active) activeColor else Color(0xFF334155)
    val textColor = if (active) Color(0xFFF8FAFC) else Color(0xFFCBD5E1)

    Surface(
        modifier =
            modifier
                .height(30.dp)
                .clickable(onClick = onClick),
        color = bgColor,
        shape = RoundedCornerShape(8.dp),
        border = BorderStroke(1.dp, borderColor),
    ) {
        Box(contentAlignment = Alignment.Center, modifier = Modifier.padding(horizontal = 3.dp)) {
            Text(
                text = text,
                color = textColor,
                fontSize = 11.sp,
                fontWeight = FontWeight.Medium,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

@Composable
private fun MacroHoldButton(
    label: String,
    keyCodes: List<Int>,
    accentColor: Color,
    modifier: Modifier = Modifier,
    viewModel: BaseGameScreenViewModel,
) {
    val haptic = LocalHapticFeedback.current
    var pressed by remember { mutableStateOf(false) }

    Surface(
        modifier =
            modifier
                .height(32.dp)
                .pointerInput(keyCodes) {
                    awaitEachGesture {
                        awaitFirstDown(requireUnconsumed = false)
                        pressed = true
                        haptic.performHapticFeedback(ComposeHapticFeedbackType.TextHandleMove)
                        keyCodes.forEach { code -> viewModel.sendDirectKeyEvent(true, code) }
                        waitForUpOrCancellation()
                        pressed = false
                        keyCodes.forEach { code -> viewModel.sendDirectKeyEvent(false, code) }
                    }
                },
        color = if (pressed) accentColor else accentColor.copy(alpha = 0.22f),
        shape = RoundedCornerShape(8.dp),
        border = BorderStroke(1.dp, if (pressed) Color.White else accentColor.copy(alpha = 0.75f)),
    ) {
        Box(contentAlignment = Alignment.Center, modifier = Modifier.padding(horizontal = 4.dp)) {
            Text(
                text = label,
                color = Color.White,
                fontSize = 11.sp,
                fontWeight = FontWeight.SemiBold,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

@Composable
private fun TurboAttackHoldButton(
    label: String,
    keyCode: Int,
    modifier: Modifier = Modifier,
    viewModel: BaseGameScreenViewModel,
) {
    val haptic = LocalHapticFeedback.current
    val intervalMs by viewModel.getTurboIntervalMs().collectAsState()
    var holding by remember { mutableStateOf(false) }

    LaunchedEffect(holding, keyCode, intervalMs) {
        if (!holding) {
            viewModel.sendDirectKeyEvent(false, keyCode)
            return@LaunchedEffect
        }
        try {
            while (holding) {
                viewModel.sendDirectKeyEvent(true, keyCode)
                delay(intervalMs)
                viewModel.sendDirectKeyEvent(false, keyCode)
                delay(intervalMs)
            }
        } finally {
            viewModel.sendDirectKeyEvent(false, keyCode)
        }
    }

    Surface(
        modifier =
            modifier
                .height(32.dp)
                .pointerInput(keyCode) {
                    awaitEachGesture {
                        awaitFirstDown(requireUnconsumed = false)
                        holding = true
                        haptic.performHapticFeedback(ComposeHapticFeedbackType.TextHandleMove)
                        waitForUpOrCancellation()
                        holding = false
                    }
                },
        color = if (holding) Color(0xFF0891B2) else Color(0x3306B6D4),
        shape = RoundedCornerShape(8.dp),
        border = BorderStroke(1.dp, if (holding) Color.White else Color(0xFF22D3EE)),
    ) {
        Box(contentAlignment = Alignment.Center, modifier = Modifier.padding(horizontal = 4.dp)) {
            Text(
                text = label,
                color = Color.White,
                fontSize = 11.sp,
                fontWeight = FontWeight.SemiBold,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

@Composable
private fun PadContainer(modifier: Modifier = Modifier) {
    val theme = LocalLemuroidPadTheme.current
    GlassSurface(
        modifier = modifier,
        cornerRadius = theme.level0CornerRadius,
        fillColor = theme.level0Fill,
        shadowColor = theme.level0Shadow,
        shadowWidth = theme.level0ShadowWidth,
    )
}

@Composable
private fun GameScreenRunningCentralMenu(
    modifier: Modifier = Modifier,
    viewModel: BaseGameScreenViewModel,
    touchControllerSettings: TouchControllerSettingsManager.Settings,
    controllerConfig: ControllerConfig,
    splitRatio: Float,
    showSplitSlider: Boolean,
    onSplitRatioChange: (Float) -> Unit,
) {
    val menuPressed = viewModel.isMenuPressed().collectAsState(false)
    Box(
        modifier = modifier.wrapContentSize(),
        contentAlignment = Alignment.Center,
    ) {
        LemuroidButtonPressFeedback(
            pressed = menuPressed.value,
            animationDurationMillis = MENU_LOADING_ANIMATION_MILLIS,
            icon = R.drawable.button_menu,
        )
        MenuEditTouchControls(
            viewModel = viewModel,
            controllerConfig = controllerConfig,
            touchControllerSettings = touchControllerSettings,
            splitRatio = splitRatio,
            showSplitSlider = showSplitSlider,
            onSplitRatioChange = onSplitRatioChange,
        )
    }
}

@Composable
private fun MenuEditTouchControls(
    viewModel: BaseGameScreenViewModel,
    controllerConfig: ControllerConfig,
    touchControllerSettings: TouchControllerSettingsManager.Settings,
    splitRatio: Float,
    showSplitSlider: Boolean,
    onSplitRatioChange: (Float) -> Unit,
) {
    val showEditControls = viewModel.isEditControlShown().collectAsState(false)
    if (!showEditControls.value) return

    Dialog(onDismissRequest = { viewModel.showEditControls(false) }) {
        Card(
            modifier =
                Modifier
                    .fillMaxWidth()
                    .wrapContentHeight(),
        ) {
            Column(
                modifier =
                    Modifier
                        .fillMaxWidth()
                        .wrapContentHeight()
                        .padding(12.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                MenuEditTouchControlRow(Icons.Default.OpenInFull, "大小", 0f) {
                    Slider(
                        value = touchControllerSettings.scale,
                        onValueChange = {
                            viewModel.updateTouchControllerSettings(
                                touchControllerSettings.copy(scale = it),
                            )
                        },
                    )
                }
                MenuEditTouchControlRow(Icons.Default.Height, "左右边距", 90f) {
                    Slider(
                        value = touchControllerSettings.marginX,
                        onValueChange = {
                            viewModel.updateTouchControllerSettings(
                                touchControllerSettings.copy(marginX = it),
                            )
                        },
                    )
                }
                MenuEditTouchControlRow(Icons.Default.Height, "底部边距", 0f) {
                    Slider(
                        value = touchControllerSettings.marginY,
                        onValueChange = {
                            viewModel.updateTouchControllerSettings(
                                touchControllerSettings.copy(marginY = it),
                            )
                        },
                    )
                }
                if (controllerConfig.allowTouchRotation) {
                    MenuEditTouchControlRow(Icons.Default.RotateLeft, "倾角", 0f) {
                        Slider(
                            value = touchControllerSettings.rotation,
                            onValueChange = {
                                viewModel.updateTouchControllerSettings(
                                    touchControllerSettings.copy(rotation = it),
                                )
                            },
                        )
                    }
                }
                if (showSplitSlider) {
                    MenuEditTouchControlRow(Icons.Default.ViewAgenda, "画面占比", 0f) {
                        Slider(
                            value = splitRatio,
                            valueRange = FoldPreferences.MIN_SPLIT_RATIO..FoldPreferences.MAX_SPLIT_RATIO,
                            onValueChange = onSplitRatioChange,
                        )
                    }
                }
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.Center,
                ) {
                    TextButton(
                        onClick = {
                            viewModel.resetTouchControls()
                            onSplitRatioChange(FoldPreferences.DEFAULT_SPLIT_RATIO)
                        },
                        modifier = Modifier.padding(8.dp),
                    ) {
                        Text(text = stringResource(R.string.touch_customize_button_reset))
                    }
                    TextButton(
                        onClick = { viewModel.showEditControls(false) },
                        modifier = Modifier.padding(8.dp),
                    ) {
                        Text(text = stringResource(R.string.touch_customize_button_done))
                    }
                }
            }
        }
    }
}

@Composable
private fun MenuEditTouchControlRow(
    icon: ImageVector,
    label: String,
    rotation: Float,
    slider: @Composable () -> Unit,
) {
    Row(
        modifier = Modifier.fillMaxWidth(),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Icon(
            modifier = Modifier.rotate(rotation),
            imageVector = icon,
            contentDescription = label,
        )
        Text(
            text = label,
            fontSize = 12.sp,
            maxLines = 1,
        )
        slider()
    }
}
