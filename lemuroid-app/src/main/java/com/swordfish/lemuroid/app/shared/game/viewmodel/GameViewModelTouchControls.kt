package com.swordfish.lemuroid.app.shared.game.viewmodel

import android.content.SharedPreferences
import android.view.KeyEvent
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.ui.unit.Density
import androidx.lifecycle.DefaultLifecycleObserver
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleOwner
import com.swordfish.lemuroid.app.mobile.feature.settings.SettingsManager
import com.swordfish.lemuroid.app.shared.settings.HapticFeedbackMode
import com.swordfish.lemuroid.common.coroutines.launchOnState
import com.swordfish.lemuroid.common.coroutines.safeCollect
import com.swordfish.lemuroid.lib.controller.ControllerConfig
import com.swordfish.lemuroid.lib.library.GameSystem
import com.swordfish.lemuroid.lib.library.SystemID
import com.swordfish.libretrodroid.GLRetroView
import com.swordfish.libretrodroid.GLRetroView.Companion.MOTION_SOURCE_ANALOG_LEFT
import com.swordfish.libretrodroid.GLRetroView.Companion.MOTION_SOURCE_ANALOG_RIGHT
import com.swordfish.libretrodroid.GLRetroView.Companion.MOTION_SOURCE_DPAD
import com.swordfish.touchinput.radial.layouts.shared.ComposeTouchLayouts
import com.swordfish.touchinput.radial.settings.TouchControllerID
import com.swordfish.touchinput.radial.settings.TouchControllerSettingsManager
import gg.padkit.inputevents.InputEvent
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.flow.flatMapLatest
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

