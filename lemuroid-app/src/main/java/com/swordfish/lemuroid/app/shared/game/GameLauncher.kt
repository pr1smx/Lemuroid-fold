package com.swordfish.lemuroid.app.shared.game

import android.app.Activity
import android.content.ComponentName
import android.content.Intent
import android.net.Uri
import android.widget.Toast
import com.swordfish.lemuroid.R
import com.swordfish.lemuroid.app.shared.main.GameLaunchTaskHandler
import com.swordfish.lemuroid.common.displayToast
import com.swordfish.lemuroid.lib.core.CoresSelection
import com.swordfish.lemuroid.lib.library.GameSystem
import com.swordfish.lemuroid.lib.library.SystemID
import com.swordfish.lemuroid.lib.library.db.entity.Game
import kotlinx.coroutines.DelicateCoroutinesApi
import kotlinx.coroutines.GlobalScope
import kotlinx.coroutines.launch

class GameLauncher(
    private val coresSelection: CoresSelection,
    private val gameLaunchTaskHandler: GameLaunchTaskHandler,
) {
    @OptIn(DelicateCoroutinesApi::class)
    fun launchGameAsync(
        activity: Activity,
        game: Game,
        loadSave: Boolean,
        leanback: Boolean,
    ): Boolean {
        val system = GameSystem.findById(game.systemId)

        if (system.id == SystemID.PS2) {
            return launchExternalPs2(activity, game)
        }

        if (system.id == SystemID.GAMECUBE_WII) {
            return launchExternalDolphin(activity, game)
        }

        if (GameProcessLock.isHeldByAnotherProcess(activity.applicationContext)) {
            activity.displayToast(R.string.game_process_another_game_running)
            return false
        }

        GlobalScope.launch {
            val coreConfig = coresSelection.getCoreConfigForSystem(system)
            gameLaunchTaskHandler.handleGameStart(activity.applicationContext)
            BaseGameActivity.launchGame(activity, coreConfig, game, loadSave, leanback)
        }

        return true
    }

    private fun launchExternalPs2(
        activity: Activity,
        game: Game,
    ): Boolean {
        val pkg = "xyz.aethersx2.android"
        val resolvedPath = resolveRealPathFromSafUri(game.fileUri)
        val uri = Uri.parse(game.fileUri)

        val directIntent =
            Intent(Intent.ACTION_MAIN).apply {
                component = ComponentName(pkg, "$pkg.MainActivity")
                putExtra("bootPath", resolvedPath ?: game.fileUri)
                if (resolvedPath == null) {
                    data = uri
                    addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                }
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            }

        val launched =
            runCatching { activity.startActivity(directIntent) }.isSuccess ||
                runCatching {
                    val fallback = activity.packageManager.getLaunchIntentForPackage(pkg)
                    if (fallback != null) {
                        activity.startActivity(fallback)
                        true
                    } else {
                        false
                    }
                }.getOrDefault(false)

        if (!launched) {
            Toast.makeText(activity, "未检测到 PS2 核心引擎 (NetherSX2)", Toast.LENGTH_LONG).show()
        }
        return launched
    }

    private fun launchExternalDolphin(
        activity: Activity,
        game: Game,
    ): Boolean {
        val pkg = "org.dolphinemu.dolphinemu"
        val resolvedPath = resolveRealPathFromSafUri(game.fileUri)
        val startTarget = resolvedPath ?: game.fileUri

        val emulationIntent =
            Intent(Intent.ACTION_MAIN).apply {
                component = ComponentName(pkg, "$pkg.ui.main.MainActivity")
                putExtra("AutoStartFile", startTarget)
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_GRANT_READ_URI_PERMISSION)
            }

        val launched =
            runCatching { activity.startActivity(emulationIntent) }.isSuccess ||
                runCatching {
                    val fallback = activity.packageManager.getLaunchIntentForPackage(pkg)
                    if (fallback != null) {
                        activity.startActivity(fallback)
                        true
                    } else {
                        false
                    }
                }.getOrDefault(false)

        if (!launched) {
            Toast.makeText(activity, "未检测到 NGC/Wii 核心引擎 (Dolphin)", Toast.LENGTH_LONG).show()
        }
        return launched
    }

    private fun resolveRealPathFromSafUri(uriString: String): String? {
        return runCatching {
            val decoded = Uri.decode(uriString)
            val marker = "primary:"
            val lastIdx = decoded.lastIndexOf(marker)
            if (lastIdx >= 0) {
                val relative = decoded.substring(lastIdx + marker.length).trimStart('/')
                if (relative.isNotEmpty()) "/storage/emulated/0/$relative" else null
            } else {
                null
            }
        }.getOrNull()
    }
}
