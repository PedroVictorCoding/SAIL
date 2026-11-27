package dev.sail.app.feature.media

import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

data class MediaState(
    val tab: String = "Home",
    val status: MediaStatus? = null,
    val vpn: Vpn = Vpn("unknown"),
    val shelves: Map<String, List<MediaTitle>> = emptyMap(),
    val detail: MediaTitle? = null,
    val transfers: List<Transfer> = emptyList(),
    val hits: List<SearchHit> = emptyList(),
    val cursor: String? = null,
    val busy: Boolean = false,
    val error: String? = null,
)

class MediaViewModel(val repo: MediaRepository) : ViewModel() {
    private val mutable = MutableStateFlow(MediaState())
    val state = mutable.asStateFlow()
    private var job: Job? = null
    private var query = ""
    private var sort = "added"
    private var retry: (() -> Unit)? = null

    init {
        open("Home")
    }

    fun run(action: suspend () -> Unit) {
        job?.cancel()
        retry = { run(action) }
        mutable.update { it.copy(busy = true, error = null) }
        job =
            viewModelScope.launch {
                try {
                    action()
                } catch (e: CancellationException) {
                    throw e
                } catch (_: Exception) {
                    mutable.update { it.copy(error = "SAIL could not finish that request.") }
                } finally {
                    if (kotlin.coroutines.coroutineContext[Job]?.isActive == true)
                        mutable.update { it.copy(busy = false) }
                }
            }
    }

    fun retry() = retry?.invoke()

    fun open(tab: String) {
        query = ""
        sort = "added"
        mutable.update { it.copy(tab = tab, detail = null, shelves = emptyMap(), cursor = null) }
        run {
            val status = repo.status()
            mutable.update { it.copy(status = status, vpn = status.vpn) }
            if (tab == "Downloads") poll()
            if (status.jellyfin.state != "ok") return@run
            if (tab == "Home") {
                val shelves =
                    linkedMapOf(
                        "Continue watching" to repo.shelf("continue"),
                        "Recently added" to repo.shelf("recent"),
                        "Movies" to repo.library("movie").items,
                        "Shows" to repo.library("series").items,
                    )
                mutable.update { it.copy(shelves = shelves) }
            } else if (tab == "Movies" || tab == "Shows") loadPage(tab, null)
        }
    }

    private suspend fun loadPage(tab: String, cursor: String?) {
        val page = repo.library(if (tab == "Movies") "movie" else "series", cursor, query, sort)
        mutable.update {
            val items = if (cursor == null) page.items else it.shelves[tab].orEmpty() + page.items
            it.copy(shelves = mapOf(tab to items), cursor = page.next)
        }
    }

    fun filter(text: String, order: String) = run {
        query = text
        sort = order
        loadPage(state.value.tab, null)
    }

    suspend fun refreshRecent() {
        if (
            state.value.tab != "Home" ||
                state.value.detail != null ||
                state.value.status?.jellyfin?.state != "ok"
        )
            return
        val items = repo.shelf("recent")
        mutable.update {
            if (it.tab == "Home" && it.shelves.isNotEmpty())
                it.copy(shelves = it.shelves + ("Recently added" to items))
            else it
        }
    }

    fun more() = run { loadPage(state.value.tab, state.value.cursor) }

    fun detail(id: String) = run {
        val title = repo.item(id)
        mutable.update { it.copy(detail = title) }
    }

    fun search(query: String, kind: String) = run {
        val hits = repo.search(query, kind)
        mutable.update { it.copy(hits = hits) }
    }

    fun clearHits() {
        mutable.update { it.copy(hits = emptyList()) }
    }

    suspend fun poll() {
        val result = repo.transfers()
        mutable.update {
            it.copy(
                transfers = result.downloads,
                vpn =
                    if (result.guard == "paused" && result.vpn.state == "connected") Vpn("down")
                    else result.vpn,
            )
        }
    }

    fun pollFailed() {
        mutable.update { it.copy(vpn = Vpn("unknown")) }
    }
}
