package com.swordfish.lemuroid.app.mobile.feature.games

import androidx.lifecycle.ViewModel
import androidx.lifecycle.ViewModelProvider
import androidx.lifecycle.viewModelScope
import androidx.paging.PagingData
import com.swordfish.lemuroid.common.paging.buildFlowPaging
import com.swordfish.lemuroid.lib.library.MetaSystemID
import com.swordfish.lemuroid.lib.library.db.RetrogradeDatabase
import com.swordfish.lemuroid.lib.library.db.entity.Game
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.emptyFlow
import kotlinx.coroutines.flow.flatMapLatest
import kotlinx.coroutines.flow.map

class GamesViewModel(
    private val retrogradeDb: RetrogradeDatabase,
    initialMetaSystem: MetaSystemID,
) : ViewModel() {
    class Factory(
        private val retrogradeDb: RetrogradeDatabase,
        private val initialMetaSystem: MetaSystemID,
    ) : ViewModelProvider.Factory {
        override fun <T : ViewModel> create(modelClass: Class<T>): T {
            return GamesViewModel(retrogradeDb, initialMetaSystem) as T
        }
    }

    private val metaSystemId = MutableStateFlow(initialMetaSystem)
    private val _searchQuery = MutableStateFlow("")
    val searchQuery: StateFlow<String> = _searchQuery.asStateFlow()

    fun updateSearchQuery(query: String) {
        _searchQuery.value = query
    }

    @OptIn(ExperimentalCoroutinesApi::class)
    val totalCount: Flow<Int> =
        metaSystemId
            .map { metaSystem -> metaSystem.systemIDs.map { it.dbname } }
            .flatMapLatest { systemIds ->
                if (systemIds.isEmpty()) {
                    MutableStateFlow(0)
                } else {
                    retrogradeDb.gameDao().countBySystems(systemIds)
                }
            }

    @OptIn(ExperimentalCoroutinesApi::class)
    val games: Flow<PagingData<Game>> =
        combine(
            metaSystemId.map { metaSystem -> metaSystem.systemIDs.map { it.dbname } },
            _searchQuery,
        ) { systemIds, query -> systemIds to query.trim() }
            .flatMapLatest { (systemIds, query) ->
                when {
                    systemIds.isEmpty() -> emptyFlow()
                    query.isNotEmpty() ->
                        buildFlowPaging(30, viewModelScope) {
                            retrogradeDb.gameDao().searchBySystemsFuzzy(systemIds, query)
                        }
                    systemIds.size == 1 ->
                        buildFlowPaging(30, viewModelScope) {
                            retrogradeDb.gameDao().selectBySystem(systemIds.first())
                        }
                    else ->
                        buildFlowPaging(30, viewModelScope) {
                            retrogradeDb.gameDao().selectBySystems(systemIds)
                        }
                }
            }
}
