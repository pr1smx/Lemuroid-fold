package com.swordfish.lemuroid.app.mobile.feature.systems

import android.content.Context
import androidx.lifecycle.ViewModel
import androidx.lifecycle.ViewModelProvider
import com.swordfish.lemuroid.app.shared.systems.MetaSystemInfo
import com.swordfish.lemuroid.lib.library.GameSystem
import com.swordfish.lemuroid.lib.library.MetaSystemID
import com.swordfish.lemuroid.lib.library.db.RetrogradeDatabase
import com.swordfish.lemuroid.lib.library.metaSystemID
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.map

class MetaSystemsViewModel(retrogradeDb: RetrogradeDatabase, appContext: Context) : ViewModel() {
    class Factory(
        val retrogradeDb: RetrogradeDatabase,
        val appContext: Context,
    ) : ViewModelProvider.Factory {
        override fun <T : ViewModel> create(modelClass: Class<T>): T {
            return MetaSystemsViewModel(retrogradeDb, appContext) as T
        }
    }

    private val featuredSystems =
        listOf(
            MetaSystemID.ARCADE,
            MetaSystemID.PSX,
            MetaSystemID.PS2,
            MetaSystemID.PSP,
            MetaSystemID.GENESIS,
            MetaSystemID.NES,
            MetaSystemID.SNES,
            MetaSystemID.GBA,
            MetaSystemID.NDS,
            MetaSystemID.NINTENDO_3DS,
            MetaSystemID.N64,
            MetaSystemID.GAMECUBE_WII,
        )

    val availableMetaSystems: Flow<List<MetaSystemInfo>> =
        retrogradeDb.gameDao()
            .selectSystemsWithCount()
            .map { systemCounts ->
                val countByMeta = mutableMapOf<MetaSystemID, Int>()
                systemCounts.forEach { (systemId, count) ->
                    if (count > 0) {
                        val meta = GameSystem.findById(systemId).metaSystemID()
                        countByMeta[meta] = (countByMeta[meta] ?: 0) + count
                    }
                }

                val orderedMetaIds = LinkedHashSet<MetaSystemID>()
                // Put systems that already have games first (in featured order, then others)
                featuredSystems.filter { (countByMeta[it] ?: 0) > 0 }.forEach { orderedMetaIds.add(it) }
                countByMeta.keys.filter { it !in orderedMetaIds }.forEach { orderedMetaIds.add(it) }
                // Always display all featured EmuELEC-style consoles even if 0 ROMs yet
                featuredSystems.forEach { orderedMetaIds.add(it) }

                orderedMetaIds.map { meta ->
                    MetaSystemInfo(meta, countByMeta[meta] ?: 0)
                }
            }
}