@OptIn(ExperimentalCoroutinesApi::class)
class GameViewModelTouchControls(
    private val system: GameSystem,
    private val sharedPreferences: SharedPreferences,
    private val settingsManager: SettingsManager,
    private val touchControllerSettingsManager: TouchControllerSettingsManager,
    private val retroGameView: GameViewModelRetroGameView,
    private val inputs: GameViewModelInput,
    private val tilt: GameViewModelTilt,
    private val sideEffects: GameViewModelSideEffects,
    private val scope: CoroutineScope,
) : DefaultLifecycleObserver {
    private val touchControlId = MutableStateFlow(TouchControllerID.GB)
    private val screenOrientation = MutableStateFlow(TouchControllerSettingsManager.Orientation.PORTRAIT)
    private val menuPressed = MutableStateFlow(false)
    private val showEditControls = MutableStateFlow(false)
    private val hapticFeedbackMode = MutableStateFlow(HapticFeedbackMode.PRESS)

    private val _turboEnabledKeys = MutableStateFlow(loadSavedTurboKeys())
    val turboEnabledKeys: StateFlow<Set<Int>> = _turboEnabledKeys.asStateFlow()

    private val _turboIntervalMs = MutableStateFlow(loadSavedTurboIntervalMs())
    val turboIntervalMs: StateFlow<Long> = _turboIntervalMs.asStateFlow()

    private val activeTurboJobs = mutableMapOf<Int, Job>()

    private var loadingMenuJob: Job? = null

    override fun onCreate(owner: LifecycleOwner) {
        owner.launchOnState(Lifecycle.State.CREATED) {
            getTouchControllerConfig().safeCollect {
                touchControlId.value = it.touchControllerID
            }
        }
        owner.launchOnState(Lifecycle.State.CREATED) {
            withContext(Dispatchers.IO) {
                hapticFeedbackMode.value = HapticFeedbackMode.parse(settingsManager.hapticFeedbackMode())
            }
        }
    }

    override fun onPause(owner: LifecycleOwner) {
        super.onPause(owner)
        stopAllTurboJobs()
    }

    override fun onDestroy(owner: LifecycleOwner) {
        super.onDestroy(owner)
        stopAllTurboJobs()
    }

    fun getTouchControlsSettings(
        density: Density,
        insets: WindowInsets,
    ): Flow<TouchControllerSettingsManager.Settings?> {
        return combine(
            touchControlId,
            screenOrientation,
        ) { touchControlId, orientation -> touchControlId to orientation }
            .flatMapLatest { (touchControlId, orientation) ->
                touchControllerSettingsManager.observeSettings(touchControlId, orientation, density, insets)
            }
    }

    fun getTouchHapticFeedbackMode(): Flow<HapticFeedbackMode> {
        return hapticFeedbackMode
    }

    fun updateTouchControllerSettings(touchControllerSettings: TouchControllerSettingsManager.Settings) {
        scope.launch {
            touchControllerSettingsManager.storeSettings(
                touchControlId.value,
                screenOrientation.value,
                touchControllerSettings,
            )
        }
    }

    fun resetTouchControls() {
        scope.launch {
            touchControllerSettingsManager.resetSettings(
                touchControlId.value,
                screenOrientation.value,
            )
        }
    }

    fun toggleTurboKey(keyCode: Int) {
        val next = _turboEnabledKeys.value.toMutableSet()
        if (!next.add(keyCode)) {
            next.remove(keyCode)
            stopTurboKey(keyCode)
        }
        _turboEnabledKeys.value = next
        saveTurboKeys(next)
    }

    fun clearAllTurboKeys() {
        stopAllTurboJobs()
        _turboEnabledKeys.value = emptySet()
        saveTurboKeys(emptySet())
    }

    fun updateTurboIntervalMs(intervalMs: Long) {
        val clamped = intervalMs.coerceIn(20L, 120L)
        _turboIntervalMs.value = clamped
        sharedPreferences.edit().putLong(KEY_TURBO_INTERVAL_MS, clamped).apply()
    }

    fun updateScreenOrientation(orientation: TouchControllerSettingsManager.Orientation) {
        screenOrientation.value = orientation
    }

    fun isTouchControllerVisible(): Flow<Boolean> {
        return inputs.getEnabledInputDevices()
            .map { it.isEmpty() }
    }

    fun getTouchControllerConfig(): Flow<ControllerConfig> {
        return inputs.getControllerConfigState()
            .map { it[0] }
            .filterNotNull()
            .distinctUntilChanged()
    }

    fun handleVirtualInputEvent(events: List<InputEvent>) {
        val menuEvent = events.firstOrNull { it is InputEvent.Button && it.id == KeyEvent.KEYCODE_BUTTON_MODE }
        if (menuEvent != null) {
            onMenuPressed((menuEvent as InputEvent.Button).pressed)
        }

        events.forEach { event ->
            when (event) {
                is InputEvent.Button -> {
                    handleVirtualInputButton(event)
                }

                is InputEvent.DiscreteDirection -> {
                    handleVirtualInputDirection(event.id, event.direction.x, -event.direction.y)
                }

                is InputEvent.ContinuousDirection -> {
                    handleVirtualInputDirection(event.id, event.direction.x, -event.direction.y)
                }
            }
        }
    }

    private fun onMenuPressed(pressed: Boolean) {
        menuPressed.value = pressed

        if (pressed) {
            loadingMenuJob?.cancel()
            loadingMenuJob =
                scope.launch {
                    delay(MENU_LOADING_ANIMATION_MILLIS.toLong())
                    sideEffects.showMenu(tilt, inputs)
                }
        } else {
            loadingMenuJob?.cancel()
            loadingMenuJob = null
        }
    }

    fun isMenuPressed(): Flow<Boolean> {
        return menuPressed
    }

    fun isEditControlsShown(): Flow<Boolean> {
        return showEditControls
    }

    fun showEditControls(show: Boolean) {
        showEditControls.value = show
    }

    private fun handleVirtualInputButton(event: InputEvent.Button) {
        // Dedicated NES 4-button layout: X = Turbo A, Y = Turbo B
        if (system.id == SystemID.NES) {
            if (event.id == KeyEvent.KEYCODE_BUTTON_X) {
                if (event.pressed) {
                    startTurboKey(KeyEvent.KEYCODE_BUTTON_A)
                } else {
                    stopTurboKey(KeyEvent.KEYCODE_BUTTON_A)
                }
                return
            }
            if (event.id == KeyEvent.KEYCODE_BUTTON_Y) {
                if (event.pressed) {
                    startTurboKey(KeyEvent.KEYCODE_BUTTON_B)
                } else {
                    stopTurboKey(KeyEvent.KEYCODE_BUTTON_B)
                }
                return
            }
        }

        // General per-system Turbo configuration for any button
        if (_turboEnabledKeys.value.contains(event.id)) {
            if (event.pressed) {
                startTurboKey(event.id)
            } else {
                stopTurboKey(event.id)
            }
            return
        }

        val action = if (event.pressed) KeyEvent.ACTION_DOWN else KeyEvent.ACTION_UP
        retroGameView.retroGameView?.sendKeyEvent(action, event.id)
    }

    private fun startTurboKey(targetKeyCode: Int) {
        if (activeTurboJobs[targetKeyCode]?.isActive == true) return
        activeTurboJobs[targetKeyCode] =
            scope.launch {
                try {
                    while (true) {
                        val halfPeriod = _turboIntervalMs.value
                        retroGameView.retroGameView?.sendKeyEvent(KeyEvent.ACTION_DOWN, targetKeyCode)
                        delay(halfPeriod)
                        retroGameView.retroGameView?.sendKeyEvent(KeyEvent.ACTION_UP, targetKeyCode)
                        delay(halfPeriod)
                    }
                } finally {
                    retroGameView.retroGameView?.sendKeyEvent(KeyEvent.ACTION_UP, targetKeyCode)
                }
            }
    }

    private fun stopTurboKey(targetKeyCode: Int) {
        activeTurboJobs.remove(targetKeyCode)?.cancel()
        retroGameView.retroGameView?.sendKeyEvent(KeyEvent.ACTION_UP, targetKeyCode)
    }

    private fun stopAllTurboJobs() {
        val keys = activeTurboJobs.keys.toList()
        keys.forEach { stopTurboKey(it) }
    }

    private fun turboPrefKey(): String = "fold_turbo_keys_${system.id.dbname}"

    private fun loadSavedTurboKeys(): Set<Int> {
        val raw = sharedPreferences.getStringSet(turboPrefKey(), emptySet()) ?: emptySet()
        return raw.mapNotNull { it.toIntOrNull() }.toSet()
    }

    private fun saveTurboKeys(keys: Set<Int>) {
        sharedPreferences.edit()
            .putStringSet(turboPrefKey(), keys.map { it.toString() }.toSet())
            .apply()
    }

    private fun loadSavedTurboIntervalMs(): Long {
        return sharedPreferences.getLong(KEY_TURBO_INTERVAL_MS, DEFAULT_TURBO_INTERVAL_MS)
            .coerceIn(20L, 120L)
    }

    private fun handleVirtualInputDirection(
        id: Int,
        xAxis: Float,
        yAxis: Float,
    ) {
        when (id) {
            ComposeTouchLayouts.MOTION_SOURCE_DPAD -> {
                retroGameView.retroGameView?.sendMotionEvent(GLRetroView.MOTION_SOURCE_DPAD, xAxis, yAxis)
            }

            ComposeTouchLayouts.MOTION_SOURCE_LEFT_STICK -> {
                retroGameView.retroGameView?.sendMotionEvent(
                    MOTION_SOURCE_ANALOG_LEFT,
                    xAxis,
                    yAxis,
                )
            }

            ComposeTouchLayouts.MOTION_SOURCE_RIGHT_STICK -> {
                retroGameView.retroGameView?.sendMotionEvent(
                    MOTION_SOURCE_ANALOG_RIGHT,
                    xAxis,
                    yAxis,
                )
            }

            ComposeTouchLayouts.MOTION_SOURCE_DPAD_AND_LEFT_STICK -> {
                retroGameView.retroGameView?.sendMotionEvent(
                    MOTION_SOURCE_ANALOG_LEFT,
                    xAxis,
                    yAxis,
                )
                retroGameView.retroGameView?.sendMotionEvent(MOTION_SOURCE_DPAD, xAxis, yAxis)
            }

            ComposeTouchLayouts.MOTION_SOURCE_RIGHT_DPAD -> {
                retroGameView.retroGameView?.sendMotionEvent(
                    MOTION_SOURCE_ANALOG_RIGHT,
                    xAxis,
                    yAxis,
                )
            }
        }
    }

    companion object {
        const val MENU_LOADING_ANIMATION_MILLIS = 500
        const val DEFAULT_TURBO_INTERVAL_MS = 42L
        private const val KEY_TURBO_INTERVAL_MS = "fold_turbo_interval_ms"
    }
}
